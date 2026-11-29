//! Turning the workspace into a [`Scene`]: which lines are on screen and how
//! each is shown (rendered Markdown, or source on the line being edited),
//! where the cursor, selection and search matches fall, the tab bar, status
//! line and side panel, and the menu or picker on top.

use std::ops::Range;

use folio_app::{
    InputBox, Menu, Overlay, Panel, Picker, View,
    markdown::{self, Block, LABEL_COLORS, LineKind, Tone, label_color},
};
use folio_core::structure::Heading;
use folio_editor::{Editor, Keymap, Mode, Rope, Scroll, line_end, line_start};
use glyphon::{
    Attrs, AttrsList, Buffer, BufferLine, Cursor, Family, FontSystem, Metrics, Shaping, Style,
    Weight, Wrap, cosmic_text::LineEnding,
};

use crate::scene::{Layer, Quad, Rgba, Scene, TextBlock};

/// The bundled monospace face, in every weight and in italic. Characters it
/// lacks are filled in from system fonts.
pub const FONT_FAMILY: &str = betamax_fonts::JETBRAINS_MONO_FAMILY;

/// Width of one character of the bundled font, as a fraction of its size.
const ADVANCE_EM: f32 = 0.6;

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
    pub code_background: Rgba,
    pub quote: Rgba,
    pub rule: Rgba,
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

    fn tone(&self, tone: Tone) -> Rgba {
        match tone {
            Tone::Text => self.text,
            Tone::Dim | Tone::Done => self.dim,
            Tone::Heading => self.heading,
            Tone::Marker | Tone::Link => self.accent,
            Tone::Code => self.code,
            Tone::Quote => self.quote,
            Tone::Label(color) => self.labels[color as usize % self.labels.len()].0,
        }
    }
}

/// What a click landed on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A position in the note's text.
    Text(usize),
    /// The checkbox of the task on the line that holds this position.
    Checkbox(usize),
    /// A heading in the side panel, by its line.
    Heading(usize),
    /// A note in the side panel.
    Note(String),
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
    rendered: bool,
    /// The lines shown as source: the cursor's, or those of a selection.
    source_lines: (usize, usize),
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
    /// How each line in `body` is displayed, in the same order.
    lines: Vec<markdown::Line>,
    /// The block state at `top_line`, so that scrolling within a long note
    /// does not re-read everything above.
    block_at_top: Option<(String, u64, usize, Block)>,
    tabs: Buffer,
    status_left: Buffer,
    status_right: Buffer,
    side: Buffer,
    /// What a click on each line of the side panel does.
    side_targets: Vec<Option<Target>>,
    quads: Vec<Quad>,
    /// The menu or picker: its rectangles, and its text with positions.
    overlay_quads: Vec<Quad>,
    overlay_text: Vec<(Buffer, Placed)>,
    /// A change of view asked for by a command, applied at the next layout.
    pending_scroll: Option<Scroll>,
    // Geometry from the last layout, for hit-testing and scrolling.
    tab_bar_height: f32,
    side_width: f32,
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
            lines: Vec::new(),
            block_at_top: None,
            tabs: Buffer::new(fonts, small),
            status_left: Buffer::new(fonts, small),
            status_right: Buffer::new(fonts, small),
            side: Buffer::new(fonts, small),
            side_targets: Vec::new(),
            quads: Vec::new(),
            overlay_quads: Vec::new(),
            overlay_text: Vec::new(),
            pending_scroll: None,
            tab_bar_height: 0.0,
            side_width: 0.0,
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
        self.side_width = match view.panel {
            Some(_) => (264.0 * self.scale).min(self.width * 0.4).round(),
            None => 0.0,
        };

        let area = self.width - self.side_width;
        self.text_width = (MAX_COLUMNS * ADVANCE_EM * self.font_px())
            .min(area - 2.0 * pad)
            .max(line_px);
        self.body_left = (self.side_width + ((area - self.text_width) / 2.0).max(pad)).round();
        self.body_top = (self.tab_bar_height + pad * 0.8).round();
        self.body_height = (self.height - self.body_top - status_height).max(line_px);
        let rows = (self.body_height / line_px).floor().max(1.0) as usize;

        let editor = &mut *view.editor;
        let last_line = editor.rope().len_lines() - 1;
        self.top_line = (*view.scroll_top).min(last_line);
        let cursor_line = editor.line_col().0;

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
        let (cursor_line, cursor_col) = editor.line_col();
        let cursor_byte = byte_offset(editor.rope(), cursor_line, cursor_col);
        if cursor_line < self.top_line {
            self.top_line = cursor_line;
        }
        if cursor_line >= self.top_line + rows {
            self.top_line = cursor_line + 1 - rows;
        }
        let mut caret = None;
        for _ in 0..=rows {
            self.build_body(fonts, editor, rows, view.path, view.rendered);
            caret = self.caret(cursor_line - self.top_line, cursor_byte);
            let fits = caret.is_some_and(|c| c.top + c.height <= self.body_height + 0.5);
            if fits || self.top_line >= cursor_line {
                break;
            }
            // Taller or wrapped lines above pushed the cursor off the bottom.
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

        self.decorate();

        let last_shown = self.top_line + self.lines.len().saturating_sub(1);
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
            let width = match (block, caret.glyph_width) {
                (true, Some(width)) => width,
                (true, None) => ADVANCE_EM * self.font_px(),
                (false, _) => (2.0 * self.scale).round(),
            };
            self.quads.push(Quad {
                x: left + caret.x,
                y: top + caret.top + caret.height * 0.1,
                w: width,
                h: caret.height * 0.8,
                color: if block {
                    self.theme.cursor
                } else {
                    self.theme.accent
                },
            });
        }

        self.layout_tabs(fonts, &view.tabs, view.active, pad);
        self.layout_side(
            fonts,
            view.panel,
            view.outline,
            view.labels,
            view.path,
            cursor_line,
            status_height,
        );
        self.layout_status(fonts, editor, view.path, view.connected, pad, status_height);

        self.overlay_quads.clear();
        self.overlay_text.clear();
        match view.overlay {
            Overlay::None => {}
            Overlay::Menu(menu) => self.layout_menu(fonts, menu, pad, status_height),
            Overlay::Picker(picker) => self.layout_picker(fonts, picker, pad),
            Overlay::Input(input) => self.layout_input(fonts, input, pad),
        }
    }

    /// Fill `body` with the document lines that may be visible.
    ///
    /// Markdown is shown rendered, except on the lines being edited (the
    /// cursor's line, or a selection), which are shown as source so that what
    /// is typed is what is there.
    fn build_body(
        &mut self,
        fonts: &mut FontSystem,
        editor: &Editor,
        rows: usize,
        path: &str,
        rendered: bool,
    ) {
        let rope = editor.rope();
        let total = rope.len_lines();
        self.top_line = self.top_line.min(total - 1);
        let rendered = rendered && !path.ends_with(".typ");
        let cursor_line = editor.line_col().0;
        let source_lines = match editor.selection() {
            Some((start, end)) => (
                rope.char_to_line(start),
                rope.char_to_line(end.saturating_sub(1).max(start)),
            ),
            None => (cursor_line, cursor_line),
        };
        let key = BodyKey {
            path: path.to_owned(),
            revision: editor.revision(),
            top_line: self.top_line,
            rows,
            width: self.text_width as u32,
            scale: (self.scale * 100.0) as u32,
            rendered,
            source_lines,
        };
        if self.body_key.as_ref() == Some(&key) {
            return;
        }
        let first = self.top_line;
        let last = (first + rows + 1).min(total);
        let line_text = |line: usize| {
            rope.slice(line_start(rope, line)..line_end(rope, line))
                .to_string()
        };

        // What block the first visible line is in (a code block, the front
        // matter) depends on every line above it.
        let mut block = match &self.block_at_top {
            Some((cached_path, revision, top, block))
                if cached_path == path && *revision == key.revision && *top == first =>
            {
                *block
            }
            _ => {
                let mut block = Block::default();
                (0..first).for_each(|line| markdown::skip_line(&line_text(line), &mut block));
                self.block_at_top = Some((path.to_owned(), key.revision, first, block));
                block
            }
        };

        // One buffer line per document line, built directly, so that every
        // document line (an empty last one included) has a row to draw the
        // cursor on.
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let (font_px, line_px) = (self.font_px(), self.line_px());
        self.lines.clear();
        let mut buffer_lines = Vec::with_capacity(last - first);
        for line in first..last {
            let source = line_text(line);
            let hide = rendered && !(source_lines.0..=source_lines.1).contains(&line);
            let mut shown = if path.ends_with(".typ") {
                typst_line(&source)
            } else {
                markdown::render_line(&source, &mut block, hide)
            };
            let scale = match shown.kind {
                LineKind::Heading(1) => 1.7,
                LineKind::Heading(2) => 1.4,
                LineKind::Heading(3) => 1.2,
                LineKind::Heading(_) => 1.08,
                _ => 1.0,
            };
            // The fences of front matter take little room once rendered.
            let squeezed = hide && shown.kind == LineKind::FrontFence;
            if squeezed {
                shown.text = " ".to_owned();
                shown.spans.clear();
                shown.map = Some(vec![0]);
            }
            let metrics = match (squeezed, scale > 1.0) {
                (true, _) => Some(Metrics::new(2.0, (line_px * 0.3).round())),
                (false, true) => Some(Metrics::new(
                    (font_px * scale).round(),
                    (font_px * scale * 1.5).round(),
                )),
                (false, false) => None,
            };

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
            buffer_lines.push(BufferLine::new(
                shown.text.clone(),
                LineEnding::Lf,
                styles,
                Shaping::Advanced,
            ));
            self.lines.push(shown);
        }

        let metrics = Metrics::new(font_px, line_px);
        set_lines(
            &mut self.body,
            fonts,
            metrics,
            Some(self.text_width),
            Wrap::WordOrGlyph,
            buffer_lines,
        );
        self.body_key = Some(key);
    }

    /// The things drawn around rendered text: code backgrounds, the bar
    /// beside a quotation, rules, label chips and checkboxes.
    fn decorate(&mut self) {
        let (left, top) = (self.body_left, self.body_top);
        let scale = self.scale;
        let margin = (10.0 * scale).round();
        for run in self.body.layout_runs() {
            let Some(line) = self.lines.get(run.line_i) else {
                continue;
            };
            let rendered = line.map.is_some();
            let (y, h) = (top + run.line_top, run.line_height);
            let across = |color: Rgba, y: f32, h: f32| Quad {
                x: left - margin,
                y,
                w: self.text_width + 2.0 * margin,
                h,
                color,
            };
            match line.kind {
                LineKind::Code | LineKind::Fence => {
                    self.quads.push(across(self.theme.code_background, y, h))
                }
                LineKind::Quote if rendered => {
                    // In the margin, clear of where a wrapped line's later
                    // rows begin.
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
                        w: self.text_width,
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
                    self.quads.push(Quad {
                        x: left + x - pad,
                        y: y + inset,
                        w: w + 2.0 * pad,
                        h: h - 2.0 * inset,
                        color: self.theme.labels[*color as usize % self.theme.labels.len()].1,
                    });
                }
            }
            if let (Some(bytes), LineKind::Task { checked }) = (&line.checkbox, line.kind)
                && let Some((x, w)) = extent(bytes)
            {
                // A square box, outlined; filled in when the task is done.
                let size = (h * 0.5).min(w).round();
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
                self.quads.push(Quad {
                    x: bx,
                    y: by,
                    w: size,
                    h: size,
                    color: outline,
                });
                self.quads.push(Quad {
                    x: bx + stroke,
                    y: by + stroke,
                    w: size - 2.0 * stroke,
                    h: size - 2.0 * stroke,
                    color: self.theme.background,
                });
                if checked {
                    let gap = stroke * 2.0;
                    self.quads.push(Quad {
                        x: bx + gap,
                        y: by + gap,
                        w: size - 2.0 * gap,
                        h: size - 2.0 * gap,
                        color: self.theme.accent,
                    });
                }
            }
        }
    }

    /// Where the cursor is drawn, relative to the body's origin. The
    /// cursor's line is always shown as source, so its columns are the
    /// text's own.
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

    /// The byte in a displayed line that shows a source column, or the next
    /// shown one after it.
    fn display_byte(&self, row: usize, source_column: usize) -> usize {
        let Some(line) = self.lines.get(row) else {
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
        let locate = |pos: usize| {
            let line = rope.char_to_line(pos.min(rope.len_chars()));
            (line, pos - line_start(rope, line))
        };
        let (start_line, start_col) = locate(start);
        let (end_line, end_col) = locate(end);
        let sliver = ADVANCE_EM * self.font_px() * 0.5;

        // A match that is entirely inside hidden markup has nothing to show.
        if start_line == end_line
            && start_line >= first_row
            && let Some(line) = self.lines.get(start_line - first_row)
            && line.display_columns(start_col..end_col).is_none()
            && end_col > start_col
        {
            return;
        }

        let mut quads = Vec::new();
        for run in self.body.layout_runs() {
            let line = first_row + run.line_i;
            if line < start_line || line > end_line {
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
                    x: self.body_left + x,
                    y: self.body_top + run.line_top,
                    w,
                    h: run.line_height,
                    color,
                });
            }
            // Show that an empty line (or a line break) is selected too.
            if mark_empty_lines && !any && run.glyphs.is_empty() && line < end_line {
                quads.push(Quad {
                    x: self.body_left,
                    y: self.body_top + run.line_top,
                    w: sliver,
                    h: run.line_height,
                    color,
                });
            }
        }
        self.quads.extend(quads);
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

    /// The side panel: the note's outline and labels, what links to it, and
    /// the vault's notes.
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
        self.side_targets.clear();
        let Some(panel) = panel else {
            set_lines(
                &mut self.side,
                fonts,
                Metrics::new(13.0, 18.0),
                None,
                Wrap::None,
                Vec::new(),
            );
            return;
        };
        let theme = &self.theme;
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let top = self.tab_bar_height;
        let height = self.height - top - status_height;
        let border = self.scale.round().max(1.0);
        self.quads.push(Quad {
            x: 0.0,
            y: top,
            w: self.side_width,
            h: height,
            color: theme.status_background,
        });
        self.quads.push(Quad {
            x: self.side_width - border,
            y: top,
            w: border,
            h: height,
            color: theme.panel_border,
        });

        // Each row is one colour throughout, and may be something to click.
        let mut rows: Vec<(String, Rgba, Option<Target>)> = Vec::new();
        let section = |rows: &mut Vec<(String, Rgba, Option<Target>)>, title: &str| {
            if !rows.is_empty() {
                rows.push((String::new(), theme.dim, None));
            }
            rows.push((title.to_owned(), theme.dim, None));
        };

        // Outline: the heading the cursor is under stands out.
        let current = outline
            .iter()
            .rposition(|heading| heading.line <= cursor_line);
        section(&mut rows, "OUTLINE");
        if outline.is_empty() {
            rows.push(("  no headings".to_owned(), theme.dim, None));
        }
        for (index, heading) in outline.iter().enumerate() {
            let text = format!("{}{}", "  ".repeat(heading.level as usize), heading.text);
            let color = if Some(index) == current {
                theme.accent
            } else {
                theme.text
            };
            rows.push((text, color, Some(Target::Heading(heading.line))));
        }

        if !labels.is_empty() {
            section(&mut rows, "LABELS");
            for label in labels {
                let color = theme.labels[label_color(label) as usize % theme.labels.len()].0;
                rows.push((format!("  #{label}"), color, None));
            }
        }

        section(&mut rows, "LINKS HERE");
        if panel.backlinks.is_empty() {
            rows.push(("  none".to_owned(), theme.dim, None));
        }
        let mut seen: Vec<&str> = Vec::new();
        for link in &panel.backlinks {
            // One row per linking note, however many links it has.
            if seen.contains(&link.path.as_str()) {
                continue;
            }
            seen.push(link.path.as_str());
            let target = Target::Note(link.path.to_string());
            rows.push((format!("  {}", link.path.stem()), theme.text, Some(target)));
        }

        section(&mut rows, "NOTES");
        let mut folder = None;
        for note in &panel.notes {
            let parent = note.path.parent();
            if folder != Some(parent) {
                folder = Some(parent);
                if !parent.is_empty() {
                    rows.push((format!("  {parent}/"), theme.dim, None));
                }
            }
            let indent = if parent.is_empty() { "  " } else { "    " };
            let color = if note.path.as_str() == path {
                theme.accent
            } else {
                theme.text
            };
            let target = Target::Note(note.path.to_string());
            rows.push((format!("{indent}{}", note.path.stem()), color, Some(target)));
        }

        let mut lines = Vec::with_capacity(rows.len());
        let mut targets = Vec::with_capacity(rows.len());
        for (text, color, target) in rows {
            let whole = [(0..text.len(), color)];
            lines.push(styled_line(text, &attrs, &whole));
            targets.push(target);
        }
        let metrics = Metrics::new(
            self.small_px(),
            (self.small_line_px() + 2.0 * self.scale).round(),
        );
        set_lines(&mut self.side, fonts, metrics, None, Wrap::None, lines);
        self.side_targets = targets;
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
        let column_width = 40.0 * ADVANCE_EM * font_px;
        let columns = (((self.width - 2.0 * inner) / column_width).floor() as usize).clamp(1, 4);
        let rows = menu.entries.len().div_ceil(columns);

        let height = inner * 2.0 + row * (rows + 1) as f32;
        let top = self.height - status_height - height;
        let border = self.scale.round().max(1.0);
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
            h: border,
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

    /// The frame shared by pickers and input boxes: a bordered box near the
    /// top with a title and a line being typed. Returns where the box is and
    /// where content below the typed line starts.
    fn layout_box(
        &mut self,
        fonts: &mut FontSystem,
        title: String,
        typed: &str,
        body_rows: f32,
        pad: f32,
    ) -> BoxFrame {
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
        let height =
            inner * 2.0 + row * (2.0 + body_rows) + if body_rows > 0.0 { inner * 0.5 } else { 0.0 };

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

        let spans = [(0..title.len(), theme.dim)];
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

        // The line being typed, on a darker field, with a caret.
        let query_top = top + inner + row;
        self.overlay_quads.push(Quad {
            x: left + inner * 0.5,
            y: query_top - 2.0 * self.scale,
            w: width - inner,
            h: row,
            color: theme.background,
        });
        let line = format!("> {typed}");
        let spans = [(0..line.len(), theme.text), (0..1, theme.accent)];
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

    /// A picker: a line to type in and the matches under it.
    fn layout_picker(&mut self, fonts: &mut FontSystem, picker: &Picker, pad: f32) {
        let listed = picker.items.len().clamp(1, PICKER_ROWS);
        let title = match picker.items.len() {
            0 => picker.title().to_owned(),
            count => format!("{}  ({count})", picker.title()),
        };
        let frame = self.layout_box(fonts, title, &picker.query, listed as f32, pad);
        let theme = &self.theme;
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));

        // The matches, scrolled so that the selected one is in view.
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
                    // Things that are on or off show which.
                    let mark = match item.checked {
                        Some(true) => "\u{2713} ",
                        Some(false) => "  ",
                        None => "",
                    };
                    let detail: String = item.detail.chars().take(140).collect();
                    let gap = if detail.is_empty() { "" } else { "   " };
                    let text = format!("{mark}{}{gap}{detail}", item.label);
                    let label = mark.len()..mark.len() + item.label.len();
                    let mut spans = vec![
                        (0..mark.len(), theme.accent),
                        (label.clone(), theme.text),
                        (label.end..text.len(), theme.dim),
                    ];
                    // Emphasise the characters that matched what was typed.
                    spans.extend(item.matched.iter().map(|&at| {
                        let start = label.start + char_to_byte(&item.label, at);
                        (
                            start..label.start + char_to_byte(&item.label, at + 1),
                            theme.accent,
                        )
                    }));
                    styled_line(text, &attrs, &spans)
                })
                .collect()
        };
        if !picker.items.is_empty() {
            self.overlay_quads.push(Quad {
                x: frame.left + frame.inner * 0.5,
                y: frame.content_top + (picker.selected - first) as f32 * frame.row
                    - 2.0 * self.scale,
                w: frame.width - frame.inner,
                h: frame.row,
                color: theme.panel_selected,
            });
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
    }

    /// A single line to type into, such as a quick capture.
    fn layout_input(&mut self, fonts: &mut FontSystem, input: &InputBox, pad: f32) {
        let frame = self.layout_box(fonts, input.title.to_owned(), &input.text, 1.0, pad);
        let attrs = Attrs::new().family(Family::Name(FONT_FAMILY));
        let hint = "Enter to save, Esc to cancel".to_owned();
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

    /// The frame laid out by the last call to [`Ui::layout`].
    pub fn scene(&self) -> Scene<'_> {
        let small_left = self.status_left_x;
        let mut base = vec![
            TextBlock {
                buffer: &self.body,
                x: self.body_left,
                y: self.body_top,
                clip: [
                    self.side_width,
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
        if self.side_width > 0.0 {
            let (x, y) = self.side_origin();
            base.push(TextBlock {
                buffer: &self.side,
                x,
                y,
                clip: [
                    0.0,
                    self.tab_bar_height,
                    self.side_width - 6.0 * self.scale,
                    self.status_text_y - 6.0 * self.scale,
                ],
                color: self.theme.text,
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

    fn side_origin(&self) -> (f32, f32) {
        (
            (12.0 * self.scale).round(),
            (self.tab_bar_height + 14.0 * self.scale).round(),
        )
    }

    /// What is under a point in the window, if anything that can be clicked.
    pub fn hit(&self, x: f32, y: f32, rope: &Rope) -> Option<Target> {
        if x < self.side_width {
            let (_, top) = self.side_origin();
            let run = self.side.layout_runs().find(|run| {
                (top + run.line_top..top + run.line_top + run.line_height).contains(&y)
            })?;
            return self.side_targets.get(run.line_i).cloned().flatten();
        }
        if y < self.body_top || y > self.body_top + self.body_height {
            return None;
        }
        let cursor = self.body.hit(x - self.body_left, y - self.body_top)?;
        let line = (self.top_line + cursor.line).min(rope.len_lines() - 1);
        let (start, end) = (line_start(rope, line), line_end(rope, line));
        let shown = self.lines.get(cursor.line)?;
        if shown
            .checkbox
            .as_ref()
            .is_some_and(|bytes| bytes.contains(&cursor.index) || bytes.end == cursor.index)
        {
            return Some(Target::Checkbox(start));
        }
        // From the character shown there, back to the one in the source.
        let display_column = shown
            .text
            .char_indices()
            .take_while(|(byte, _)| *byte < cursor.index)
            .count();
        Some(Target::Text(
            (start + shown.source_column(display_column)).min(end),
        ))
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
        self.build_body(fonts, editor, rows, view.path, view.rendered);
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

/// Where a box overlay put itself, for what goes inside it.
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
    /// Width of the character under the cursor, if there is one.
    glyph_width: Option<f32>,
}

fn to_color(c: Rgba) -> glyphon::Color {
    glyphon::Color::rgba(c.0, c.1, c.2, c.3)
}

/// A line of a Typst note: shown as written, with headings picked out.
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
        checkbox: None,
    }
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
            ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
            let (x, y) = cursor_point(&ui, &editor);
            assert_eq!(
                ui.hit(x, y, editor.rope()),
                Some(Target::Text(editor.cursor())),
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
        let mut ui = Ui::new(&mut fonts, 520, 400, 1.0);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!((top, editor.line_col().0), (0, 0));

        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top, true), 12);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(top, 12);
        assert_eq!(
            editor.line_col().0,
            12,
            "the cursor moved down to stay visible"
        );

        // Scrolling back up past the cursor pulls it up with the view, and
        // the layout that follows does not undo the scroll.
        editor.feed("8j");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let back_to_top = -(top as isize);
        ui.scroll_lines(
            &mut fonts,
            &mut view(&mut editor, &mut top, true),
            back_to_top,
        );
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        assert_eq!(top, 0);
        assert!(editor.line_col().0 < 20, "the cursor came up with the view");

        // Scrolling never goes past either end.
        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top, true), -5);
        assert_eq!(top, 0);
        ui.scroll_lines(&mut fonts, &mut view(&mut editor, &mut top, true), 1000);
        assert_eq!(top, 59);
    }

    #[test]
    fn view_commands_move_the_view_around_the_cursor() {
        let mut fonts = fonts();
        let mut editor = editor();
        let mut top = 0;
        let mut ui = Ui::new(&mut fonts, 900, 400, 1.0);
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
        let mut ui = Ui::new(&mut fonts, 900, 400, 1.0);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));

        let shown: Vec<&str> = ui.lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(shown[0], "# Title", "the cursor's line is shown as source");
        assert_eq!(shown[2], "some bold text");
        assert_eq!(shown[3], "   a task");

        // Moving the cursor there turns that line back into source.
        editor.feed("2j");
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));
        let shown: Vec<&str> = ui.lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!((shown[0], shown[2]), ("Title", "some **bold** text"));

        // With rendering off, everything is source.
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, false));
        assert!(ui.lines.iter().all(|line| line.map.is_none()));
    }

    #[test]
    fn clicks_on_rendered_text_find_the_source_and_checkboxes() {
        let mut fonts = fonts();
        let text = "top\n\nsome **bold** text\n- [ ] a task\n";
        let mut editor = editor_with(text);
        let mut top = 0;
        let mut ui = Ui::new(&mut fonts, 900, 400, 1.0);
        ui.layout(&mut fonts, &mut view(&mut editor, &mut top, true));

        // Where a displayed column of a body line is on screen.
        let point = |ui: &Ui, row: usize, column: usize| {
            let run = ui.body.layout_runs().find(|run| run.line_i == row).unwrap();
            let glyph = &run.glyphs[column];
            // Just inside its left edge: a click on the right half of a
            // character belongs to the gap after it.
            (
                ui.body_left + glyph.x + 1.0,
                ui.body_top + run.line_top + run.line_height / 2.0,
            )
        };

        // The "b" of bold is the sixth character shown, the eighth written.
        let (x, y) = point(&ui, 2, 5);
        let line_start = text.find("some").unwrap();
        assert_eq!(
            ui.hit(x, y, editor.rope()),
            Some(Target::Text(line_start + 7))
        );

        // The box of a task is a checkbox, not text.
        let (x, y) = point(&ui, 3, 0);
        assert_eq!(
            ui.hit(x, y, editor.rope()),
            Some(Target::Checkbox(text.find("- [ ]").unwrap()))
        );
        let (x, y) = point(&ui, 3, 5);
        assert!(matches!(ui.hit(x, y, editor.rope()), Some(Target::Text(_))));
    }
}
