//! Turning editor state into a [`Scene`]: which lines are on screen, how they
//! wrap, where the cursor and selection fall, and what the status line says.

use folio_editor::{Editor, Keymap, Mode, Rope, line_end, line_start};
use glyphon::{
    Attrs, AttrsList, Buffer, BufferLine, Cursor, Family, FontSystem, Metrics, Shaping, Wrap,
    cosmic_text::LineEnding,
};

use crate::scene::{Quad, Rgba, Scene, TextBlock};

/// The bundled monospace face. Everything is set in it unless a character is
/// missing, in which case a system font fills in.
const FONT_FAMILY: &str = "Hack";

/// Width of one character of the bundled font, as a fraction of its size.
const ADVANCE_EM: f32 = 0.602;

/// Longest line before wrapping, in characters. Prose reads badly wider.
const MAX_COLUMNS: f32 = 88.0;

pub struct Theme {
    pub background: Rgba,
    pub text: Rgba,
    pub dim: Rgba,
    pub heading: Rgba,
    pub accent: Rgba,
    pub code: Rgba,
    pub quote: Rgba,
    pub warning: Rgba,
    pub cursor: Rgba,
    pub selection: Rgba,
    pub current_line: Rgba,
    pub status_background: Rgba,
    pub status_text: Rgba,
    pub mode_normal: Rgba,
    pub mode_insert: Rgba,
    pub mode_visual: Rgba,
}

impl Theme {
    pub fn dark() -> Self {
        Theme {
            background: Rgba::rgb(24, 25, 28),
            text: Rgba::rgb(212, 212, 206),
            dim: Rgba::rgb(118, 122, 130),
            heading: Rgba::rgb(232, 196, 128),
            accent: Rgba::rgb(126, 178, 250),
            code: Rgba::rgb(156, 198, 134),
            quote: Rgba::rgb(152, 154, 166),
            warning: Rgba::rgb(232, 170, 110),
            // Solid rather than translucent: blending happens in linear
            // light, where a faint white wash comes out far too bright.
            cursor: Rgba::rgb(88, 96, 114),
            selection: Rgba::rgb(46, 62, 92),
            current_line: Rgba::rgb(30, 31, 35),
            status_background: Rgba::rgb(32, 34, 39),
            status_text: Rgba::rgb(158, 162, 170),
            mode_normal: Rgba::rgb(126, 178, 250),
            mode_insert: Rgba::rgb(156, 198, 134),
            mode_visual: Rgba::rgb(198, 150, 232),
        }
    }
}

/// Facts about the session that the status line shows.
pub struct Status<'a> {
    pub path: &'a str,
    pub connected: bool,
}

/// What `body` was last built from; if none of it changed, the laid-out text
/// is reused.
#[derive(PartialEq)]
struct BodyKey {
    revision: u64,
    top_line: usize,
    rows: usize,
    width: u32,
    scale: u32,
    typst: bool,
}

pub struct Ui {
    theme: Theme,
    scale: f32,
    width: f32,
    height: f32,
    /// First document line on screen.
    top_line: usize,
    body: Buffer,
    body_key: Option<BodyKey>,
    status_left: Buffer,
    status_right: Buffer,
    quads: Vec<Quad>,
    // Geometry from the last layout, for hit-testing and scrolling.
    body_left: f32,
    body_top: f32,
    body_height: f32,
    text_width: f32,
    status_left_x: f32,
    status_right_x: f32,
    status_text_y: f32,
}

impl Ui {
    pub fn new(fonts: &mut FontSystem, width: u32, height: u32, scale: f32) -> Self {
        let mut ui = Ui {
            theme: Theme::dark(),
            scale,
            width: width as f32,
            height: height as f32,
            top_line: 0,
            body: Buffer::new(fonts, Metrics::new(15.0, 23.0)),
            body_key: None,
            status_left: Buffer::new(fonts, Metrics::new(13.0, 18.0)),
            status_right: Buffer::new(fonts, Metrics::new(13.0, 18.0)),
            quads: Vec::new(),
            body_left: 0.0,
            body_top: 0.0,
            body_height: 0.0,
            text_width: 0.0,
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
        self.body_key = None;
    }

    fn font_px(&self) -> f32 {
        (15.0 * self.scale).round()
    }

    fn line_px(&self) -> f32 {
        (self.font_px() * 1.55).round()
    }

    fn status_font_px(&self) -> f32 {
        (13.0 * self.scale).round()
    }

    /// Lay out a frame for the editor's current state. Scrolls just enough to
    /// keep the cursor on screen.
    pub fn layout(&mut self, fonts: &mut FontSystem, editor: &mut Editor, status: &Status<'_>) {
        let pad = (28.0 * self.scale).round();
        let line_px = self.line_px();
        let status_height = (self.status_font_px() * 1.4 + 12.0 * self.scale).round();

        self.text_width = (MAX_COLUMNS * ADVANCE_EM * self.font_px())
            .min(self.width - 2.0 * pad)
            .max(line_px);
        self.body_left = ((self.width - self.text_width) / 2.0).max(pad).round();
        self.body_top = (pad * 0.8).round();
        self.body_height = (self.height - self.body_top - status_height).max(line_px);
        let rows = (self.body_height / line_px).floor().max(1.0) as usize;
        editor.set_page_lines(rows);

        // Scroll by whole document lines until the cursor is visible.
        let (cursor_line, cursor_col) = editor.line_col();
        let cursor_byte = byte_offset(editor.rope(), cursor_line, cursor_col);
        if cursor_line < self.top_line {
            self.top_line = cursor_line;
        }
        if cursor_line >= self.top_line + rows {
            self.top_line = cursor_line + 1 - rows;
        }
        let typst = status.path.ends_with(".typ");
        let mut caret = None;
        for _ in 0..=rows {
            self.build_body(fonts, editor, rows, typst);
            caret = self.caret(cursor_line - self.top_line, cursor_byte);
            let fits = caret.is_some_and(|c| c.top + c.height <= self.body_height + 0.5);
            if fits || self.top_line >= cursor_line {
                break;
            }
            // Wrapped lines above pushed the cursor off the bottom.
            self.top_line += 1;
        }

        self.quads.clear();
        let (left, top) = (self.body_left, self.body_top);
        let visual = matches!(editor.mode(), Mode::Visual | Mode::VisualLine);

        // A faint band on the cursor's line.
        if !visual && let Some(caret) = caret {
            let margin = pad * 0.45;
            self.quads.push(Quad {
                x: left - margin,
                y: top + caret.top,
                w: self.text_width + 2.0 * margin,
                h: caret.height,
                color: self.theme.current_line,
            });
        }

        if let Some((start, end)) = editor.selection() {
            self.selection_quads(editor.rope(), start, end);
        }

        if let Some(caret) = caret
            && editor.prompt().is_none()
        {
            let block = editor.mode() != Mode::Insert;
            let width = if block {
                caret.glyph_width.unwrap_or(ADVANCE_EM * self.font_px())
            } else {
                (2.0 * self.scale).round()
            };
            self.quads.push(Quad {
                x: left + caret.x,
                y: top + caret.top + line_px * 0.1,
                w: width,
                h: caret.height - line_px * 0.2,
                color: if block {
                    self.theme.cursor
                } else {
                    self.theme.accent
                },
            });
        }

        self.layout_status(fonts, editor, status, pad, status_height);
    }

    /// Fill `body` with the document lines that may be visible, styled.
    fn build_body(&mut self, fonts: &mut FontSystem, editor: &Editor, rows: usize, typst: bool) {
        let rope = editor.rope();
        let total = rope.len_lines();
        self.top_line = self.top_line.min(total - 1);
        let key = BodyKey {
            revision: editor.revision(),
            top_line: self.top_line,
            rows,
            width: self.text_width as u32,
            scale: (self.scale * 100.0) as u32,
            typst,
        };
        if self.body_key.as_ref() == Some(&key) {
            return;
        }
        let first = self.top_line;
        let last = (first + rows + 1).min(total);

        // Whether the first visible line is inside a fenced code block
        // depends on every fence above it.
        let mut in_fence = (0..first).filter(|&line| is_fence(rope, line)).count() % 2 == 1;

        // One buffer line per document line, built directly, so that every
        // document line (an empty last one included) has a row to draw the
        // cursor on.
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let mut lines = Vec::with_capacity(last - first);
        let mut spans = Vec::new();
        for line in first..last {
            let text = rope
                .slice(line_start(rope, line)..line_end(rope, line))
                .to_string();
            spans.clear();
            self.style_line(&text, typst, &mut in_fence, &mut spans);
            let mut styles = AttrsList::new(&attrs);
            for (range, color) in &spans {
                styles.add_span(range.clone(), &attrs.clone().color(to_color(*color)));
            }
            lines.push(BufferLine::new(
                text,
                LineEnding::Lf,
                styles,
                Shaping::Advanced,
            ));
        }

        // Settle any change of size or metrics on an empty buffer, then put
        // the new lines in and lay each one out. (Replacing the lines
        // directly does not mark the buffer as needing layout, so asking it
        // to "shape what is visible" here would do nothing.)
        self.body.lines.clear();
        self.body
            .set_metrics(Metrics::new(self.font_px(), self.line_px()));
        self.body.set_wrap(Wrap::WordOrGlyph);
        self.body.set_tab_width(4);
        self.body.set_size(Some(self.text_width), None);
        self.body.shape_until_scroll(fonts, false);
        self.body.lines = lines;
        for line in 0..self.body.lines.len() {
            self.body.line_layout(fonts, line);
        }
        self.body.set_redraw(true);
        self.body_key = Some(key);
    }

    /// Light, line-level styling: enough to see a note's structure. Proper
    /// Markdown parsing comes later.
    fn style_line(
        &self,
        text: &str,
        typst: bool,
        in_fence: &mut bool,
        spans: &mut Vec<(std::ops::Range<usize>, Rgba)>,
    ) {
        let theme = &self.theme;
        let whole = 0..text.len();
        let trimmed = text.trim_start();
        if trimmed.starts_with("```") {
            *in_fence = !*in_fence;
            spans.push((whole, theme.dim));
            return;
        }
        if *in_fence {
            spans.push((whole, theme.code));
            return;
        }
        let heading_mark = if typst { '=' } else { '#' };
        let marks = trimmed.chars().take_while(|&c| c == heading_mark).count();
        if (1..=6).contains(&marks) && trimmed[marks..].starts_with(' ') {
            spans.push((whole, theme.heading));
            return;
        }
        if trimmed.starts_with('>') {
            spans.push((whole, theme.quote));
            return;
        }
        // List items: colour the marker, leave the text.
        let indent = text.len() - trimmed.len();
        let marker = match trimmed.as_bytes() {
            [b'-' | b'*' | b'+', b' ', ..] => 2,
            _ => {
                let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
                if digits > 0 && trimmed[digits..].starts_with(". ") {
                    digits + 2
                } else {
                    0
                }
            }
        };
        spans.push((whole, theme.text));
        if marker > 0 {
            spans.push((0..indent + marker, theme.accent));
        }
    }

    /// Where the cursor is drawn, relative to the body's origin.
    fn caret(&self, row: usize, byte: usize) -> Option<Caret> {
        let cursor = Cursor::new(row, byte);
        let mut past_end = None;
        for run in self.body.layout_runs() {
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
                glyph_width: glyph.map(|g| g.w),
            };
            if glyph.is_some() {
                return Some(caret);
            }
            // Past the end of this visual row; a later row may hold the
            // character itself (at a wrap point), so keep looking.
            past_end = Some(caret);
        }
        past_end
    }

    fn selection_quads(&mut self, rope: &Rope, start: usize, end: usize) {
        let first_row = self.top_line;
        let to_cursor = |pos: usize| {
            let line = rope.char_to_line(pos.min(rope.len_chars()));
            let col = pos - line_start(rope, line);
            (line, byte_offset(rope, line, col))
        };
        let (start_line, start_byte) = to_cursor(start);
        let (end_line, end_byte) = to_cursor(end);
        let sliver = ADVANCE_EM * self.font_px() * 0.5;

        for run in self.body.layout_runs() {
            let line = first_row + run.line_i;
            if line < start_line || line > end_line {
                continue;
            }
            // Only the first and last lines are partly selected.
            let from = Cursor::new(run.line_i, if line == start_line { start_byte } else { 0 });
            let to = Cursor::new(
                run.line_i,
                if line == end_line {
                    end_byte
                } else {
                    usize::MAX
                },
            );
            let mut any = false;
            for (x, w) in run.highlight(from, to) {
                any = true;
                self.quads.push(Quad {
                    x: self.body_left + x,
                    y: self.body_top + run.line_top,
                    w,
                    h: run.line_height,
                    color: self.theme.selection,
                });
            }
            // Show that an empty line (or a line break) is selected too.
            if !any && run.glyphs.is_empty() && line < end_line {
                self.quads.push(Quad {
                    x: self.body_left,
                    y: self.body_top + run.line_top,
                    w: sliver,
                    h: run.line_height,
                    color: self.theme.selection,
                });
            }
        }
    }

    fn layout_status(
        &mut self,
        fonts: &mut FontSystem,
        editor: &Editor,
        status: &Status<'_>,
        pad: f32,
        height: f32,
    ) {
        let theme = &self.theme;
        let font_px = self.status_font_px();
        let line_px = (font_px * 1.4).round();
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

        // Left: the prompt being typed, or a message, or mode and path.
        let (label, label_color) = match (editor.keymap(), editor.mode()) {
            (Keymap::Plain, _) => ("", theme.mode_insert),
            (_, Mode::Normal) => (" NORMAL ", theme.mode_normal),
            (_, Mode::Insert) => (" INSERT ", theme.mode_insert),
            (_, Mode::Visual) => (" VISUAL ", theme.mode_visual),
            (_, Mode::VisualLine) => (" V-LINE ", theme.mode_visual),
        };
        let mut left: Vec<(String, Rgba)> = Vec::new();
        let mut badge = false;
        if let Some((kind, text)) = editor.prompt() {
            left.push((format!("{kind}{text}"), theme.text));
        } else {
            if !label.is_empty() {
                left.push((label.to_owned(), theme.status_background));
                left.push(("  ".to_owned(), theme.status_text));
                badge = true;
            }
            match editor.message() {
                Some(message) => left.push((message.to_owned(), theme.warning)),
                None => left.push((status.path.to_owned(), theme.status_text)),
            }
        }
        self.status_left.set_metrics(metrics);
        self.status_left.set_size(Some(self.width), Some(line_px));
        self.status_left.set_wrap(Wrap::None);
        self.status_left.set_rich_text(
            left.iter()
                .map(|(text, color)| (text.as_str(), attrs.clone().color(to_color(*color)))),
            &attrs,
            Shaping::Advanced,
            None,
        );
        self.status_left.shape_until_scroll(fonts, false);

        // Right: keys typed so far, cursor position, connection.
        let (line, col) = editor.line_col();
        let mut right: Vec<(String, Rgba)> = Vec::new();
        if !editor.pending_keys().is_empty() && editor.prompt().is_none() {
            right.push((format!("{}   ", editor.pending_keys()), theme.accent));
        }
        if !status.connected {
            right.push(("offline   ".to_owned(), theme.warning));
        }
        right.push((format!("{}:{}", line + 1, col + 1), theme.status_text));
        self.status_right.set_metrics(metrics);
        self.status_right.set_size(None, Some(line_px));
        self.status_right.set_wrap(Wrap::None);
        self.status_right.set_rich_text(
            right
                .iter()
                .map(|(text, color)| (text.as_str(), attrs.clone().color(to_color(*color)))),
            &attrs,
            Shaping::Advanced,
            None,
        );
        self.status_right.shape_until_scroll(fonts, false);

        let left_width = self
            .status_left
            .layout_runs()
            .next()
            .map_or(0.0, |run| run.line_w);
        let right_width = self
            .status_right
            .layout_runs()
            .next()
            .map_or(0.0, |run| run.line_w);
        self.status_left_x = (pad * 0.5).round();
        self.status_right_x = (self.width - pad * 0.5 - right_width).round();
        self.status_text_y = (bar_top + (height - line_px) / 2.0).round();

        if badge {
            // The mode label sits on a block of its colour.
            let label_width = self.status_left.layout_runs().next().map_or(0.0, |run| {
                run.glyphs
                    .iter()
                    .filter(|g| g.end <= label.len())
                    .map(|g| g.w)
                    .sum()
            });
            self.quads.push(Quad {
                x: self.status_left_x,
                y: self.status_text_y - 2.0 * self.scale,
                w: label_width,
                h: line_px + 4.0 * self.scale,
                color: label_color,
            });
        }
        if editor.prompt().is_some() {
            // A caret at the end of the prompt.
            self.quads.push(Quad {
                x: self.status_left_x + left_width,
                y: self.status_text_y,
                w: ADVANCE_EM * font_px,
                h: line_px,
                color: theme.cursor,
            });
        }
    }

    /// The frame laid out by the last call to [`Ui::layout`].
    pub fn scene(&self) -> Scene<'_> {
        Scene {
            background: self.theme.background,
            quads: &self.quads,
            texts: vec![
                TextBlock {
                    buffer: &self.body,
                    x: self.body_left,
                    y: self.body_top,
                    clip: [
                        0.0,
                        self.body_top,
                        self.width,
                        self.body_top + self.body_height,
                    ],
                    color: self.theme.text,
                },
                TextBlock {
                    buffer: &self.status_left,
                    x: self.status_left_x,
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
            ],
        }
    }

    /// The document position under a point in the window, if it is in the
    /// text area.
    pub fn hit(&self, x: f32, y: f32, rope: &Rope) -> Option<usize> {
        if y < self.body_top || y > self.body_top + self.body_height {
            return None;
        }
        let cursor = self.body.hit(x - self.body_left, y - self.body_top)?;
        let line = (self.top_line + cursor.line).min(rope.len_lines() - 1);
        let (start, end) = (line_start(rope, line), line_end(rope, line));
        let text = rope.slice(start..end).to_string();
        let col = text
            .char_indices()
            .take_while(|(byte, _)| *byte < cursor.index)
            .count();
        Some(start + col)
    }

    /// Scroll by whole lines, taking the cursor along if it would leave the
    /// screen.
    pub fn scroll_lines(
        &mut self,
        fonts: &mut FontSystem,
        editor: &mut Editor,
        delta: isize,
        status: &Status<'_>,
    ) {
        let last = editor.rope().len_lines() - 1;
        let target = self.top_line.saturating_add_signed(delta).min(last);
        if target == self.top_line {
            return;
        }
        self.top_line = target;
        let rows = (self.body_height / self.line_px()).floor().max(1.0) as usize;
        self.build_body(fonts, editor, rows, status.path.ends_with(".typ"));
        // The last document line that is entirely on screen.
        let last_visible = self
            .body
            .layout_runs()
            .filter(|run| run.line_top + run.line_height <= self.body_height + 0.5)
            .map(|run| run.line_i)
            .max()
            .unwrap_or(0);
        editor.keep_cursor_in_lines(self.top_line, self.top_line + last_visible);
    }
}

#[derive(Clone, Copy)]
struct Caret {
    x: f32,
    top: f32,
    height: f32,
    /// Width of the character under the cursor, if there is one.
    glyph_width: Option<f32>,
}

fn to_color(c: Rgba) -> glyphon::Color {
    glyphon::Color::rgba(c.0, c.1, c.2, c.3)
}

fn is_fence(rope: &Rope, line: usize) -> bool {
    let (start, end) = (line_start(rope, line), line_end(rope, line));
    let mut ticks = 0;
    for i in start..end {
        match rope.char(i) {
            '`' => {
                ticks += 1;
                if ticks == 3 {
                    return true;
                }
            }
            c if c.is_whitespace() && ticks == 0 => {}
            _ => return false,
        }
    }
    false
}

/// Byte offset within a line of a column given in characters.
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

    const STATUS: Status<'static> = Status {
        path: "a.md",
        connected: true,
    };

    /// Only the bundled face, so layout is the same on every machine.
    fn fonts() -> FontSystem {
        let mut db = glyphon::fontdb::Database::new();
        db.load_font_data(epaint_default_fonts::HACK_REGULAR.to_vec());
        FontSystem::new_with_locale_and_db("en-US".to_owned(), db)
    }

    /// Sixty lines; every fifth is long enough to wrap in a narrow window.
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
        let doc = Arc::new(NoteDoc::with_text(&text.join("\n"), "test"));
        Editor::new(doc, "test", Keymap::Modal)
    }

    /// The point in the window where the cursor is drawn.
    fn cursor_point(ui: &Ui, editor: &Editor) -> (f32, f32) {
        let (line, col) = editor.line_col();
        let byte = byte_offset(editor.rope(), line, col);
        let caret = ui
            .caret(line - ui.top_line, byte)
            .expect("cursor is on screen");
        (
            ui.body_left + caret.x + 1.0,
            ui.body_top + caret.top + caret.height / 2.0,
        )
    }

    #[test]
    fn a_click_lands_on_the_character_under_it() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut ui = Ui::new(&mut fonts, 700, 480, 1.0);

        // Scrolled, on wrapped lines, at line ends, and at 2x scale.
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
            ui.layout(&mut fonts, &mut editor, &STATUS);
            let (x, y) = cursor_point(&ui, &editor);
            assert_eq!(
                ui.hit(x, y, editor.rope()),
                Some(editor.cursor()),
                "after {keys:?} at {scale}x"
            );
        }
        assert!(ui.top_line > 0, "the test must have scrolled");

        // Outside the text area is not a click on the text.
        assert_eq!(ui.hit(10.0, 479.0, editor.rope()), None);
    }

    #[test]
    fn the_cursor_is_always_laid_out_on_screen() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut ui = Ui::new(&mut fonts, 520, 400, 1.0);

        for keys in ["G", "gg", "30G", "10j", "40k", "G$", "ggVG", "<Esc>:25<CR>"] {
            editor.feed(keys);
            ui.layout(&mut fonts, &mut editor, &STATUS);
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
        let mut ui = Ui::new(&mut fonts, 520, 400, 1.0);
        ui.layout(&mut fonts, &mut editor, &STATUS);
        assert_eq!((ui.top_line, editor.line_col().0), (0, 0));

        ui.scroll_lines(&mut fonts, &mut editor, 12, &STATUS);
        ui.layout(&mut fonts, &mut editor, &STATUS);
        assert_eq!(ui.top_line, 12);
        assert_eq!(
            editor.line_col().0,
            12,
            "the cursor moved down to stay visible"
        );

        // Scrolling back up past the cursor pulls it up with the view, and
        // the layout that follows does not undo the scroll.
        editor.feed("8j");
        ui.layout(&mut fonts, &mut editor, &STATUS);
        let back_to_top = -(ui.top_line as isize);
        ui.scroll_lines(&mut fonts, &mut editor, back_to_top, &STATUS);
        ui.layout(&mut fonts, &mut editor, &STATUS);
        assert_eq!(ui.top_line, 0);
        assert!(editor.line_col().0 < 20, "the cursor came up with the view");
        let (_, y) = cursor_point(&ui, &editor);
        assert!(y < ui.body_top + ui.body_height);

        // Scrolling never goes past either end.
        ui.scroll_lines(&mut fonts, &mut editor, -5, &STATUS);
        assert_eq!(ui.top_line, 0);
        ui.scroll_lines(&mut fonts, &mut editor, 1000, &STATUS);
        assert_eq!(ui.top_line, 59);
    }
}
