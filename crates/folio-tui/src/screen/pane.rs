//! A note in a pane of the screen: its lines set out in rows of cells from
//! where the view is, what is drawn around them, and the cursor.

use std::{ops::Range, sync::Arc};

use folio_app::{
    Numbers, Output, Speller,
    check::Problem,
    markdown::{self, Block, LineKind, Tone, Typeset},
};
use folio_core::Anchor;
use folio_editor::{Editor, Mode, Scroll, line_end, line_start};
use folio_typst::{MathSyntax, Outcome, Picture};

use super::{Cursor, MAX_COLUMNS, SHOWN_ROWS, Screen, Shape, syntax, wrapped, written_lines};
use crate::{
    colour::Rgb,
    grid::{Style, Underline, columns},
    palette::Theme,
    pictures::{Graphics, Placement},
};

/// What both panes of a frame are laid out with.
#[derive(Clone, Copy)]
pub(super) struct Shared<'a> {
    pub rendered: bool,
    pub spelling: Option<&'a Speller>,
    /// A menu or list is up over the note.
    pub covered: bool,
    /// The keys are somewhere other than a note: an agent has them.
    pub elsewhere: bool,
}

/// A note as a pane is to show it.
pub(super) struct Showing<'a> {
    pub path: &'a str,
    pub typst_math: bool,
    pub others: &'a [(usize, usize)],
    pub problems: &'a [Problem],
    pub outputs: &'a [Output],
    /// Whether this is the pane that has the keys.
    pub keys: bool,
    /// Where text is being typed in the note, if it is being typed from
    /// the other pane: the line, and the column.
    pub typing: Option<(usize, usize)>,
}

/// What a note is laid out from, apart from its text.
#[derive(Clone, Copy)]
struct Shown<'a> {
    path: &'a str,
    rendered: bool,
    outputs: &'a [Output],
}

/// Where a displayed character is: which row of its line, how many cells
/// from the left edge of the text, and how many cells it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub row: usize,
    pub x: usize,
    pub wide: usize,
}

/// A row of a line. Its text is on one row of cells; a picture in it may
/// stand taller than that, and is given rows above and below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RowBox {
    pub above: usize,
    pub below: usize,
    /// The displayed characters that are on it.
    pub chars: Range<usize>,
}

impl RowBox {
    fn tall(&self) -> usize {
        self.above + 1 + self.below
    }
}

/// What a laid-out line is of.
enum What {
    /// A line of the note.
    Line,
    /// Something shown under a line that is not in the note: what code
    /// printed, or a picture it made.
    Under,
    /// Room made under a piece that is being edited, for the picture of
    /// that piece (or why it has none, a row to a line of it, and in which
    /// colour): the cells of it, from the left edge of the text.
    Room {
        message: Option<(Vec<String>, Rgb)>,
        panel: Range<usize>,
    },
}

/// A picture in a laid-out line: which of its rows it is on, and where its
/// top left corner is, in pixels from the left edge of the text and from
/// the top of the cells that row's text is in.
struct Spot {
    picture: Arc<Picture>,
    row: usize,
    x: i64,
    y: i64,
    ground: Rgb,
}

/// A line set out in rows of cells.
struct Laid {
    /// The line of the note it is; or, for what is not one, the line it
    /// is under.
    line: usize,
    what: What,
    shown: markdown::Line,
    /// The byte each displayed character starts at, and where the text
    /// ends.
    starts: Vec<usize>,
    places: Vec<Place>,
    rows: Vec<RowBox>,
    spots: Vec<Spot>,
    /// How many rows of cells are above it, from the first line laid out.
    top: usize,
}

impl Laid {
    fn tall(&self) -> usize {
        self.rows.iter().map(RowBox::tall).sum()
    }

    /// The row of cells that the text of one of its rows is on, counted
    /// from the first line laid out.
    fn text_row(&self, row: usize) -> usize {
        let above: usize = self.rows[..row].iter().map(RowBox::tall).sum();
        self.top + above + self.rows[row].above
    }

    /// Which displayed character a byte of the displayed text is in.
    fn char_at(&self, byte: usize) -> usize {
        self.starts
            .partition_point(|start| *start < byte)
            .min(self.starts.len().saturating_sub(1))
    }

    /// The displayed character that shows a column of the source, or the
    /// next shown one after it.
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

/// Cells of the screen that some characters are in: for each character,
/// the cell it starts at, its row, and how many cells it takes.
type Cells = Vec<(usize, usize, usize)>;

/// Where the cursor is among the rows laid out.
#[derive(Debug, Clone, Copy)]
struct Caret {
    /// Cells from the left edge of the text.
    x: usize,
    /// The row of cells it is on, and the first and the one past the last
    /// of the rows its row of text has, counted from the first line laid
    /// out.
    row: usize,
    top: usize,
    foot: usize,
}

/// A note as one pane of the screen shows it: where the view is in it,
/// its lines laid out, and where that is on screen. A screen has one, or
/// two side by side.
#[derive(Default)]
pub(super) struct Pane {
    /// The pane's own stretch of the screen, from its left edge to its
    /// right.
    pub left: usize,
    pub right: usize,
    /// First line of the note on screen.
    pub top_line: usize,
    /// How many rows of that line (and of what is under it) are above the
    /// top of the view: a line may be many rows tall, wrapped or with a
    /// picture in it, and the view is not held to whole lines. And the
    /// note it is so for.
    pub lift: usize,
    pub lift_of: String,
    /// How many rows the wheel has still to move the view, down the note.
    pub wheel: isize,
    /// The cursor and text for which the wheel left the cursor out of
    /// sight, there being no line wholly in view to put it on: the view
    /// stays where the wheel put it until one of them changes.
    adrift: Option<(usize, u64)>,
    /// For the pane that has not got the keys: the text its first line was
    /// the first line of, and a marker on that line. What is typed in the
    /// other pane, above here in the same note, moves the lines down the
    /// note and not down the pane, as in Vim.
    held: Option<(u64, Anchor)>,
    lines: Vec<Laid>,
    /// The block state at `top_line`, so that a frame of a long note does
    /// not read everything above again.
    block_at_top: Option<(String, u64, usize, Block)>,
    /// How the note being shown writes its math, and where in the vault it
    /// is.
    pub math: MathSyntax,
    pub folder: String,
    /// The last picture shown of a piece being edited, and which piece (the
    /// note, its first line, and where in the line it starts): shown until
    /// the picture of what it has become is made.
    last_preview: Option<((String, usize, usize), Arc<Picture>)>,
    /// Where the text starts across the screen, and how wide it is.
    pub body_left: usize,
    pub text_width: usize,
}

impl Pane {
    /// The laid-out line that is a line of the note.
    fn find(&self, line: usize) -> Option<&Laid> {
        self.lines
            .iter()
            .find(|laid| laid.is_line() && laid.line == line)
    }

    /// Where the cursor is, at a column of a line of the note.
    fn caret(&self, line: usize, column: usize) -> Option<Caret> {
        let laid = self.find(line)?;
        let at = laid.display_index(column);
        let (row, x) = match (laid.places.get(at), laid.places.last()) {
            (Some(place), _) => (place.row, place.x),
            // Past the end of what is shown: after its last character.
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

    /// The last line of the note that is laid out.
    pub fn last_line(&self) -> Option<usize> {
        let lines = self.lines.iter().rev();
        lines
            .filter(|laid| laid.is_line())
            .map(|laid| laid.line)
            .next()
    }

    /// The row of the screen that a laid-out row of cells is on, if it is
    /// on one.
    fn on_screen(&self, row: usize, top: usize, rows: usize) -> Option<usize> {
        let down = row.checked_sub(self.lift)?;
        (down < rows).then_some(top + down)
    }

    /// What of the note is at a cell of the screen: the line, the column of
    /// its source, and whether that is the box of a task. `top` is the row
    /// of the screen the note starts at.
    pub fn at(&self, x: usize, y: usize, top: usize) -> Option<(usize, usize, bool)> {
        let row = y.checked_sub(top)? + self.lift;
        let across = x.saturating_sub(self.body_left);
        let laid = self
            .lines
            .iter()
            .find(|laid| (laid.top..laid.top + laid.tall()).contains(&row))?;
        // A click on a row that is not a line of the note (the room under
        // a piece, what code printed) is a click on the line it is under.
        if !laid.is_line() {
            return Some((laid.line, 0, false));
        }
        let mut from = laid.top;
        let found = laid.rows.iter().find(|found| {
            let here = (from..from + found.tall()).contains(&row);
            from += found.tall();
            here
        })?;
        // The character there; or, past the end of the line, the place
        // after its last. (Past the end of a row that the line goes on
        // from, the last character of the row.)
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

    /// The first row of the screen a line of the note is on, and how many
    /// rows of the screen it has: nothing, if none of it is in view.
    pub fn rows_of_line(&self, line: usize, top: usize, rows: usize) -> Option<(usize, usize)> {
        let laid = self.find(line)?;
        let seen: Vec<usize> = (laid.top..laid.top + laid.tall())
            .filter_map(|row| self.on_screen(row, top, rows))
            .collect();
        Some((*seen.first()?, seen.len()))
    }
}

/// Set a line of text out in rows of no more than `width` cells: broken at
/// a space where there is one, and within a word where the word is longer
/// than a row. A table's row is never broken (`breaks` is not set): what
/// does not fit is cut off.
pub(super) fn set_out(text: &str, width: usize, breaks: bool) -> (Vec<Place>, Vec<RowBox>) {
    let chars: Vec<char> = text.chars().collect();
    let mut places: Vec<Place> = Vec::with_capacity(chars.len());
    let mut rows: Vec<RowBox> = Vec::new();
    // Where the row being filled starts, how far along it is, and the
    // character that would start the next row if it were broken at the
    // last space.
    let (mut start, mut x, mut after_space) = (0, 0, None);
    let mut joined = false;
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        let cells = match c {
            // To the next of the places that are eight cells apart.
            '\t' => 8 - x % 8,
            _ if joined => 0,
            _ => columns(c),
        };
        // (A space at the end of a row hangs over the edge, unseen, rather
        // than start the next row.)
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
            // What came after the space goes to the new row with it.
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

/// Where a picture that sits in a line of text goes, down the rows of
/// cells. It is given as few rows as hold it, a row of text being all the
/// room a terminal has to spare; and of the places it can have in them,
/// the one that puts its baseline nearest the text's. `tall` is how tall
/// it is and `baseline` how far down it its baseline is, `base` how far
/// down a cell the text's baseline is, and `cell` how tall a cell is, all
/// in pixels. Returns how many rows of cells it has above the text's own
/// and below it, and where its top is from the top of the text's row.
fn seat(tall: i64, baseline: i64, base: i64, cell: i64) -> (usize, usize, i64) {
    let rows = ((tall + cell - 1) / cell).max(1);
    let spare = rows * cell - tall;
    // Which of its rows the text is on, where its top is from the top of
    // the first of them, and how far its baseline is from the text's.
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

/// The row made under a piece being edited: nothing of the note's is on it.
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

/// A line of what code printed, shown under the code without being a line
/// of the note.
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

/// A row for a picture that code made, shown in the same way.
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
        kind: match heading {
            true => LineKind::Heading(level as u8),
            false => LineKind::Text,
        },
        map: None,
        ..room_line()
    }
}

/// What is said where a Typst package is waited for.
fn fetching(package: &str) -> String {
    format!("Fetching {package}\u{2026}")
}

impl Screen {
    /// Lay a note out in the pane whose turn it is, which is `self.pane`
    /// for as long as this takes: its text from where its view is, moved
    /// as far as was asked and as its cursor needs; what is drawn around
    /// the text; and its cursor.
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

        // Line numbers get a margin as wide as the last line's number.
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

        // What a command asked the view to move by is the wheel's to see
        // to, in the pane the keys are in now.
        if keys {
            self.pane.wheel += std::mem::take(&mut self.pending_rows);
        }
        let last_line = editor.rope().len_lines() - 1;
        // The pane without the keys stays on the text it was showing: if
        // the note has changed since (what is typed in the other pane is
        // typed in this note too, where both show it), the line that was
        // first in view is found again, wherever it is now.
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
        // Another note, or this one somewhere else, starts at the top of a
        // line and stays where it is put.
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

        // The cursor's line put at the top, the middle or the foot of the
        // view. It is put at the top, and the view then taken up the note
        // by as much room as is wanted above it: measured, since a line
        // may be several rows tall, or have a picture in it. The view ends
        // on the start of a line, as it does in Vim. (It is asked of the
        // pane with the keys.)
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
                // Part of a line showing at the top: in the middle, the
                // whole of that line is shown; at the foot, none of it, or
                // the cursor's line would be cut off.
                if self.pane.lift > 0 && asked == Some(Scroll::Bottom) {
                    self.pane.top_line = (self.pane.top_line + 1).min(cursor_line);
                }
                self.pane.lift = 0;
            }
        }

        // What the wheel asked for. The cursor is taken along.
        if self.pane.wheel != 0 {
            let by = std::mem::take(&mut self.pane.wheel);
            self.shift(editor, shown, by);
            self.take_cursor_along(editor, shown);
        }

        // Then just far enough for the cursor to be in view, and no
        // further: by the row, not by the line, since a line with a
        // picture in it can be most of the screen tall.
        let (cursor_line, cursor_col) = editor.line_col();
        if self.pane.adrift != Some((editor.cursor(), editor.revision())) {
            self.pane.adrift = None;
            for _ in 0..rows + 4 {
                match self.out_of_view(editor, shown, cursor_line, cursor_col) {
                    // Not among the lines laid out: straight to where it is.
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
        // The editor is told how many of the note's lines are in view, for
        // the keys that go by that (`H`, `M`, `L`, a page up or down): the
        // lines that are wholly in view, not how many rows of text would
        // fit, since a wrapped line or a picture takes several.
        let foot = self.pane.lift + rows;
        let whole = self.pane.lines.iter().filter(|laid| laid.is_line());
        let in_view = whole
            .take_while(|laid| laid.top + laid.tall() <= foot)
            .count();
        editor.set_view(self.pane.top_line, in_view.clamp(1, rows.max(1)));

        self.draw_pane(editor, &showing, shared);

        // Where this pane's first line is, to find it by if the note
        // changes under a pane that has not got the keys.
        let rope = editor.rope();
        let first = line_start(rope, self.pane.top_line.min(last_line));
        self.pane.held = editor.anchor(first).map(|first| (editor.revision(), first));
    }

    /// Lay out the lines that may be in view, from the pane's first line.
    fn build(&mut self, editor: &Editor, shown: Shown<'_>) {
        let total = editor.rope().len_lines();
        self.pane.top_line = self.pane.top_line.min(total - 1);
        let first = self.pane.top_line;
        let rows = self.body_rows;
        // Lines folded away into a picture take no room, and more lines
        // may be wanted than the height suggests: more are laid out until
        // the view is full.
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

    /// Set out some lines of the note, and what goes under them that is
    /// not in the note. `kept` says that these are the lines of the view,
    /// whose place in the note's blocks is worth remembering.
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

        // What block the first line is in (a code block, the front matter)
        // depends on every line above it: read from the top of the note,
        // or from where the view was last known to be, if that is above.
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
            // A piece has a picture once the renderer has made one; in a
            // line of text it takes as many cells as it is wide.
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

            // The piece the cursor is in is shown as written, so its
            // picture gets rows of its own right under it: in the flow of
            // the text, where it covers nothing.
            if let Some((typeset, first_line, last_line)) = &under_cursor
                && *last_line == line
            {
                // Which piece this is, for showing its last picture while
                // the next is being made: typing in it changes what it
                // says, not where it starts.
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

            // What code printed that is only shown goes under its block.
            for output in shown.outputs.iter().filter(|output| output.after == line) {
                let printed: Vec<&str> = output.text.lines().collect();
                let kept = match printed.len() > SHOWN_ROWS {
                    true => SHOWN_ROWS - 1,
                    false => printed.len(),
                };
                let more = (printed.len() > kept).then(|| {
                    let more = printed.len() - kept;
                    format!("\u{2026} {more} more lines")
                });
                let texts = printed[..kept].iter().map(|text| (*text).to_owned());
                for text in texts.chain(more) {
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

    /// Set one line out in rows.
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
            // A line folded into the picture above it has no rows; nor
            // have the fences of front matter, once rendered.
            LineKind::Collapsed => {}
            LineKind::FrontFence if hide => {}
            // A picture with the line to itself: math in the middle of
            // the column, anything else from its left edge.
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
                    // (In the middle of the rows it has, down them.)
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
                // Math and pictures within the line: each in the room left
                // for it, on the row its room starts on, as near the
                // baseline of the text as the rows of cells allow. One
                // that stands taller than a row of text is given rows
                // above and below.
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
                        // (What has none is set half above the middle of
                        // the text and half below.)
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

    /// The room under a piece that is being edited: its picture, or why it
    /// has none. Nothing, where there is nothing to show yet.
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
                // (No wider than the text, as it is when it is not being
                // edited.)
                let fitted = self.fitted(typeset, picture);
                self.pane.last_preview = Some((which, fitted.clone()));
                (Some(fitted), None)
            }
            Some(Outcome::Failed(why)) => (None, Some((why.to_string(), self.theme.warning))),
            // (Waiting for a package is not something wrong with it.)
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

    /// How many rows a line of the note has, with what is under it.
    fn group_tall(&mut self, editor: &Editor, shown: Shown<'_>, line: usize) -> usize {
        let laid = self.lay(editor, shown, line..line + 1, false);
        laid.iter().map(Laid::tall).sum()
    }

    /// Move the view by so many rows: down the note if more than nothing,
    /// up it if less, and no further than the note goes. Returns how far
    /// it moved.
    fn shift(&mut self, editor: &Editor, shown: Shown<'_>, by: isize) -> isize {
        let last = editor.rope().len_lines() - 1;
        let mut lift = self.pane.lift as isize + by;
        // What could not be moved, there being no more note.
        let mut short = 0;
        // Up: past the lines above, each as tall as it is.
        while lift < 0 {
            if self.pane.top_line == 0 {
                (short, lift) = (lift, 0);
                break;
            }
            self.pane.top_line -= 1;
            lift += self.group_tall(editor, shown, self.pane.top_line) as isize;
        }
        // Down: the lines that are wholly above the top of the view now
        // are passed. The last line is not scrolled past.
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

    /// How far the view has to move, in rows down the note, for the cursor
    /// to be in it: nothing if it is. If the cursor is in a piece whose
    /// picture is under it, far enough for the picture too, where there is
    /// room for both. Nothing can be said (`None`) if the cursor's line is
    /// not among those laid out.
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
        // (The room under the cursor's piece goes with it.)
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
        // (Never so far that the cursor's own row goes off the top.)
        let over = (foot as isize - (lift + self.body_rows) as isize).max(0);
        Some(over.min(caret.top as isize - lift as isize))
    }

    /// After the wheel has moved the view: keep the cursor on a line that
    /// is wholly in it. Where there is no such line (one row is taller
    /// than the screen), the cursor is left, and the view with it.
    fn take_cursor_along(&mut self, editor: &mut Editor, shown: Shown<'_>) {
        self.build(editor, shown);
        let (top, foot) = (self.pane.lift, self.pane.lift + self.body_rows);
        // Each line of the note laid out, from its first row to the foot
        // of what is under it.
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        for laid in &self.pane.lines {
            let end = laid.top + laid.tall();
            match spans.last_mut() {
                Some((line, _, to)) if *line == laid.line => *to = end,
                _ if laid.is_line() => spans.push((laid.line, laid.top, end)),
                _ => {}
            }
        }
        // (A line with no rows, folded away, is not one to be left on.)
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

    /// How each displayed character of a line is drawn.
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

    /// Draw the pane that was laid out: its lines, what is drawn around
    /// them, what is marked in them, and its cursor.
    fn draw_pane(&mut self, editor: &Editor, showing: &Showing<'_>, shared: Shared<'_>) {
        let theme = self.theme.clone();
        let keys = showing.keys;
        let (left, width) = (self.pane.body_left, self.pane.text_width);
        let (pane_left, pane_right) = (self.pane.left, self.pane.right);
        let (top, rows) = (self.body_top, self.body_rows);
        let (cursor_line, cursor_col) = editor.line_col();
        let written = written_lines(editor.rope());
        // (A pane that has not got the keys is drawn at rest, whatever its
        // note was in the middle of when it was last typed in.)
        let visual = keys && matches!(editor.mode(), Mode::Visual | Mode::VisualLine);
        let typst_note = showing.path.ends_with(".typ");
        // The cells beside the text that a line's ground reaches into, and
        // the one that marks are drawn in.
        let edge = left.saturating_sub(1).max(pane_left);
        let far = (left + width + 1).min(pane_right);

        let lines = std::mem::take(&mut self.pane.lines);
        for laid in &lines {
            let kind = laid.shown.kind;
            let rendered = laid.shown.map.is_some();
            // What is behind the line: code is set apart, and where the
            // keys are the cursor's line has a faint band.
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
                    // What code printed is marked off down its side, and
                    // so is a quotation.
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
                // A rule across.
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
                    // (What hangs over the edge of the text is not seen.)
                    if place.x + place.wide > width || x + place.wide > pane_right {
                        continue;
                    }
                    match (c, place.wide) {
                        ('\t', _) => {
                            self.grid.fill((x, y), (x + place.wide, y + 1), styles[at]);
                        }
                        // A mark goes on the character before it. (What
                        // is no character at all, but an order to a
                        // terminal, is not passed on to one.)
                        (_, 0) if c.is_control() => {}
                        (_, 0) => self.mark(x, y, c),
                        // The room for a picture is written as spaces
                        // that no line is broken at.
                        ('\u{a0}', _) => {
                            self.grid.set(x, y, ' ', styles[at]);
                        }
                        _ => {
                            self.grid.set(x, y, c, styles[at]);
                        }
                    }
                }
                // The box of a task: empty, or filled in when it is done.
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
                // The number of the line, beside its first row. Lines
                // folded away have none; nor has the empty line after the
                // note's last line break, which is somewhere to type and
                // not a line of the note.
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
                    // Right-aligned, a cell to the left of the text's edge.
                    let end = left.saturating_sub(1);
                    if let Some(x) = end.checked_sub(text.len()).filter(|x| *x >= pane_left) {
                        let style = Style::new(ink, theme.background);
                        self.grid.put(x, y, &text, style, end);
                    }
                }
            }
            // A bar in the margin beside the lines that another writer has
            // lately changed.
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

        // Misspelled words are marked, but not the one still being typed.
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
        // The pane without the keys shows where it is in its note without
        // saying that what is typed goes there.
        if !keys {
            let faint = theme.cursor.mixed(theme.background, 0.4);
            self.grid.ground(x, y, faint);
            return;
        }
        // (While the keys are an agent's, or a list's, the note has no
        // cursor to show.)
        if editor.prompt().is_none() && !shared.covered && !shared.elsewhere {
            let shape = match (editor.mode(), editor.replacing()) {
                // Typing over what is there has a line under the character
                // that the next one typed takes the place of, as in Neovim.
                (Mode::Insert, true) => Shape::Underline,
                (Mode::Insert, false) => Shape::Bar,
                _ => Shape::Block,
            };
            self.cursor = Some(Cursor { x, y, shape });
        }
    }

    /// Put a mark on the character that ends just before a cell.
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

    /// Show the pictures of the lines laid out, where they are in view.
    fn draw_pictures(&mut self) {
        let (left, top, rows) = (self.pane.body_left, self.body_top, self.body_rows);
        let (cell_wide, cell_tall) = (self.cell.0 as i64, self.cell.1 as i64);
        let lift = self.pane.lift as isize;
        let clip = (top, top + rows);
        let mut wanted = Vec::new();
        for laid in &self.pane.lines {
            for spot in &laid.spots {
                let (wide, tall) = (spot.picture.width as i64, spot.picture.height as i64);
                // The whole cells it touches, and where on them it is.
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
            // (None of it in view: nothing is made of it.)
            let y = top as isize + down;
            if y >= clip.1 as isize || y + size.1 as isize <= clip.0 as isize {
                continue;
            }
            // (Over the colour the terminal shows its cells in there.)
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

    /// The cells of the screen that some displayed characters of a line
    /// are in: each with its row, where it starts, and how many it takes.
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

    /// A line under each misspelled word on screen. `typing` is the line
    /// and column the cursor is at while text is being typed, where a word
    /// is not marked until it is finished.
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

    /// A line under each thing found wrong that is on screen: one colour
    /// under what will not run or cannot be typeset, another under what
    /// only looks wrong.
    fn mark_problems(&mut self, problems: &[Problem]) {
        let (wrong, doubtful) = (self.theme.error, self.theme.warning);
        let mut marks: Vec<(Cells, Rgb)> = Vec::new();
        for laid in self.pane.lines.iter().filter(|laid| laid.is_line()) {
            // Where a stretch of the source is shown: at least a cell of
            // it, since what is wrong may be at the very end of a line.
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
                // (At the end of a line there is no character to put it
                // under: it goes under the one before.)
                let cells = cells.filter(|cells| !cells.is_empty()).or_else(|| {
                    let last = laid.places.len().checked_sub(1)?;
                    Some(self.cells_of(laid, last..last + 1))
                });
                marks.extend(cells.map(|cells| (cells, ink)));
            }
            // Math, pictures and Typst that could not be typeset, where
            // they are written.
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

    /// Draw a line under some cells.
    fn underline(&mut self, cells: &[(usize, usize, usize)], line: Underline, ink: Rgb) {
        for (x, y, _) in cells {
            if let Some(cell) = self.grid.cell_mut(*x, *y) {
                cell.style.underline = line;
                cell.style.under = Some(ink);
            }
        }
    }

    /// A colour behind a range of the note's text: a selection, or a
    /// search match. A selection (`whole_lines`) also shows on lines with
    /// no text of their own to colour: empty ones, and those that are a
    /// picture.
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
            // A match that is entirely inside hidden markup has nothing
            // to show.
            let hidden = start_line == end_line
                && end_col > start_col
                && laid.shown.display_columns(start_col..end_col).is_none();
            if hidden {
                continue;
            }
            // A picture standing for a whole block is selected whole.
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
            // Show that an empty line (or a line break) is selected too.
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

    /// Where on screen the cursor would be at a column of a line of the
    /// note, in the pane with the keys: for what goes under what is being
    /// typed.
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
        // Wide characters are two cells each, and are not cut in half.
        assert_eq!(
            rows_of("\u{4e2d}\u{6587}\u{5b57}\u{7b26}\u{5bbd}", 5),
            ["\u{4e2d}\u{6587}", "\u{5b57}\u{7b26}", "\u{5bbd}"]
        );
        // Each character knows its row and its cell.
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
        // The room for a picture is not broken: it goes to the next row
        // whole.
        assert_eq!(
            rows_of("ab \u{a0}\u{a0}\u{a0} c", 5),
            ["ab ", "\u{a0}\u{a0}\u{a0} c"]
        );
        // A row of a table is never broken.
        let (_, rows) = set_out("| a | b | c |", 4, false);
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn math_in_a_line_has_as_few_rows_as_hold_it_and_sits_near_the_baseline() {
        // In a cell twenty pixels tall, the text's baseline sixteen down.
        // What fits in a row has the row, with its baseline on the text's.
        assert_eq!(seat(18, 14, 16, 20), (0, 0, 2));
        // What only just fits is moved to fit, and not given a row more.
        assert_eq!(seat(20, 18, 16, 20), (0, 0, 0));
        assert_eq!(seat(12, 4, 16, 20), (0, 0, 8));
        // What is taller has two rows: the one that is the text's is the
        // one that leaves its baseline where the text's is.
        assert_eq!(seat(30, 26, 16, 20), (1, 0, -10));
        assert_eq!(seat(30, 12, 16, 20), (0, 1, 4));
        // A fraction, half above the line and half below, has three.
        assert_eq!(seat(50, 28, 16, 20), (1, 1, -12));
    }
}
