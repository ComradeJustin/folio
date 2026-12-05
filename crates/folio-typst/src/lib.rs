//! Typesets Typst content for folio: math in a note, a Typst block in a note
//! and a whole `.typ` note. All output is pictures, which a window or a
//! terminal can draw. [`Engine`] works on the thread of its caller.
//! [`Renderer`] runs an engine on a separate thread with a cache, and wakes the
//! frontend when a picture is ready.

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
