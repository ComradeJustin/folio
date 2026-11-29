//! What a frame consists of, independent of how it is drawn: filled
//! rectangles first, then blocks of laid-out text on top.

/// An sRGB colour with straight alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

pub struct Scene<'a> {
    pub background: Rgba,
    pub quads: &'a [Quad],
    pub texts: Vec<TextBlock<'a>>,
}
