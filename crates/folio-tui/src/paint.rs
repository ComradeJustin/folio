//! Writes a frame to the terminal: changed cells, new or moved pictures,
//! removal of gone pictures, and the cursor. The main types are [`Frame`] and
//! [`Painter`].

use std::collections::{HashMap, HashSet};

use crate::{
    colour::Depth,
    grid::{Cell, Grid, Pen},
    pictures::{self, Graphics, Placement},
    screen::{Cursor, Screen, Shape},
};

/// Returns the sequence that moves the terminal cursor to cell `x`, `y`,
/// zero-based.
fn go_to(x: usize, y: usize) -> String {
    format!("\x1b[{};{}H", y + 1, x + 1)
}

/// A frame to write: its cells, its pictures and their graphics mode, the
/// cursor, and the ids of dropped pictures.
pub struct Frame<'a> {
    pub graphics: Graphics,
    pub grid: &'a Grid,
    pub pictures: &'a [Placement],
    pub cursor: Option<Cursor>,
    pub dropped: Vec<u32>,
}

/// The terminal output state: what the terminal shows, and how to write to it.
pub struct Painter {
    pen: Pen,
    /// The frame that the terminal shows, as far as known.
    last: Option<Grid>,
    /// Pictures on screen, and ids of pictures that the terminal stores.
    shown: Vec<Placement>,
    given: HashSet<u32>,
    /// Cache of sixel strings, by canvas id and row range.
    sixels: HashMap<(u32, usize, usize), String>,
    /// Cursor shape last written to the terminal.
    shape: Option<Shape>,
}

/// Maximum number of pictures kept as sixels at the same time.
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

    /// Discards the record of the terminal contents after a resize or an
    /// outside write. The next frame is written in full.
    pub fn forget(&mut self) {
        self.last = None;
        self.shown.clear();
        self.shape = None;
    }

    /// Returns the output that makes the terminal show the frame of `screen`.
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

    /// Returns the output that makes the terminal show `frame`.
    pub fn paint(&mut self, frame: Frame<'_>) -> String {
        let Frame {
            graphics,
            grid,
            pictures: wanted,
            cursor,
            dropped,
        } = frame;
        // Mode 2026 delays display until the frame is complete, and `?25l`
        // hides the cursor during the write.
        let mut out = String::from("\x1b[?2026h\x1b[?25l");
        let whole = self.last.is_none();
        if whole {
            out.push_str("\x1b[0m\x1b[2J");
        }
        let moved = wanted != self.shown.as_slice() || whole;

        // Remove old and moved pictures first: kitty clears them, and sixel
        // rewrites the cells under them.
        let mut redrawn: Vec<usize> = Vec::new();
        match graphics {
            Graphics::Kitty if moved => out.push_str(pictures::kitty_clear()),
            Graphics::Sixel => {
                for old in self.shown.iter().filter(|old| !wanted.contains(old)) {
                    if let Some(last) = &mut self.last {
                        spoil(last, old.cells());
                    }
                }
                // Redraw a picture if it is new or a cell under it changes: a
                // cell write erases a sixel.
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
        // The terminal and the sixel cache release the canvases that the screen
        // dropped.
        for id in dropped {
            if self.given.remove(&id) {
                out.push_str(&pictures::kitty_forget(id));
            }
            self.sixels.retain(|(of, ..), _| *of != id);
        }

        // Write the cursor last: its position, and the shape of the mode.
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

/// Marks cells of a shown frame as spoilt, so the next frame rewrites them.
fn spoil(grid: &mut Grid, [left, top, right, bottom]: [usize; 4]) {
    for y in top..bottom {
        for x in left..right {
            if let Some(cell) = grid.cell_mut(x, y) {
                cell.ch = Cell::SPOILT;
            }
        }
    }
}

/// Returns true if `one` and `other` have equal cells in the rectangle.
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
