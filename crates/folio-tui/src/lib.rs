//! Runs the folio workspace in a terminal. A [`screen::Screen`] lays out the
//! workspace into a [`grid::Grid`], and a [`paint::Painter`] writes the changed
//! cells. [`pictures`] shows math and pictures with kitty graphics, sixels or
//! half blocks. Layout needs no terminal, so tests and `folio-tui --dump` check
//! it.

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
