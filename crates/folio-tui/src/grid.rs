//! The screen as a grid of cells: what a frame is laid out into, and what
//! is compared with the frame before it so that only what changed is
//! written to the terminal.

use unicode_width::UnicodeWidthChar;

use crate::colour::{Depth, Rgb};

/// A line under a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Underline {
    #[default]
    None,
    Line,
    /// A wavy one, where the terminal has them: under what is misspelled.
    Curly,
}

/// How a cell is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub fg: Rgb,
    pub bg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub struck: bool,
    pub underline: Underline,
    /// The colour of the line under it, where that is not the text's own.
    pub under: Option<Rgb>,
}

impl Style {
    pub const fn new(fg: Rgb, bg: Rgb) -> Style {
        Style {
            fg,
            bg,
            bold: false,
            italic: false,
            struck: false,
            underline: Underline::None,
            under: None,
        }
    }

    pub fn bold(mut self) -> Style {
        self.bold = true;
        self
    }

    pub fn ink(mut self, fg: Rgb) -> Style {
        self.fg = fg;
        self
    }

    pub fn on(mut self, bg: Rgb) -> Style {
        self.bg = bg;
        self
    }
}

/// One cell of the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// The character in it. A character two cells wide is in the first of
    /// them, and the second holds [`Cell::REST`].
    pub ch: char,
    /// Marks that go on that character: accents written apart, and the
    /// joiners and pictures after them that make several into one.
    pub more: Option<Box<str>>,
    pub style: Style,
}

impl Cell {
    /// What the second cell of a wide character holds.
    pub const REST: char = '\0';

    /// What a cell of a frame that was shown is made to hold when what
    /// the terminal has there is no longer known: no cell laid out is the
    /// same, so it is written again.
    pub const SPOILT: char = '\u{1}';

    fn blank(style: Style) -> Cell {
        Cell {
            ch: ' ',
            more: None,
            style,
        }
    }

    /// How many cells the character takes: two, for the first cell of a
    /// wide one.
    pub fn width(&self) -> usize {
        columns(self.ch).max(1)
    }
}

/// How many cells a character takes: two for the characters of Chinese,
/// Japanese and Korean and the pictures that are characters, none for a
/// mark that goes on the character before it, and one for the rest.
pub fn columns(c: char) -> usize {
    c.width().unwrap_or(0).min(2)
}

/// How many cells a stretch of text takes.
pub fn columns_of(text: &str) -> usize {
    let mut joined = false;
    let mut columns_in = 0;
    for c in text.chars() {
        // What follows a joiner is part of the character before it.
        if !joined {
            columns_in += columns(c);
        }
        joined = c == '\u{200d}';
    }
    columns_in
}

/// A grid of cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
}

impl Grid {
    /// A grid with nothing on it.
    pub fn new(cols: usize, rows: usize, style: Style) -> Grid {
        Grid {
            cols,
            rows,
            cells: vec![Cell::blank(style); cols * rows],
        }
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn cell(&self, x: usize, y: usize) -> Option<&Cell> {
        (x < self.cols && y < self.rows).then(|| &self.cells[y * self.cols + x])
    }

    pub fn cell_mut(&mut self, x: usize, y: usize) -> Option<&mut Cell> {
        (x < self.cols && y < self.rows).then(|| &mut self.cells[y * self.cols + x])
    }

    /// Put one character in a cell (and in the next, if it is two wide),
    /// minding what was there: half of a wide character is not left
    /// behind. Returns how many cells it took: none where it did not fit.
    pub fn set(&mut self, x: usize, y: usize, ch: char, style: Style) -> usize {
        let wide = columns(ch).max(1);
        if y >= self.rows || x + wide > self.cols {
            return 0;
        }
        for at in x..x + wide {
            self.clear_halves(at, y);
        }
        let row = y * self.cols;
        self.cells[row + x] = Cell {
            ch,
            more: None,
            style,
        };
        if wide == 2 {
            self.cells[row + x + 1] = Cell {
                ch: Cell::REST,
                more: None,
                style,
            };
        }
        wide
    }

    /// Before a cell is written over: if it is half of a wide character,
    /// the other half is made a space.
    fn clear_halves(&mut self, x: usize, y: usize) {
        let row = y * self.cols;
        let here = &self.cells[row + x];
        if here.ch == Cell::REST && x > 0 {
            let style = self.cells[row + x - 1].style;
            self.cells[row + x - 1] = Cell::blank(style);
        } else if here.width() == 2 && x + 1 < self.cols {
            let style = self.cells[row + x + 1].style;
            self.cells[row + x + 1] = Cell::blank(style);
        }
    }

    /// Write text along a row from `x`, no further than `limit` (the cell
    /// after the last it may use). Returns the cell after what was written.
    pub fn put(&mut self, x: usize, y: usize, text: &str, style: Style, limit: usize) -> usize {
        let limit = limit.min(self.cols);
        let mut at = x;
        let mut joined = false;
        for ch in text.chars() {
            // (What is no character at all, but an order to a terminal, is
            // not passed on to one.)
            if ch.is_control() {
                continue;
            }
            let mark = columns(ch) == 0 || joined;
            joined = ch == '\u{200d}';
            if mark {
                // On the character before it, if this wrote one.
                if at > x
                    && let Some(cell) = self.last_written(at, y)
                {
                    let mut marks = cell.more.take().map_or(String::new(), String::from);
                    marks.push(ch);
                    cell.more = Some(marks.into_boxed_str());
                }
                continue;
            }
            let wide = columns(ch);
            if at + wide > limit {
                break;
            }
            at += self.set(at, y, ch, style);
        }
        at
    }

    /// The cell that holds the character before `x`.
    fn last_written(&mut self, x: usize, y: usize) -> Option<&mut Cell> {
        let before = match self.cell(x - 1, y)?.ch {
            Cell::REST => x.checked_sub(2)?,
            _ => x - 1,
        };
        self.cell_mut(before, y)
    }

    /// Spaces from `x0` to `x1` on every row from `y0` to `y1`.
    pub fn fill(&mut self, (x0, y0): (usize, usize), (x1, y1): (usize, usize), style: Style) {
        for y in y0..y1.min(self.rows) {
            for x in x0..x1.min(self.cols) {
                self.set(x, y, ' ', style);
            }
        }
    }

    /// Change what is behind a cell, and nothing else of it.
    pub fn ground(&mut self, x: usize, y: usize, bg: Rgb) {
        if let Some(cell) = self.cell_mut(x, y) {
            cell.style.bg = bg;
        }
    }

    /// The characters of a row, without the spaces at its end.
    pub fn row_text(&self, y: usize) -> String {
        let mut text = String::new();
        for x in 0..self.cols {
            let Some(cell) = self.cell(x, y) else { break };
            if cell.ch == Cell::REST {
                continue;
            }
            text.push(cell.ch);
            text.push_str(cell.more.as_deref().unwrap_or(""));
        }
        text.trim_end().to_owned()
    }

    /// The characters of the whole grid, a line to a row.
    pub fn text(&self) -> String {
        let rows: Vec<String> = (0..self.rows).map(|y| self.row_text(y)).collect();
        rows.join("\n") + "\n"
    }

    /// The first place a stretch of text is at, as its cell and row.
    pub fn find(&self, wanted: &str) -> Option<(usize, usize)> {
        (0..self.rows).find_map(|y| {
            // (Cell by cell, since a wide character is one character and
            // two cells.)
            let mut text = String::new();
            let mut starts = Vec::new();
            for x in 0..self.cols {
                let cell = self.cell(x, y)?;
                if cell.ch == Cell::REST {
                    continue;
                }
                starts.push((text.len(), x));
                text.push(cell.ch);
            }
            let byte = text.find(wanted)?;
            let x = starts.iter().find(|(at, _)| *at == byte)?.1;
            Some((x, y))
        })
    }

    /// What has to be written to a terminal that shows `last` for it to
    /// show this: every cell that differs, and no other. With no frame
    /// before it (or one of another size), all of it.
    pub fn changes(&self, last: Option<&Grid>, pen: Pen) -> String {
        let last = last.filter(|last| last.cols == self.cols && last.rows == self.rows);
        let mut out = String::new();
        // Where the terminal's cursor is, and how it is set to draw, as
        // far as what has been written says.
        let mut at: Option<(usize, usize)> = None;
        let mut set: Option<Style> = None;
        for y in 0..self.rows {
            let mut x = 0;
            while x < self.cols {
                let cell = &self.cells[y * self.cols + x];
                if cell.ch == Cell::REST {
                    x += 1;
                    continue;
                }
                let wide = cell.width().min(self.cols - x);
                let same = last.is_some_and(|last| {
                    (x..x + wide)
                        .all(|at| last.cells[y * self.cols + at] == self.cells[y * self.cols + at])
                });
                if same {
                    x += wide;
                    continue;
                }
                if at != Some((x, y)) {
                    out.push_str(&format!("\x1b[{};{}H", y + 1, x + 1));
                }
                if set != Some(cell.style) {
                    out.push_str(&pen.set(cell.style));
                    set = Some(cell.style);
                }
                out.push(cell.ch);
                out.push_str(cell.more.as_deref().unwrap_or(""));
                // (Past the last cell of a row a terminal's cursor is
                // wherever that terminal leaves it.)
                x += wide;
                at = (x < self.cols).then_some((x, y));
            }
        }
        if !out.is_empty() {
            out.push_str("\x1b[0m");
        }
        out
    }
}

/// How cells are written for the terminal there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pen {
    pub depth: Depth,
    /// Whether the terminal draws wavy lines under text, and lines of a
    /// colour of their own. One that takes any colour is taken to.
    pub fancy: bool,
}

impl Pen {
    pub fn new(depth: Depth) -> Pen {
        Pen {
            depth,
            fancy: depth == Depth::True,
        }
    }

    /// The sequence that sets how what follows is drawn: everything is
    /// said each time, from nothing, so that no cell depends on the one
    /// written before it.
    fn set(self, style: Style) -> String {
        let mut said = format!(
            "\x1b[0;{};{}",
            self.depth.ink(style.fg),
            self.depth.ground(style.bg)
        );
        for (on, code) in [
            (style.bold, ";1"),
            (style.italic, ";3"),
            (style.struck, ";9"),
        ] {
            if on {
                said.push_str(code);
            }
        }
        match (style.underline, self.fancy) {
            (Underline::None, _) => {}
            (Underline::Curly, true) => said.push_str(";4:3"),
            (Underline::Line | Underline::Curly, _) => said.push_str(";4"),
        }
        if let (Some(Rgb(red, green, blue)), true) = (style.under, self.fancy)
            && style.underline != Underline::None
        {
            said.push_str(&format!(";58:2::{red}:{green}:{blue}"));
        }
        said.push('m');
        said
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Style = Style::new(Rgb(200, 200, 200), Rgb(0, 0, 0));

    #[test]
    fn wide_characters_take_two_cells_and_marks_none() {
        let mut grid = Grid::new(12, 2, PLAIN);
        let end = grid.put(0, 0, "a\u{4e2d}\u{6587}b", PLAIN, 12);
        assert_eq!(end, 6);
        assert_eq!(grid.cell(1, 0).unwrap().ch, '\u{4e2d}');
        assert_eq!(grid.cell(2, 0).unwrap().ch, Cell::REST);
        assert_eq!(grid.cell(5, 0).unwrap().ch, 'b');
        assert_eq!(grid.row_text(0), "a\u{4e2d}\u{6587}b");
        assert_eq!(grid.find("b"), Some((5, 0)));
        // An accent written apart goes on its letter; a picture made of
        // several is one character.
        let end = grid.put(0, 1, "e\u{301}x\u{1f468}\u{200d}\u{1f469}y", PLAIN, 12);
        assert_eq!(end, 5);
        assert_eq!(grid.cell(0, 1).unwrap().more.as_deref(), Some("\u{301}"));
        assert_eq!(
            grid.cell(2, 1).unwrap().more.as_deref(),
            Some("\u{200d}\u{1f469}")
        );
        assert_eq!(grid.cell(4, 1).unwrap().ch, 'y');
        assert_eq!(columns_of("e\u{301}x\u{1f468}\u{200d}\u{1f469}y"), 5);

        // Half of a wide character is never left behind.
        grid.put(2, 0, "x", PLAIN, 12);
        assert_eq!(grid.row_text(0), "a x\u{6587}b");
        grid.put(3, 0, "z", PLAIN, 12);
        assert_eq!(grid.row_text(0), "a xz b");
        // And one that does not fit is not written in part.
        let end = grid.put(10, 0, "q\u{4e2d}", PLAIN, 12);
        assert_eq!(end, 11);
        assert_eq!(grid.put(0, 0, "abcdef", PLAIN, 3), 3);
    }

    #[test]
    fn only_what_changed_is_written() {
        let pen = Pen::new(Depth::True);
        let mut first = Grid::new(10, 3, PLAIN);
        first.put(0, 0, "one", PLAIN, 10);
        let all = first.changes(None, pen);
        assert!(all.starts_with("\x1b[1;1H\x1b[0;38;2;200;200;200;48;2;0;0;0mone"));
        // Thirty cells, each written once, and the cursor moved at the
        // start of each row only.
        assert_eq!(all.matches('H').count(), 3);
        assert!(all.ends_with("\x1b[0m"));

        // The same again is nothing; one cell changed is that cell.
        assert_eq!(first.changes(Some(&first), pen), "");
        let mut second = first.clone();
        second.put(4, 1, "x", PLAIN.bold(), 10);
        assert_eq!(
            second.changes(Some(&first), pen),
            "\x1b[2;5H\x1b[0;38;2;200;200;200;48;2;0;0;0;1mx\x1b[0m"
        );
        // A frame of another size is written whole.
        let wider = Grid::new(11, 3, PLAIN);
        assert_eq!(wider.changes(Some(&first), pen).matches('H').count(), 3);

        // A wide character is written once, and the cell after it is not
        // gone to: the terminal is there already.
        let mut third = second.clone();
        third.put(0, 2, "\u{4e2d}!", PLAIN, 10);
        let wrote = third.changes(Some(&second), pen);
        assert_eq!(
            wrote,
            "\x1b[3;1H\x1b[0;38;2;200;200;200;48;2;0;0;0m\u{4e2d}!\x1b[0m"
        );
    }

    #[test]
    fn styles_are_said_as_the_terminal_can_take_them() {
        let style = Style {
            italic: true,
            struck: true,
            underline: Underline::Curly,
            under: Some(Rgb(255, 0, 0)),
            ..PLAIN
        };
        assert_eq!(
            Pen::new(Depth::True).set(style),
            "\x1b[0;38;2;200;200;200;48;2;0;0;0;3;9;4:3;58:2::255:0:0m"
        );
        // A plainer terminal gets a plain line, in the text's own colour.
        assert_eq!(
            Pen::new(Depth::Indexed).set(style),
            "\x1b[0;38;5;251;48;5;16;3;9;4m"
        );
        assert_eq!(Pen::new(Depth::Sixteen).set(PLAIN), "\x1b[0;37;40m");
    }
}
