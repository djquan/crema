//! Pure image math: edits applied to scene-linear Rec.709, then encoded for display.

mod color;
mod geometry;
mod kernel;
mod local;
mod lut;
mod output;
mod param;
mod pyramid;
mod resample;

use std::borrow::Cow;

use crema_core::{EditParams, LinearImage};

pub use geometry::orient;
pub use kernel::Kernel;
pub use output::{ClipMask, Histogram};
pub use pyramid::Pyramid;

/// Output size, applied after geometry with area averaging.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputSpec {
    #[default]
    Full,
    /// Downscale so the longer side is at most this many pixels, keeping the aspect.
    LongEdge(u32),
    Exact {
        width: u32,
        height: u32,
    },
}

impl OutputSpec {
    fn size(self, width: u32, height: u32) -> (u32, u32) {
        match self {
            OutputSpec::Full => (width, height),
            OutputSpec::LongEdge(edge) => {
                let long = width.max(height);
                if long <= edge {
                    return (width, height);
                }
                let scale = f64::from(edge) / f64::from(long);
                let fit = |n: u32| ((f64::from(n) * scale).round() as u32).max(1);
                (fit(width), fit(height))
            }
            OutputSpec::Exact { width, height } => (width, height),
        }
    }
}

#[derive(Clone, Debug)]
pub struct RenderOutput {
    pub width: u32,
    pub height: u32,
    /// sRGB, row-major, opaque alpha.
    pub rgba8: Vec<u8>,
    pub histogram: Histogram,
    pub clipped: ClipMask,
}

#[derive(Clone, Debug)]
pub struct Render16Output {
    pub width: u32,
    pub height: u32,
    /// sRGB, row-major, three samples per pixel.
    pub rgb16: Vec<u16>,
    pub histogram: Histogram,
    pub clipped: ClipMask,
}

/// Geometry, resize, the fused kernel, then clarity, sharpen, and vignette. Borrows the
/// source when nothing changes it.
fn linear<'a>(src: &'a LinearImage, edits: &EditParams, spec: OutputSpec) -> Cow<'a, LinearImage> {
    let shaped = if edits.geometry.enabled {
        geometry::apply(src, &edits.geometry.params)
    } else {
        Cow::Borrowed(src)
    };
    let (w, h) = spec.size(shaped.width, shaped.height);
    let mut image = if (w, h) == (shaped.width, shaped.height) {
        shaped
    } else {
        Cow::Owned(resample::resize(&shaped, w, h))
    };
    let kernel = Kernel::compile(edits);
    let detail = edits.detail.enabled && local::has_effect(&edits.detail.params);
    let vignette = edits.vignette.enabled && local::vignette_has_effect(&edits.vignette.params);
    if !kernel.is_identity() || detail || vignette {
        let image = image.to_mut();
        kernel.apply(image);
        if detail {
            local::apply_detail(image, &edits.detail.params);
        }
        if vignette {
            local::apply_vignette(image, &edits.vignette.params);
        }
    }
    image
}

/// The edited image before display encoding, still scene-linear.
pub fn render_linear(src: &LinearImage, edits: &EditParams, spec: OutputSpec) -> LinearImage {
    linear(src, edits, spec).into_owned()
}

/// An 8-bit display render with its histogram and highlight clip mask.
pub fn render(src: &LinearImage, edits: &EditParams, spec: OutputSpec) -> RenderOutput {
    let image = linear(src, edits, spec);
    let out = output::rgba8(&image);
    RenderOutput {
        width: image.width,
        height: image.height,
        rgba8: out.samples,
        histogram: out.histogram,
        clipped: out.clipped,
    }
}

/// A 16-bit render for export.
pub fn render16(src: &LinearImage, edits: &EditParams, spec: OutputSpec) -> Render16Output {
    let image = linear(src, edits, spec);
    let out = output::rgb16(&image);
    Render16Output {
        width: image.width,
        height: image.height,
        rgb16: out.samples,
        histogram: out.histogram,
        clipped: out.clipped,
    }
}
