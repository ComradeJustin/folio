//! Laid-out pages as pixels.

use typst::layout::{Abs, Frame, FrameItem, Point};
use typst::utils::Scalar;
use typst::visualize::Geometry;
use typst_layout::Page;
use typst_render::RenderOptions;

/// Neither side of a picture is made longer than this, which every graphics
/// card can hold as one texture.
const MAX_SIDE: f32 = 8192.0;

/// A rendered piece of a document.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Four bytes a pixel: red, green, blue, and how opaque. The colours are
    /// not multiplied by the opacity.
    pub rgba: Vec<u8>,
    /// For math that sits in a line of text: how far below the top edge its
    /// baseline is, in pixels.
    pub baseline: Option<f32>,
}

/// The width of the invisible mark put at the start of a line of math to
/// find its baseline by. Nothing else is this size.
pub(crate) const MARK_PT: f64 = 0.0173;

pub(crate) fn rasterize(page: &Page, pixels_per_pt: f32) -> Picture {
    let size = page.frame.size();
    let longest = size.x.to_pt().max(size.y.to_pt()) as f32;
    let scale = pixels_per_pt.min(MAX_SIDE / longest.max(1.0)).max(0.01);
    let options = RenderOptions {
        pixel_per_pt: Scalar::new(scale as f64),
        render_bleed: false,
    };
    let pixmap = typst_render::render(page, &options);

    // The renderer gives colours multiplied by their opacity; undo that, so
    // that the picture can be blended like any other.
    let mut rgba = pixmap.data().to_vec();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = pixel[3] as u32;
        if alpha != 0 && alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = ((*channel as u32 * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    Picture {
        width: pixmap.width(),
        height: pixmap.height(),
        rgba,
        baseline: mark(&page.frame, Point::zero()).map(|y| y.to_pt() as f32 * scale),
    }
}

/// Where the bottom of the baseline mark is, if the frame has one.
fn mark(frame: &Frame, origin: Point) -> Option<Abs> {
    for (position, item) in frame.items() {
        let at = origin + *position;
        match item {
            FrameItem::Shape(shape, _) => {
                if let Geometry::Rect(size) = &shape.geometry
                    && (size.x.to_pt() - MARK_PT).abs() < 1e-6
                {
                    return Some(at.y + size.y);
                }
            }
            FrameItem::Group(group) => {
                let transform = group.transform;
                let moved = Point::new(transform.tx, transform.ty);
                // Only followed through groups that are merely moved.
                if transform.sx.get() == 1.0
                    && transform.sy.get() == 1.0
                    && transform.kx.get() == 0.0
                    && transform.ky.get() == 0.0
                    && let Some(found) = mark(&group.frame, at + moved)
                {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}
