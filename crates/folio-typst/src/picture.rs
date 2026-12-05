//! Renders laid-out pages as pixels. [`Picture`] holds RGBA pixels and, for
//! inline math, the baseline.

use typst::layout::{Abs, Frame, FrameItem, Point};
use typst::utils::Scalar;
use typst::visualize::Geometry;
use typst_layout::Page;
use typst_render::RenderOptions;

/// Maximum picture side, in pixels, which every graphics card holds as one
/// texture.
const MAX_SIDE: f32 = 8192.0;

/// A rendered piece of a document.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Pixels, four bytes each: red, green, blue and alpha, not premultiplied.
    pub rgba: Vec<u8>,
    /// Baseline distance below the top edge, in pixels, for inline math.
    pub baseline: Option<f32>,
}

/// Width in points of the invisible mark at the start of inline math, which
/// locates the baseline. No other item has this width.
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

    // Undo the premultiplied alpha of the renderer, so the picture blends like
    // any other.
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

/// Returns the bottom of the baseline mark in `frame`, if present.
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
                // Search only groups with a pure translation.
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
