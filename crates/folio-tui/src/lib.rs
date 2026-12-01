//! folio in a terminal.
//!
//! The same workspace as the window shows (`folio-app`), laid out in cells
//! instead of pixels: a [`screen::Screen`] turns what the workspace has to
//! draw into a [`grid::Grid`], and a [`paint::Painter`] writes to the
//! terminal the cells of it that differ from the frame before. Keys, the
//! mouse and what is pasted come from the terminal ([`keys`], [`run`]) and
//! go to the workspace as they do from a window.
//!
//! Typeset math and the pictures in a note are shown by the best means the
//! terminal has ([`pictures`]): the kitty graphics protocol, sixels, or
//! half blocks, two pixels to a cell.
//!
//! Laying a frame out needs no terminal, so all of it can be checked from
//! tests, and looked at with `folio-tui --dump` ([`dump`]).

pub mod colour;
pub mod dump;
pub mod grid;
pub mod keys;
pub mod paint;
pub mod palette;
pub mod pictures;
pub mod run;
pub mod screen;
pub mod terminal;
