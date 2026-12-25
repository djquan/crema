//! The one-up viewer's state and the geometry of putting a frame on screen.
//!
//! ```text
//!   full     the edited image at full resolution (pyramid level 0 through the geometry)
//!   frame    full scaled by `View::scale`, physical pixels; only `window` of it is drawn
//!   viewport the canvas, physical pixels; `offset` centers a window smaller than it
//!
//!   frame (W x H)
//!   +--------------------------------+
//!   |        window                  |
//!   |   +------------+               |
//!   |   |  on screen |               |
//!   |   +------------+               |
//!   +--------------------------------+
//! ```
//!
//! Renders run one at a time per viewer on the shell's render worker, newest generation
//! wins: a request made while one is running waits in the worker's one-entry mailbox,
//! replacing any older waiting request, and a result older than the frame on screen is
//! dropped.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crema_core::{AssetId, EditParams, History, LinearImage, Mask, Masks, Orientation};
use crema_io::{ExifSummary, LensCorrection, Parts};
use crema_pipeline::{
    CLEAN_REACH, Histogram, NoiseProfile, OutputSpec, Part, Place, Pyramid, Window, frame_size,
    hue_saturation, render_part, show_mask, source_window, takes_paint, wanted_noise,
};
use iced::Rectangle;
use iced::widget::canvas;
use iced::widget::image::{Allocation, Handle};

use crate::crop::{CropSession, Mapping};
use crate::mask::{self, MaskSession, Screen, Tip};
use crate::panel::{Section, nearest_band};
use crate::spot::{self, SpotSession};

pub const MAX_SCALE: f32 = 8.0;
/// How much one wheel line zooms.
pub const WHEEL_STEP: f32 = 1.15;
/// A draft render has this fraction of a full render's resolution on each axis.
pub const DRAFT_DIVISOR: f32 = 2.0;
/// A filmstrip cell's width including its gap, and the strip's side padding.
pub const FILM_CELL: f32 = 92.0;
pub const FILM_PAD: f32 = 8.0;

/// The shown positions the filmstrip has room for in `width`, around `focus` and kept
/// inside `0..count`.
pub fn film_range(focus: usize, count: usize, width: f32) -> std::ops::Range<usize> {
    let fits = (((width - 2.0 * FILM_PAD) / FILM_CELL).floor().max(1.0) as usize).min(count);
    let start = focus.saturating_sub(fits / 2).min(count - fits);
    start..start + fits
}

/// A fixed zoom, or a step in or out around the middle of the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomTo {
    Fit,
    Scale(f32),
    In,
    Out,
}

/// The mouse over the image, in logical pixels from the image area's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pointer {
    Pressed(f32, f32),
    /// A press of the middle button, which pans whatever tool is open.
    Grabbed(f32, f32),
    /// Only sent while a button is down.
    Moved(f32, f32),
    Released,
    /// Lines scrolled, positive away from the user (zoom in), and where.
    Wheel(f32, f32, f32),
}

/// Which file of a RAW+JPEG pair is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Raw,
    Jpeg,
}

/// A decoded picture, and what its lens correction was.
#[derive(Clone, Debug)]
pub struct Opened {
    pub pyramid: Arc<Pyramid>,
    pub lens: LensCorrection,
    /// What the file's own lens data corrects, applied or not.
    pub parts: Parts,
}

/// The lens correction of the picture on screen, and of the one on its way to replace it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LensState {
    /// What the source shown was decoded with; `None` until it is.
    pub applied: Option<LensCorrection>,
    /// What the file's own lens data corrects; `None` until it is known.
    pub parts: Option<Parts>,
    /// The decode asked for and not delivered yet.
    pub asked: Option<LensCorrection>,
    /// The decode that failed, so the source shown stayed. It is not asked for again until
    /// the window is focused or the switch is used.
    pub failed: Option<LensCorrection>,
}

impl LensState {
    /// Whether the source shown has to be decoded again to be the one the edits want.
    pub fn is_due(&self, wanted: LensCorrection) -> bool {
        self.asked.is_none()
            && self.failed != Some(wanted)
            && self.applied.is_some_and(|applied| applied != wanted)
            && self.parts.is_some_and(Parts::any)
    }

    /// The line the panel shows under the lens switch: what the picture on screen is, which
    /// is not what the switch says when the file could not be read again.
    pub fn line(&self) -> String {
        let Some(parts) = self.parts else {
            return String::new();
        };
        if !parts.any() {
            return "This file carries no lens data Crema can use.".to_owned();
        }
        let names: Vec<&str> = [
            (parts.distortion, "distortion"),
            (parts.dark_corners, "dark corners"),
            (parts.fringing, "color fringing"),
        ]
        .into_iter()
        .filter_map(|(held, name)| held.then_some(name))
        .collect();
        let names = match names[..] {
            [one] => one.to_owned(),
            [first, second] => format!("{first} and {second}"),
            [first, second, third] => format!("{first}, {second}, and {third}"),
            _ => names.join(", "),
        };
        let shown = match self.applied {
            Some(LensCorrection::On) => format!("Corrected: {names}."),
            _ => format!("Not applied. The file carries data for {names}."),
        };
        match self.failed {
            Some(_) => format!("{shown} The file could not be read again to change this."),
            None => shown,
        }
    }
}

/// The picture on screen without its noise. It takes seconds to make, so it is made once,
/// when the edits first ask for it, and the sliders blend it with the picture.
#[derive(Clone, Debug, Default)]
pub enum Cleaned {
    #[default]
    Missing,
    /// On its way; the picture shows its noise meanwhile.
    Asked,
    Ready(Arc<Pyramid>),
    /// It is not tried again until noise reduction is switched off and on.
    Failed,
}

impl Cleaned {
    /// The line the panel shows under the sliders.
    pub fn line(&self) -> &'static str {
        match self {
            Cleaned::Missing | Cleaned::Ready(_) => "",
            Cleaned::Asked => "Finding the noise…",
            Cleaned::Failed => "The noise could not be reduced here.",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Source {
    Loading,
    Ready(Arc<Pyramid>),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zoom {
    Fit,
    /// Physical pixels per full-resolution pixel, around a center given as a fraction of
    /// the frame.
    Scale {
        scale: f32,
        center: [f32; 2],
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// While a slider moves: a smaller pyramid level at a fraction of the resolution.
    Draft,
    Full,
}

/// Where a frame's pixels belong.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    /// A stand-in, the thumbnail or embedded preview, fitted to the viewport.
    Fit,
    /// The window at `(x, y)` of the whole picture rendered `frame` big. A draft's frame
    /// is about half the view's, rounded, so each axis scales by its own ratio.
    At { frame: (u32, u32), x: u32, y: u32 },
}

/// A picture ready to draw.
#[derive(Clone, Debug)]
pub struct Frame {
    pub generation: u64,
    pub image: Handle,
    /// The image in the renderer's memory. The renderer uploads a large image in the
    /// background and draws nothing for it until then; a frame goes on screen only once
    /// it holds this, so the picture before it stays up meanwhile.
    pub allocation: Option<Allocation>,
    pub width: u32,
    pub height: u32,
    pub placement: Placement,
    pub histogram: Option<Box<Histogram>>,
    pub quality: Quality,
    /// How long the render took on its worker.
    pub elapsed: Duration,
}

/// iced_wgpu uploads an RGBA image this big or bigger on its one background thread, an
/// image at a time and each waiting on the GPU, and draws nothing for it until then. A
/// smaller one it uploads within the frame that first draws it.
const BACKGROUND_UPLOAD_BYTES: usize = 2 * 1024 * 1024;

impl Frame {
    /// The renderer draws this frame the first time it is on screen, without an
    /// allocation first. Allocating one anyway would queue it behind every other
    /// side's upload on iced's background thread.
    pub fn draws_at_once(&self) -> bool {
        self.width as usize * self.height as usize * 4 < BACKGROUND_UPLOAD_BYTES
    }
}

/// What the viewer shows of the frame at its current zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub scale: f32,
    pub frame: (u32, u32),
    pub window: Window,
    /// Where the window's top-left corner sits in the viewport.
    pub offset: (f32, f32),
}

/// The fit scale never enlarges past 1:1.
pub fn fit_scale(full: (u32, u32), viewport: (f32, f32)) -> f32 {
    if full.0 == 0 || full.1 == 0 {
        return 1.0;
    }
    (viewport.0 / full.0 as f32)
        .min(viewport.1 / full.1 as f32)
        .min(1.0)
}

pub fn view(zoom: Zoom, full: (u32, u32), viewport: (f32, f32)) -> View {
    let (scale, center) = match zoom {
        Zoom::Fit => (fit_scale(full, viewport), [0.5, 0.5]),
        Zoom::Scale { scale, center } => (scale, center),
    };
    let frame = (
        ((full.0 as f32 * scale).round() as u32).max(1),
        ((full.1 as f32 * scale).round() as u32).max(1),
    );
    let axis = |size: u32, port: f32, center: f32| {
        let span = (port.floor().max(1.0) as u32).min(size);
        let start = (center * size as f32 - span as f32 / 2.0).round();
        let start = start.clamp(0.0, (size - span) as f32) as u32;
        (start, span, (port - span as f32) / 2.0)
    };
    let (x, width, ox) = axis(frame.0, viewport.0, center[0]);
    let (y, height, oy) = axis(frame.1, viewport.1, center[1]);
    View {
        scale,
        frame,
        window: Window {
            x,
            y,
            width,
            height,
        },
        offset: (ox, oy),
    }
}

impl View {
    /// The point under `cursor` (viewport pixels) as a fraction of the frame, if the
    /// frame is there.
    pub fn point(&self, cursor: (f32, f32)) -> Option<[f32; 2]> {
        let x = (cursor.0 - self.offset.0 + self.window.x as f32) / self.frame.0 as f32;
        let y = (cursor.1 - self.offset.1 + self.window.y as f32) / self.frame.1 as f32;
        ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some([x, y])
    }

    /// Where a frame with this placement and size lands in the viewport.
    pub fn rect(&self, placement: Placement, size: (u32, u32), viewport: (f32, f32)) -> Rectangle {
        match placement {
            Placement::Fit => fit_rect(size, viewport),
            Placement::At { frame, x, y } => {
                let kx = self.frame.0 as f32 / frame.0 as f32;
                let ky = self.frame.1 as f32 / frame.1 as f32;
                Rectangle {
                    x: x as f32 * kx - self.window.x as f32 + self.offset.0,
                    y: y as f32 * ky - self.window.y as f32 + self.offset.1,
                    width: size.0 as f32 * kx,
                    height: size.1 as f32 * ky,
                }
            }
        }
    }
}

/// A stand-in picture scaled to fill the viewport one way and centered the other.
pub fn fit_rect(size: (u32, u32), viewport: (f32, f32)) -> Rectangle {
    let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let k = (viewport.0 / w).min(viewport.1 / h);
    let (dw, dh) = (w * k, h * k);
    Rectangle {
        x: (viewport.0 - dw) / 2.0,
        y: (viewport.1 - dh) / 2.0,
        width: dw,
        height: dh,
    }
}

/// `zoom` scaled by `factor`, keeping the point under `cursor` where it is. Zooming out
/// past the fit scale snaps to fit.
pub fn zoom_at(
    zoom: Zoom,
    factor: f32,
    cursor: (f32, f32),
    full: (u32, u32),
    viewport: (f32, f32),
) -> Zoom {
    let before = view(zoom, full, viewport);
    let fit = fit_scale(full, viewport);
    let scale = (before.scale * factor).min(MAX_SCALE);
    if scale <= fit * 1.0001 {
        return Zoom::Fit;
    }
    let under = [
        ((cursor.0 - before.offset.0 + before.window.x as f32) / before.frame.0 as f32)
            .clamp(0.0, 1.0),
        ((cursor.1 - before.offset.1 + before.window.y as f32) / before.frame.1 as f32)
            .clamp(0.0, 1.0),
    ];
    scaled(scale, under, cursor, full, viewport)
}

/// A zoom at `scale` that puts the frame point `under` (a fraction) at `cursor`.
fn scaled(
    scale: f32,
    under: [f32; 2],
    cursor: (f32, f32),
    full: (u32, u32),
    viewport: (f32, f32),
) -> Zoom {
    let frame = (full.0 as f32 * scale, full.1 as f32 * scale);
    let span = (frame.0.min(viewport.0), frame.1.min(viewport.1));
    let offset = ((viewport.0 - span.0) / 2.0, (viewport.1 - span.1) / 2.0);
    let center = [
        (under[0] * frame.0 - (cursor.0 - offset.0) + span.0 / 2.0) / frame.0,
        (under[1] * frame.1 - (cursor.1 - offset.1) + span.1 / 2.0) / frame.1,
    ];
    settle(Zoom::Scale { scale, center }, full, viewport)
}

/// A fixed zoom (100%, 200%) around the center of what is on screen now.
pub fn zoom_to(zoom: Zoom, scale: f32, full: (u32, u32), viewport: (f32, f32)) -> Zoom {
    let middle = (viewport.0 / 2.0, viewport.1 / 2.0);
    let now = view(zoom, full, viewport);
    let under = now.point(middle).unwrap_or([0.5, 0.5]);
    scaled(scale.min(MAX_SCALE), under, middle, full, viewport)
}

/// Moves the image by `delta` viewport pixels, as dragging it does.
pub fn pan(zoom: Zoom, delta: (f32, f32), full: (u32, u32), viewport: (f32, f32)) -> Zoom {
    match zoom {
        Zoom::Fit => Zoom::Fit,
        Zoom::Scale { scale, center } => {
            let frame = (full.0 as f32 * scale, full.1 as f32 * scale);
            let center = [center[0] - delta.0 / frame.0, center[1] - delta.1 / frame.1];
            settle(Zoom::Scale { scale, center }, full, viewport)
        }
    }
}

/// Stores the center the view actually shows, so panning past an edge does not build up
/// distance that must be dragged back before the image moves.
fn settle(zoom: Zoom, full: (u32, u32), viewport: (f32, f32)) -> Zoom {
    match zoom {
        Zoom::Fit => Zoom::Fit,
        Zoom::Scale { scale, .. } => {
            let v = view(zoom, full, viewport);
            Zoom::Scale {
                scale,
                center: [
                    (v.window.x as f32 + v.window.width as f32 / 2.0) / v.frame.0 as f32,
                    (v.window.y as f32 + v.window.height as f32 / 2.0) / v.frame.1 as f32,
                ],
            }
        }
    }
}

/// What to render for a view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// The pyramid level to render from.
    pub level: usize,
    pub frame: (u32, u32),
    pub window: Window,
    pub placement: Placement,
}

/// The smallest pyramid level that still covers the frame, and the frame and window at
/// the quality asked for. `levels` are the pyramid's sizes, largest first.
pub fn plan(levels: &[(u32, u32)], edits: &EditParams, view: &View, quality: Quality) -> Plan {
    let (frame, window) = match quality {
        Quality::Full => (view.frame, view.window),
        Quality::Draft => {
            let d = DRAFT_DIVISOR;
            let frame = (
                ((view.frame.0 as f32 / d).round() as u32).max(1),
                ((view.frame.1 as f32 / d).round() as u32).max(1),
            );
            // Start rounded down and end rounded up, so the draft covers the whole window.
            let span = |start: u32, len: u32, size: u32| {
                let from = ((start as f32 / d) as u32).min(size - 1);
                let to = (((start + len) as f32 / d).ceil() as u32).clamp(from + 1, size);
                (from, to - from)
            };
            let (x, width) = span(view.window.x, view.window.width, frame.0);
            let (y, height) = span(view.window.y, view.window.height, frame.1);
            (
                frame,
                Window {
                    x,
                    y,
                    width,
                    height,
                },
            )
        }
    };
    let level = (0..levels.len())
        .rev()
        .find(|&i| {
            let (w, h) = frame_size(levels[i].0, levels[i].1, edits, OutputSpec::Full);
            w >= frame.0 && h >= frame.1
        })
        .unwrap_or(0);
    Plan {
        level,
        frame,
        window,
        placement: Placement::At {
            frame,
            x: window.x,
            y: window.y,
        },
    }
}

/// One render for a worker.
#[derive(Clone, Debug)]
pub struct RenderJob {
    pub session: u64,
    pub generation: u64,
    pub source: Arc<Pyramid>,
    /// The source without its noise, once there is one.
    pub cleaned: Option<Arc<Pyramid>>,
    /// A full-resolution part of a shrunk picture holding what the plan reads, rendered
    /// from in place of the pyramid.
    pub detail: Option<Arc<Detail>>,
    pub edits: EditParams,
    pub plan: Plan,
    pub quality: Quality,
    /// Paint clipped highlights red and crushed shadows blue into the picture.
    pub clipping: bool,
    /// Tint where this mask applies.
    pub show_mask: Option<usize>,
}

impl RenderJob {
    /// Renders on the calling thread; the shell calls this on a worker.
    pub fn run(&self) -> Frame {
        let started = std::time::Instant::now();
        let (frame, window) = (self.plan.frame, self.plan.window);
        let part = match &self.detail {
            Some(detail) => Part {
                image: &detail.image,
                cleaned: detail.cleaned.as_ref(),
                rect: detail.rect,
                size: self.source.size(),
            },
            None => {
                let level = self.plan.level.min(self.source.levels().len() - 1);
                Part {
                    cleaned: self.cleaned.as_ref().map(|c| &c.levels()[level]),
                    ..Part::whole(&self.source.levels()[level])
                }
            }
        };
        let mut out = render_part(part, &self.edits, frame, window, self.clipping);
        if let Some(index) = self.show_mask {
            show_mask(
                &mut out,
                self.source.size(),
                &self.edits,
                index,
                frame,
                window,
            );
        }
        Frame {
            generation: self.generation,
            image: Handle::from_rgba(out.width, out.height, out.rgba8),
            allocation: None,
            width: out.width,
            height: out.height,
            placement: self.plan.placement,
            histogram: Some(Box::new(out.histogram)),
            quality: self.quality,
            elapsed: started.elapsed(),
        }
    }
}

/// `rect` of the upright picture at full resolution.
#[derive(Debug)]
pub struct Detail {
    pub rect: Window,
    pub image: LinearImage,
    /// `image` without its noise, when that was asked for.
    pub cleaned: Option<LinearImage>,
}

/// A detail to decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetailAsk {
    pub rect: Window,
    /// The part of the picture to measure the noise in, when the detail is to be cleaned.
    pub noise: Option<Window>,
}

/// A render to run, and the part of the picture to decode at full resolution for a
/// sharper one, when the shrunk pyramid falls short of the view.
#[derive(Debug)]
pub struct Asked {
    pub job: RenderJob,
    pub detail: Option<DetailAsk>,
}

/// Whether `outer` holds all of `inner`.
fn holds(outer: Window, inner: Window) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.width <= outer.x + outer.width
        && inner.y + inner.height <= outer.y + outer.height
}

/// The most pixels of a detail read ahead of a pan. A spot covered from far away can make
/// what a view needs far larger than the view.
const MOST_AHEAD: u64 = 48 << 20;

/// `rect` grown by half its size on each side, inside a `size` picture, so a pan within
/// the view's own width or height needs no new detail.
fn widen(rect: Window, size: (u32, u32)) -> Window {
    if 4 * u64::from(rect.width) * u64::from(rect.height) > MOST_AHEAD {
        return rect;
    }
    grow(rect, (rect.width / 2, rect.height / 2), size)
}

/// `rect` grown by `(dx, dy)` on each side, inside a `size` picture.
fn grow(rect: Window, (dx, dy): (u32, u32), size: (u32, u32)) -> Window {
    let x = rect.x.saturating_sub(dx);
    let y = rect.y.saturating_sub(dy);
    Window {
        x,
        y,
        width: (rect.x + rect.width + dx).min(size.0) - x,
        height: (rect.y + rect.height + dy).min(size.1) - y,
    }
}

/// Numbers the renders asked for and remembers which one is on screen.
#[derive(Clone, Debug, Default)]
pub struct Renders {
    next: u64,
    shown: u64,
}

impl Renders {
    /// Numbers `job`.
    pub fn submit(&mut self, mut job: RenderJob) -> RenderJob {
        self.next += 1;
        job.generation = self.next;
        job
    }

    /// Whether a render is newer than the frame on screen.
    pub fn newer(&self, generation: u64) -> bool {
        generation > self.shown
    }

    /// A render is ready to go on screen. Says whether to show it: it is newer than the
    /// frame on screen.
    pub fn finished(&mut self, generation: u64) -> bool {
        let show = generation > self.shown;
        if show {
            self.shown = generation;
        }
        show
    }

    /// The newest render asked for is on screen.
    pub fn idle(&self) -> bool {
        self.shown == self.next
    }

    pub fn latest(&self) -> u64 {
        self.next
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Edit,
    Info,
    Keywords,
}

/// How the side panel was left: its tab, which edit sections are open, the brush, and the
/// size of a spot. The next picture opens with the panel the same way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelLayout {
    pub panel: Panel,
    pub expanded: [bool; Section::ALL.len()],
    pub tip: Tip,
    pub spot_tip: spot::Tip,
}

impl Default for PanelLayout {
    fn default() -> PanelLayout {
        let mut expanded = [false; Section::ALL.len()];
        expanded[Section::Tone.index()] = true;
        PanelLayout {
            panel: Panel::Edit,
            expanded,
            tip: Tip::default(),
            spot_tip: spot::Tip::default(),
        }
    }
}

/// Curves editor channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Rgb,
    Red,
    Green,
    Blue,
}

impl Channel {
    pub const ALL: [Channel; 4] = [Channel::Rgb, Channel::Red, Channel::Green, Channel::Blue];
}

/// What the next click on the image does instead of panning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
    WhiteBalance,
    HslBand,
}

/// A slider, a curve point, or a mask, or a spot moving, or a brush stroke. What it shows is the
/// history's preview until it ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drag {
    Slider,
    /// The index of the curve point.
    CurvePoint(usize),
    /// The selected mask, held since a press at this source fraction.
    Mask {
        grip: mask::Grip,
        from: [f64; 2],
    },
    Paint,
    /// The selected spot, held since a press at this source fraction.
    Spot {
        grip: spot::Grip,
        from: [f64; 2],
        /// The press that holds it made it.
        fresh: bool,
    },
}

/// The file facts the info panel lists.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub exif: ExifSummary,
    pub file_size: Option<u64>,
}

pub struct Viewer {
    pub asset: AssetId,
    /// The file the viewer shows.
    pub path: PathBuf,
    /// Unique per opening, so results for an asset left behind are dropped.
    pub session: u64,
    pub side: Side,
    pub source: Source,
    pub lens: LensState,
    pub cleaned: Cleaned,
    /// A full-resolution part of a shrunk picture, for zooms the pyramid falls short of.
    pub detail: Option<Arc<Detail>>,
    /// The part asked for and not decoded yet.
    pub asked: Option<DetailAsk>,
    /// A part could not be decoded. None is asked for again until the view leaves full size.
    pub unread: bool,
    history: History,
    pub auto_request: Option<u64>,
    pub sample_request: Option<u64>,
    next_request: u64,
    drag: Option<Drag>,
    pub frame: Option<Frame>,
    pub zoom: Zoom,
    pub before: bool,
    pub clipping: bool,
    pub panel: Panel,
    pub expanded: [bool; Section::ALL.len()],
    pub hsl_band: u8,
    pub curve_channel: Channel,
    pub histogram_channels: [bool; 3],
    /// The histogram's drawn shape, kept until the frame or the shown channels change.
    pub histogram_cache: canvas::Cache,
    pub info: Option<Result<Info, String>>,
    pub renders: Renders,
    pub picker: Option<Picker>,
    /// The last cursor position of a pan in progress.
    pub panning: Option<(f32, f32)>,
    /// The crop tool, while it is open.
    pub crop: Option<CropSession>,
    /// The screen mapping a crop press measures with until it lets go. A turn rescales
    /// the picture under a still pointer; measuring with the mapping of the press keeps
    /// the turn from chasing its own rescaling.
    pub crop_press: Option<Mapping>,
    /// The mask tool, while it is open.
    pub mask: Option<MaskSession>,
    /// Tint where the selected mask applies.
    pub show_mask: bool,
    pub tip: Tip,
    /// The spot tool, while it is open.
    pub spotting: Option<SpotSession>,
    pub spot_tip: spot::Tip,
}

impl Viewer {
    pub fn new(
        asset: AssetId,
        path: PathBuf,
        session: u64,
        side: Side,
        history: History,
        layout: PanelLayout,
    ) -> Viewer {
        Viewer {
            asset,
            path,
            session,
            side,
            source: Source::Loading,
            lens: LensState::default(),
            cleaned: Cleaned::default(),
            detail: None,
            asked: None,
            unread: false,
            history,
            auto_request: None,
            sample_request: None,
            next_request: 0,
            drag: None,
            frame: None,
            zoom: Zoom::Fit,
            before: false,
            clipping: false,
            panel: layout.panel,
            expanded: layout.expanded,
            hsl_band: 0,
            curve_channel: Channel::Rgb,
            histogram_channels: [true; 3],
            histogram_cache: canvas::Cache::new(),
            info: None,
            renders: Renders::default(),
            picker: None,
            panning: None,
            crop: None,
            crop_press: None,
            mask: None,
            show_mask: false,
            tip: layout.tip,
            spotting: None,
            spot_tip: layout.spot_tip,
        }
    }

    pub fn layout(&self) -> PanelLayout {
        PanelLayout {
            panel: self.panel,
            expanded: self.expanded,
            tip: self.tip,
            spot_tip: self.spot_tip,
        }
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn next_request(&mut self) -> u64 {
        self.next_request += 1;
        self.next_request
    }

    pub fn begin_auto(&mut self) -> u64 {
        let request = self.next_request();
        self.sample_request = None;
        self.auto_request = Some(request);
        request
    }

    fn cancel_adjustments(&mut self) {
        self.auto_request = None;
        self.sample_request = None;
    }

    pub fn cancel_analysis(&mut self) {
        self.cancel_adjustments();
        if let Some(tool) = &mut self.mask {
            tool.finding = None;
        }
    }

    /// Puts `frame` on screen.
    pub fn show(&mut self, frame: Frame) {
        self.frame = Some(frame);
        self.histogram_cache.clear();
    }

    pub fn drag(&self) -> Option<Drag> {
        self.drag
    }

    /// Shows `edits` as the state of `drag`, recording nothing yet.
    pub fn preview(&mut self, drag: Drag, edits: EditParams) {
        self.cancel_adjustments();
        self.history.preview(edits);
        self.drag = Some(drag);
    }

    /// Ends the drag in progress, recording what it shows as one entry.
    pub fn release(&mut self) {
        self.cancel_adjustments();
        self.history.commit();
        self.drag = None;
    }

    /// Records `edits` as one entry. A drag in progress is over: its preview is dropped.
    pub fn record(&mut self, edits: EditParams) {
        self.cancel_adjustments();
        self.keeping_the_selection(|history| history.push(edits));
        self.drag = None;
    }

    /// Runs `step` on the history, keeping the selection on the mask or spot it is on.
    fn keeping_the_selection<T>(&mut self, step: impl FnOnce(&mut History) -> T) -> T {
        let before = self.history.current().clone();
        let done = step(&mut self.history);
        let after = self.history.current();
        if let Some(MaskSession { selected, .. }) = &mut self.mask {
            let (before, after) = (&before.masks.params.list, &after.masks.params.list);
            *selected = mask::follow(*selected, before, after);
        }
        if let Some(SpotSession { selected }) = &mut self.spotting {
            let (before, after) = (&before.spots.params.list, &after.spots.params.list);
            *selected = mask::follow(*selected, before, after);
        }
        done
    }

    /// Steps back, dropping a drag in progress. Returns whether the edits changed.
    pub fn undo(&mut self) -> bool {
        self.cancel_adjustments();
        self.drag = None;
        self.keeping_the_selection(History::undo)
    }

    /// Steps forward. Never during a drag, whose preview would discard the redo tail.
    /// Returns whether the edits changed.
    pub fn redo(&mut self) -> bool {
        self.cancel_adjustments();
        self.keeping_the_selection(History::redo)
    }

    /// The edits the picture shows: none for the before view or a pair's JPEG, and the
    /// whole straightened image while the crop tool is open.
    pub fn shown_edits(&self) -> EditParams {
        if let Some(session) = &self.crop {
            let mut edits = self.history().current().clone();
            edits.geometry.enabled = true;
            edits.geometry.params = session.view_geometry();
            edits
        } else if self.before || self.side == Side::Jpeg {
            EditParams::default()
        } else {
            self.history().current().clone()
        }
    }

    /// The decoded source's size, upright.
    pub fn source_size(&self) -> Option<(u32, u32)> {
        Some(self.pyramid()?.size())
    }

    /// Between the crop tool's canvas and the stage, while the tool is open.
    pub fn crop_mapping(&self, viewport: (f32, f32), scale_factor: f32) -> Option<Mapping> {
        let session = self.crop.as_ref()?;
        Some(Mapping::new(
            &session.canvas(),
            self.view(viewport)?,
            scale_factor,
        ))
    }

    /// The mask in hand and its place in the list. An index past the list's end, as after
    /// undoing the mask it named, is no mask.
    pub fn selected_mask(&self) -> Option<(usize, &Mask)> {
        let index = self.mask?.selected.filter(|i| *i < Masks::MOST)?;
        let mask = self.history.current().masks.params.list.get(index)?;
        Some((index, mask))
    }

    /// Whether the selected mask has room for more paint.
    pub fn takes_paint(&self) -> bool {
        self.selected_mask()
            .zip(self.source_size())
            .is_some_and(|((index, _), source)| {
                takes_paint(&self.history.current().masks.params, index, source)
            })
    }

    /// The mask to tint: the one in hand, when asked to and while it would otherwise not
    /// show at all.
    pub fn tinted_mask(&self) -> Option<usize> {
        let (index, mask) = self.selected_mask()?;
        (!self.before && (self.show_mask || mask::is_neutral(mask))).then_some(index)
    }

    /// Between the edited picture and the stage, for the handles of the mask and spot tools.
    pub fn screen(&self, viewport: (f32, f32), scale_factor: f32) -> Option<Screen> {
        if self.before || self.crop.is_some() {
            return None;
        }
        let view = self.view(viewport)?;
        let place = Place::new(self.source_size()?, &self.shown_edits(), view.frame)?;
        Some(Screen::new(place, view, scale_factor))
    }

    pub fn pyramid(&self) -> Option<&Arc<Pyramid>> {
        match &self.source {
            Source::Ready(pyramid) => Some(pyramid),
            _ => None,
        }
    }

    /// The lens correction the edits shown ask the source to be decoded with.
    pub fn wanted_lens(&self) -> LensCorrection {
        LensCorrection::when(self.history.current().lens.enabled)
    }

    /// A picture was decoded: it takes the place of the one shown, and of all made from it.
    pub fn put_source(&mut self, source: Source) {
        self.cancel_analysis();
        self.source = source;
        self.cleaned = Cleaned::Missing;
        self.detail = None;
        self.asked = None;
        self.unread = false;
    }

    /// The edited image's size at full resolution, once decoded.
    pub fn full(&self) -> Option<(u32, u32)> {
        let (width, height) = self.pyramid()?.size();
        let edits = if let Some(crop) = &self.crop {
            let mut edits = EditParams::default();
            edits.geometry.enabled = true;
            edits.geometry.params = crop.view_geometry();
            edits
        } else if self.before || self.side == Side::Jpeg {
            return Some((width, height));
        } else {
            return Some(frame_size(
                width,
                height,
                self.history.current(),
                OutputSpec::Full,
            ));
        };
        Some(frame_size(width, height, &edits, OutputSpec::Full))
    }

    pub fn view(&self, viewport: (f32, f32)) -> Option<View> {
        Some(view(self.zoom, self.full()?, viewport))
    }

    /// Gives the spots that leave their source open one from this picture, as pasted ones do.
    /// An export chooses for itself in the same way, so this is no change to save.
    fn choose_sources(&mut self) {
        let picture = self.pyramid().filter(|_| self.side != Side::Jpeg);
        if let Some(edits) = picture.and_then(|p| p.sourced(self.history.current())) {
            self.history.fill_in(edits);
        }
    }

    /// Asks for a render of what the viewer shows now, or `None` when nothing is decoded.
    /// A view the shrunk pyramid of a large picture falls short of renders from the
    /// detail decoded for it; until that is decoded, from the pyramid, asking for it.
    pub fn render(&mut self, quality: Quality, viewport: (f32, f32)) -> Option<Asked> {
        let source = Arc::clone(self.pyramid()?);
        self.choose_sources();
        let edits = self.shown_edits();
        let (width, height) = source.size();
        let view = view(
            self.zoom,
            frame_size(width, height, &edits, OutputSpec::Full),
            viewport,
        );
        let levels: Vec<(u32, u32)> = source
            .levels()
            .iter()
            .map(|l| (l.width, l.height))
            .collect();
        let plan = plan(&levels, &edits, &view, quality);
        let top = frame_size(levels[0].0, levels[0].1, &edits, OutputSpec::Full);
        let short =
            source.is_shrunk() && plan.level == 0 && (top.0 < plan.frame.0 || top.1 < plan.frame.1);
        let mut wanted = None;
        let detail = if short {
            let needed = source_window(source.size(), &edits, plan.frame, plan.window);
            let noise = wanted_noise(&edits).map(|_| NoiseProfile::sample(source.size()));
            let reads = match noise {
                Some(_) => grow(needed, (CLEAN_REACH, CLEAN_REACH), source.size()),
                None => needed,
            };
            let serves = |rect, cleaned| holds(rect, reads) && (cleaned || noise.is_none());
            let held = (self.detail.as_ref()).is_some_and(|d| serves(d.rect, d.cleaned.is_some()));
            let asked = self
                .asked
                .is_some_and(|a| serves(a.rect, a.noise.is_some()));
            if !(held || asked || self.unread)
                && quality == Quality::Full
                && self.lens.asked.is_none()
            {
                let rect = widen(reads, source.size());
                self.asked = Some(DetailAsk { rect, noise });
                wanted = self.asked;
            }
            self.detail.clone().filter(|d| holds(d.rect, needed))
        } else {
            if quality == Quality::Full {
                self.detail = None;
                self.asked = None;
                self.unread = false;
            }
            None
        };
        let job = RenderJob {
            session: self.session,
            generation: 0,
            plan,
            source,
            cleaned: match &self.cleaned {
                Cleaned::Ready(cleaned) => Some(Arc::clone(cleaned)),
                _ => None,
            },
            detail,
            edits,
            quality,
            clipping: self.clipping,
            show_mask: self.tinted_mask(),
        };
        Some(Asked {
            job: self.renders.submit(job),
            detail: wanted,
        })
    }

    /// A detail decode finished: show it if it is what the viewer still wants.
    pub fn detailed(
        &mut self,
        ask: DetailAsk,
        result: Result<Arc<Detail>, String>,
    ) -> Result<(), String> {
        if self.asked == Some(ask) {
            self.asked = None;
        }
        self.unread = result.is_err();
        self.detail = Some(result?);
        Ok(())
    }

    /// The decoded image is on screen at full quality and nothing more is coming.
    pub fn settled(&self) -> bool {
        self.auto_request.is_none()
            && self.sample_request.is_none()
            && self.mask.is_none_or(|m| m.finding.is_none())
            && (matches!(self.source, Source::Failed(_))
                || (self.renders.idle()
                    && self.asked.is_none()
                    && self.lens.asked.is_none()
                    && !matches!(self.cleaned, Cleaned::Asked)
                    && self.frame.as_ref().is_some_and(|f| {
                        f.generation == self.renders.latest() && f.quality == Quality::Full
                    })))
    }

    /// Where the presented frame lands in the viewport, physical pixels.
    pub fn frame_rect(&self, viewport: (f32, f32)) -> Option<Rectangle> {
        let frame = self.frame.as_ref()?;
        let size = (frame.width, frame.height);
        match frame.placement {
            Placement::Fit => Some(fit_rect(size, viewport)),
            placement => Some(self.view(viewport)?.rect(placement, size, viewport)),
        }
    }

    /// The band whose hue the presented frame shows at `point`, a fraction of the frame.
    pub fn band_at(&self, point: [f32; 2]) -> Option<u8> {
        let frame = self.frame.as_ref()?;
        let Placement::At { frame: whole, x, y } = frame.placement else {
            return None;
        };
        let px = sample_pixel(point[0], whole.0) - i64::from(x);
        let py = sample_pixel(point[1], whole.1) - i64::from(y);
        let rgb = rgb_at(&frame.image, px, py)?;
        hue(rgb).map(nearest_band)
    }
}

/// A frame fraction can land one floating-point step below a pixel boundary
/// after the trip through viewport coordinates. The far edge belongs to the last pixel.
pub(crate) fn sample_pixel(fraction: f32, size: u32) -> i64 {
    let at = fraction * size as f32;
    let pixel = at.next_up().min(at.ceil()) as u32;
    i64::from(pixel.min(size.saturating_sub(1)))
}

/// The pixel of an RGBA handle at `(x, y)`.
pub fn rgb_at(handle: &Handle, x: i64, y: i64) -> Option<[u8; 3]> {
    let Handle::Rgba {
        width,
        height,
        pixels,
        ..
    } = handle
    else {
        return None;
    };
    if x < 0 || y < 0 || x >= i64::from(*width) || y >= i64::from(*height) {
        return None;
    }
    let i = ((y as usize) * (*width as usize) + x as usize) * 4;
    Some([pixels[i], pixels[i + 1], pixels[i + 2]])
}

/// Hue in degrees, or `None` for a grey: less than 4 code values between the largest and
/// smallest channel.
fn hue(rgb: [u8; 3]) -> Option<f32> {
    let p = rgb.map(f32::from);
    let (sector, saturation) = hue_saturation(p);
    let chroma = saturation * p[0].max(p[1]).max(p[2]);
    (chroma > 3.5).then_some(sector * 60.0)
}

/// The info panel's rows, in Nitro's order.
pub fn info_rows(name: &str, info: &Info) -> Vec<(&'static str, String)> {
    let exif = &info.exif;
    let mut rows = vec![("File Name", name.to_string())];
    if let Some(time) = exif.captured {
        let (y, mo, d, h, mi, s) = time.civil();
        rows.push((
            "Captured",
            format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}"),
        ));
    }
    if let Some(camera) = &exif.camera {
        let model = if camera.model.starts_with(&camera.make) {
            camera.model.clone()
        } else {
            format!("{} {}", camera.make, camera.model)
        };
        rows.push(("Camera", model.trim().to_string()));
        if let Some(lens) = &camera.lens {
            rows.push(("Lens", lens.clone()));
        }
    }
    if let Some(mm) = exif.exposure.as_ref().and_then(|e| e.focal_length_mm) {
        rows.push(("Focal Length", format!("{mm:.0} mm")));
    }
    if let Some((w, h)) = exif.dimensions {
        let (w, h) = match exif.orientation {
            Orientation::Transpose
            | Orientation::Rotate90
            | Orientation::Transverse
            | Orientation::Rotate270 => (h, w),
            _ => (w, h),
        };
        rows.push(("Dimensions", format!("{w} × {h}")));
        rows.push((
            "Megapixels",
            format!("{:.1} MP", f64::from(w) * f64::from(h) / 1e6),
        ));
    }
    if let Some(bytes) = info.file_size {
        rows.push(("File Size", file_size(bytes)));
    }
    if let Some(exposure) = &exif.exposure {
        let parts: Vec<String> = [
            exposure.exposure_time_s.map(shutter),
            exposure.f_number.map(|f| format!("ƒ/{f:.1}")),
            exposure.iso.map(|iso| format!("ISO {iso}")),
            exposure.exposure_bias_ev.map(|ev| format!("{ev:+.1} ev")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !parts.is_empty() {
            rows.push(("Exposure", parts.join("  ")));
        }
    }
    rows
}

/// `1/500 s`, `0.6 s`, `2 s`.
pub fn shutter(seconds: f64) -> String {
    if seconds <= 0.0 || !seconds.is_finite() {
        return "?".into();
    }
    if seconds < 0.5 {
        format!("1/{:.0} s", 1.0 / seconds)
    } else if (seconds - seconds.round()).abs() < 0.05 {
        format!("{:.0} s", seconds)
    } else {
        format!("{seconds:.1} s")
    }
}

/// `61.0 MB`, decimal units as file managers show them.
pub fn file_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{bytes} bytes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crema_core::{CameraInfo, CaptureTime, ExposureInfo, LinearImage};

    const PORT: (f32, f32) = (1000.0, 800.0);
    const FULL: (u32, u32) = (9504, 6336);

    #[test]
    fn the_filmstrip_centers_the_focus_and_stays_inside_the_list() {
        let width = 2.0 * FILM_PAD + 9.5 * FILM_CELL;
        assert_eq!(film_range(50, 100, width), 46..55);
        assert_eq!(film_range(1, 100, width), 0..9);
        assert_eq!(film_range(99, 100, width), 91..100);
        assert_eq!(film_range(2, 4, width), 0..4);
        assert_eq!(film_range(0, 1, 10.0), 0..1);
    }

    #[test]
    fn fit_shows_the_whole_frame_centered_and_never_enlarges() {
        let v = view(Zoom::Fit, FULL, PORT);
        assert!((v.scale - 1000.0 / 9504.0).abs() < 1e-6);
        assert_eq!(v.frame, (1000, 667));
        assert_eq!(v.window, Window::whole(1000, 667));
        assert_eq!(v.offset, (0.0, 66.5));
        let small = view(Zoom::Fit, (400, 300), PORT);
        assert_eq!(small.scale, 1.0);
        assert_eq!(small.window, Window::whole(400, 300));
        assert_eq!(small.offset, (300.0, 250.0));
    }

    #[test]
    fn a_zoomed_view_shows_the_window_around_its_center_inside_the_frame() {
        let v = view(
            Zoom::Scale {
                scale: 1.0,
                center: [0.5, 0.5],
            },
            FULL,
            PORT,
        );
        assert_eq!(v.frame, FULL);
        assert_eq!(
            v.window,
            Window {
                x: 4252,
                y: 2768,
                width: 1000,
                height: 800
            }
        );
        let corner = view(
            Zoom::Scale {
                scale: 1.0,
                center: [-3.0, 9.0],
            },
            FULL,
            PORT,
        );
        assert_eq!((corner.window.x, corner.window.y), (0, 6336 - 800));
    }

    #[test]
    fn wheel_zoom_keeps_the_point_under_the_cursor() {
        let cursor = (700.0, 200.0);
        let mut zoom = Zoom::Fit;
        for _ in 0..12 {
            let before = view(zoom, FULL, PORT);
            let under = before.point(cursor).unwrap();
            zoom = zoom_at(zoom, WHEEL_STEP, cursor, FULL, PORT);
            let v = view(zoom, FULL, PORT);
            let now = v.point(cursor).unwrap();
            // An axis the frame does not fill stays centered instead.
            let port = [PORT.0, PORT.1];
            for axis in 0..2 {
                let size = [v.frame.0, v.frame.1][axis] as f32;
                let was = [before.frame.0, before.frame.1][axis] as f32;
                if size > port[axis] && was > port[axis] {
                    assert!(
                        (now[axis] - under[axis]).abs() < 1.5 / size,
                        "{under:?} moved to {now:?} at scale {}",
                        v.scale
                    );
                }
            }
        }
        for _ in 0..40 {
            zoom = zoom_at(zoom, 1.0 / WHEEL_STEP, cursor, FULL, PORT);
        }
        assert_eq!(zoom, Zoom::Fit, "zooming out far enough returns to fit");
        let mut big = Zoom::Fit;
        for _ in 0..80 {
            big = zoom_at(big, WHEEL_STEP, cursor, FULL, PORT);
        }
        assert_eq!(view(big, FULL, PORT).scale, MAX_SCALE);
    }

    #[test]
    fn zoom_to_keeps_the_middle_of_the_screen() {
        let z = zoom_to(Zoom::Fit, 1.0, FULL, PORT);
        let v = view(z, FULL, PORT);
        assert_eq!(v.scale, 1.0);
        let middle = v.point((500.0, 400.0)).unwrap();
        assert!((middle[0] - 0.5).abs() < 1e-3 && (middle[1] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn panning_moves_the_window_and_stops_at_the_edges() {
        let start = Zoom::Scale {
            scale: 1.0,
            center: [0.5, 0.5],
        };
        let moved = pan(start, (100.0, -50.0), FULL, PORT);
        let (a, b) = (view(start, FULL, PORT), view(moved, FULL, PORT));
        assert_eq!(b.window.x, a.window.x - 100);
        assert_eq!(b.window.y, a.window.y + 50);
        let far = pan(start, (1e6, 0.0), FULL, PORT);
        assert_eq!(view(far, FULL, PORT).window.x, 0);
        let back = pan(far, (-10.0, 0.0), FULL, PORT);
        assert_eq!(
            view(back, FULL, PORT).window.x,
            10,
            "no dead distance builds up past the edge"
        );
        assert_eq!(pan(Zoom::Fit, (5.0, 5.0), FULL, PORT), Zoom::Fit);
    }

    #[test]
    fn frames_land_where_their_placement_says() {
        let v = view(Zoom::Fit, FULL, PORT);
        let full = v.rect(
            Placement::At {
                frame: v.frame,
                x: 0,
                y: 0,
            },
            v.frame,
            PORT,
        );
        assert_eq!(
            full,
            Rectangle::new((0.0, 66.5).into(), (1000.0, 667.0).into())
        );
        let draft = v.rect(
            Placement::At {
                frame: (500, 334),
                x: 0,
                y: 0,
            },
            (500, 334),
            PORT,
        );
        assert_eq!(draft, full, "a half-size draft is stretched to fill");
        let preview = v.rect(Placement::Fit, (1616, 1080), PORT);
        assert!((preview.width - 1000.0).abs() < 1e-3);
        assert!((preview.y - (800.0 - 1080.0 * 1000.0 / 1616.0) / 2.0).abs() < 1e-3);
        let zoomed = view(
            Zoom::Scale {
                scale: 1.0,
                center: [0.5, 0.5],
            },
            FULL,
            PORT,
        );
        let stale = zoomed.rect(
            Placement::At {
                frame: zoomed.frame,
                x: zoomed.window.x + 10,
                y: zoomed.window.y,
            },
            (1000, 800),
            PORT,
        );
        assert_eq!(
            (stale.x, stale.y),
            (10.0, 0.0),
            "an older pan shows shifted"
        );
    }

    fn levels() -> Vec<(u32, u32)> {
        vec![(9504, 6336), (4752, 3168), (2376, 1584), (1188, 792)]
    }

    #[test]
    fn a_draft_frame_lands_exactly_on_the_full_frame() {
        let edits = EditParams::default();
        let zooms = [
            Zoom::Fit,
            Zoom::Scale {
                scale: 0.33375,
                center: [0.71, 0.29],
            },
        ];
        for zoom in zooms {
            let v = view(zoom, FULL, PORT);
            assert!(v.frame.1 % 2 == 1, "an odd frame side: {:?}", v.frame);
            for quality in [Quality::Full, Quality::Draft] {
                let p = plan(&levels(), &edits, &v, quality);
                let size = (p.window.width, p.window.height);
                let rect = v.rect(p.placement, size, PORT);
                let at = |x: u32, y: u32| {
                    (
                        rect.x + (x as f32 - p.window.x as f32) * rect.width / size.0 as f32,
                        rect.y + (y as f32 - p.window.y as f32) * rect.height / size.1 as f32,
                    )
                };
                let start = (
                    v.offset.0 - v.window.x as f32,
                    v.offset.1 - v.window.y as f32,
                );
                let end = (start.0 + v.frame.0 as f32, start.1 + v.frame.1 as f32);
                for (got, want) in [(at(0, 0), start), (at(p.frame.0, p.frame.1), end)] {
                    assert!(
                        (got.0 - want.0).abs() < 1e-2 && (got.1 - want.1).abs() < 1e-2,
                        "{zoom:?} {quality:?}: {got:?} should be {want:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_draft_covers_every_viewport_pixel_the_full_window_shows() {
        let edits = EditParams::default();
        for port in [PORT, (999.0, 801.0)] {
            for i in 0..60 {
                let center = [0.5 + i as f32 * 1e-4, 0.5 + i as f32 * 7e-5];
                let v = view(Zoom::Scale { scale: 1.0, center }, FULL, port);
                let p = plan(&levels(), &edits, &v, Quality::Draft);
                let rect = v.rect(p.placement, (p.window.width, p.window.height), port);
                let shown = (
                    v.offset.0,
                    v.offset.1,
                    v.offset.0 + v.window.width as f32,
                    v.offset.1 + v.window.height as f32,
                );
                assert!(
                    rect.x <= shown.0 + 1e-3
                        && rect.y <= shown.1 + 1e-3
                        && rect.x + rect.width >= shown.2 - 1e-3
                        && rect.y + rect.height >= shown.3 - 1e-3,
                    "{:?} drafted as {:?} lands at {rect:?}, short of {shown:?}",
                    v.window,
                    p.window
                );
            }
        }
    }

    #[test]
    fn plans_take_the_smallest_level_that_covers_the_frame() {
        let edits = EditParams::default();
        let fit = view(Zoom::Fit, FULL, (2200.0, 1500.0));
        let full = plan(&levels(), &edits, &fit, Quality::Full);
        assert_eq!(full.level, 2);
        assert_eq!(full.frame, fit.frame);
        assert_eq!(full.window, fit.window);
        let draft = plan(&levels(), &edits, &fit, Quality::Draft);
        assert_eq!(draft.level, 3);
        assert_eq!(fit.frame, (2200, 1467));
        assert_eq!(draft.frame, (1100, 734));
        assert_eq!(draft.window, Window::whole(1100, 734));
        assert_eq!(
            draft.placement,
            Placement::At {
                frame: (1100, 734),
                x: 0,
                y: 0
            }
        );
        let one = view(
            Zoom::Scale {
                scale: 1.0,
                center: [0.5, 0.5],
            },
            FULL,
            (2200.0, 1500.0),
        );
        assert_eq!(plan(&levels(), &edits, &one, Quality::Full).level, 0);
        assert_eq!(plan(&levels(), &edits, &one, Quality::Draft).level, 1);
    }

    #[test]
    fn a_crop_needs_a_bigger_level_for_the_same_frame() {
        let mut edits = EditParams::default();
        edits.geometry.enabled = true;
        edits.geometry.params.crop = Some(crema_core::CropRect {
            x: 0.25,
            y: 0.25,
            width: 0.5,
            height: 0.5,
        });
        let full = frame_size(9504, 6336, &edits, OutputSpec::Full);
        assert_eq!(full, (4752, 3168));
        let v = view(Zoom::Fit, full, (2200.0, 1500.0));
        assert_eq!(plan(&levels(), &edits, &v, Quality::Full).level, 1);
    }

    fn job() -> RenderJob {
        RenderJob {
            session: 1,
            generation: 0,
            source: Arc::new(Pyramid::build(
                LinearImage::new(2, 2, vec![[0.5; 3]; 4]).unwrap(),
            )),
            cleaned: None,
            detail: None,
            edits: EditParams::default(),
            plan: plan(
                &[(2, 2)],
                &EditParams::default(),
                &view(Zoom::Fit, (2, 2), PORT),
                Quality::Full,
            ),
            quality: Quality::Full,
            clipping: false,
            show_mask: None,
        }
    }

    #[test]
    fn renders_are_numbered_and_the_viewer_is_idle_once_the_newest_is_on_screen() {
        let mut r = Renders::default();
        assert!(r.idle());
        assert_eq!(r.submit(job()).generation, 1);
        assert_eq!(r.submit(job()).generation, 2);
        assert_eq!(r.submit(job()).generation, 3);
        assert!(!r.idle());
        assert!(r.finished(1));
        assert!(!r.idle(), "1 is on screen but 3 was asked for");
        assert!(r.finished(3));
        assert!(r.idle());
        assert_eq!(r.latest(), 3);
    }

    #[test]
    fn a_result_older_than_the_frame_on_screen_is_dropped() {
        let mut r = Renders::default();
        r.submit(job());
        assert!(r.finished(1));
        r.submit(job());
        assert!(r.finished(2));
        assert!(!r.finished(1), "generation 1 arriving after 2 is stale");
        assert!(r.idle(), "2 is still the frame on screen");
    }

    #[test]
    fn info_lists_the_file_facts() {
        let info = Info {
            exif: ExifSummary {
                camera: Some(CameraInfo {
                    make: "SONY".into(),
                    model: "ILCE-7RM5".into(),
                    lens: Some("FE 24-70mm F2.8 GM II".into()),
                }),
                exposure: Some(ExposureInfo {
                    exposure_time_s: Some(1.0 / 500.0),
                    f_number: Some(8.0),
                    iso: Some(100),
                    exposure_bias_ev: Some(0.3),
                    focal_length_mm: Some(35.0),
                }),
                captured: CaptureTime::from_civil(2025, 3, 30, 10, 34, 22),
                millis: None,
                dimensions: Some((9504, 6336)),
                orientation: Orientation::Rotate90,
                gps: None,
            },
            file_size: Some(63_959_040),
        };
        assert_eq!(
            info_rows("DSC00294.ARW", &info),
            vec![
                ("File Name", "DSC00294.ARW".to_string()),
                ("Captured", "2025-03-30 10:34:22".to_string()),
                ("Camera", "SONY ILCE-7RM5".to_string()),
                ("Lens", "FE 24-70mm F2.8 GM II".to_string()),
                ("Focal Length", "35 mm".to_string()),
                ("Dimensions", "6336 × 9504".to_string()),
                ("Megapixels", "60.2 MP".to_string()),
                ("File Size", "64.0 MB".to_string()),
                ("Exposure", "1/500 s  ƒ/8.0  ISO 100  +0.3 ev".to_string()),
            ]
        );
        let bare = Info {
            exif: ExifSummary::default(),
            file_size: None,
        };
        assert_eq!(
            info_rows("x.jpg", &bare),
            vec![("File Name", "x.jpg".into())]
        );
    }

    #[test]
    fn shutter_and_size_print_like_a_camera_and_a_file_manager() {
        assert_eq!(shutter(1.0 / 4000.0), "1/4000 s");
        assert_eq!(shutter(0.6), "0.6 s");
        assert_eq!(shutter(2.0), "2 s");
        assert_eq!(file_size(512), "512 bytes");
        assert_eq!(file_size(2_558_225), "2.6 MB");
    }

    #[test]
    fn hues_pick_bands_and_greys_pick_none() {
        assert_eq!(hue([200, 20, 20]).map(nearest_band), Some(0));
        assert_eq!(hue([20, 40, 220]).map(nearest_band), Some(5));
        assert_eq!(hue([128, 128, 129]), None);
        assert_eq!(hue([128, 128, 131]), None, "3 code values is still grey");
        assert_eq!(hue([0, 255, 255]), Some(180.0));
        assert_eq!(hue([3, 7, 7]), Some(180.0), "4 code values has a hue");
        assert!((hue([255, 128, 0]).unwrap() - 30.1).abs() < 0.1);
        assert!(
            (hue([255, 0, 128]).unwrap() - 329.9).abs() < 0.1,
            "hues below red wrap to just under 360"
        );
        let handle = Handle::from_rgba(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255]);
        assert_eq!(rgb_at(&handle, 1, 0), Some([0, 255, 0]));
        assert_eq!(rgb_at(&handle, 2, 0), None);
        assert_eq!(rgb_at(&handle, -1, 0), None);
    }
}
