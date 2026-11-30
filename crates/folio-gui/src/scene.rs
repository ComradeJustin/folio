//! What a frame consists of, independent of how it is drawn.
//!
//! A frame is a stack of layers. Each layer is filled rectangles, then
//! pictures, then text on top of them, and a later layer covers the ones
//! before it, which is how a picker sits over the note it was opened from.

use std::sync::Arc;

use folio_typst::Picture;

/// An sRGB colour with straight alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Rgba(r, g, b, 255)
    }
}

/// A filled rectangle, in physical pixels from the top-left corner.
#[derive(Debug, Clone, Copy)]
pub struct Quad {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: Rgba,
}

/// A picture and where to put it. It is drawn at its own size, one of its
/// pixels to one of the screen's, so `x` and `y` are whole numbers.
#[derive(Debug, Clone)]
pub struct Image {
    pub picture: Arc<Picture>,
    pub x: f32,
    pub y: f32,
    /// Left, top, right, bottom of the area it may draw into.
    pub clip: [f32; 4],
}

/// A laid-out text buffer and where to put it.
pub struct TextBlock<'a> {
    pub buffer: &'a glyphon::Buffer,
    pub x: f32,
    pub y: f32,
    /// Left, top, right, bottom of the area the text may draw into.
    pub clip: [f32; 4],
    /// Colour for text that does not carry its own.
    pub color: Rgba,
}

pub struct Layer<'a> {
    pub quads: &'a [Quad],
    /// Which of the rectangles have their corners rounded, and by how
    /// much: where each is among them, in order, and the radius in pixels.
    pub rounds: &'a [(usize, f32)],
    pub images: &'a [Image],
    pub texts: Vec<TextBlock<'a>>,
}

pub struct Scene<'a> {
    pub background: Rgba,
    /// Bottom first.
    pub layers: Vec<Layer<'a>>,
}
