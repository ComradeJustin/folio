//! Typst inside folio.
//!
//! Three things are typeset: math written in a note, a block of Typst in a
//! note, and a whole `.typ` note. All of them come out as pictures, which is
//! what a window or a terminal can draw.
//!
//! [`Engine`] does the work on the thread that calls it. [`Renderer`] wraps
//! one in a thread of its own with a memory of what it has made, which is
//! what a frontend wants: ask for a picture, draw it if it is there, be woken
//! when it is.

mod engine;
pub mod latex;
mod packages;
mod picture;
mod service;
mod world;

pub use engine::{Document, Engine, Look, MathSyntax, Piece, Place};
pub use packages::{Packages, REGISTRY};
pub use picture::Picture;
pub use service::{Outcome, PageInfo, Preview, Renderer, Written};
pub use world::Problem;
