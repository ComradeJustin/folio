//! Lays out the terminal pane in the window and its screen grid as text. Maps
//! the named colours that programs request to theme colours. The main types are
//! [`Palette`] and [`Pane`].

use folio_app::terminal::{Colour, Style as Cells, Terminal};
use glyphon::{
    Attrs, AttrsList, Buffer, BufferLine, Family, FontSystem, Metrics, Shaping, Style, Weight,
    Wrap, cosmic_text::LineEnding,
};

use super::{Placed, Rect, Target, Theme, Typing, Ui, lay_lines, mixed, snapped, to_color};
use crate::scene::{Quad, Rgba, TextBlock};

/// Terminal text size before the display scale factor, equal to the size of the
/// other text around the note.
const TEXT: f32 = 13.0;

/// Grid row height, as a multiple of the text size. The value is near the
/// typeface design height, so lines drawn on adjacent rows meet.
const ROW: f32 = 1.35;

/// Minimum number of rows of a pane, when the window has room for them.
const FEWEST_ROWS: f32 = 4.0;

/// Number of note lines that stay visible above the pane, for any window
/// height.
const NOTE_LINES: f32 = 3.0;

/// Minimum contrast ratio between a colour and its background, as computed by
/// `contrast`.
const READABLE: f32 = 3.0;

/// The terminal colours of a theme: text, background and the 16 named colours.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Palette {
    ink: Rgba,
    ground: Rgba,
    /// The 16 named colours: black, red, green, yellow, blue, magenta, cyan and
    /// white, followed by the bright variant of each.
    named: [Rgba; 16],
}

/// Returns true if `c` is paint: a line or block character that programs draw
/// boxes and bars with. Paint keeps its exact given colour on any background.
fn is_paint(c: char) -> bool {
    matches!(c, ' ' | '\u{2500}'..='\u{259f}' | '\u{e0a0}'..='\u{e0d7}')
}

/// Returns the perceived lightness of a colour, from 0 for black to 1 for
/// white.
fn lightness(Rgba(red, green, blue, _): Rgba) -> f32 {
    let part = |part: u8| {
        let part = f32::from(part) / 255.0;
        match part <= 0.04045 {
            true => part / 12.92,
            false => ((part + 0.055) / 1.055).powf(2.4),
        }
    };
    0.2126 * part(red) + 0.7152 * part(green) + 0.0722 * part(blue)
}

/// Returns the contrast ratio of two colours, from 1 for the same colour to 21
/// for black on white.
fn contrast(one: Rgba, other: Rgba) -> f32 {
    let (one, other) = (lightness(one), lightness(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

/// Returns the hue in degrees, the saturation and the lightness of a colour.
fn hue_of(Rgba(red, green, blue, _): Rgba) -> (f32, f32, f32) {
    let [red, green, blue] = [red, green, blue].map(|part| f32::from(part) / 255.0);
    let (most, least) = (red.max(green).max(blue), red.min(green).min(blue));
    let (light, spread) = ((most + least) / 2.0, most - least);
    if spread <= f32::EPSILON {
        return (0.0, 0.0, light);
    }
    let strength = spread / (1.0 - (2.0 * light - 1.0).abs());
    let sixth = match () {
        () if most == red => ((green - blue) / spread).rem_euclid(6.0),
        () if most == green => (blue - red) / spread + 2.0,
        () => (red - green) / spread + 4.0,
    };
    (sixth * 60.0, strength, light)
}

/// Returns the colour with the given hue, saturation and lightness.
fn of_hue(hue: f32, strength: f32, light: f32) -> Rgba {
    let spread = (1.0 - (2.0 * light - 1.0).abs()) * strength;
    let sixth = hue.rem_euclid(360.0) / 60.0;
    let middle = spread * (1.0 - (sixth.rem_euclid(2.0) - 1.0).abs());
    let (red, green, blue) = match sixth as u8 {
        0 => (spread, middle, 0.0),
        1 => (middle, spread, 0.0),
        2 => (0.0, spread, middle),
        3 => (0.0, middle, spread),
        4 => (middle, 0.0, spread),
        _ => (spread, 0.0, middle),
    };
    let least = light - spread / 2.0;
    let part = |part: f32| ((part + least) * 255.0).round().clamp(0.0, 255.0) as u8;
    Rgba::rgb(part(red), part(green), part(blue))
}

impl Palette {
    /// Returns the terminal palette for `theme`, built from the theme colours.
    /// Each hued colour is the theme colour nearest that hue, and is readable
    /// on the pane.
    pub(super) fn of(theme: &Theme) -> Palette {
        let (ink, ground) = (theme.text, theme.panel);
        let ends = [theme.background, theme.panel, theme.text];
        let by_light = |one: &Rgba, other: &Rgba| lightness(*one).total_cmp(&lightness(*other));
        let darkest = ends.into_iter().min_by(by_light).unwrap_or(ground);
        let lightest = ends.into_iter().max_by(by_light).unwrap_or(ink);
        let read = |colour: Rgba| readable(colour, ground, ink);
        let own = [
            theme.error,
            theme.code,
            theme.number,
            theme.accent,
            theme.keyword,
            theme.name,
            theme.warning,
            theme.call,
            theme.heading,
        ];
        let hued: Vec<(Rgba, (f32, f32, f32))> =
            (own.iter().map(|colour| (*colour, hue_of(*colour))))
                .filter(|(_, (_, strength, _))| *strength >= 0.2)
                .collect();
        let (strength, light) = match hued.len() {
            0 => (0.55, hue_of(ink).2),
            count => {
                let sum = (hued.iter()).fold((0.0, 0.0), |sum, (_, (_, strength, light))| {
                    (sum.0 + strength, sum.1 + light)
                });
                (sum.0 / count as f32, sum.1 / count as f32)
            }
        };
        let named = |hue: f32| {
            let apart = |other: f32| {
                let apart = (other - hue).abs() % 360.0;
                apart.min(360.0 - apart)
            };
            let nearest = (hued.iter())
                .min_by(|one, other| apart(one.1.0).total_cmp(&apart(other.1.0)))
                .filter(|found| apart(found.1.0) <= 30.0);
            nearest.map_or_else(|| of_hue(hue, strength, light), |found| found.0)
        };
        // Hues of red, green, yellow, blue, magenta and cyan in terminal order,
        // in degrees.
        let hues = [0.0, 120.0, 50.0, 220.0, 300.0, 180.0];
        let mut all = [lightest; 16];
        all[0] = darkest;
        all[7] = mixed(lightest, darkest, 0.15);
        all[8] = read(theme.dim);
        for (at, hue) in hues.into_iter().enumerate() {
            let colour = read(named(hue));
            all[at + 1] = colour;
            // Each bright variant mixes toward the text colour, away from the
            // pane colour.
            all[at + 9] = mixed(colour, ink, 0.3);
        }
        Palette {
            ink,
            ground,
            named: all,
        }
    }

    /// Returns the colour for `colour` from a program, with `usual` for the
    /// default colour.
    fn colour(&self, colour: Colour, usual: Rgba) -> Rgba {
        match colour {
            Colour::Usual => usual,
            Colour::Indexed(index @ 0..=15) => self.named[usize::from(index)],
            // Indexes 16 to 231 are a colour cube with six steps on each side.
            Colour::Indexed(index @ 16..=231) => {
                let step = |step: u8| match step {
                    0 => 0,
                    step => 55 + 40 * step,
                };
                let at = index - 16;
                Rgba::rgb(step(at / 36), step(at / 6 % 6), step(at % 6))
            }
            // Indexes 232 to 255 are a greyscale ramp.
            Colour::Indexed(index) => {
                let grey = 8 + 10 * (index - 232);
                Rgba::rgb(grey, grey, grey)
            }
            Colour::Rgb(red, green, blue) => Rgba::rgb(red, green, blue),
        }
    }

    /// Returns the text and background colours of a stretch of a row, where
    /// `paint` means only lines and blocks. Named and default text colours move
    /// toward the dark or light end until readable.
    fn of_cells(&self, cells: Cells, paint: bool) -> (Rgba, Rgba) {
        let (asked, behind, usual) = match cells.inverse {
            false => (cells.ink, cells.ground, (self.ink, self.ground)),
            true => (cells.ground, cells.ink, (self.ground, self.ink)),
        };
        let mut ink = self.colour(asked, usual.0);
        let ground = self.colour(behind, usual.1);
        let exact = matches!(asked, Colour::Rgb(..) | Colour::Indexed(16..));
        if !paint && !exact {
            let (dark, light) = (self.named[0], self.named[15]);
            let away = match contrast(light, ground) >= contrast(dark, ground) {
                true => light,
                false => dark,
            };
            ink = readable(ink, ground, away);
        }
        if cells.dim {
            ink = mixed(ink, ground, 0.4);
        }
        (ink, ground)
    }
}

/// Returns `colour` mixed toward `towards` until its contrast with `on` reaches
/// `READABLE`, in at most 10 steps.
fn readable(mut colour: Rgba, on: Rgba, towards: Rgba) -> Rgba {
    for _ in 0..10 {
        if contrast(colour, on) >= READABLE {
            break;
        }
        colour = mixed(colour, towards, 0.2);
    }
    colour
}

/// The inputs of the last grid layout. The grid is laid out again only when one
/// of them changes.
#[derive(PartialEq)]
struct Laid {
    version: u64,
    grid: (u16, u16),
    /// Grid origin in the window and cell width and height, as `f32` bits.
    place: [u32; 4],
    font: String,
    palette: Palette,
}

/// The terminal's pane, as of the last layout.
#[derive(Default)]
pub(super) struct Pane {
    /// Position of the pane in the window, when a terminal is visible.
    rect: Option<Rect>,
    /// Rows and columns that fit, with or without a terminal. A new terminal
    /// starts at this size.
    grid: (u16, u16),
    /// The laid-out grid text and its position.
    text: Option<(Buffer, Placed)>,
    /// Background quads for cells off the pane colour, and underline quads.
    /// Built with the text.
    marks: Vec<Quad>,
    laid: Option<Laid>,
    /// True if the terminal has the keyboard focus. The status line shows it.
    pub(super) has_keys: bool,
}

impl Ui {
    /// Returns the terminal text size and the cell width and height. Cell sizes
    /// are whole pixels, so each character starts on a whole pixel.
    fn terminal_cell(&self) -> (f32, f32, f32) {
        let font_px = snapped(TEXT * self.scale, self.advance_em);
        let wide = (font_px * self.advance_em).round().max(1.0);
        (font_px, wide, (font_px * ROW).round())
    }

    /// Returns the hairline above the pane, the side margin of the grid, and
    /// the margin above and below it.
    fn terminal_edges(&self) -> (f32, f32, f32) {
        let hairline = self.scale.round().max(1.0);
        (
            hairline,
            (8.0 * self.scale).round(),
            (6.0 * self.scale).round(),
        )
    }

    /// Places the terminal pane in the bottom third of the window and sets its
    /// grid size. Returns the pane height, or zero with no visible terminal.
    pub(super) fn place_terminal(&mut self, terminal: Option<&Terminal>, status: f32) -> f32 {
        let (_, wide, tall) = self.terminal_cell();
        let (hairline, beside, above) = self.terminal_edges();
        let around = hairline + 2.0 * above;
        let room = self.height - self.body_top - status - NOTE_LINES * self.line_px() - around;
        let third = self.height / 3.0 - around;
        let rows = (third / tall)
            .floor()
            .max(FEWEST_ROWS)
            .min((room / tall).floor())
            .max(1.0);
        let across = self.width - self.side_width - 2.0 * beside;
        let columns = (across / wide).floor().clamp(2.0, 1000.0);
        let height = rows * tall + around;
        let foot = self.height - status;
        self.terminal.grid = (rows as u16, columns as u16);
        self.terminal.has_keys = terminal.is_some_and(Terminal::focused);
        self.terminal.rect = terminal.map(|_| [self.side_width, foot - height, self.width, foot]);
        match terminal {
            Some(_) => height,
            None => 0.0,
        }
    }

    /// Returns the rows and columns that fit a terminal, as of the last layout.
    /// A terminal takes this size on open and on window changes.
    pub fn terminal_grid(&self) -> Option<(u16, u16)> {
        Some(self.terminal.grid).filter(|(rows, columns)| *rows > 0 && *columns > 0)
    }

    /// Returns true if the point is over the terminal pane.
    pub fn over_terminal(&self, x: f32, y: f32) -> bool {
        (self.terminal.rect).is_some_and(|[left, top, right, bottom]| {
            x >= left && x < right && y >= top && y < bottom
        })
    }

    /// Lays out the terminal pane: a line above it, its grid in the note
    /// typeface, and its cursor. The cursor is a block while the terminal has
    /// focus, and hollow otherwise.
    pub(super) fn layout_terminal(&mut self, fonts: &mut FontSystem, terminal: Option<&Terminal>) {
        let Some((terminal, rect)) = terminal.zip(self.terminal.rect) else {
            // A terminal out of view is laid out again when it returns.
            (self.terminal.text, self.terminal.laid) = (None, None);
            self.terminal.marks.clear();
            return;
        };
        let [left, top, right, bottom] = rect;
        let (font_px, wide, tall) = self.terminal_cell();
        let (hairline, beside, above) = self.terminal_edges();
        let palette = Palette::of(&self.theme);
        self.quads.push(Quad {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
            color: palette.ground,
        });
        self.quads.push(Quad {
            x: left,
            y: top,
            w: right - left,
            h: hairline,
            color: self.theme.panel_border,
        });
        self.chrome_targets.push((rect, Target::Terminal));

        // The grid is laid out again only when `Laid` changes, not every frame.
        let (x, y) = (left + beside, top + hairline + above);
        let grid = terminal.size();
        let laid = Laid {
            version: terminal.version(),
            grid,
            place: [x, y, wide, tall].map(f32::to_bits),
            font: self.font.clone(),
            palette,
        };
        if self.terminal.laid.as_ref() != Some(&laid) {
            let family = self.font.clone();
            let attrs = Attrs::new().family(Family::Name(&family));
            let metrics = Metrics::new(font_px, tall);
            let mut marks = Vec::new();
            let mut lines = Vec::with_capacity(usize::from(grid.0));
            for row in 0..grid.0 {
                let down = y + f32::from(row) * tall;
                let mut text = String::new();
                let mut styles = AttrsList::new(&attrs);
                let mut column = 0;
                for run in terminal.row(row) {
                    text.extend((column..run.column).map(|_| ' '));
                    let paint = run.text.chars().all(is_paint);
                    let (ink, ground) = palette.of_cells(run.style, paint);
                    let across = x + f32::from(run.column) * wide;
                    let width = f32::from(run.columns) * wide;
                    if ground != palette.ground {
                        marks.push(Quad {
                            x: across,
                            y: down,
                            w: width,
                            h: tall,
                            color: ground,
                        });
                    }
                    if run.style.underline {
                        marks.push(Quad {
                            x: across,
                            y: down + tall - 2.0 * hairline,
                            w: width,
                            h: hairline,
                            color: ink,
                        });
                    }
                    let mut style = attrs.clone().color(to_color(ink));
                    if run.style.bold {
                        style = style.weight(Weight::BOLD);
                    }
                    if run.style.italic {
                        style = style.style(Style::Italic);
                    }
                    let start = text.len();
                    text.push_str(&run.text);
                    styles.add_span(start..text.len(), &style);
                    // A glyph from another typeface has its own width, so its
                    // size is set to fill its cells exactly.
                    let alone = run.is_alone();
                    for (within, c) in run.text.char_indices() {
                        let (from, at) = (start + within, start + within + c.len_utf8());
                        if c.is_ascii() || (alone && within > 0) {
                            continue;
                        }
                        let cells = match alone {
                            true => width,
                            false => wide,
                        };
                        let natural = self.wide_of(fonts, c) * font_px;
                        if natural > 0.0 && (natural - cells).abs() > 0.5 {
                            let fitted = Metrics::new(font_px * cells / natural, tall);
                            styles.add_span(from..at, &style.clone().metrics(fitted));
                        }
                    }
                    column = run.column + run.columns;
                }
                lines.push(BufferLine::new(
                    text,
                    LineEnding::Lf,
                    styles,
                    Shaping::Advanced,
                ));
            }
            let mut buffer = match self.terminal.text.take() {
                Some((buffer, _)) => buffer,
                None => Buffer::new(fonts, metrics),
            };
            buffer.set_monospace_width(None);
            lay_lines(&mut buffer, fonts, metrics, None, Wrap::None, lines);
            let clip = [left, top + hairline, right, bottom];
            self.terminal.text = Some((buffer, Placed { x, y, clip }));
            self.terminal.marks = marks;
            self.terminal.laid = Some(laid);
        }
        self.quads.extend(self.terminal.marks.iter().copied());

        let Some((row, column)) = terminal.cursor() else {
            return;
        };
        let (x, y) = (x + f32::from(column) * wide, y + f32::from(row) * tall);
        let color = self.theme.cursor;
        if !terminal.focused() {
            // Without focus, the cursor is hollow: four sides only.
            let sides = [
                [x, y, wide, hairline],
                [x, y + tall - hairline, wide, hairline],
                [x, y, hairline, tall],
                [x + wide - hairline, y, hairline, tall],
            ];
            (self.quads).extend(sides.map(|[x, y, w, h]| Quad { x, y, w, h, color }));
            return;
        }
        self.quads.push(Quad {
            x,
            y,
            w: wide,
            h: tall,
            color,
        });
        // Text input goes to the position of the terminal cursor.
        self.typing_at = Some(Typing {
            x,
            y,
            tall,
            font_px,
        });
    }

    /// Returns the grid text, drawn over the terminal pane.
    pub(super) fn terminal_text(&self) -> Option<TextBlock<'_>> {
        let (buffer, placed) = self.terminal.text.as_ref()?;
        Some(TextBlock {
            buffer,
            x: placed.x,
            y: placed.y,
            clip: placed.clip,
            color: self.theme.text,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use folio_app::{Numbers, Overlay, View};
    use folio_core::NoteDoc;
    use folio_editor::{Editor, Keymap};
    use folio_typst::Renderer;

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

    fn editor() -> Editor {
        let text = "# Note\n\nSome lines of a note.\n".repeat(20);
        let doc = Arc::new(NoteDoc::with_text(&text, "test"));
        Editor::new(doc, "test", Keymap::Modal)
    }

    fn view<'a>(
        editor: &'a mut Editor,
        scroll_top: &'a mut usize,
        terminal: Option<&'a Terminal>,
    ) -> View<'a> {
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
            rendered: true,
            typst_math: false,
            preview: true,
            numbers: Numbers::Off,
            running: None,
            spelling: None,
            completion: None,
            agent: None,
            terminal,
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
            smooth: false,
            other: None,
        }
    }

    fn window(fonts: &mut FontSystem, width: u32, height: u32) -> Ui {
        Ui::new(fonts, Renderer::new(None, || {}), width, height, 1.0)
    }

    fn ink_at(ui: &Ui, row: usize, byte: usize) -> Option<glyphon::Color> {
        let (buffer, _) = ui.terminal.text.as_ref()?;
        buffer.lines[row].attrs_list().get_span(byte).color_opt
    }

    #[test]
    fn a_terminal_has_the_foot_of_the_window_and_the_note_the_rest() {
        let mut fonts = fonts();
        let (mut editor, mut top) = (editor(), 0);
        let mut ui = window(&mut fonts, 1000, 700);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, None));
        let alone = ui.body_height;
        assert!(!ui.over_terminal(500.0, 600.0));
        assert!(ui.terminal_text().is_none());

        let (rows, columns) = ui.terminal_grid().expect("the room there would be");
        let mut terminal = Terminal::blank(rows, columns);
        terminal.print(b"\x1b[31mred\x1b[0m plain \x1b[1;44mon blue\x1b[0m\r\n");
        terminal.print("\u{4e2d}a \x1b[7mturned\x1b[0m \x1b[4;92mlined\x1b[0m".as_bytes());
        ui.layout(
            &mut fonts,
            &mut view(&mut editor, &mut top, Some(&terminal)),
        );
        let [left, pane_top, right, bottom] = ui.terminal.rect.expect("a pane");
        let height = bottom - pane_top;
        assert_eq!(ui.body_height, alone - height);
        assert_eq!((left, right), (0.0, 1000.0));
        assert_eq!(bottom, 700.0 - ui.bar_height());
        assert!((height - 700.0 / 3.0).abs() < 20.0, "a third: {height}");
        let (font_px, wide, tall) = ui.terminal_cell();
        let (hairline, beside, above) = ui.terminal_edges();
        assert_eq!(wide, 8.0);
        assert_eq!(f32::from(rows) * tall, height - hairline - 2.0 * above);
        assert_eq!(f32::from(columns), ((1000.0 - 2.0 * beside) / wide).floor());
        assert_eq!(ui.terminal_grid(), Some((rows, columns)));

        let within = (500.0, pane_top + height / 2.0);
        assert_eq!(
            ui.hit(within.0, within.1, editor.rope()),
            Some(Target::Terminal)
        );
        assert!(ui.over_terminal(within.0, within.1));
        assert!(!ui.over_terminal(within.0, pane_top - 1.0));
        assert_eq!(ui.body_clip()[3], pane_top);

        let palette = Palette::of(&ui.theme);
        assert_eq!(
            (palette.ink, palette.ground),
            (ui.theme.text, ui.theme.panel)
        );
        assert_eq!(palette.named[1], ui.theme.error);
        let (buffer, placed) = ui.terminal.text.as_ref().expect("the grid");
        assert_eq!(buffer.lines.len(), usize::from(rows));
        assert_eq!(buffer.lines[0].text(), "red plain on blue");
        assert_eq!((placed.x, placed.y), (beside, pane_top + hairline + above));
        assert_eq!(ink_at(&ui, 0, 0), Some(to_color(palette.named[1])));
        assert_eq!(ink_at(&ui, 0, 5), Some(to_color(palette.ink)));
        let behind = |row: f32, column: f32, columns: f32| {
            let found = ui.quads.iter().rev().find(|quad| {
                quad.x == placed.x + column * wide
                    && quad.y == placed.y + row * tall
                    && quad.w == columns * wide
                    && quad.h == tall
            });
            found.map(|quad| quad.color)
        };
        assert_eq!(behind(0.0, 10.0, 7.0), Some(palette.named[4]));
        let bold = buffer.lines[0].attrs_list().get_span(10).weight;
        assert_eq!(bold, Weight::BOLD);
        let on_blue = Cells {
            ground: Colour::Indexed(4),
            ..Cells::default()
        };
        let (ink, ground) = palette.of_cells(on_blue, false);
        assert!(ink != palette.ink && contrast(ink, ground) >= READABLE);
        assert_eq!(ink_at(&ui, 0, 10), Some(to_color(ink)));
        assert_eq!(ink_at(&ui, 1, 6), Some(to_color(palette.ground)));
        assert_eq!(behind(1.0, 4.0, 6.0), Some(palette.ink));
        let lined = ui.quads.iter().any(|quad| {
            quad.x == placed.x + 11.0 * wide && quad.w == 5.0 * wide && quad.h == hairline
        });
        assert!(lined);
        assert_eq!(ink_at(&ui, 1, 13), Some(to_color(palette.named[10])));

        for (row, columns) in [(0, 17), (1, 16)] {
            let run = buffer.layout_runs().find(|run| run.line_i == row).unwrap();
            let last = run.glyphs.last().unwrap();
            assert_eq!(last.x, (columns - 1) as f32 * wide, "row {row}");
            assert_eq!(run.line_top, row as f32 * tall);
        }
        let second = buffer.layout_runs().find(|run| run.line_i == 1).unwrap();
        assert_eq!(second.glyphs[1].x, 2.0 * wide);
        assert_eq!(buffer.metrics().font_size, font_px);

        let cursor = (placed.x + 16.0 * wide, placed.y + tall);
        let at_cursor = |ui: &Ui| {
            let there = |quad: &&Quad| quad.x == cursor.0 && quad.y == cursor.1;
            ui.quads
                .iter()
                .filter(there)
                .map(|quad| (quad.w, quad.h))
                .collect::<Vec<_>>()
        };
        assert!(!at_cursor(&ui).contains(&(wide, tall)));
        assert!(at_cursor(&ui).contains(&(wide, hairline)));
        assert!(ui.status_left.lines[0].text().contains("NORMAL"));
        let typing = ui.typing_at().expect("the note is typed in");
        assert!(typing.1 < pane_top);

        terminal.focus(true);
        ui.layout(
            &mut fonts,
            &mut view(&mut editor, &mut top, Some(&terminal)),
        );
        assert!(at_cursor(&ui).contains(&(wide, tall)));
        assert_eq!(ui.typing_at(), Some((cursor.0, cursor.1, tall)));
        assert!(ui.status_left.lines[0].text().contains("TERMINAL"));
        assert!(ui.pane.cursor_glyph.is_none());

        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, None));
        assert_eq!(ui.body_height, alone);
        assert!(ui.terminal_text().is_none());
        assert!(ui.hit(within.0, within.1, editor.rope()) != Some(Target::Terminal));
    }

    #[test]
    fn a_short_window_keeps_some_of_the_note_and_a_narrow_one_fewer_columns() {
        let mut fonts = fonts();
        let (mut editor, mut top) = (editor(), 0);
        let terminal = Terminal::blank(24, 80);
        let mut ui = window(&mut fonts, 1000, 1200);
        ui.layout(
            &mut fonts,
            &mut view(&mut editor, &mut top, Some(&terminal)),
        );
        let tall = ui.terminal_grid().unwrap();
        assert!(tall.0 > 16, "{tall:?}");
        let mut ui = window(&mut fonts, 600, 300);
        ui.layout(
            &mut fonts,
            &mut view(&mut editor, &mut top, Some(&terminal)),
        );
        let short = ui.terminal_grid().unwrap();
        assert_eq!(short.0, 4);
        assert!(short.1 < tall.1);
        assert!(ui.body_height >= 3.0 * ui.line_px());
        let mut ui = window(&mut fonts, 600, 200);
        ui.layout(
            &mut fonts,
            &mut view(&mut editor, &mut top, Some(&terminal)),
        );
        let least = ui.terminal_grid().unwrap();
        assert!(least.0 < 4 && least.0 >= 1, "{least:?}");
        assert!(ui.body_height >= 3.0 * ui.line_px());
    }

    #[test]
    fn the_named_colours_are_the_themes_own_and_can_be_read_in_any_of_them() {
        for theme in [Theme::dark(), Theme::light()] {
            let palette = Palette::of(&theme);
            let hues = [0.0, 120.0, 50.0, 220.0, 300.0, 180.0];
            for (at, hue) in hues.into_iter().enumerate() {
                for colour in [palette.named[at + 1], palette.named[at + 9]] {
                    let apart = (hue_of(colour).0 - hue).abs();
                    assert!(apart.min(360.0 - apart) <= 35.0, "{at}: {colour:?}");
                }
            }
            let (black, white) = (palette.named[0], palette.named[15]);
            assert!(lightness(black) < 0.05 && lightness(white) > 0.6);
            assert!(theme.text == black || theme.text == white);
            let grounds = (0..16).map(Colour::Indexed).chain([Colour::Usual]);
            for behind in grounds {
                for ink in (0..16).map(Colour::Indexed).chain([Colour::Usual]) {
                    let cells = Cells {
                        ink,
                        ground: behind,
                        ..Cells::default()
                    };
                    let (written, ground) = palette.of_cells(cells, false);
                    assert!(
                        contrast(written, ground) >= READABLE,
                        "{ink:?} on {behind:?}: {written:?} on {ground:?}"
                    );
                    let turned = Cells {
                        inverse: true,
                        ..cells
                    };
                    let (written, ground) = palette.of_cells(turned, false);
                    assert!(contrast(written, ground) >= READABLE);
                }
            }
            for index in [1, 2, 3, 4, 5, 6, 8, 9, 14] {
                let cells = Cells {
                    ink: Colour::Indexed(index),
                    ..Cells::default()
                };
                let named = palette.named[usize::from(index)];
                assert_eq!(palette.of_cells(cells, false).0, named);
            }
            let chosen = Cells {
                ink: Colour::Indexed(0),
                ground: Colour::Indexed(248),
                ..Cells::default()
            };
            assert_eq!(palette.of_cells(chosen, false).0, black);
            let exact = Cells {
                ink: Colour::Rgb(10, 10, 10),
                ground: Colour::Rgb(12, 12, 12),
                ..Cells::default()
            };
            let asked = (Rgba::rgb(10, 10, 10), Rgba::rgb(12, 12, 12));
            assert_eq!(palette.of_cells(exact, false), asked);
            let same = Cells {
                ink: Colour::Indexed(4),
                ground: Colour::Indexed(4),
                ..Cells::default()
            };
            let blue = palette.named[4];
            assert_eq!(palette.of_cells(same, true), (blue, blue));
            assert!(palette.of_cells(same, false).0 != blue);
        }
        assert!("\u{2502}\u{2588} \u{e0b0}".chars().all(is_paint));
        assert!(!"a\u{4e2d}".chars().any(is_paint));
        let grey = Rgba::rgb(128, 128, 128);
        let plain = Theme {
            error: grey,
            code: grey,
            number: grey,
            accent: grey,
            keyword: grey,
            name: grey,
            warning: grey,
            call: grey,
            heading: grey,
            ..Theme::dark()
        };
        let palette = Palette::of(&plain);
        let red = hue_of(palette.named[1]);
        assert!(red.0 < 20.0 || red.0 > 340.0, "{red:?}");
        assert!(red.1 > 0.3);
        assert_eq!(
            palette.colour(Colour::Indexed(16), grey),
            Rgba::rgb(0, 0, 0)
        );
        assert_eq!(
            palette.colour(Colour::Indexed(196), grey),
            Rgba::rgb(255, 0, 0)
        );
        assert_eq!(
            palette.colour(Colour::Indexed(231), grey),
            Rgba::rgb(255, 255, 255)
        );
        assert_eq!(
            palette.colour(Colour::Indexed(244), grey),
            Rgba::rgb(128, 128, 128)
        );
        assert_eq!(
            palette.colour(Colour::Rgb(1, 2, 3), grey),
            Rgba::rgb(1, 2, 3)
        );
        assert_eq!(palette.colour(Colour::Usual, grey), grey);
        for colour in [Rgba::rgb(242, 92, 92), Rgba::rgb(28, 116, 60), grey] {
            let (hue, strength, light) = hue_of(colour);
            let back = of_hue(hue, strength, light);
            let near = |one: u8, other: u8| one.abs_diff(other) <= 1;
            assert!(
                near(back.0, colour.0) && near(back.1, colour.1) && near(back.2, colour.2),
                "{colour:?} came back {back:?}"
            );
        }
    }
}
