//! Lays out a note in a pane: its lines in rows of cells from the view
//! position, the decorations around them, and the cursor. [`Shared`] holds the
//! state common to both panes, and [`Showing`] holds the note of one pane.

use std::{ops::Range, sync::Arc};

use folio_app::{
    Numbers, Output, Speller,
    check::Problem,
    markdown::{self, Block, LineKind, Tone, Typeset},
};
use folio_core::Anchor;
use folio_editor::{Editor, Mode, Scroll, line_end, line_start};
use folio_typst::{MathSyntax, Outcome, Picture};

use super::{Cursor, MAX_COLUMNS, Screen, Shape, syntax, wrapped, written_lines};
use crate::{
    colour::Rgb,
    grid::{Style, Underline, columns},
    palette::Theme,
    pictures::{Graphics, Placement},
};

/// Layout state common to both panes of a frame.
#[derive(Clone, Copy)]
pub(super) struct Shared<'a> {
    pub rendered: bool,
    pub spelling: Option<&'a Speller>,
    /// True if a menu or list covers the note.
    pub covered: bool,
    /// True if an agent has focus, not a note.
    pub elsewhere: bool,
}

/// A note and its state, as a pane shows it.
pub(super) struct Showing<'a> {
    pub path: &'a str,
    pub typst_math: bool,
    pub others: &'a [(usize, usize)],
    pub problems: &'a [Problem],
    pub outputs: &'a [Output],
    /// True if this pane has focus.
    pub keys: bool,
    /// Line and column of the insert position, if the user types from the other
    /// pane.
    pub typing: Option<(usize, usize)>,
}

/// Layout inputs of a note, other than its text.
#[derive(Clone, Copy)]
struct Shown<'a> {
    path: &'a str,
    rendered: bool,
    outputs: &'a [Output],
}

/// Position of a displayed character: row in its line, cells from the text
/// edge, and width in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub row: usize,
    pub x: usize,
    pub wide: usize,
}

/// One row of a line. Text uses one row of cells, and a tall picture adds rows
/// above and below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RowBox {
    pub above: usize,
    pub below: usize,
    /// Range of displayed characters on the row.
    pub chars: Range<usize>,
}

impl RowBox {
    fn tall(&self) -> usize {
        self.above + 1 + self.below
    }
}

/// Kind of content in a laid-out line.
enum What {
    /// A line of the note.
    Line,
    /// Content under a line that is not in the note: code output or a picture
    /// from code.
    Under,
    /// Space under a piece in edit, for its picture or its error lines in a
    /// colour. `panel` is the cell range from the text edge.
    Room {
        message: Option<(Vec<String>, Rgb)>,
        panel: Range<usize>,
    },
}

/// A picture in a laid-out line, on row `row`. `x` and `y` are pixel offsets
/// from the text edge and from the top of the row text.
struct Spot {
    picture: Arc<Picture>,
    row: usize,
    x: i64,
    y: i64,
    ground: Rgb,
}

/// A line set out in rows of cells.
struct Laid {
    /// Line of the note, or for added content, the line above it.
    line: usize,
    what: What,
    shown: markdown::Line,
    /// Byte offset of each displayed character, followed by the text length.
    starts: Vec<usize>,
    places: Vec<Place>,
    rows: Vec<RowBox>,
    spots: Vec<Spot>,
    /// Rows of cells above it, counted from the first laid-out line.
    top: usize,
}

impl Laid {
    fn tall(&self) -> usize {
        self.rows.iter().map(RowBox::tall).sum()
    }

    /// Returns the cell row of the text of row `row`, counted from the first
    /// laid-out line.
    fn text_row(&self, row: usize) -> usize {
        let above: usize = self.rows[..row].iter().map(RowBox::tall).sum();
        self.top + above + self.rows[row].above
    }

    /// Returns the index of the displayed character that contains `byte`.
    fn char_at(&self, byte: usize) -> usize {
        self.starts
            .partition_point(|start| *start < byte)
            .min(self.starts.len().saturating_sub(1))
    }

    /// Returns the displayed character for a source column, or the next shown
    /// character after it.
    fn display_index(&self, source_column: usize) -> usize {
        match &self.shown.map {
            None => source_column.min(self.places.len()),
            Some(map) => map
                .iter()
                .position(|&source| source as usize >= source_column)
                .unwrap_or(map.len()),
        }
    }

    fn is_line(&self) -> bool {
        matches!(self.what, What::Line)
    }
}

/// Screen cells of characters: start column, row and width in cells, one entry
/// for each character.
type Cells = Vec<(usize, usize, usize)>;

/// Position of the cursor in the laid-out rows.
#[derive(Debug, Clone, Copy)]
struct Caret {
    /// Cells from the left edge of the text.
    x: usize,
    /// Cursor cell row, with the first and past-the-end rows of its text row,
    /// from the first laid-out line.
    row: usize,
    top: usize,
    foot: usize,
}

/// A note as one pane shows it: the view position, the laid-out lines and the
/// screen area. A screen has one pane, or two side by side.
#[derive(Default)]
pub(super) struct Pane {
    /// Screen columns of the pane: `left` inclusive, `right` exclusive.
    pub left: usize,
    pub right: usize,
    /// First line of the note on screen.
    pub top_line: usize,
    /// Rows of `top_line` and its added content above the top of the view, and
    /// the note path that they apply to.
    pub lift: usize,
    pub lift_of: String,
    /// Rows of wheel scroll still to apply, positive down the note.
    pub wheel: isize,
    /// Cursor and revision at the last manual scroll. If either changes, the
    /// view follows the cursor again.
    adrift: Option<(usize, u64)>,
    /// Revision and anchor of the first visible line of the inactive pane.
    held: Option<(u64, Anchor)>,
    lines: Vec<Laid>,
    /// Cache of the block state at `top_line`, which saves a rescan of all
    /// lines above it.
    block_at_top: Option<(String, u64, usize, Block)>,
    /// Math syntax of the shown note, and its folder in the vault.
    pub math: MathSyntax,
    pub folder: String,
    /// Last preview picture, shown while the renderer works, by note, opening
    /// line and source offset.
    last_preview: Option<((String, usize, usize), Arc<Picture>)>,
    /// First screen column of the text, and the text width in cells.
    pub body_left: usize,
    pub text_width: usize,
}

impl Pane {
    /// Returns the laid-out line for note line `line`.
    fn find(&self, line: usize) -> Option<&Laid> {
        self.lines
            .iter()
            .find(|laid| laid.is_line() && laid.line == line)
    }

    /// Returns the cursor position for a column of a note line.
    fn caret(&self, line: usize, column: usize) -> Option<Caret> {
        let laid = self.find(line)?;
        let at = laid.display_index(column);
        let (row, x) = match (laid.places.get(at), laid.places.last()) {
            (Some(place), _) => (place.row, place.x),
            // Past the end of the shown text: after its last character.
            (None, Some(last)) => (last.row, last.x + last.wide),
            (None, None) => (0, 0),
        };
        let found = laid.rows.get(row)?;
        let text = laid.text_row(row);
        Some(Caret {
            x,
            row: text,
            top: text - found.above,
            foot: text + 1 + found.below,
        })
    }

    /// Returns the last laid-out line of the note.
    pub fn last_line(&self) -> Option<usize> {
        let lines = self.lines.iter().rev();
        lines
            .filter(|laid| laid.is_line())
            .map(|laid| laid.line)
            .next()
    }

    /// Returns the screen row of a laid-out row, if it is on screen.
    fn on_screen(&self, row: usize, top: usize, rows: usize) -> Option<usize> {
        let down = row.checked_sub(self.lift)?;
        (down < rows).then_some(top + down)
    }

    /// Returns the note line, source column and checkbox flag at a screen cell.
    /// `top` is the first screen row of the note.
    pub fn at(&self, x: usize, y: usize, top: usize) -> Option<(usize, usize, bool)> {
        let row = y.checked_sub(top)? + self.lift;
        let across = x.saturating_sub(self.body_left);
        let laid = self
            .lines
            .iter()
            .find(|laid| (laid.top..laid.top + laid.tall()).contains(&row))?;
        // Map output and preview rows to their source line.
        if !laid.is_line() {
            return Some((laid.line, 0, false));
        }
        let mut from = laid.top;
        let found = laid.rows.iter().find(|found| {
            let here = (from..from + found.tall()).contains(&row);
            from += found.tall();
            here
        })?;
        // Past the line end, map to the position after it, and past a wrapped
        // row, to its last character.
        let on = |at: &usize| {
            let place = laid.places[*at];
            across < place.x + place.wide.max(1)
        };
        let past = match found.chars.end == laid.places.len() {
            true => found.chars.end,
            false => found.chars.end.saturating_sub(1).max(found.chars.start),
        };
        let at = found.chars.clone().find(on).unwrap_or(past);
        let byte = laid.starts[at.min(laid.starts.len() - 1)];
        let boxed = laid
            .shown
            .checkbox
            .as_ref()
            .is_some_and(|bytes| bytes.contains(&byte) || bytes.end == byte);
        Some((laid.line, laid.shown.source_column(at), boxed))
    }

    /// Returns the first screen row and the row count of `line`, or `None` if
    /// no part of it is in view.
    pub fn rows_of_line(&self, line: usize, top: usize, rows: usize) -> Option<(usize, usize)> {
        let laid = self.find(line)?;
        let seen: Vec<usize> = (laid.top..laid.top + laid.tall())
            .filter_map(|row| self.on_screen(row, top, rows))
            .collect();
        Some((*seen.first()?, seen.len()))
    }
}

/// Sets out `text` in rows of at most `width` cells, with breaks at spaces and
/// inside long words. Without `breaks`, the text stays on one row.
pub(super) fn set_out(text: &str, width: usize, breaks: bool) -> (Vec<Place>, Vec<RowBox>) {
    let chars: Vec<char> = text.chars().collect();
    let mut places: Vec<Place> = Vec::with_capacity(chars.len());
    let mut rows: Vec<RowBox> = Vec::new();
    // Row start, current width, and the first character of the next row for a
    // break at the last space.
    let (mut start, mut x, mut after_space) = (0, 0, None);
    let mut joined = false;
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        let cells = match c {
            // A tab advances to the next multiple of eight cells.
            '\t' => 8 - x % 8,
            _ if joined => 0,
            _ => columns(c),
        };
        // A space at the row end overhangs the edge and does not start a new
        // row.
        if breaks && x + cells > width && x > 0 && c != ' ' {
            let next = match after_space.take() {
                Some(next) if next > start => next,
                _ => at,
            };
            rows.push(RowBox {
                above: 0,
                below: 0,
                chars: start..next,
            });
            // Characters after the break space move to the new row.
            x = 0;
            for place in &mut places[next..at] {
                (place.row, place.x) = (rows.len(), x);
                x += place.wide;
            }
            start = next;
            continue;
        }
        places.push(Place {
            row: rows.len(),
            x,
            wide: cells,
        });
        x += cells;
        joined = c == '\u{200d}';
        at += 1;
        if c == ' ' {
            after_space = Some(at);
        }
    }
    rows.push(RowBox {
        above: 0,
        below: 0,
        chars: start..chars.len(),
    });
    (places, rows)
}

/// Places an inline picture in the fewest rows, with its baseline nearest the
/// text baseline. Returns the rows above and below the text row, and the top
/// offset in pixels.
fn seat(tall: i64, baseline: i64, base: i64, cell: i64) -> (usize, usize, i64) {
    let rows = ((tall + cell - 1) / cell).max(1);
    let spare = rows * cell - tall;
    // `best` holds the text row index, the top offset in the first row, and the
    // baseline distance.
    let mut best = (0, 0, i64::MAX);
    for row in 0..rows {
        let wanted = row * cell + base - baseline;
        let top = wanted.clamp(0, spare);
        let out = (top - wanted).abs();
        if out < best.2 {
            best = (row, top, out);
        }
    }
    let (row, top, _) = best;
    (row as usize, (rows - 1 - row) as usize, top - row * cell)
}

/// Returns an empty line for the space under a piece in edit.
fn room_line() -> markdown::Line {
    markdown::Line {
        text: String::new(),
        spans: Vec::new(),
        kind: LineKind::Collapsed,
        map: Some(Vec::new()),
        code: Vec::new(),
        labels: Vec::new(),
        struck: Vec::new(),
        checkbox: None,
        embeds: Vec::new(),
    }
}

/// Returns a code output line, shown under the code and not part of the note.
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
        ..room_line()
    }
}

/// Returns a row for a picture from code, shown under the code.
fn picture_line(piece: Typeset) -> markdown::Line {
    markdown::Line {
        text: " ".to_owned(),
        kind: LineKind::Picture { collapsed: 0 },
        map: Some(vec![0]),
        embeds: vec![markdown::Embed {
            piece,
            source: 0..0,
            shown: Some(0..1),
        }],
        ..room_line()
    }
}

/// Returns a line of a Typst note as written, with headings in the heading
/// style.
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
        kind: match heading {
            true => LineKind::Heading(level as u8),
            false => LineKind::Text,
        },
        map: None,
        ..room_line()
    }
}

/// Returns the message for a Typst package fetch.
fn fetching(package: &str) -> String {
    format!("folio fetches {package}\u{2026}")
}

impl Screen {
    pub(super) fn lay_pane(
        &mut self,
        editor: &mut Editor,
        scroll_top: &mut usize,
        showing: Showing<'_>,
        shared: Shared<'_>,
    ) {
        let keys = showing.keys;
        self.pane.math = syntax(showing.typst_math);
        self.pane.folder = showing
            .path
            .rsplit_once('/')
            .map_or(String::new(), |(folder, _)| folder.to_owned());

        // The gutter is as wide as the number of the last line, at least three
        // digits.
        let digits = written_lines(editor.rope()).to_string().len().max(3);
        let gutter = match self.numbers {
            Numbers::Off => 0,
            _ => digits + 2,
        };
        let margin = gutter.max(2);
        let area = self.pane.right.saturating_sub(self.pane.left);
        self.pane.text_width = MAX_COLUMNS.min(area.saturating_sub(margin + 1)).max(4);
        let spare = area.saturating_sub(self.pane.text_width);
        self.pane.body_left = self.pane.left + (spare / 2).max(margin.min(spare));
        let rows = self.body_rows;

        if keys {
            self.pane.wheel += std::mem::take(&mut self.pending_rows);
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
        // A new note or a new top line starts at the top of a line and resets
        // the manual scroll.
        if self.pane.lift_of != showing.path || self.pane.top_line != *scroll_top {
            self.pane.lift_of = showing.path.to_owned();
            (self.pane.lift, self.pane.wheel, self.pane.adrift) = (0, 0, None);
        }
        self.pane.top_line = (*scroll_top).min(last_line);
        let cursor_line = editor.line_col().0;
        let shown = Shown {
            path: showing.path,
            rendered: shared.rendered,
            outputs: showing.outputs,
        };

        // For a top, centre or bottom scroll, measure the rows above, because
        // one line can span several rows.
        let asked = match keys {
            true => self.pending_scroll.take(),
            false => None,
        };
        if let Some(Scroll::Center | Scroll::Top | Scroll::Bottom) = asked {
            self.pane.top_line = cursor_line.min(last_line);
            (self.pane.lift, self.pane.wheel, self.pane.adrift) = (0, 0, None);
            self.build(editor, shown);
            let tall = self.pane.lines.first().map_or(1, Laid::tall);
            let above = match asked {
                Some(Scroll::Center) => rows.saturating_sub(tall) / 2,
                Some(Scroll::Bottom) => rows.saturating_sub(tall),
                _ => 0,
            };
            if above > 0 {
                self.shift(editor, shown, -(above as isize));
                // A partial top line shows whole, except for a bottom scroll,
                // which hides it to keep the cursor line whole.
                if self.pane.lift > 0 && asked == Some(Scroll::Bottom) {
                    self.pane.top_line = (self.pane.top_line + 1).min(cursor_line);
                }
                self.pane.lift = 0;
            }
        }

        // Apply the wheel scroll, and move the cursor with the view.
        if self.pane.wheel != 0 {
            let by = std::mem::take(&mut self.pane.wheel);
            self.shift(editor, shown, by);
            self.take_cursor_along(editor, shown);
        }

        // Scroll only far enough to show the cursor, by rows, because a line
        // with a picture can fill the screen.
        let (cursor_line, cursor_col) = editor.line_col();
        if self.pane.adrift != Some((editor.cursor(), editor.revision())) {
            self.pane.adrift = None;
            for _ in 0..rows + 4 {
                match self.out_of_view(editor, shown, cursor_line, cursor_col) {
                    // If the cursor line is not laid out, jump to it directly.
                    None => {
                        self.pane.top_line = match cursor_line < self.pane.top_line {
                            true => cursor_line,
                            false => (cursor_line + 1)
                                .saturating_sub(rows)
                                .max(self.pane.top_line + 1)
                                .min(cursor_line),
                        };
                        self.pane.lift = 0;
                    }
                    Some(0) => break,
                    Some(far) => {
                        if self.shift(editor, shown, far) == 0 {
                            break;
                        }
                    }
                }
            }
        }
        self.build(editor, shown);
        *scroll_top = self.pane.top_line;
        // Page motions count fully visible note lines, because a wrapped line
        // or an image can span several rows.
        let foot = self.pane.lift + rows;
        let whole = self.pane.lines.iter().filter(|laid| laid.is_line());
        let in_view = whole
            .take_while(|laid| laid.top + laid.tall() <= foot)
            .count();
        editor.set_view(self.pane.top_line, in_view.clamp(1, rows.max(1)));

        self.draw_pane(editor, &showing, shared);

        let rope = editor.rope();
        let first = line_start(rope, self.pane.top_line.min(last_line));
        self.pane.held = editor.anchor(first).map(|first| (editor.revision(), first));
    }

    /// Lays out the lines that can be in view, from the first line of the pane.
    fn build(&mut self, editor: &Editor, shown: Shown<'_>) {
        let total = editor.rope().len_lines();
        self.pane.top_line = self.pane.top_line.min(total - 1);
        let first = self.pane.top_line;
        let rows = self.body_rows;
        // Folded lines take no rows, so lay out more lines until the view is
        // full.
        let mut upto = (first + rows + 2).min(total);
        loop {
            let mut lines = self.lay(editor, shown, first..upto, true);
            let mut top = 0;
            for laid in &mut lines {
                laid.top = top;
                top += laid.tall();
            }
            if top >= self.pane.lift + rows || upto >= total {
                self.pane.lines = lines;
                return;
            }
            upto = (upto + rows.max(8)).min(total);
        }
    }

    /// Lays out note lines and the content under them that is not in the note.
    /// `kept` marks the view lines, whose block state is cached.
    fn lay(
        &mut self,
        editor: &Editor,
        shown: Shown<'_>,
        lines: Range<usize>,
        kept: bool,
    ) -> Vec<Laid> {
        let rope = editor.rope();
        let total = rope.len_lines();
        let typst_note = shown.path.ends_with(".typ");
        let rendered = shown.rendered && !typst_note;
        let (cursor_line, cursor_col) = editor.line_col();
        let first = lines.start;
        let line_text = |line: usize| {
            rope.slice(line_start(rope, line)..line_end(rope, line))
                .to_string()
        };

        // The block of the first line depends on all lines above, so scan from
        // the cached state or from the top.
        let revision = editor.revision();
        let (known, mut block) = match &self.pane.block_at_top {
            Some((path, at, top, block))
                if path == shown.path && *at == revision && *top <= first =>
            {
                (*top, *block)
            }
            _ => (0, Block::default()),
        };
        (known..first).for_each(|line| markdown::skip_line(&line_text(line), &mut block));
        if kept {
            self.pane.block_at_top = Some((shown.path.to_owned(), revision, first, block));
        }

        let (shown_lines, under_cursor) = if typst_note {
            let written = lines.clone().map(|line| typst_line(&line_text(line)));
            (written.collect::<Vec<_>>(), None)
        } else {
            // A piece with a ready picture takes as many cells as the picture
            // is wide.
            let cell = self.cell.0;
            let pictures = |typeset: &Typeset| {
                let picture = self.picture_of(typeset)?;
                Some((picture.width as usize).div_ceil(cell).max(1))
            };
            let made = markdown::render(&markdown::Request {
                line: &line_text,
                total,
                lines: lines.clone(),
                block,
                rendered,
                editing: (cursor_line, cursor_line),
                cursor: (cursor_line, cursor_col),
                pictures: &pictures,
                columns: Some(self.pane.text_width.max(12)),
            });
            (made.lines, made.under_cursor)
        };

        let mut laid: Vec<Laid> = Vec::with_capacity(shown_lines.len() + 2);
        for (offset, shown_line) in shown_lines.into_iter().enumerate() {
            let line = first + offset;
            let hide = rendered && line != cursor_line;
            laid.push(self.lay_line(line, What::Line, shown_line, hide));

            // The piece at the cursor shows as written, so its picture gets
            // rows directly below it.
            if let Some((typeset, first_line, last_line)) = &under_cursor
                && *last_line == line
            {
                // Key the piece by its start, which edits inside it do not
                // move, to keep its last picture visible.
                let own = laid.iter().find(|laid| laid.line == cursor_line);
                let starts = own
                    .and_then(|laid| {
                        let holds = |embed: &&markdown::Embed| {
                            (embed.source.start..=embed.source.end).contains(&cursor_col)
                        };
                        laid.shown.embeds.iter().find(holds)
                    })
                    .map_or(usize::MAX, |embed| embed.source.start);
                let which = (shown.path.to_owned(), *first_line, starts);
                if let Some(room) = self.room(typeset, which, line) {
                    laid.push(room);
                }
            }

            for output in shown.outputs.iter().filter(|output| output.after == line) {
                for text in output.preview_lines() {
                    laid.push(self.lay_line(line, What::Under, printed_line(text), false));
                }
                for picture in &output.pictures {
                    let piece = Typeset::Image(picture.clone());
                    laid.push(self.lay_line(line, What::Under, picture_line(piece), false));
                }
            }
        }
        laid
    }

    /// Sets out one line in rows.
    fn lay_line(&self, line: usize, what: What, shown: markdown::Line, hide: bool) -> Laid {
        let mut starts: Vec<usize> = shown.text.char_indices().map(|(byte, _)| byte).collect();
        starts.push(shown.text.len());
        let mut laid = Laid {
            line,
            what,
            shown,
            starts,
            places: Vec::new(),
            rows: Vec::new(),
            spots: Vec::new(),
            top: 0,
        };
        let cell = (self.cell.0 as i64, self.cell.1 as i64);
        let ground = self.theme.background;
        match laid.shown.kind {
            // A folded line has no rows, nor have front matter fences when
            // rendered.
            LineKind::Collapsed => {}
            LineKind::FrontFence if hide => {}
            // A picture on its own line: display math centred, anything else at
            // the left edge.
            LineKind::Picture { .. } => {
                let embed = laid.shown.embeds.first();
                let picture = embed.and_then(|embed| self.picture_of(&embed.piece));
                let centred = embed.is_some_and(|embed| matches!(embed.piece, Typeset::Display(_)));
                let tall = picture
                    .as_ref()
                    .map_or(1, |picture| (picture.height as usize).div_ceil(self.cell.1))
                    .max(1);
                laid.places = vec![Place {
                    row: 0,
                    x: 0,
                    wide: 1,
                }];
                laid.rows = vec![RowBox {
                    above: 0,
                    below: tall - 1,
                    chars: 0..1,
                }];
                if let Some(picture) = picture {
                    let spare = (self.pane.text_width * self.cell.0) as i64 - picture.width as i64;
                    let x = match centred {
                        true => (spare / 2).max(0),
                        false => 0,
                    };
                    // Centre the picture vertically in its rows.
                    let over = (tall * self.cell.1) as i64 - picture.height as i64;
                    laid.spots.push(Spot {
                        picture,
                        row: 0,
                        x,
                        y: (over / 2).max(0),
                        ground,
                    });
                }
            }
            kind => {
                let breaks = kind != LineKind::Table;
                (laid.places, laid.rows) = set_out(&laid.shown.text, self.pane.text_width, breaks);
                // Each inline picture goes on the first row of its space, near
                // the text baseline, with extra rows if tall.
                let base = self.text_base();
                for embed in &laid.shown.embeds {
                    let Some(room) = &embed.shown else { continue };
                    let Some(picture) = self.picture_of(&embed.piece) else {
                        continue;
                    };
                    let (from, to) = (laid.char_at(room.start), laid.char_at(room.end));
                    let Some(place) = laid.places.get(from).copied() else {
                        continue;
                    };
                    let (wide, tall) = (picture.width as i64, picture.height as i64);
                    let cells = (to - from) as i64;
                    let x = place.x as i64 * cell.0 + ((cells * cell.0 - wide) / 2).max(0);
                    let baseline = match picture.baseline {
                        Some(baseline) => baseline.round() as i64,
                        // Without a baseline, centre the picture on the middle
                        // of the text.
                        None => (tall + base - (cell.1 - base)) / 2,
                    };
                    let (above, below, y) = seat(tall, baseline, base, cell.1);
                    let row = &mut laid.rows[place.row];
                    row.above = row.above.max(above);
                    row.below = row.below.max(below);
                    laid.spots.push(Spot {
                        picture,
                        row: place.row,
                        x,
                        y,
                        ground,
                    });
                }
            }
        }
        laid
    }

    /// Returns the space under a piece in edit, with its picture or error.
    /// Returns `None` if there is nothing to show yet.
    fn room(
        &mut self,
        typeset: &Typeset,
        which: (String, usize, usize),
        line: usize,
    ) -> Option<Laid> {
        if self.graphics == Graphics::None {
            return None;
        }
        let made = self.renderer.piece(&self.piece(typeset), &self.look());
        let (picture, why) = match made {
            Some(Outcome::Picture(picture)) => {
                // Fit the picture to the text width, as outside edit.
                let fitted = self.fitted(typeset, picture);
                self.pane.last_preview = Some((which, fitted.clone()));
                (Some(fitted), None)
            }
            Some(Outcome::Failed(why)) => (None, Some((why.to_string(), self.theme.warning))),
            // A package fetch is not an error, so the message uses the dim
            // colour.
            Some(Outcome::Fetching(package)) => (None, Some((fetching(&package), self.theme.dim))),
            None => {
                let last = self
                    .pane
                    .last_preview
                    .as_ref()
                    .filter(|(of, _)| *of == which);
                (last.map(|(_, picture)| picture.clone()), None)
            }
        };
        let width = self.pane.text_width;
        let mut laid = self.lay_line(line, What::Under, room_line(), false);
        let centred = matches!(typeset, Typeset::Display(_));
        if let Some(picture) = picture {
            let cols = (picture.width as usize).div_ceil(self.cell.0);
            let tall = (picture.height as usize).div_ceil(self.cell.1).max(1);
            let across = match centred {
                true => width.saturating_sub(cols + 2) / 2,
                false => 0,
            };
            laid.rows = vec![RowBox {
                above: 0,
                below: tall - 1,
                chars: 0..0,
            }];
            laid.spots.push(Spot {
                picture,
                row: 0,
                x: ((across + 1) * self.cell.0) as i64,
                y: 0,
                ground: self.theme.panel,
            });
            laid.what = What::Room {
                message: None,
                panel: across..across + cols + 2,
            };
            return Some(laid);
        }
        let (why, ink) = why?;
        let said = wrapped(&why, width.saturating_sub(2).max(1));
        let widest = said.iter().map(|row| super::wide(row)).max().unwrap_or(0);
        let row = |_| RowBox {
            above: 0,
            below: 0,
            chars: 0..0,
        };
        laid.rows = (0..said.len()).map(row).collect();
        laid.what = What::Room {
            message: Some((said, ink)),
            panel: 0..(widest + 2).min(width),
        };
        Some(laid)
    }

    /// Returns the row count of a note line and its added content.
    fn group_tall(&mut self, editor: &Editor, shown: Shown<'_>, line: usize) -> usize {
        let laid = self.lay(editor, shown, line..line + 1, false);
        laid.iter().map(Laid::tall).sum()
    }

    /// Moves the view by `by` rows, positive down the note, within the note
    /// bounds. Returns the distance moved.
    fn shift(&mut self, editor: &Editor, shown: Shown<'_>, by: isize) -> isize {
        let last = editor.rope().len_lines() - 1;
        let mut lift = self.pane.lift as isize + by;
        // `short` is the part of the move that the note bounds block.
        let mut short = 0;
        // Up: step past each line above, by its full height.
        while lift < 0 {
            if self.pane.top_line == 0 {
                (short, lift) = (lift, 0);
                break;
            }
            self.pane.top_line -= 1;
            lift += self.group_tall(editor, shown, self.pane.top_line) as isize;
        }
        // Down: pass lines wholly above the view, but never scroll past the
        // last line.
        while lift > 0 || self.pane.top_line < last {
            let tall = self.group_tall(editor, shown, self.pane.top_line) as isize;
            if self.pane.top_line >= last {
                let most = (tall - 1).max(0);
                if lift > most {
                    (short, lift) = (lift - most, most);
                }
                break;
            }
            if lift < tall {
                break;
            }
            lift -= tall;
            self.pane.top_line += 1;
        }
        self.pane.lift = lift.max(0) as usize;
        self.build(editor, shown);
        by - short
    }

    /// Returns the rows to scroll down to show the cursor, and its picture
    /// below if both fit. Returns `None` if the cursor line is not laid out.
    fn out_of_view(
        &mut self,
        editor: &Editor,
        shown: Shown<'_>,
        cursor_line: usize,
        cursor_col: usize,
    ) -> Option<isize> {
        if cursor_line < self.pane.top_line {
            return None;
        }
        self.build(editor, shown);
        let caret = self.pane.caret(cursor_line, cursor_col)?;
        let lift = self.pane.lift;
        if caret.top < lift {
            return Some(caret.top as isize - lift as isize);
        }
        // Include the space under the cursor piece.
        let rooms = self
            .pane
            .lines
            .iter()
            .filter(|laid| matches!(laid.what, What::Room { .. }) && laid.top >= caret.foot);
        let foot = rooms
            .map(|room| room.top + room.tall())
            .next()
            .filter(|foot| foot - caret.top <= self.body_rows)
            .unwrap_or(caret.foot);
        // Never scroll the cursor row off the top.
        let over = (foot as isize - (lift + self.body_rows) as isize).max(0);
        Some(over.min(caret.top as isize - lift as isize))
    }

    /// Moves the cursor onto a line fully in view, after a wheel scroll. If no
    /// such line exists, the cursor stays and the view follows it.
    fn take_cursor_along(&mut self, editor: &mut Editor, shown: Shown<'_>) {
        self.build(editor, shown);
        let (top, foot) = (self.pane.lift, self.pane.lift + self.body_rows);
        // Span of each note line, from its first row to the end of its added
        // content.
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        for laid in &self.pane.lines {
            let end = laid.top + laid.tall();
            match spans.last_mut() {
                Some((line, _, to)) if *line == laid.line => *to = end,
                _ if laid.is_line() => spans.push((laid.line, laid.top, end)),
                _ => {}
            }
        }
        // A folded line has no rows and cannot hold the cursor.
        let mut inside = spans
            .iter()
            .filter(|(_, from, to)| *from >= top && *to <= foot && to > from)
            .map(|(line, ..)| *line);
        match (inside.next(), inside.next_back()) {
            (Some(first), last) => {
                editor.keep_cursor_in_lines(first, last.unwrap_or(first));
                self.pane.adrift = None;
            }
            (None, _) => self.pane.adrift = Some((editor.cursor(), editor.revision())),
        }
    }

    /// Returns the style of each displayed character of a line.
    fn styles_of(theme: &Theme, laid: &Laid, ground: Rgb) -> Vec<Style> {
        let count = laid.starts.len() - 1;
        let mut styles = vec![Style::new(theme.text, ground); count];
        for span in &laid.shown.spans {
            let (from, to) = (laid.char_at(span.range.start), laid.char_at(span.range.end));
            for style in &mut styles[from.min(count)..to.min(count)] {
                style.fg = theme.tone(span.style.tone);
                style.bold = span.style.bold;
                style.italic = span.style.italic;
            }
        }
        let within = |bytes: &Range<usize>| {
            laid.char_at(bytes.start).min(count)..laid.char_at(bytes.end).min(count)
        };
        for bytes in &laid.shown.code {
            for style in &mut styles[within(bytes)] {
                style.bg = theme.code_background;
            }
        }
        for (bytes, color) in &laid.shown.labels {
            for style in &mut styles[within(bytes)] {
                style.bg = theme.label(*color).1;
            }
        }
        for bytes in &laid.shown.struck {
            for style in &mut styles[within(bytes)] {
                style.struck = true;
            }
        }
        styles
    }

    /// Draws the laid-out pane: its lines, decorations, marks and cursor.
    fn draw_pane(&mut self, editor: &Editor, showing: &Showing<'_>, shared: Shared<'_>) {
        let theme = self.theme.clone();
        let keys = showing.keys;
        let (left, width) = (self.pane.body_left, self.pane.text_width);
        let (pane_left, pane_right) = (self.pane.left, self.pane.right);
        let (top, rows) = (self.body_top, self.body_rows);
        let (cursor_line, cursor_col) = editor.line_col();
        let written = written_lines(editor.rope());
        let visual = keys && matches!(editor.mode(), Mode::Visual | Mode::VisualLine);
        let typst_note = showing.path.ends_with(".typ");
        // `edge` and `far` are the cells beside the text that the line
        // background covers, and `edge` holds marks.
        let edge = left.saturating_sub(1).max(pane_left);
        let far = (left + width + 1).min(pane_right);

        let lines = std::mem::take(&mut self.pane.lines);
        for laid in &lines {
            let kind = laid.shown.kind;
            let rendered = laid.shown.map.is_some();
            // Code has its own background, and the cursor line has a faint band
            // in the focused pane.
            let ground = match kind {
                LineKind::Code | LineKind::Fence => theme.code_background,
                _ if keys && !visual && laid.is_line() && laid.line == cursor_line => {
                    theme.current_line
                }
                _ => theme.background,
            };
            let styles = Self::styles_of(&theme, laid, ground);
            let chars: Vec<char> = laid.shown.text.chars().collect();
            let mut from = laid.top;
            for (index, found) in laid.rows.iter().enumerate() {
                let cells = from..from + found.tall();
                let text_row = from + found.above;
                from = cells.end;
                for row in cells {
                    let Some(y) = self.pane.on_screen(row, top, rows) else {
                        continue;
                    };
                    if ground != theme.background {
                        self.grid
                            .fill((edge, y), (far, y + 1), Style::new(theme.text, ground));
                    }
                    // Code output and quotations get a bar down the left side.
                    let barred = kind == LineKind::Printed || (kind == LineKind::Quote && rendered);
                    if barred && edge < left {
                        let bar = Style::new(theme.rule, ground);
                        self.grid.set(edge, y, '\u{258e}', bar);
                    }
                    if let What::Room { panel, .. } = &laid.what {
                        let panel_style = Style::new(theme.text, theme.panel);
                        let (from, to) = (left + panel.start, (left + panel.end).min(pane_right));
                        self.grid.fill((from, y), (to, y + 1), panel_style);
                    }
                }
                let Some(y) = self.pane.on_screen(text_row, top, rows) else {
                    continue;
                };
                if kind == LineKind::Rule && rendered {
                    let rule = Style::new(theme.rule, ground);
                    for x in left..(left + width).min(pane_right) {
                        self.grid.set(x, y, '\u{2500}', rule);
                    }
                }
                if let What::Room {
                    message: Some((said, ink)),
                    ..
                } = &laid.what
                    && let Some(text) = said.get(index)
                {
                    let style = Style::new(*ink, theme.panel);
                    self.grid.put(left + 1, y, text, style, pane_right);
                }
                for at in found.chars.clone() {
                    let (place, c) = (laid.places[at], chars[at]);
                    let x = left + place.x;
                    // Text past the edge stays hidden.
                    if place.x + place.wide > width || x + place.wide > pane_right {
                        continue;
                    }
                    match (c, place.wide) {
                        ('\t', _) => {
                            self.grid.fill((x, y), (x + place.wide, y + 1), styles[at]);
                        }
                        // A zero-width mark goes on the previous character, and
                        // control characters are not sent to the terminal.
                        (_, 0) if c.is_control() => {}
                        (_, 0) => self.mark(x, y, c),
                        // Picture space uses no-break spaces, which the wrap
                        // does not break at.
                        ('\u{a0}', _) => {
                            self.grid.set(x, y, ' ', styles[at]);
                        }
                        _ => {
                            self.grid.set(x, y, c, styles[at]);
                        }
                    }
                }
                if let (Some(bytes), LineKind::Task { checked }) = (&laid.shown.checkbox, kind) {
                    let at = laid.char_at(bytes.start);
                    if found.chars.contains(&at) {
                        let (mark, ink) = match checked {
                            true => ('\u{25a3}', theme.accent),
                            false => ('\u{25a1}', theme.dim),
                        };
                        let x = left + laid.places[at].x;
                        self.grid.set(x, y, mark, Style::new(ink, ground));
                    }
                }
                // Number only the first row of a line, and skip folded lines
                // and the empty line after the last newline.
                let numbered = self.numbers != Numbers::Off
                    && index == 0
                    && laid.is_line()
                    && laid.line < written;
                if numbered {
                    let here = laid.line == cursor_line;
                    let text = match self.numbers {
                        Numbers::Relative if !here => laid.line.abs_diff(cursor_line).to_string(),
                        _ => (laid.line + 1).to_string(),
                    };
                    let ink = match here {
                        true => theme.text,
                        false => theme.dim,
                    };
                    // Line numbers are right-aligned, one cell left of the text
                    // edge.
                    let end = left.saturating_sub(1);
                    if let Some(x) = end.checked_sub(text.len()).filter(|x| *x >= pane_left) {
                        let style = Style::new(ink, theme.background);
                        self.grid.put(x, y, &text, style, end);
                    }
                }
            }
            // A margin bar marks lines that another writer changed recently.
            let theirs = |(first, last): &(usize, usize)| (*first..=*last).contains(&laid.line);
            if laid.is_line() && showing.others.iter().any(theirs) && edge < left {
                for row in laid.top..laid.top + laid.tall() {
                    if let Some(y) = self.pane.on_screen(row, top, rows) {
                        let bar = Style::new(theme.mode_visual, ground);
                        self.grid.set(edge, y, '\u{258e}', bar);
                    }
                }
            }
        }
        self.pane.lines = lines;
        self.draw_pictures();

        // Mark misspelled words, except the word under edit.
        if let Some(speller) = shared.spelling.filter(|_| !typst_note) {
            let typing = match keys {
                true => (editor.mode() == Mode::Insert).then_some((cursor_line, cursor_col)),
                false => showing.typing,
            };
            self.mark_spelling(speller, typing);
        }
        self.mark_problems(showing.problems);

        let last_shown = self.pane.last_line().unwrap_or(self.pane.top_line);
        for (start, end) in editor.highlights(self.pane.top_line, last_shown) {
            self.paint_range(editor, start, end, theme.search_match, false);
        }
        if let Some((start, end)) = editor.selection().filter(|_| keys) {
            self.paint_range(editor, start, end, theme.selection, true);
        }

        let Some(caret) = self.pane.caret(cursor_line, cursor_col) else {
            return;
        };
        let Some(y) = self.pane.on_screen(caret.row, top, rows) else {
            return;
        };
        let x = (left + caret.x).min(pane_right.saturating_sub(1));
        // The unfocused pane shows a faint cursor, which marks the position
        // without input focus.
        if !keys {
            let faint = theme.cursor.mixed(theme.background, 0.4);
            self.grid.ground(x, y, faint);
            return;
        }
        // When an agent or a list has focus, the note shows no cursor.
        if editor.prompt().is_none() && !shared.covered && !shared.elsewhere {
            let shape = match (editor.mode(), editor.replacing()) {
                (Mode::Insert, true) => Shape::Underline,
                (Mode::Insert, false) => Shape::Bar,
                _ => Shape::Block,
            };
            self.cursor = Some(Cursor { x, y, shape });
        }
    }

    /// Puts a zero-width mark on the character that ends before cell `x`.
    fn mark(&mut self, x: usize, y: usize, mark: char) {
        let Some(before) = x.checked_sub(1) else {
            return;
        };
        let lead = match self.grid.cell(before, y).map(|cell| cell.ch) {
            Some(crate::grid::Cell::REST) => before.saturating_sub(1),
            _ => before,
        };
        if let Some(cell) = self.grid.cell_mut(lead, y) {
            let mut marks = cell.more.take().map_or(String::new(), String::from);
            marks.push(mark);
            cell.more = Some(marks.into_boxed_str());
        }
    }

    /// Places the pictures of the laid-out lines that are in view.
    fn draw_pictures(&mut self) {
        let (left, top, rows) = (self.pane.body_left, self.body_top, self.body_rows);
        let (cell_wide, cell_tall) = (self.cell.0 as i64, self.cell.1 as i64);
        let lift = self.pane.lift as isize;
        let clip = (top, top + rows);
        let mut wanted = Vec::new();
        for laid in &self.pane.lines {
            for spot in &laid.spots {
                let (wide, tall) = (spot.picture.width as i64, spot.picture.height as i64);
                // Compute the whole cells that the picture touches, and its
                // pixel offset in them.
                let cells_x = spot.x.div_euclid(cell_wide)
                    ..(spot.x + wide + cell_wide - 1).div_euclid(cell_wide);
                let cells_y = spot.y.div_euclid(cell_tall)
                    ..(spot.y + tall + cell_tall - 1).div_euclid(cell_tall);
                let size = (
                    (cells_x.end - cells_x.start).max(1) as usize,
                    (cells_y.end - cells_y.start).max(1) as usize,
                );
                let at = (
                    spot.x - cells_x.start * cell_wide,
                    spot.y - cells_y.start * cell_tall,
                );
                let x = left as i64 + cells_x.start;
                let down = laid.text_row(spot.row) as isize - lift + cells_y.start as isize;
                if x < self.pane.left as i64 || x as usize + size.0 > self.pane.right {
                    continue;
                }
                wanted.push((
                    spot.picture.clone(),
                    size,
                    at,
                    spot.ground,
                    x as usize,
                    down,
                ));
            }
        }
        for (picture, size, at, ground, x, down) in wanted {
            // Skip a picture with no part in view.
            let y = top as isize + down;
            if y >= clip.1 as isize || y + size.1 as isize <= clip.0 as isize {
                continue;
            }
            // Use the background colour that the terminal shows for those
            // cells.
            let ground = self.depth.shown(ground);
            let canvas = self.canvases.canvas(&picture, size, self.cell, at, ground);
            let placement = Placement {
                rows: 0..canvas.rows,
                canvas,
                x,
                y: 0,
            };
            self.show_picture(placement, y, clip);
        }
    }

    /// Returns the screen cells of a range of displayed characters: column, row
    /// and width.
    fn cells_of(&self, laid: &Laid, chars: Range<usize>) -> Cells {
        let (left, width) = (self.pane.body_left, self.pane.text_width);
        let mut cells = Vec::new();
        for at in chars.start..chars.end.min(laid.places.len()) {
            let place = laid.places[at];
            let seen = self
                .pane
                .on_screen(laid.text_row(place.row), self.body_top, self.body_rows);
            if let Some(y) = seen.filter(|_| place.x + place.wide <= width) {
                cells.push((left + place.x, y, place.wide));
            }
        }
        cells
    }

    /// Underlines each misspelled word on screen. `typing` is the insert
    /// position, where an unfinished word stays unmarked.
    fn mark_spelling(&mut self, speller: &Speller, typing: Option<(usize, usize)>) {
        let ink = self.theme.misspelled;
        let mut marks = Vec::new();
        for laid in self.pane.lines.iter().filter(|laid| laid.is_line()) {
            let typed = typing
                .filter(|(line, _)| *line == laid.line)
                .map(|(_, column)| {
                    laid.starts[laid.display_index(column).min(laid.starts.len() - 1)]
                });
            for word in speller.misspelled(&laid.shown) {
                if typed.is_some_and(|at| (word.start..=word.end).contains(&at)) {
                    continue;
                }
                let chars = laid.char_at(word.start)..laid.char_at(word.end);
                marks.extend(self.cells_of(laid, chars));
            }
        }
        self.underline(&marks, Underline::Curly, ink);
    }

    /// Underlines each problem on screen: errors in one colour, warnings in
    /// another.
    fn mark_problems(&mut self, problems: &[Problem]) {
        let (wrong, doubtful) = (self.theme.error, self.theme.warning);
        let mut marks: Vec<(Cells, Rgb)> = Vec::new();
        for laid in self.pane.lines.iter().filter(|laid| laid.is_line()) {
            // A mark covers at least one cell, because a problem can be at the
            // end of a line.
            let shown = |columns: Range<usize>| {
                let chars = laid.shown.display_columns(columns)?;
                let chars = chars.start..chars.end.max(chars.start + 1);
                Some(self.cells_of(laid, chars))
            };
            for problem in problems.iter().filter(|problem| problem.line == laid.line) {
                let ink = match problem.warning {
                    true => doubtful,
                    false => wrong,
                };
                let cells = shown(problem.columns.clone());
                // At the end of a line, the mark goes under the last character.
                let cells = cells.filter(|cells| !cells.is_empty()).or_else(|| {
                    let last = laid.places.len().checked_sub(1)?;
                    Some(self.cells_of(laid, last..last + 1))
                });
                marks.extend(cells.map(|cells| (cells, ink)));
            }
            // Mark math, pictures and Typst that failed to typeset, at their
            // source.
            for embed in &laid.shown.embeds {
                if self.graphics == Graphics::None {
                    continue;
                }
                let made = self.renderer.piece(&self.piece(&embed.piece), &self.look());
                if matches!(made, Some(Outcome::Failed(_)))
                    && let Some(cells) = shown(embed.source.clone())
                {
                    marks.push((cells, wrong));
                }
            }
        }
        for (cells, ink) in marks {
            self.underline(&cells, Underline::Line, ink);
        }
    }

    /// Underlines `cells` in colour `ink`.
    fn underline(&mut self, cells: &[(usize, usize, usize)], line: Underline, ink: Rgb) {
        for (x, y, _) in cells {
            if let Some(cell) = self.grid.cell_mut(*x, *y) {
                cell.style.underline = line;
                cell.style.under = Some(ink);
            }
        }
    }

    /// Paints a background on a text range for a selection or a search match.
    /// With `whole_lines`, empty lines and picture lines also show selection.
    fn paint_range(
        &mut self,
        editor: &Editor,
        start: usize,
        end: usize,
        ink: Rgb,
        whole_lines: bool,
    ) {
        let rope = editor.rope();
        let locate = |pos: usize| {
            let line = rope.char_to_line(pos.min(rope.len_chars()));
            (line, pos - line_start(rope, line))
        };
        let (start_line, start_col) = locate(start);
        let (end_line, end_col) = locate(end);
        let (left, width) = (self.pane.body_left, self.pane.text_width);
        let mut cells: Vec<(usize, usize, usize)> = Vec::new();
        for laid in self.pane.lines.iter().filter(|laid| laid.is_line()) {
            if laid.line < start_line || laid.line > end_line {
                continue;
            }
            // A match entirely inside hidden markup has nothing to show.
            let hidden = start_line == end_line
                && end_col > start_col
                && laid.shown.display_columns(start_col..end_col).is_none();
            if hidden {
                continue;
            }
            // A picture that stands for a whole block is selected whole.
            if whole_lines && matches!(laid.shown.kind, LineKind::Picture { .. }) {
                for row in laid.top..laid.top + laid.tall() {
                    if let Some(y) = self.pane.on_screen(row, self.body_top, self.body_rows) {
                        cells.push((left, y, width));
                    }
                }
                continue;
            }
            // Only the first and last lines are partly covered.
            let from = match laid.line == start_line {
                true => laid.display_index(start_col),
                false => 0,
            };
            let to = match laid.line == end_line {
                true => laid.display_index(end_col),
                false => laid.places.len(),
            };
            let found = self.cells_of(laid, from..to);
            // Mark an empty line in the selection with one cell.
            if whole_lines && found.is_empty() && laid.places.is_empty() && laid.line < end_line {
                let first = laid.rows.first().map(|_| laid.text_row(0));
                let seen =
                    first.and_then(|row| self.pane.on_screen(row, self.body_top, self.body_rows));
                cells.extend(seen.map(|y| (left, y, 1)));
            }
            cells.extend(found);
        }
        let right = self.pane.right;
        for (x, y, wide) in cells {
            for x in x..(x + wide.max(1)).min(right) {
                self.grid.ground(x, y, ink);
            }
        }
    }

    /// Returns the screen cell of the cursor at a column of a line in the
    /// focused pane, for the completion list.
    pub(super) fn cell_at(&self, line: usize, column: usize) -> Option<(usize, usize)> {
        let caret = self.pane.caret(line, column)?;
        let y = self
            .pane
            .on_screen(caret.row, self.body_top, self.body_rows)?;
        Some((self.pane.body_left + caret.x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows_of(text: &str, width: usize) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let (_, rows) = set_out(text, width, true);
        rows.iter()
            .map(|row| chars[row.chars.clone()].iter().collect())
            .collect()
    }

    #[test]
    fn a_long_line_is_broken_at_spaces_and_a_long_word_within_itself() {
        assert_eq!(rows_of("one two three", 8), ["one two ", "three"]);
        assert_eq!(rows_of("one two three", 7), ["one two ", "three"]);
        assert_eq!(rows_of("one two three", 6), ["one ", "two ", "three"]);
        assert_eq!(rows_of("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(rows_of("ab cdefghij", 4), ["ab ", "cdef", "ghij"]);
        assert_eq!(rows_of("", 4), [""]);
        // A wide character takes two cells and never splits.
        assert_eq!(
            rows_of("\u{4e2d}\u{6587}\u{5b57}\u{7b26}\u{5bbd}", 5),
            ["\u{4e2d}\u{6587}", "\u{5b57}\u{7b26}", "\u{5bbd}"]
        );
        let (places, rows) = set_out("a\u{4e2d}b cd", 4, true);
        let seen: Vec<(usize, usize, usize)> = places
            .iter()
            .map(|place| (place.row, place.x, place.wide))
            .collect();
        assert_eq!(
            seen,
            [
                (0, 0, 1),
                (0, 1, 2),
                (0, 3, 1),
                (0, 4, 1),
                (1, 0, 1),
                (1, 1, 1)
            ]
        );
        assert_eq!(rows.len(), 2);
        // No-break spaces mark picture space, which moves to the next row
        // whole.
        assert_eq!(
            rows_of("ab \u{a0}\u{a0}\u{a0} c", 5),
            ["ab ", "\u{a0}\u{a0}\u{a0} c"]
        );
        let (_, rows) = set_out("| a | b | c |", 4, false);
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn math_in_a_line_has_as_few_rows_as_hold_it_and_sits_near_the_baseline() {
        // The cell is 20 pixels tall, with the text baseline 16 pixels down.
        assert_eq!(seat(18, 14, 16, 20), (0, 0, 2));
        assert_eq!(seat(20, 18, 16, 20), (0, 0, 0));
        assert_eq!(seat(12, 4, 16, 20), (0, 0, 8));
        assert_eq!(seat(30, 26, 16, 20), (1, 0, -10));
        assert_eq!(seat(30, 12, 16, 20), (0, 1, 4));
        assert_eq!(seat(50, 28, 16, 20), (1, 1, -12));
    }
}
