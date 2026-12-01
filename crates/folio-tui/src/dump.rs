//! A frame without a terminal: laid out once and written down three ways,
//! to be looked at, as `folio-gui --screenshot` draws a frame of the
//! window to a picture.
//!
//! `OUT.txt` is the characters of the grid, a line to a row. `OUT.ansi` is
//! what would have been written to a terminal to show the frame. `OUT.png`
//! is a picture of the grid: each cell its background colour, with its
//! character drawn in the typeface the window comes with, and the frame's
//! pictures where a terminal would draw them.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Context;
use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style, SwashCache, Weight};
use folio_app::{
    Options, Overlay, Session, Trust, View, Workspace, locate, trust::Record, vaults::Registry,
};
use folio_core::NoteDoc;
use folio_editor::{Editor, Keymap};
use folio_typst::Renderer;

use crate::{
    colour::{Depth, Rgb},
    grid::{Cell, Grid, Underline},
    paint::Painter,
    pictures::{Graphics, Placement},
    screen::{Cursor, Screen, Shape},
};

/// What to lay out, and how.
pub struct Dump {
    /// Where to write: `.txt`, `.ansi` and `.png` are put after it.
    pub out: PathBuf,
    pub note: Option<PathBuf>,
    pub vault: Option<PathBuf>,
    pub actor: String,
    pub keymap: Keymap,
    /// Keys to type first, in Vim notation.
    pub keys: String,
    /// Use the real vault instead of a copy of the note.
    pub live: bool,
    /// Go on taking in what arrives for this long after the keys.
    pub settle: Option<Duration>,
    pub cols: usize,
    pub rows: usize,
    pub graphics: Graphics,
    /// How many pixels a cell is.
    pub cell: (usize, usize),
    pub depth: Depth,
}

/// A frame that was laid out, as it is written down.
pub struct Frame {
    pub text: String,
    pub ansi: String,
    /// The picture of it: how wide, how tall, and four bytes a pixel.
    pub picture: (u32, u32, Vec<u8>),
}

/// Lay a frame out and write it down.
pub fn dump(dump: &Dump) -> anyhow::Result<()> {
    let frame = match dump.live {
        true => live(dump)?,
        false => copy(dump)?,
    };
    let named = |ending: &str| PathBuf::from(format!("{}.{ending}", dump.out.display()));
    if let Some(folder) = dump
        .out
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(named("txt"), &frame.text)?;
    std::fs::write(named("ansi"), &frame.ansi)?;
    let (width, height, rgba) = &frame.picture;
    write_png(&named("png"), *width, *height, rgba)?;
    println!("wrote {}", named("png").display());
    Ok(())
}

/// A frame of the real vault: tabs, lists and the menu can be drawn too,
/// and the keys are really typed into the vault.
fn live(dump: &Dump) -> anyhow::Result<Frame> {
    let (root, path) = locate(dump.note.as_deref(), dump.vault.as_deref())?;
    let renderer = Renderer::new(Some(&root), || {});
    let mut screen = Screen::new(renderer, dump.cols, dump.rows, dump.graphics, dump.cell);
    screen.set_depth(dump.depth);
    // (A frame drawn once keeps a list of vaults, and what was answered
    // when a vault asked to run something, only where it has been told
    // where to keep them, and never touches the user's own.)
    let told = std::env::var_os("FOLIO_CONFIG_DIR").is_some();
    let options = Options {
        actor: dump.actor.clone(),
        keymap: dump.keymap,
        waker: Arc::new(|| {}),
        clipboard: None,
        own: None,
        trust: Trust::Asked(told.then(Record::user).flatten()),
    };
    let mut workspace = Workspace::open(Session::connect(&root, &dump.actor)?, &path, options)?;
    if told {
        workspace.set_registry(Registry::user());
    }
    workspace.feed(&dump.keys);
    crate::run::no_terminal_pane(&mut workspace);
    // (Typst packages are fetched as the settings say, and a PDF the keys
    // asked for is made as it would be.)
    screen.set_fetching(workspace.settings().fetch_packages);
    if let Some(export) = workspace.take_export() {
        screen.export(export);
    }
    // Let a search that the keys started, what the side panel asked the
    // vault for, or code that was set running, come back.
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        workspace.pump();
        // (Looking at the note is what has its code looked over.)
        let no_dictionary = workspace.settings().spelling && workspace.view().spelling.is_none();
        let waiting = matches!(workspace.overlay(), Overlay::Picker(picker) if picker.loading)
            || workspace.panel().is_some_and(|panel| panel.is_loading())
            || workspace.is_running()
            || workspace.is_exporting()
            || workspace.is_checking()
            || workspace.agent().is_some_and(|talk| {
                use folio_app::talk::Status;
                let busy = matches!(talk.status, Status::Starting | Status::Working);
                busy && talk.asking.is_none()
            })
            || no_dictionary;
        if !waiting || Instant::now() > deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // And what is still on its way, for as long as asked.
    let settled = Instant::now() + dump.settle.unwrap_or_default();
    while Instant::now() < settled {
        workspace.pump();
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Some(scroll) = workspace.take_scroll() {
        screen.scroll(scroll);
    }
    screen.layout_complete(&mut workspace.view());
    let frame = written(&mut screen, dump);
    workspace.shutdown();
    Ok(frame)
}

/// A frame of a copy of the note held in memory: no vault is needed, and
/// nothing is changed.
fn copy(dump: &Dump) -> anyhow::Result<Frame> {
    static NO_OVERLAY: Overlay = Overlay::None;
    let (text, path) = match &dump.note {
        Some(note) => (
            std::fs::read_to_string(note).unwrap_or_default(),
            note.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
        None => (String::new(), "untitled.md".to_owned()),
    };
    let doc = Arc::new(NoteDoc::with_text(&text, "file"));
    let mut editor = Editor::new(doc, &dump.actor, dump.keymap);
    editor.feed(&dump.keys);
    // Pictures a note refers to are looked for beside it.
    let folder = dump.note.as_deref().and_then(Path::parent);
    let renderer = Renderer::new(folder.filter(|folder| folder.is_dir()), || {});
    let mut screen = Screen::new(renderer, dump.cols, dump.rows, dump.graphics, dump.cell);
    screen.set_depth(dump.depth);
    let typst_math = folio_core::structure::front_matter_value(&editor.text(), "math")
        .is_some_and(|value| value.eq_ignore_ascii_case("typst"));
    let labels = editor.labels();
    let outline = folio_core::structure::headings(&editor.text(), path.ends_with(".typ"));
    let mut scroll_top = 0;
    let colours = folio_app::theme::Colours::default();
    let mut view = View {
        tabs: vec![path.clone()],
        active: 0,
        path: &path,
        editor: &mut editor,
        scroll_top: &mut scroll_top,
        labels: &labels,
        outline: &outline,
        overlay: &NO_OVERLAY,
        panel: None,
        rendered: true,
        typst_math,
        preview: false,
        numbers: folio_app::Numbers::Off,
        running: None,
        spelling: None,
        completion: None,
        agent: None,
        terminal: None,
        in_output: false,
        theme: &colours,
        others: Vec::new(),
        problems: &[],
        problem: None,
        outputs: &[],
        outputs_version: 0,
        font: "",
        font_size: 15.0,
        connected: true,
        smooth: false,
        other: None,
    };
    screen.layout_complete(&mut view);
    Ok(written(&mut screen, dump))
}

/// Write down the frame a screen has laid out.
fn written(screen: &mut Screen, dump: &Dump) -> Frame {
    let text = screen.grid().text();
    let ansi = Painter::new(dump.depth).frame(screen);
    let picture = picture(
        screen.grid(),
        screen.placements(),
        screen.cursor(),
        dump.cell,
        dump.depth,
    );
    Frame {
        text,
        ansi,
        picture,
    }
}

fn write_png(file: &Path, width: u32, height: u32, rgba: &[u8]) -> anyhow::Result<()> {
    let out = std::fs::File::create(file)
        .with_context(|| format!("could not write {}", file.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(out), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgba)?;
    Ok(())
}

/// The parts of its cell that a block, or a line that boxes are drawn
/// with, fills: each as left, top, right and bottom, in twentieths of the
/// cell. Nothing, for a character that is drawn as a typeface has it.
fn ruled(ch: char) -> Option<Vec<[usize; 4]>> {
    // A line along the middle of the cell, or down it: all of the way, or
    // from the middle to one edge.
    let (thin, heavy) = (1, 3);
    let across = |from: usize, to: usize, thick: usize| [from, 10 - thick, to, 10 + thick.max(1)];
    let down = |from: usize, to: usize| [9, from, 11, to];
    Some(match ch {
        '\u{2580}' => vec![[0, 0, 20, 10]],
        '\u{258e}' => vec![[0, 0, 5, 20]],
        '\u{2500}' => vec![across(0, 20, thin)],
        '\u{2501}' => vec![across(0, 20, heavy)],
        '\u{2502}' => vec![down(0, 20)],
        '\u{251c}' => vec![down(0, 20), across(10, 20, thin)],
        '\u{2524}' => vec![down(0, 20), across(0, 10, thin)],
        '\u{253c}' => vec![down(0, 20), across(0, 20, thin)],
        '\u{256d}' => vec![down(10, 20), across(10, 20, thin)],
        '\u{256e}' => vec![down(10, 20), across(0, 10, thin)],
        '\u{2570}' => vec![down(0, 10), across(10, 20, thin)],
        '\u{256f}' => vec![down(0, 10), across(0, 10, thin)],
        _ => return None,
    })
}

/// What a character looks like, drawn to fit its cell or its two cells:
/// how much of each pixel it covers.
struct Drawn {
    wide: usize,
    cover: Vec<u8>,
}

/// Draws the characters of a grid, each of them once.
struct Scribe {
    fonts: FontSystem,
    cache: SwashCache,
    cell: (usize, usize),
    drawn: HashMap<(String, bool, bool), Drawn>,
}

impl Scribe {
    fn new(cell: (usize, usize)) -> Scribe {
        // System fonts for whatever the bundled face lacks, plus the
        // bundled face in upright and italic.
        let mut fonts = FontSystem::new();
        for face in betamax_fonts::ALL {
            fonts.db_mut().load_font_data(face.to_vec());
        }
        Scribe {
            fonts,
            cache: SwashCache::new(),
            cell,
            drawn: HashMap::new(),
        }
    }

    /// A character (with the marks on it) as it is drawn in a cell: in a
    /// typeface whose characters are six tenths as wide as they are tall,
    /// at the size at which that is the cell's width.
    fn draw(&mut self, text: &str, bold: bool, italic: bool, cells: usize) -> &Drawn {
        let key = (text.to_owned(), bold, italic);
        let (cell, fonts, cache) = (self.cell, &mut self.fonts, &mut self.cache);
        self.drawn.entry(key).or_insert_with(|| {
            let wide = cells * cell.0;
            let size = (cell.0 as f32 / 0.6).min(cell.1 as f32 * 0.84);
            let metrics = Metrics::new(size, cell.1 as f32);
            let mut attrs = Attrs::new().family(Family::Name(betamax_fonts::JETBRAINS_MONO_FAMILY));
            if bold {
                attrs = attrs.weight(Weight::BOLD);
            }
            if italic {
                attrs = attrs.style(Style::Italic);
            }
            let mut buffer = Buffer::new(fonts, metrics);
            buffer.set_text(text, &attrs, Shaping::Advanced, None);
            let mut cover = vec![0u8; wide * cell.1];
            let white = cosmic_text::Color::rgb(255, 255, 255);
            buffer.draw(fonts, cache, white, |x, y, w, h, color| {
                for down in 0..h as i32 {
                    for across in 0..w as i32 {
                        let (x, y) = (x + across, y + down);
                        if x >= 0 && y >= 0 && (x as usize) < wide && (y as usize) < cell.1 {
                            let at = y as usize * wide + x as usize;
                            cover[at] = cover[at].max(color.a());
                        }
                    }
                }
            });
            Drawn { wide, cover }
        })
    }
}

/// A picture of a frame: each cell a block of its background colour with
/// its character drawn in it, the frame's pictures where a terminal would
/// draw them, and the cursor in the shape it has.
pub fn picture(
    grid: &Grid,
    placements: &[Placement],
    cursor: Option<Cursor>,
    cell: (usize, usize),
    depth: Depth,
) -> (u32, u32, Vec<u8>) {
    let (width, height) = (grid.cols() * cell.0, grid.rows() * cell.1);
    let mut rgba = vec![255u8; width * height * 4];
    let mut scribe = Scribe::new(cell);
    let mut dot = |x: usize, y: usize, colour: Rgb, cover: u8| {
        if x >= width || y >= height {
            return;
        }
        let at = (y * width + x) * 4;
        let mix = |under: u8, over: u8| {
            ((over as u32 * cover as u32 + under as u32 * (255 - cover as u32) + 127) / 255) as u8
        };
        rgba[at] = mix(rgba[at], colour.0);
        rgba[at + 1] = mix(rgba[at + 1], colour.1);
        rgba[at + 2] = mix(rgba[at + 2], colour.2);
    };
    // What is behind every cell first: a character two cells wide is drawn
    // over both of them, and is not to be painted over by the second.
    for row in 0..grid.rows() {
        for column in 0..grid.cols() {
            let Some(shown) = grid.cell(column, row) else {
                continue;
            };
            let (left, top) = (column * cell.0, row * cell.1);
            let ground = depth.shown(shown.style.bg);
            for y in top..top + cell.1 {
                for x in left..left + cell.0 {
                    dot(x, y, ground, 255);
                }
            }
        }
    }
    for row in 0..grid.rows() {
        for column in 0..grid.cols() {
            let Some(shown) = grid.cell(column, row) else {
                continue;
            };
            let (left, top) = (column * cell.0, row * cell.1);
            let ink = depth.shown(shown.style.fg);
            match shown.ch {
                // (Drawn with its first cell.)
                Cell::REST | ' ' => {}
                // Blocks and the lines that boxes are drawn with are
                // drawn as a terminal draws them, to the edges of the
                // cell: a typeface's own may stop short of them.
                ch if ruled(ch).is_some() => {
                    for [x0, y0, x1, y1] in ruled(ch).unwrap_or_default() {
                        let part = |of: usize, tenths: usize| of * tenths / 20;
                        for y in
                            top + part(cell.1, y0)..top + part(cell.1, y1).max(part(cell.1, y0) + 1)
                        {
                            for x in left + part(cell.0, x0)
                                ..left + part(cell.0, x1).max(part(cell.0, x0) + 1)
                            {
                                dot(x, y, ink, 255);
                            }
                        }
                    }
                }
                ch => {
                    let mut text = ch.to_string();
                    text.push_str(shown.more.as_deref().unwrap_or(""));
                    let (bold, italic) = (shown.style.bold, shown.style.italic);
                    let drawn = scribe.draw(&text, bold, italic, shown.width());
                    for (at, cover) in drawn
                        .cover
                        .iter()
                        .enumerate()
                        .filter(|(_, cover)| **cover > 0)
                    {
                        dot(left + at % drawn.wide, top + at / drawn.wide, ink, *cover);
                    }
                }
            }
            // What is under the character, and through it.
            let line = depth.shown(shown.style.under.unwrap_or(shown.style.fg));
            let thick = (cell.1 / 16).max(1);
            let under = top + cell.1 - 2 * thick;
            match shown.style.underline {
                Underline::None => {}
                Underline::Line => {
                    for x in left..left + cell.0 {
                        (under..under + thick).for_each(|y| dot(x, y, line, 255));
                    }
                }
                // (A wavy line, as dots.)
                Underline::Curly => {
                    for x in (left..left + cell.0).filter(|x| (x / thick).is_multiple_of(2)) {
                        (under..under + thick).for_each(|y| dot(x, y, line, 255));
                    }
                }
            }
            if shown.style.struck {
                let through = top + cell.1 / 2;
                for x in left..left + cell.0 {
                    (through..through + thick).for_each(|y| dot(x, y, ink, 255));
                }
            }
        }
    }
    // The pictures a terminal is sent apart from its cells. (A canvas may
    // have been made for cells of another size than these: it is drawn to
    // fit the cells it has.)
    for placement in placements {
        let canvas = &placement.canvas;
        let (wide, tall) = (canvas.cols * cell.0, placement.rows.len() * cell.1);
        let from = placement.rows.start * canvas.cell_height();
        for y in 0..tall {
            for x in 0..wide {
                let source = (
                    (x * canvas.cell_width() / cell.0).min(canvas.width.saturating_sub(1)),
                    (from + y * canvas.cell_height() / cell.1).min(canvas.height.saturating_sub(1)),
                );
                let colour = canvas.pixel(source.0, source.1);
                dot(
                    placement.x * cell.0 + x,
                    placement.y * cell.1 + y,
                    colour,
                    255,
                );
            }
        }
    }
    // The cursor: a block over its cell that what is under shows through,
    // a bar before it, or a line under it.
    if let Some(Cursor { x, y, shape }) = cursor
        && let Some(under) = grid.cell(x, y)
    {
        let (left, top) = (x * cell.0, y * cell.1);
        let ink = depth.shown(under.style.fg);
        let thick = (cell.0 / 5).max(1);
        let (across, down, cover) = match shape {
            Shape::Block => (left..left + cell.0, top..top + cell.1, 110),
            Shape::Bar => (left..left + thick, top..top + cell.1, 255),
            Shape::Underline => (left..left + cell.0, top + cell.1 - thick..top + cell.1, 255),
        };
        for y in down {
            for x in across.clone() {
                dot(x, y, ink, cover);
            }
        }
    }
    (width as u32, height as u32, rgba)
}
