//! Pure image math: edits applied to linear Rec.709, then encoded for display. A
//! scene-referred source gets its base look as part of that encoding.

mod auto;
mod balance;
mod color;
pub mod crop;
mod geometry;
mod kernel;
mod local;
mod look;
mod lut;
mod output;
mod param;
mod pyramid;
mod resample;

use std::borrow::Cow;

use crema_core::{Curve, EditParams, LinearImage};

pub use auto::{AutoAdjustments, auto_adjust};
pub use balance::{auto_white_balance, neutral_white_balance};
pub use geometry::orient;
pub use kernel::Kernel;
pub use look::apply as base_look;
pub use lut::{BAND_CENTERS, hue_saturation};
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

/// A rectangle of a rendered frame, in output pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Window {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Window {
    pub fn whole(width: u32, height: u32) -> Window {
        Window {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    /// The part of `self` inside a `width` by `height` frame.
    fn clamp(self, width: u32, height: u32) -> Window {
        let x = self.x.min(width);
        let y = self.y.min(height);
        Window {
            x,
            y,
            width: self.width.min(width - x),
            height: self.height.min(height - y),
        }
    }

    fn grow(self, margin: u32, width: u32, height: u32) -> Window {
        let x = self.x.saturating_sub(margin);
        let y = self.y.saturating_sub(margin);
        Window {
            x,
            y,
            width: (self.x + self.width + margin).min(width) - x,
            height: (self.y + self.height + margin).min(height) - y,
        }
    }
}

/// Part of a picture: `image` holds the pixels of `rect` of a picture `size` big.
#[derive(Clone, Copy, Debug)]
pub struct Part<'a> {
    pub image: &'a LinearImage,
    pub rect: Window,
    pub size: (u32, u32),
}

impl<'a> Part<'a> {
    pub fn whole(image: &'a LinearImage) -> Part<'a> {
        Part {
            image,
            rect: Window::whole(image.width, image.height),
            size: (image.width, image.height),
        }
    }
}

/// The size of the frame `render(src, edits, spec)` produces for a `width` by `height`
/// source: the edit geometry, then `spec`.
pub fn frame_size(width: u32, height: u32, edits: &EditParams, spec: OutputSpec) -> (u32, u32) {
    let (w, h) = if edits.geometry.enabled {
        geometry::shaped_size(width, height, &edits.geometry.params)
    } else {
        (width, height)
    };
    spec.size(w, h)
}

/// Geometry, resize, the fused kernel, then clarity, sharpen, and vignette, computed only for
/// `window` of a `frame`-sized output plus the margin detail needs. Borrows the source when
/// nothing changes it.
fn linear<'a>(
    src: Part<'a>,
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
) -> Cow<'a, LinearImage> {
    let (geometry, shaped, outer) = reach(src.size, edits, frame, window);
    let (fw, fh) = frame;
    let window = window.clamp(fw, fh);
    let detail = edits.detail.enabled && local::has_effect(&edits.detail.params);
    let vignette = edits.vignette.enabled && local::vignette_has_effect(&edits.vignette.params);
    let whole = src.rect == Window::whole(src.size.0, src.size.1);
    let mut image = match geometry {
        None if whole && shaped == frame && outer == Window::whole(fw, fh) => {
            Cow::Borrowed(src.image)
        }
        None => Cow::Owned(resample::resize_part(
            src.image, src.rect, src.size, fw, fh, outer,
        )),
        Some(g) if shaped == frame => Cow::Owned(geometry::window_of(src, g, outer)),
        Some(g) => {
            let rect = resample::source_rect(shaped, fw, fh, outer);
            let part = geometry::window_of(src, g, rect);
            Cow::Owned(resample::resize_part(&part, rect, shaped, fw, fh, outer))
        }
    };
    let kernel = Kernel::compile(edits);
    if !kernel.is_identity() || detail || vignette {
        let image = image.to_mut();
        kernel.apply(image);
        if detail {
            local::apply_detail(image, &edits.detail.params, fw.max(fh));
        }
    }
    if outer != window {
        let inner = Window {
            x: window.x - outer.x,
            y: window.y - outer.y,
            ..window
        };
        image = Cow::Owned(trim(&image, inner));
    }
    if vignette {
        local::apply_vignette(
            image.to_mut(),
            &edits.vignette.params,
            frame,
            (window.x, window.y),
        );
    }
    image
}

/// The geometry `linear` applies, the size it shapes a `size` picture to, and the window
/// of the frame it computes: `window` plus the margin detail needs.
fn reach(
    size: (u32, u32),
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
) -> (Option<&crema_core::Geometry>, (u32, u32), Window) {
    let geometry = edits
        .geometry
        .enabled
        .then_some(&edits.geometry.params)
        .filter(|g| !geometry::is_identity(g));
    let shaped = match geometry {
        Some(g) => geometry::shaped_size(size.0, size.1, g),
        None => size,
    };
    let (fw, fh) = frame;
    let window = window.clamp(fw, fh);
    let margin = if edits.detail.enabled && local::has_effect(&edits.detail.params) {
        local::detail_margin(&edits.detail.params, fw.max(fh))
    } else {
        0
    };
    (geometry, shaped, window.grow(margin, fw, fh))
}

/// The rectangle of a `size` picture that `render_part` reads to render `window` of a
/// `frame`-sized output.
pub fn source_window(
    size: (u32, u32),
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
) -> Window {
    let (geometry, shaped, outer) = reach(size, edits, frame, window);
    let (fw, fh) = frame;
    match geometry {
        None => resample::source_rect(size, fw, fh, outer),
        Some(g) if shaped == frame => geometry::source_rect(size.0, size.1, g, outer),
        Some(g) => geometry::source_rect(
            size.0,
            size.1,
            g,
            resample::source_rect(shaped, fw, fh, outer),
        ),
    }
}

fn trim(image: &LinearImage, window: Window) -> LinearImage {
    let w = image.width as usize;
    let (x0, x1) = (window.x as usize, (window.x + window.width) as usize);
    let pixels = (window.y..window.y + window.height)
        .flat_map(|y| {
            image.pixels[y as usize * w + x0..y as usize * w + x1]
                .iter()
                .copied()
        })
        .collect();
    image
        .with_pixels(window.width, window.height, pixels)
        .expect("sized to match")
}

fn whole<'a>(src: &'a LinearImage, edits: &EditParams, spec: OutputSpec) -> Cow<'a, LinearImage> {
    let (w, h) = frame_size(src.width, src.height, edits, spec);
    linear(Part::whole(src), edits, (w, h), Window::whole(w, h))
}

/// The curve as the Curves module applies it, sampled at `samples` evenly spaced inputs
/// from 0 to 1 (at least two), for drawing it. A curve with no usable points is the
/// identity.
pub fn curve_values(curve: &Curve, samples: usize) -> Vec<f32> {
    let n = samples.max(2);
    let cubic = kernel::curve_fn(curve);
    (0..n)
        .map(|i| {
            let x = i as f64 / (n - 1) as f64;
            cubic.as_ref().map_or(x, |c| c.eval(x).clamp(0.0, 1.0)) as f32
        })
        .collect()
}

/// The edited image before display encoding, still linear and still referred as the
/// source was.
pub fn render_linear(src: &LinearImage, edits: &EditParams, spec: OutputSpec) -> LinearImage {
    whole(src, edits, spec).into_owned()
}

/// An 8-bit display render with its histogram and highlight clip mask.
pub fn render(src: &LinearImage, edits: &EditParams, spec: OutputSpec) -> RenderOutput {
    encode8(&whole(src, edits, spec), false)
}

/// `window` of the frame `render(src, edits, OutputSpec::Exact { width, height })` makes,
/// where `frame` is `(width, height)`: the same pixels, computed only where asked. The
/// histogram and clip mask cover the window. With `mark_clipping`, clipped highlights are
/// painted red and crushed shadows blue in the pixels, over what the histogram counted.
pub fn render_window(
    src: &LinearImage,
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
    mark_clipping: bool,
) -> RenderOutput {
    render_part(Part::whole(src), edits, frame, window, mark_clipping)
}

/// `render_window` of the picture `part` belongs to, reading only `part`, which must hold
/// `source_window(part.size, edits, frame, window)`.
pub fn render_part(
    part: Part,
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
    mark_clipping: bool,
) -> RenderOutput {
    encode8(&linear(part, edits, frame, window), mark_clipping)
}

fn encode8(image: &LinearImage, mark_clipping: bool) -> RenderOutput {
    let out = output::rgba8(image, mark_clipping);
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
    let image = whole(src, edits, spec);
    let out = output::rgb16(&image);
    Render16Output {
        width: image.width,
        height: image.height,
        rgb16: out.samples,
        histogram: out.histogram,
        clipped: out.clipped,
    }
}
