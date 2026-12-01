//! What is written to a terminal for a frame: the cells that differ from
//! the frame before, the pictures that are new or have moved (and the
//! taking away of those that have gone), and the cursor.

use std::collections::{HashMap, HashSet};

use crate::{
    colour::Depth,
    grid::{Cell, Grid, Pen},
    pictures::{self, Graphics, Placement},
    screen::{Cursor, Screen, Shape},
};

/// The sequence that puts the terminal's cursor at a cell.
fn go_to(x: usize, y: usize) -> String {
    format!("\x1b[{};{}H", y + 1, x + 1)
}

/// A frame as it is to be written: its cells, the pictures that are not
/// cells of it and how those are shown, the cursor, and the pictures that
/// are kept no longer (by their numbers).
pub struct Frame<'a> {
    pub graphics: Graphics,
    pub grid: &'a Grid,
    pub pictures: &'a [Placement],
    pub cursor: Option<Cursor>,
    pub dropped: Vec<u32>,
}

/// What a terminal has been shown, and how it is written to.
pub struct Painter {
    pen: Pen,
    /// The frame the terminal is showing, as far as is known.
    last: Option<Grid>,
    /// The pictures it is showing, and those it has been given to keep.
    shown: Vec<Placement>,
    given: HashSet<u32>,
    /// Pictures as sixels, by which rows of which canvas they are of: to
    /// work one out again for every frame it is redrawn in would be slow.
    sixels: HashMap<(u32, usize, usize), String>,
    /// The shape the cursor was last given.
    shape: Option<Shape>,
}

/// Most pictures kept as sixels at once.
const SIXELS_KEPT: usize = 48;

impl Painter {
    pub fn new(depth: Depth) -> Painter {
        Painter {
            pen: Pen::new(depth),
            last: None,
            shown: Vec::new(),
            given: HashSet::new(),
            sixels: HashMap::new(),
            shape: None,
        }
    }

    /// Nothing is known of what the terminal shows (it is another size, or
    /// something else has written to it): the next frame is written whole.
    pub fn forget(&mut self) {
        self.last = None;
        self.shown.clear();
        self.shape = None;
    }

    /// What to write for the terminal to show the frame a screen has laid
    /// out.
    pub fn frame(&mut self, screen: &mut Screen) -> String {
        let dropped = screen.take_dropped();
        self.paint(Frame {
            graphics: screen.graphics(),
            grid: screen.grid(),
            pictures: screen.placements(),
            cursor: screen.cursor(),
            dropped,
        })
    }

    /// What to write for the terminal to show a frame.
    pub fn paint(&mut self, frame: Frame<'_>) -> String {
        let Frame {
            graphics,
            grid,
            pictures: wanted,
            cursor,
            dropped,
        } = frame;
        // Nothing of the frame is shown until all of it is written, where
        // the terminal can hold it back; and the cursor is out of sight
        // while it is moved about to write with.
        let mut out = String::from("\x1b[?2026h\x1b[?25l");
        let whole = self.last.is_none();
        if whole {
            out.push_str("\x1b[0m\x1b[2J");
        }
        let moved = wanted != self.shown.as_slice() || whole;

        // Pictures that have gone, or moved, are taken off the screen
        // first: by saying so where the terminal keeps pictures apart from
        // text, and by writing their cells again where it does not.
        let mut redrawn: Vec<usize> = Vec::new();
        match graphics {
            Graphics::Kitty if moved => out.push_str(pictures::kitty_clear()),
            Graphics::Sixel => {
                for old in self.shown.iter().filter(|old| !wanted.contains(old)) {
                    if let Some(last) = &mut self.last {
                        spoil(last, old.cells());
                    }
                }
                // A picture is drawn again if it is new, or if any cell
                // under it is written: writing a cell wipes what was
                // drawn there.
                for (index, placement) in wanted.iter().enumerate() {
                    let stays = self.shown.contains(placement)
                        && self
                            .last
                            .as_ref()
                            .is_some_and(|last| same_cells(last, grid, placement.cells()));
                    if !stays {
                        redrawn.push(index);
                        if let Some(last) = &mut self.last {
                            spoil(last, placement.cells());
                        }
                    }
                }
            }
            _ => {}
        }

        out.push_str(&grid.changes(self.last.as_ref(), self.pen));

        match graphics {
            Graphics::Kitty if moved => {
                for (index, placement) in wanted.iter().enumerate() {
                    let canvas = &placement.canvas;
                    if self.given.insert(canvas.id) {
                        out.push_str(&pictures::kitty_send(
                            canvas.id,
                            canvas.width,
                            canvas.height,
                            &canvas.rgba,
                        ));
                    }
                    let tall = canvas.cell_height();
                    out.push_str(&go_to(placement.x, placement.y));
                    out.push_str(&pictures::kitty_place(
                        canvas.id,
                        index as u32 + 1,
                        (
                            canvas.width,
                            placement.rows.start * tall,
                            placement.rows.len() * tall,
                        ),
                        (canvas.cols, placement.rows.len()),
                    ));
                }
            }
            Graphics::Sixel => {
                if self.sixels.len() > SIXELS_KEPT {
                    self.sixels.clear();
                }
                for index in redrawn {
                    let placement = &wanted[index];
                    let canvas = &placement.canvas;
                    let key = (canvas.id, placement.rows.start, placement.rows.end);
                    let said = self.sixels.entry(key).or_insert_with(|| {
                        let tall = canvas.cell_height();
                        let rows = placement.rows.start * tall..placement.rows.end * tall;
                        let bytes = rows.start * canvas.width * 4..rows.end * canvas.width * 4;
                        pictures::sixel(canvas.width, rows.len(), &canvas.rgba[bytes])
                    });
                    out.push_str(&go_to(placement.x, placement.y));
                    out.push_str(said);
                }
            }
            _ => {}
        }
        // What is no longer kept here need not be kept by the terminal.
        for id in dropped {
            if self.given.remove(&id) {
                out.push_str(&pictures::kitty_forget(id));
            }
            self.sixels.retain(|(of, ..), _| *of != id);
        }

        // The cursor, last: where it is, in the shape of the mode.
        if let Some(Cursor { x, y, shape }) = cursor {
            out.push_str(&go_to(x, y));
            if self.shape != Some(shape) {
                out.push_str(match shape {
                    Shape::Block => "\x1b[2 q",
                    Shape::Underline => "\x1b[4 q",
                    Shape::Bar => "\x1b[6 q",
                });
                self.shape = Some(shape);
            }
            out.push_str("\x1b[?25h");
        }
        out.push_str("\x1b[?2026l");
        self.last = Some(grid.clone());
        self.shown = wanted.to_vec();
        out
    }
}

/// Make cells of a frame that was shown unlike any that will be: they are
/// written again whatever is in them next.
fn spoil(grid: &mut Grid, [left, top, right, bottom]: [usize; 4]) {
    for y in top..bottom {
        for x in left..right {
            if let Some(cell) = grid.cell_mut(x, y) {
                cell.ch = Cell::SPOILT;
            }
        }
    }
}

/// Whether two frames have the same in some cells.
fn same_cells(one: &Grid, other: &Grid, [left, top, right, bottom]: [usize; 4]) -> bool {
    (top..bottom).all(|y| (left..right).all(|x| one.cell(x, y) == other.cell(x, y)))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::{colour::Rgb, grid::Style, pictures::Canvas};

    const PLAIN: Style = Style::new(Rgb(200, 200, 200), Rgb(0, 0, 0));

    #[test]
    fn cells_that_were_under_a_picture_are_written_again() {
        let mut shown = Grid::new(6, 3, PLAIN);
        shown.put(0, 1, "abcdef", PLAIN, 6);
        let next = shown.clone();
        assert!(same_cells(&shown, &next, [1, 0, 4, 3]));
        spoil(&mut shown, [1, 1, 3, 2]);
        assert!(!same_cells(&shown, &next, [1, 0, 4, 3]));
        assert!(same_cells(&shown, &next, [3, 0, 6, 3]));
        // Only those two cells are written to bring it back.
        let wrote = next.changes(Some(&shown), Pen::new(Depth::True));
        assert!(wrote.starts_with("\x1b[2;2H") && wrote.contains("mbc\x1b[0m"));
    }

    #[test]
    fn a_placement_is_the_same_only_where_it_is_the_same_picture_in_the_same_place() {
        let canvas = Rc::new(Canvas {
            id: 1,
            cols: 2,
            rows: 2,
            width: 4,
            height: 4,
            rgba: vec![255; 64],
        });
        let one = Placement {
            canvas: canvas.clone(),
            x: 3,
            y: 4,
            rows: 0..2,
        };
        assert_eq!(one, one.clone());
        assert_ne!(
            one,
            Placement {
                y: 5,
                ..one.clone()
            }
        );
        assert_ne!(
            one,
            Placement {
                rows: 1..2,
                ..one.clone()
            }
        );
        assert_eq!(go_to(3, 4), "\x1b[5;4H");
    }
}
