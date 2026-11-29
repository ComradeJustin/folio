//! Turning the workspace into a [`Scene`]: which lines are on screen, how
//! they wrap, where the cursor, selection and search matches fall, what the
//! tab bar and status line say, and the menu or picker on top.

use std::ops::Range;

use folio_app::{Menu, Overlay, Picker, View};
use folio_core::links::{is_fence, links_in_line};
use folio_editor::{Editor, Keymap, Mode, Rope, Scroll, line_end, line_start};
use glyphon::{
    Attrs, AttrsList, Buffer, BufferLine, Cursor, Family, FontSystem, Metrics, Shaping, Wrap,
    cosmic_text::LineEnding,
};

use crate::scene::{Layer, Quad, Rgba, Scene, TextBlock};

/// The bundled monospace face. Everything is set in it unless a character is
/// missing, in which case a system font fills in.
const FONT_FAMILY: &str = "Hack";

/// Width of one character of the bundled font, as a fraction of its size.
const ADVANCE_EM: f32 = 0.602;

/// Longest line before wrapping, in characters. Prose reads badly wider.
const MAX_COLUMNS: f32 = 88.0;

/// Most rows a picker lists at once.
const PICKER_ROWS: usize = 12;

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
        }
    }
}

/// What `body` was last built from; if none of it changed, the laid-out text
/// is reused.
#[derive(PartialEq)]
struct BodyKey {
    path: String,
    revision: u64,
    top_line: usize,
    rows: usize,
    width: u32,
    scale: u32,
}

/// Where a piece of overlay text goes.
struct Placed {
    x: f32,
    y: f32,
    clip: [f32; 4],
}

pub struct Ui {
    theme: Theme,
    scale: f32,
    width: f32,
    height: f32,
    /// First document line on screen, for the tab being shown.
    top_line: usize,
    body: Buffer,
    body_key: Option<BodyKey>,
    tabs: Buffer,
    status_left: Buffer,
    status_right: Buffer,
    quads: Vec<Quad>,
    /// The menu or picker: its rectangles, and its text with positions.
    overlay_quads: Vec<Quad>,
    overlay_text: Vec<(Buffer, Placed)>,
    /// A change of view asked for by a command, applied at the next layout.
    pending_scroll: Option<Scroll>,
    // Geometry from the last layout, for hit-testing and scrolling.
    tab_bar_height: f32,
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
        let small = Metrics::new(13.0, 18.0);
        let mut ui = Ui {
            theme: Theme::dark(),
            scale,
            width: width as f32,
            height: height as f32,
            top_line: 0,
            body: Buffer::new(fonts, Metrics::new(15.0, 23.0)),
            body_key: None,
            tabs: Buffer::new(fonts, small),
            status_left: Buffer::new(fonts, small),
            status_right: Buffer::new(fonts, small),
            quads: Vec::new(),
            overlay_quads: Vec::new(),
            overlay_text: Vec::new(),
            pending_scroll: None,
            tab_bar_height: 0.0,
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

    /// Ask for the view to move at the next layout.
    pub fn scroll(&mut self, scroll: Scroll) {
        self.pending_scroll = Some(scroll);
    }

    fn font_px(&self) -> f32 {
        (15.0 * self.scale).round()
    }

    fn line_px(&self) -> f32 {
        (self.font_px() * 1.55).round()
    }

    fn small_px(&self) -> f32 {
        (13.0 * self.scale).round()
    }

    fn small_line_px(&self) -> f32 {
        (self.small_px() * 1.4).round()
    }

    fn bar_height(&self) -> f32 {
        (self.small_line_px() + 12.0 * self.scale).round()
    }

    /// Lay out a frame. Scrolls just enough to keep the cursor on screen.
    pub fn layout(&mut self, fonts: &mut FontSystem, view: &mut View<'_>) {
        let pad = (28.0 * self.scale).round();
        let line_px = self.line_px();
        let status_height = self.bar_height();
        self.tab_bar_height = if view.tabs.len() > 1 {
            self.bar_height()
        } else {
            0.0
        };

        self.text_width = (MAX_COLUMNS * ADVANCE_EM * self.font_px())
            .min(self.width - 2.0 * pad)
            .max(line_px);
        self.body_left = ((self.width - self.text_width) / 2.0).max(pad).round();
        self.body_top = (self.tab_bar_height + pad * 0.8).round();
        self.body_height = (self.height - self.body_top - status_height).max(line_px);
        let rows = (self.body_height / line_px).floor().max(1.0) as usize;

        let editor = &mut *view.editor;
        let last_line = editor.rope().len_lines() - 1;
        self.top_line = (*view.scroll_top).min(last_line);
        let (cursor_line, cursor_col) = editor.line_col();

        match self.pending_scroll.take() {
            Some(Scroll::Center) => self.top_line = cursor_line.saturating_sub(rows / 2),
            Some(Scroll::Top) => self.top_line = cursor_line,
            Some(Scroll::Bottom) => self.top_line = (cursor_line + 1).saturating_sub(rows),
            Some(Scroll::Lines(delta)) => {
                self.top_line = self.top_line.saturating_add_signed(delta).min(last_line);
                editor.keep_cursor_in_lines(self.top_line, self.top_line + rows - 1);
            }
            None => {}
        }

        // Scroll by whole document lines until the cursor is visible.
        let (cursor_line, cursor_col) = if editor.line_col() == (cursor_line, cursor_col) {
            (cursor_line, cursor_col)
        } else {
            editor.line_col()
        };
        let cursor_byte = byte_offset(editor.rope(), cursor_line, cursor_col);
        if cursor_line < self.top_line {
            self.top_line = cursor_line;
        }
        if cursor_line >= self.top_line + rows {
            self.top_line = cursor_line + 1 - rows;
        }
        let mut caret = None;
        for _ in 0..=rows {
            self.build_body(fonts, editor, rows, view.path);
            caret = self.caret(cursor_line - self.top_line, cursor_byte);
            let fits = caret.is_some_and(|c| c.top + c.height <= self.body_height + 0.5);
            if fits || self.top_line >= cursor_line {
                break;
            }
            // Wrapped lines above pushed the cursor off the bottom.
            self.top_line += 1;
        }
        *view.scroll_top = self.top_line;
        editor.set_view(self.top_line, rows);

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

        let last_shown = self.top_line + self.body.lines.len().saturating_sub(1);
        for (start, end) in editor.highlights(self.top_line, last_shown) {
            self.range_quads(editor.rope(), start, end, self.theme.search_match, false);
        }
        if let Some((start, end)) = editor.selection() {
            self.range_quads(editor.rope(), start, end, self.theme.selection, true);
        }

        if let Some(caret) = caret
            && editor.prompt().is_none()
            && matches!(view.overlay, Overlay::None)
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

        self.layout_tabs(fonts, &view.tabs, view.active, pad);
        self.layout_status(fonts, editor, view.path, view.connected, pad, status_height);

        self.overlay_quads.clear();
        self.overlay_text.clear();
        match view.overlay {
            Overlay::None => {}
            Overlay::Menu(menu) => self.layout_menu(fonts, menu, pad, status_height),
            Overlay::Picker(picker) => self.layout_picker(fonts, picker, pad),
        }
    }

    /// Fill `body` with the document lines that may be visible, styled.
    fn build_body(&mut self, fonts: &mut FontSystem, editor: &Editor, rows: usize, path: &str) {
        let rope = editor.rope();
        let total = rope.len_lines();
        self.top_line = self.top_line.min(total - 1);
        let key = BodyKey {
            path: path.to_owned(),
            revision: editor.revision(),
            top_line: self.top_line,
            rows,
            width: self.text_width as u32,
            scale: (self.scale * 100.0) as u32,
        };
        if self.body_key.as_ref() == Some(&key) {
            return;
        }
        let typst = path.ends_with(".typ");
        let first = self.top_line;
        let last = (first + rows + 1).min(total);

        // Whether the first visible line is inside a fenced code block
        // depends on every fence above it.
        let mut in_fence = (0..first)
            .filter(|&line| rope_line_is_fence(rope, line))
            .count()
            % 2
            == 1;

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
            lines.push(styled_line(text, &attrs, &spans));
        }

        let metrics = Metrics::new(self.font_px(), self.line_px());
        set_lines(
            &mut self.body,
            fonts,
            metrics,
            Some(self.text_width),
            Wrap::WordOrGlyph,
            lines,
        );
        self.body_key = Some(key);
    }

    /// Light, line-level styling: enough to see a note's structure. Proper
    /// Markdown parsing comes later.
    fn style_line(
        &self,
        text: &str,
        typst: bool,
        in_fence: &mut bool,
        spans: &mut Vec<(Range<usize>, Rgba)>,
    ) {
        let theme = &self.theme;
        let whole = 0..text.len();
        let trimmed = text.trim_start();
        if is_fence(text) {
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
        } else if trimmed.starts_with('>') {
            spans.push((whole, theme.quote));
        } else {
            spans.push((whole, theme.text));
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
            if marker > 0 {
                spans.push((0..indent + marker, theme.accent));
            }
        }
        // Links, wherever they are.
        for link in links_in_line(text) {
            spans.push((
                char_to_byte(text, link.start)..char_to_byte(text, link.end),
                theme.accent,
            ));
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

    /// Rectangles behind a range of text: a selection or a search match.
    fn range_quads(
        &mut self,
        rope: &Rope,
        start: usize,
        end: usize,
        color: Rgba,
        mark_empty_lines: bool,
    ) {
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
            // Only the first and last lines are partly covered.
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
                    color,
                });
            }
            // Show that an empty line (or a line break) is selected too.
            if mark_empty_lines && !any && run.glyphs.is_empty() && line < end_line {
                self.quads.push(Quad {
                    x: self.body_left,
                    y: self.body_top + run.line_top,
                    w: sliver,
                    h: run.line_height,
                    color,
                });
            }
        }
    }

    fn layout_tabs(&mut self, fonts: &mut FontSystem, tabs: &[String], active: usize, pad: f32) {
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
        let theme = &self.theme;
        let height = self.tab_bar_height;
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));

        // All tabs are one line of text; each tab is a stretch of it.
        let mut text = String::new();
        let mut spans = Vec::new();
        let mut active_range = 0..0;
        for (index, name) in tabs.iter().enumerate() {
            let start = text.len();
            text.push_str(&format!("  {name}  "));
            spans.push((
                start..text.len(),
                if index == active {
                    theme.text
                } else {
                    theme.dim
                },
            ));
            if index == active {
                active_range = start..text.len();
            }
        }
        let metrics = Metrics::new(self.small_px(), self.small_line_px());
        set_lines(
            &mut self.tabs,
            fonts,
            metrics,
            None,
            Wrap::None,
            vec![styled_line(text, &attrs, &spans)],
        );

        self.quads.push(Quad {
            x: 0.0,
            y: 0.0,
            w: self.width,
            h: height,
            color: theme.status_background,
        });
        // The active tab is cut out of the bar and topped with a line.
        if let Some((x, w)) = span_extent(&self.tabs, active_range) {
            let x = (pad * 0.5).round() + x;
            self.quads.push(Quad {
                x,
                y: 0.0,
                w,
                h: height,
                color: theme.background,
            });
            self.quads.push(Quad {
                x,
                y: 0.0,
                w,
                h: (2.0 * self.scale).round(),
                color: theme.accent,
            });
        }
    }

    fn layout_status(
        &mut self,
        fonts: &mut FontSystem,
        editor: &Editor,
        path: &str,
        connected: bool,
        pad: f32,
        height: f32,
    ) {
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

        // Left: the prompt being typed, or a message, or mode and path.
        let (label, label_color) = match (editor.keymap(), editor.mode()) {
            (Keymap::Plain, _) => ("", theme.mode_insert),
            (_, Mode::Normal) => (" NORMAL ", theme.mode_normal),
            (_, Mode::Insert) => (" INSERT ", theme.mode_insert),
            (_, Mode::Visual) => (" VISUAL ", theme.mode_visual),
            (_, Mode::VisualLine) => (" V-LINE ", theme.mode_visual),
        };
        let mut left = String::new();
        let mut spans = Vec::new();
        let mut push = |text: &str, color: Rgba, into: &mut String| {
            let start = into.len();
            into.push_str(text);
            spans.push((start..into.len(), color));
        };
        let mut badge = 0..0;
        if let Some((kind, text)) = editor.prompt() {
            push(&format!("{kind}{text}"), theme.text, &mut left);
        } else {
            if !label.is_empty() {
                push(label, theme.status_background, &mut left);
                badge = 0..left.len();
                push("  ", theme.status_text, &mut left);
            }
            match editor.message() {
                Some(message) => push(message, theme.warning, &mut left),
                None => push(path, theme.status_text, &mut left),
            }
        }
        set_lines(
            &mut self.status_left,
            fonts,
            metrics,
            None,
            Wrap::None,
            vec![styled_line(left, &attrs, &spans)],
        );

        // Right: keys typed so far, cursor position, connection.
        let (line, col) = editor.line_col();
        let mut right = String::new();
        let mut spans = Vec::new();
        let mut push = |text: &str, color: Rgba, into: &mut String| {
            let start = into.len();
            into.push_str(text);
            spans.push((start..into.len(), color));
        };
        if !editor.pending_keys().is_empty() && editor.prompt().is_none() {
            push(
                &format!("{}   ", editor.pending_keys()),
                theme.accent,
                &mut right,
            );
        }
        if !connected {
            push("offline   ", theme.warning, &mut right);
        }
        push(
            &format!("{}:{}", line + 1, col + 1),
            theme.status_text,
            &mut right,
        );
        set_lines(
            &mut self.status_right,
            fonts,
            metrics,
            None,
            Wrap::None,
            vec![styled_line(right, &attrs, &spans)],
        );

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

        if let Some((x, w)) = span_extent(&self.status_left, badge) {
            // The mode label sits on a block of its colour.
            self.quads.push(Quad {
                x: self.status_left_x + x,
                y: self.status_text_y - 2.0 * self.scale,
                w,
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

    /// The Space menu: a strip above the status line listing each quick
    /// action beside the key that runs it.
    fn layout_menu(&mut self, fonts: &mut FontSystem, menu: &Menu, pad: f32, status_height: f32) {
        let theme = &self.theme;
        let font_px = self.small_px();
        let row = (self.small_line_px() + 4.0 * self.scale).round();
        let inner = (14.0 * self.scale).round();
        let column_width = 38.0 * ADVANCE_EM * font_px;
        let columns = (((self.width - 2.0 * inner) / column_width).floor() as usize).clamp(1, 4);
        let rows = menu.entries.len().div_ceil(columns);

        let height = inner * 2.0 + row * (rows + 1) as f32;
        let top = self.height - status_height - height;
        self.overlay_quads.push(Quad {
            x: 0.0,
            y: top,
            w: self.width,
            h: height,
            color: theme.panel,
        });
        self.overlay_quads.push(Quad {
            x: 0.0,
            y: top,
            w: self.width,
            h: self.scale.round().max(1.0),
            color: theme.panel_border,
        });

        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let metrics = Metrics::new(font_px, row);
        let clip = [0.0, top, self.width, top + height];

        let mut title = Buffer::new(fonts, metrics);
        let heading = "Quick actions".to_owned();
        let spans = [(0..heading.len(), theme.dim)];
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
            let lines = menu
                .entries
                .iter()
                .skip(column * rows)
                .take(rows)
                .map(|entry| {
                    let text = format!("{:<5}{}", entry.key, entry.label);
                    let key_end = entry.key.len();
                    styled_line(
                        text.clone(),
                        &attrs,
                        &[(0..text.len(), theme.text), (0..key_end, theme.accent)],
                    )
                })
                .collect();
            let mut buffer = Buffer::new(fonts, metrics);
            set_lines(&mut buffer, fonts, metrics, None, Wrap::None, lines);
            let x = pad * 0.5 + column as f32 * column_width;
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
                    y: top + inner + row,
                    clip: column_clip,
                },
            ));
        }
    }

    /// A picker: a box near the top with a line to type in and the matches
    /// under it.
    fn layout_picker(&mut self, fonts: &mut FontSystem, picker: &Picker, pad: f32) {
        let theme = &self.theme;
        let font_px = self.small_px();
        let row = (self.small_line_px() + 6.0 * self.scale).round();
        let inner = (14.0 * self.scale).round();
        let border = self.scale.round().max(1.0);

        let width = (760.0 * self.scale)
            .min(self.width - 2.0 * pad)
            .max(row * 4.0);
        let left = ((self.width - width) / 2.0).round();
        let top = (self.tab_bar_height + pad * 1.4).round();
        let listed = picker.items.len().clamp(1, PICKER_ROWS);
        let height = inner * 2.0 + row * (2 + listed) as f32 + inner * 0.5;

        self.overlay_quads.push(Quad {
            x: left - border,
            y: top - border,
            w: width + 2.0 * border,
            h: height + 2.0 * border,
            color: theme.panel_border,
        });
        self.overlay_quads.push(Quad {
            x: left,
            y: top,
            w: width,
            h: height,
            color: theme.panel,
        });

        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let metrics = Metrics::new(font_px, row);
        let text_left = left + inner;
        let clip = [text_left, top, left + width - inner, top + height];

        // Title, with how many are listed.
        let heading = match picker.items.len() {
            0 => picker.title().to_owned(),
            count => format!("{}  ({count})", picker.title()),
        };
        let spans = [(0..heading.len(), theme.dim)];
        let mut title = Buffer::new(fonts, metrics);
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
                x: text_left,
                y: top + inner,
                clip,
            },
        ));

        // The line being typed, on a darker field, with a caret.
        let query_top = top + inner + row;
        self.overlay_quads.push(Quad {
            x: left + inner * 0.5,
            y: query_top - 2.0 * self.scale,
            w: width - inner,
            h: row,
            color: theme.background,
        });
        let typed = format!("> {}", picker.query);
        let spans = [(0..typed.len(), theme.text), (0..1, theme.accent)];
        let mut query = Buffer::new(fonts, metrics);
        set_lines(
            &mut query,
            fonts,
            metrics,
            None,
            Wrap::None,
            vec![styled_line(typed, &attrs, &spans)],
        );
        let typed_width = query.layout_runs().next().map_or(0.0, |run| run.line_w);
        self.overlay_quads.push(Quad {
            x: text_left + typed_width,
            y: query_top + row * 0.12,
            w: ADVANCE_EM * font_px,
            h: row * 0.62,
            color: theme.cursor,
        });
        self.overlay_text.push((
            query,
            Placed {
                x: text_left,
                y: query_top,
                clip,
            },
        ));

        // The matches, scrolled so that the selected one is in view.
        let list_top = query_top + row + inner * 0.5;
        let first = (picker.selected + 1).saturating_sub(PICKER_ROWS);
        let lines: Vec<BufferLine> = if picker.items.is_empty() {
            let text = picker.empty_text().to_owned();
            let spans = [(0..text.len(), theme.dim)];
            vec![styled_line(text, &attrs, &spans)]
        } else {
            picker
                .items
                .iter()
                .skip(first)
                .take(PICKER_ROWS)
                .map(|item| {
                    let detail: String = item.detail.chars().take(140).collect();
                    let text = if detail.is_empty() {
                        item.label.clone()
                    } else {
                        format!("{}   {detail}", item.label)
                    };
                    let mut spans = vec![
                        (0..item.label.len(), theme.text),
                        (item.label.len()..text.len(), theme.dim),
                    ];
                    // Emphasise the characters that matched what was typed.
                    spans.extend(item.matched.iter().map(|&at| {
                        let start = char_to_byte(&item.label, at);
                        (start..char_to_byte(&item.label, at + 1), theme.accent)
                    }));
                    styled_line(text, &attrs, &spans)
                })
                .collect()
        };
        if !picker.items.is_empty() {
            self.overlay_quads.push(Quad {
                x: left + inner * 0.5,
                y: list_top + (picker.selected - first) as f32 * row - 2.0 * self.scale,
                w: width - inner,
                h: row,
                color: theme.panel_selected,
            });
        }
        let mut list = Buffer::new(fonts, metrics);
        set_lines(&mut list, fonts, metrics, None, Wrap::None, lines);
        self.overlay_text.push((
            list,
            Placed {
                x: text_left,
                y: list_top,
                clip,
            },
        ));
    }

    /// The frame laid out by the last call to [`Ui::layout`].
    pub fn scene(&self) -> Scene<'_> {
        let small_left = self.status_left_x;
        let mut base = vec![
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
        if self.tab_bar_height > 0.0 {
            base.push(TextBlock {
                buffer: &self.tabs,
                x: small_left,
                y: ((self.tab_bar_height - self.small_line_px()) / 2.0).round(),
                clip: [0.0, 0.0, self.width, self.tab_bar_height],
                color: self.theme.dim,
            });
        }
        let overlay = self
            .overlay_text
            .iter()
            .map(|(buffer, placed)| TextBlock {
                buffer,
                x: placed.x,
                y: placed.y,
                clip: placed.clip,
                color: self.theme.text,
            })
            .collect();
        Scene {
            background: self.theme.background,
            layers: vec![
                Layer {
                    quads: &self.quads,
                    texts: base,
                },
                Layer {
                    quads: &self.overlay_quads,
                    texts: overlay,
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
    pub fn scroll_lines(&mut self, fonts: &mut FontSystem, view: &mut View<'_>, delta: isize) {
        let editor = &mut *view.editor;
        let last = editor.rope().len_lines() - 1;
        let target = (*view.scroll_top).saturating_add_signed(delta).min(last);
        if target == *view.scroll_top {
            return;
        }
        self.top_line = target;
        *view.scroll_top = target;
        let rows = (self.body_height / self.line_px()).floor().max(1.0) as usize;
        self.build_body(fonts, editor, rows, view.path);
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

/// One line of text with coloured stretches. Later spans paint over earlier
/// ones.
fn styled_line(text: String, attrs: &Attrs, spans: &[(Range<usize>, Rgba)]) -> BufferLine {
    let mut styles = AttrsList::new(attrs);
    for (range, color) in spans {
        if range.start < range.end && range.end <= text.len() {
            styles.add_span(range.clone(), &attrs.clone().color(to_color(*color)));
        }
    }
    BufferLine::new(text, LineEnding::Lf, styles, Shaping::Advanced)
}

/// Replace a buffer's lines and lay them out.
///
/// Replacing the lines directly does not mark the buffer as needing layout,
/// so any change of size or metrics is settled on an empty buffer first, and
/// then each new line is laid out explicitly.
fn set_lines(
    buffer: &mut Buffer,
    fonts: &mut FontSystem,
    metrics: Metrics,
    width: Option<f32>,
    wrap: Wrap,
    lines: Vec<BufferLine>,
) {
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

/// Where a stretch of a one-line buffer falls: its left edge and width.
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

fn rope_line_is_fence(rope: &Rope, line: usize) -> bool {
    let (start, end) = (line_start(rope, line), line_end(rope, line));
    let mut marks = 0;
    let mut mark = None;
    for i in start..end {
        match rope.char(i) {
            c @ ('`' | '~') if mark.is_none_or(|m| m == c) => {
                mark = Some(c);
                marks += 1;
                if marks == 3 {
                    return true;
                }
            }
            c if c.is_whitespace() && marks == 0 => {}
            _ => return false,
        }
    }
    false
}

/// Byte offset of a character position in a string.
fn char_to_byte(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(byte, _)| byte)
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

    static NO_OVERLAY: Overlay = Overlay::None;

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

    fn view<'a>(editor: &'a mut Editor, scroll_top: &'a mut usize) -> View<'a> {
        View {
            tabs: vec!["a".to_owned()],
            active: 0,
            path: "a.md",
            editor,
            scroll_top,
            overlay: &NO_OVERLAY,
            connected: true,
        }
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
        let mut top = 0;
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
            ui.layout(&mut fonts, &mut view(&mut editor, &mut top));
            let (x, y) = cursor_point(&ui, &editor);
            assert_eq!(
                ui.hit(x, y, editor.rope()),
                Some(editor.cursor()),
                "after {keys:?} at {scale}x"
            );
        }
        assert!(top > 0, "the test must have scrolled");

        // Outside the text area is not a click on the text.
        assert_eq!(ui.hit(10.0, 479.0, editor.rope()), None);
    }

    #[test]
    fn the_cursor_is_always_laid_out_on_screen() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = Ui::new(&mut fonts, 520, 400, 1.0);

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
            ui.layout(&mut fonts, &mut view(&mut editor, &mut top));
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
        let mut ui = Ui::new(&mut fonts, 520, 400, 1.0);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top));
        assert_eq!((top, editor.line_col().0), (0, 0));

        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top), 12);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top));
        assert_eq!(top, 12);
        assert_eq!(
            editor.line_col().0,
            12,
            "the cursor moved down to stay visible"
        );

        // Scrolling back up past the cursor pulls it up with the view, and
        // the layout that follows does not undo the scroll.
        editor.feed("8j");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top));
        let back_to_top = -(top as isize);
        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top), back_to_top);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top));
        assert_eq!(top, 0);
        assert!(editor.line_col().0 < 20, "the cursor came up with the view");

        // Scrolling never goes past either end.
        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top), -5);
        assert_eq!(top, 0);
        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top), 1000);
        assert_eq!(top, 59);
    }

    #[test]
    fn view_commands_move_the_view_around_the_cursor() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = Ui::new(&mut fonts, 900, 400, 1.0);
        editor.feed("30G");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top));

        ui.scroll(Scroll::Top);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top));
        assert_eq!(top, 29, "zt puts the cursor's line first");

        ui.scroll(Scroll::Center);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top));
        assert!(
            (20..29).contains(&top),
            "zz puts it mid-screen, got top={top}"
        );

        ui.scroll(Scroll::Lines(3));
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top));
        assert!((23..32).contains(&top));
        assert_eq!(
            editor.line_col().0,
            29,
            "Ctrl-E leaves the cursor where it is while it stays visible"
        );
    }
}
