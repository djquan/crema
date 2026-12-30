//! Pure image math: edits applied to linear Rec.709, then encoded for display. A
//! scene-referred source gets its base look as part of that encoding.

mod area;
mod auto;
mod balance;
mod color;
pub mod crop;
pub mod focus;
mod geometry;
mod kernel;
mod local;
mod look;
mod lut;
mod mask;
mod noise;
mod output;
mod param;
mod pyramid;
mod resample;
mod spot;

use std::borrow::Cow;
use std::sync::LazyLock;

use crema_core::{Curve, EditParams, Geometry, LinearImage, Noise, Spot, Spots};
use rayon::prelude::*;

pub use area::{Found, Shown, find_sky, find_subject};
pub use auto::{AutoAdjustments, auto_adjust};
pub use balance::{auto_white_balance, neutral_white_balance};
pub use geometry::orient;
pub use kernel::Kernel;
pub use look::apply as base_look;
pub use lut::{BAND_CENTERS, hue_saturation};
pub use mask::{MOST_POINTS, Place, show_mask, takes_paint};
pub use noise::{CLEAN_REACH, NoiseProfile, clean, clean_bytes, clean_part};
pub use output::{ClipMask, Histogram};
pub use pyramid::Pyramid;

/// Keep small panes on one worker. Waiting for a descheduled worker in
/// either geometry or encoding can stall both sides of a synchronized pan.
fn min_rows_per_job(width: usize) -> usize {
    65_536usize.div_ceil(width.max(1))
}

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

    /// Coordinates in the image holding `outer`.
    fn relative_to(self, outer: Window) -> Window {
        Window {
            x: self.x - outer.x,
            y: self.y - outer.y,
            ..self
        }
    }

    fn grow(self, margin: u32, width: u32, height: u32) -> Window {
        let x = self.x.saturating_sub(margin);
        let y = self.y.saturating_sub(margin);
        Window {
            x,
            y,
            width: (self.x + self.width).saturating_add(margin).min(width) - x,
            height: (self.y + self.height).saturating_add(margin).min(height) - y,
        }
    }
}

/// Part of a picture: `image` holds the pixels of `rect` of a picture `size` big.
#[derive(Clone, Copy, Debug)]
pub struct Part<'a> {
    pub image: &'a LinearImage,
    /// `image` as [`clean`] makes it. Without it a render leaves the noise in.
    pub cleaned: Option<&'a LinearImage>,
    pub rect: Window,
    pub size: (u32, u32),
}

impl<'a> Part<'a> {
    pub fn whole(image: &'a LinearImage) -> Part<'a> {
        Part {
            image,
            cleaned: None,
            rect: Window::whole(image.width, image.height),
            size: (image.width, image.height),
        }
    }
}

/// The size of the frame `render(src, edits, spec)` produces for a `width` by `height`
/// source: the edit geometry, then `spec`. A stored crop many times larger than the picture
/// is the exception; `render` fits it back inside.
pub fn frame_size(width: u32, height: u32, edits: &EditParams, spec: OutputSpec) -> (u32, u32) {
    let (w, h) = if edits.geometry.enabled {
        geometry::shaped_size(width, height, &edits.geometry.params)
    } else {
        (width, height)
    };
    spec.size(w, h)
}

/// The noise reduction `edits` asks for, if it changes anything.
pub fn wanted_noise(edits: &EditParams) -> Option<&Noise> {
    (edits.noise.enabled && noise::has_effect(&edits.noise.params)).then_some(&edits.noise.params)
}

/// The spots `edits` takes out.
fn wanted_spots(edits: &EditParams) -> &[Spot] {
    let list = &edits.spots.params.list;
    let count = if edits.spots.enabled {
        list.len().min(Spots::MOST)
    } else {
        0
    };
    &list[..count]
}

/// `src` with its noise reduced and its spots taken out, as `edits` asks, before anything
/// else changes it.
fn prepared<'a>(src: Cow<'a, LinearImage>, edits: &EditParams) -> Cow<'a, LinearImage> {
    let mut image = match wanted_noise(edits) {
        Some(noise) => {
            let blend = noise::blend(noise);
            let mut image = clean(&src);
            image
                .pixels
                .par_iter_mut()
                .zip(&src.pixels)
                .for_each(|(cleaned, pixel)| *cleaned = blend(*pixel, *cleaned));
            Cow::Owned(image)
        }
        None => src,
    };
    let spots = wanted_spots(edits);
    if !spots.is_empty() {
        let size = (image.width, image.height);
        let needed = spot::needed(spots, size, Window::whole(size.0, size.1));
        spot::heal(image.to_mut(), size, &needed);
    }
    image
}

/// The pixels of `rect` of the picture `part` belongs to, with `noise` reduced.
fn quieted_part(part: Part, noise: Option<(&Noise, &LinearImage)>, rect: Window) -> LinearImage {
    let inner = rect.relative_to(part.rect);
    let Some((noise, cleaned)) = noise else {
        return trim(part.image, inner);
    };
    let blend = noise::blend(noise);
    let (from, across) = (part.rect.width as usize, rect.width as usize);
    let (left, top) = (inner.x as usize, inner.y as usize);
    let mut pixels = vec![[0.0; 3]; across * rect.height as usize];
    pixels
        .par_chunks_mut(across.max(1))
        .enumerate()
        .for_each(|(y, row)| {
            let start = (top + y) * from + left;
            let held = start..start + across;
            let pairs = part.image.pixels[held.clone()].iter();
            for (out, (pixel, cleaned)) in row.iter_mut().zip(pairs.zip(&cleaned.pixels[held])) {
                *out = blend(*pixel, *cleaned);
            }
        });
    part.image
        .with_pixels(rect.width, rect.height, pixels)
        .expect("sized to match")
}

/// Geometry, resize, the fused kernel, masks, then clarity, sharpen, and vignette, computed only for
/// `window` of a `frame`-sized output plus the margin detail needs. Borrows the source when
/// nothing changes it.
///
/// A frame larger than the shaped picture is made at the picture's own size and enlarged
/// last, so zooming past 100% magnifies the very pixels an export holds.
fn linear<'a>(
    src: Part<'a>,
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
) -> Cow<'a, LinearImage> {
    let (fw, fh) = frame;
    let window = window.clamp(fw, fh);
    let (geometry, shaped) = shape(src.size, edits);
    if enlarges(shaped, frame) {
        let rect = resample::source_rect(shaped, fw, fh, window);
        let part = linear(src, edits, shaped, rect);
        return Cow::Owned(resample::resize_part(&part, rect, shaped, fw, fh, window));
    }
    let outer = with_margin(edits, frame, window);
    let placed = match geometry {
        None if shaped == frame && outer == src.rect => Cow::Borrowed(src.image),
        None => Cow::Owned(resample::resize_part(
            src.image, src.rect, src.size, fw, fh, outer,
        )),
        Some(g) if shaped == frame => Cow::Owned(geometry::window_of(src, g, outer)),
        Some(g) => Cow::Owned(resample::resize_shaped(src, g, shaped, frame, outer)),
    };
    finish(placed, src.size, edits, frame, outer, window)
}

/// The kernel, masks, detail, and vignette over `image`, which holds `outer` of a
/// `frame`-sized output of a `source`-sized picture, cut to `window`.
fn finish<'a>(
    mut image: Cow<'a, LinearImage>,
    source: (u32, u32),
    edits: &EditParams,
    frame: (u32, u32),
    outer: Window,
    window: Window,
) -> Cow<'a, LinearImage> {
    let kernel = Kernel::compile(edits);
    if !kernel.is_identity() {
        kernel.apply(image.to_mut());
    }
    mask::apply(&mut image, source, edits, frame, (outer.x, outer.y));
    if has_detail(edits) {
        local::apply_detail(
            image.to_mut(),
            &edits.detail.params,
            frame.0.max(frame.1),
            window.relative_to(outer),
        );
    }
    if outer != window {
        image = Cow::Owned(trim(&image, window.relative_to(outer)));
    }
    if edits.vignette.enabled && local::vignette_has_effect(&edits.vignette.params) {
        local::apply_vignette(
            image.to_mut(),
            &edits.vignette.params,
            frame,
            (window.x, window.y),
        );
    }
    image
}

/// The geometry `edits` applies, if it changes anything, and the size it shapes a `size`
/// picture to.
fn shape(size: (u32, u32), edits: &EditParams) -> (Option<&Geometry>, (u32, u32)) {
    let geometry = edits
        .geometry
        .enabled
        .then_some(&edits.geometry.params)
        .filter(|g| !geometry::is_identity(g));
    let shaped = geometry.map_or(size, |g| geometry::shaped_size(size.0, size.1, g));
    (geometry, shaped)
}

fn enlarges(shaped: (u32, u32), frame: (u32, u32)) -> bool {
    frame.0 > shaped.0 || frame.1 > shaped.1
}

fn has_detail(edits: &EditParams) -> bool {
    edits.detail.enabled && local::has_effect(&edits.detail.params)
}

/// `window` plus the margin detail reads around it.
fn with_margin(edits: &EditParams, (fw, fh): (u32, u32), window: Window) -> Window {
    if has_detail(edits) {
        let margin = local::detail_margin(&edits.detail.params, fw.max(fh));
        window.grow(margin, fw, fh)
    } else {
        window
    }
}

/// The rectangle of a `size` picture that `render_part` reads to render `window` of a
/// `frame`-sized output.
pub fn source_window(
    size: (u32, u32),
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
) -> Window {
    needed(size, edits, frame, window).rect
}

fn needed(size: (u32, u32), edits: &EditParams, frame: (u32, u32), window: Window) -> spot::Needed {
    spot::needed(
        wanted_spots(edits),
        size,
        placed_window(size, edits, frame, window),
    )
}

/// The rectangle of a `size` picture that lands in `window` of a `frame`-sized output, with
/// what geometry and detail read around it.
fn placed_window(
    size: (u32, u32),
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
) -> Window {
    let (fw, fh) = frame;
    let window = window.clamp(fw, fh);
    let (geometry, shaped) = shape(size, edits);
    if enlarges(shaped, frame) {
        let rect = resample::source_rect(shaped, fw, fh, window);
        return placed_window(size, edits, shaped, rect);
    }
    let outer = with_margin(edits, frame, window);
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
    let (from, across) = (image.width as usize, window.width as usize);
    let (left, top) = (window.x as usize, window.y as usize);
    let mut pixels = vec![[0.0; 3]; across * window.height as usize];
    pixels
        .par_chunks_mut(across.max(1))
        .enumerate()
        .for_each(|(y, row)| {
            let start = (top + y) * from + left;
            row.copy_from_slice(&image.pixels[start..start + across]);
        });
    image
        .with_pixels(window.width, window.height, pixels)
        .expect("sized to match")
}

/// How many times the picture's own area a stored crop may cover. The box around an ordinary
/// photo straightened by 45 degrees is two or three times the photo.
const MAX_CROP_AREAS: u64 = 4;

/// `edits` with a crop far larger than the picture fitted back inside it. Such a crop is
/// nearly all empty corners, which on a long thin picture are thousands of times its size.
/// No crop tool makes one, but a sidecar can hold anything.
fn bounded<'e>((width, height): (u32, u32), edits: &'e EditParams) -> Cow<'e, EditParams> {
    let area = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
    let (geometry, shaped) = shape((width, height), edits);
    match geometry {
        Some(g) if area(shaped) > MAX_CROP_AREAS * area((width, height)) => {
            let canvas = crop::Canvas::new(width, height, g);
            let mut edits = edits.clone();
            edits.geometry.params.crop = canvas.crop(crop::refit(&canvas, canvas.rect(g.crop)));
            Cow::Owned(edits)
        }
        _ => Cow::Borrowed(edits),
    }
}

fn whole<'a>(src: &'a LinearImage, edits: &EditParams, spec: OutputSpec) -> Cow<'a, LinearImage> {
    let edits = spot::sourced(src, bounded((src.width, src.height), edits));
    let (w, h) = frame_size(src.width, src.height, &edits, spec);
    let all = Window::whole(w, h);
    match prepared(Cow::Borrowed(src), &edits) {
        Cow::Owned(image) => {
            Cow::Owned(linear(Part::whole(&image), &edits, (w, h), all).into_owned())
        }
        Cow::Borrowed(image) => linear(Part::whole(image), &edits, (w, h), all),
    }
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

/// `window` of the frame `render(src, edits, OutputSpec::Exact { width, height })` makes of the
/// picture `part` belongs to, where `frame` is `(width, height)`: the same pixels, computed
/// only where asked. It reads only `part`, which must hold
/// `source_window(part.size, edits, frame, window)`, and reduces the noise only if `part`
/// brings its cleaned pixels. A spot that leaves its source open does nothing here, as a part
/// cannot tell what suits it: see `Pyramid::sourced`. The histogram and clip mask cover the window. With
/// `mark_clipping`, clipped highlights are painted red and crushed shadows blue in the
/// pixels, over what the histogram counted.
pub fn render_part(
    part: Part,
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
    mark_clipping: bool,
) -> RenderOutput {
    on_viewer(|| draw_window(part, edits, frame, window, mark_clipping))
}

fn on_viewer<T: Send>(draw: impl FnOnce() -> T + Send) -> T {
    // A filmstrip RAW decode can occupy every global worker for hundreds of milliseconds.
    // Keep interactive windows on a small pool so the next drag need not wait for it.
    static VIEWER: LazyLock<Option<rayon::ThreadPool>> = LazyLock::new(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(rayon::current_num_threads().min(8))
            .thread_name(|i| format!("crema-viewer-{i}"))
            .build()
            .ok()
    });
    match &*VIEWER {
        Some(pool) => pool.install(draw),
        None => draw(),
    }
}

fn draw_window(
    part: Part,
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
    mark_clipping: bool,
) -> RenderOutput {
    // At 100% the unedited rows already hold the pixels the encoder needs.
    if part.size == frame && !edits.any_enabled() {
        let window = window.clamp(frame.0, frame.1);
        if window.width != 0 && window.height != 0 {
            return encode_window(part.image, window.relative_to(part.rect), mark_clipping);
        }
    }
    let noise = wanted_noise(edits).zip(part.cleaned);
    let needed = needed(part.size, edits, frame, window);
    if noise.is_none() && needed.is_untouched() {
        return encode8(&linear(part, edits, frame, window), mark_clipping);
    }
    let mut image = quieted_part(part, noise, needed.rect);
    spot::heal(&mut image, part.size, &needed);
    let part = Part {
        image: &image,
        cleaned: None,
        rect: needed.rect,
        size: part.size,
    };
    encode8(&linear(part, edits, frame, window), mark_clipping)
}

fn encode8(image: &LinearImage, mark_clipping: bool) -> RenderOutput {
    encode_window(
        image,
        Window::whole(image.width, image.height),
        mark_clipping,
    )
}

fn encode_window(image: &LinearImage, window: Window, mark_clipping: bool) -> RenderOutput {
    let out = output::rgba8(image, window, mark_clipping);
    RenderOutput {
        width: window.width,
        height: window.height,
        rgba8: out.samples,
        histogram: out.histogram,
        clipped: out.clipped,
    }
}

/// A 16-bit render for export.
pub fn render16(src: &LinearImage, edits: &EditParams, spec: OutputSpec) -> Render16Output {
    encode16(&whole(src, edits, spec))
}

/// `render16` that gives up `src`: its pixels are edited in place, or freed once geometry or
/// resizing has replaced them, before detail needs planes of its own.
pub fn export16(src: LinearImage, edits: &EditParams, spec: OutputSpec) -> Render16Output {
    encode16(&export_linear(src, edits, spec))
}

/// The rendered dimensions after fitting oversized stored crops back inside the image.
pub fn export_size(width: u32, height: u32, edits: &EditParams, spec: OutputSpec) -> (u32, u32) {
    frame_size(width, height, &bounded((width, height), edits), spec)
}

/// The RGB samples of `export16` without collecting display statistics.
pub fn export_pixels16(src: LinearImage, edits: &EditParams, spec: OutputSpec) -> Vec<u16> {
    output::pixels16(&export_linear(src, edits, spec))
}

fn export_linear(src: LinearImage, edits: &EditParams, spec: OutputSpec) -> LinearImage {
    let size = (src.width, src.height);
    let edits = spot::sourced(&src, bounded(size, edits));
    let src = prepared(Cow::Owned(src), &edits).into_owned();
    let frame = frame_size(size.0, size.1, &edits, spec);
    let all = Window::whole(frame.0, frame.1);
    let (geometry, shaped) = shape(size, &edits);
    if enlarges(shaped, frame) {
        return linear(Part::whole(&src), &edits, frame, all).into_owned();
    }
    let image = if geometry.is_none() && shaped == frame {
        src
    } else {
        let placing = EditParams {
            geometry: edits.geometry.clone(),
            ..EditParams::default()
        };
        let placed = linear(Part::whole(&src), &placing, frame, all).into_owned();
        drop(src);
        placed
    };
    finish(Cow::Owned(image), size, &edits, frame, all, all).into_owned()
}

fn encode16(image: &LinearImage) -> Render16Output {
    let out = output::rgb16(image);
    Render16Output {
        width: image.width,
        height: image.height,
        rgb16: out.samples,
        histogram: out.histogram,
        clipped: out.clipped,
    }
}
