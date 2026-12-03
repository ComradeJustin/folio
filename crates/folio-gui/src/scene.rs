//! Describes a frame independent of the renderer. A frame is a stack of layers,
//! bottom first. Each layer draws rectangles, images and text in that order,
//! and covers earlier layers. A picker is a layer above the note.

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

/// A picture and its position. It draws at one picture pixel per screen pixel,
/// so `x` and `y` are whole numbers.
#[derive(Debug, Clone)]
pub struct Image {
    pub picture: Arc<Picture>,
    pub x: f32,
    pub y: f32,
    /// Left, top, right and bottom of the clip area.
    pub clip: [f32; 4],
}

/// A laid-out text buffer and its position.
pub struct TextBlock<'a> {
    pub buffer: &'a glyphon::Buffer,
    pub x: f32,
    pub y: f32,
    /// Left, top, right and bottom of the text clip area.
    pub clip: [f32; 4],
    /// Colour for text without its own colour.
    pub color: Rgba,
}

pub struct Layer<'a> {
    pub quads: &'a [Quad],
    /// Rectangles with round corners: index among `quads`, in order, and radius
    /// in pixels.
    pub rounds: &'a [(usize, f32)],
    pub images: &'a [Image],
    pub texts: Vec<TextBlock<'a>>,
}

pub struct Scene<'a> {
    pub background: Rgba,
    /// Layers, bottom first.
    pub layers: Vec<Layer<'a>>,
}
