//! The one-up viewer and the state of its tools.

use std::path::PathBuf;
use std::sync::Arc;

use crema_core::{AssetId, EditParams, History, Mask, Masks, Orientation};
use crema_io::{ExifSummary, LensCorrection, Parts};
use crema_pipeline::{OutputSpec, Place, Pyramid, frame_size, hue_saturation, takes_paint};
use iced::Rectangle;
use iced::widget::canvas;
use iced::widget::image::Handle;

use crate::crop::{CropSession, Mapping};
use crate::mask::{self, MaskSession, Screen, Tip};
use crate::panel::{Section, nearest_band};
use crate::spot::{self, SpotSession};

mod rendering;
mod viewport;

pub use rendering::{Detail, DetailAsk, Frame, RenderJob, Renders};
#[cfg(test)]
pub use viewport::plan;
pub use viewport::{Placement, View, Zoom, fit_rect, pan, view, zoom_at, zoom_to};

/// How much one wheel line zooms.
pub const WHEEL_STEP: f32 = 1.15;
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

/// The next picture to prepare, with its own lens setting.
#[derive(Clone, Debug, PartialEq)]
pub struct NextPhoto {
    pub path: PathBuf,
    pub lens: LensCorrection,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// While a slider moves: a smaller pyramid level at a fraction of the resolution.
    Draft,
    Full,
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
    pub edit_scroll: f32,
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
            edit_scroll: 0.0,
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
    pub edit_scroll: f32,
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
            edit_scroll: layout.edit_scroll,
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
            edit_scroll: self.edit_scroll,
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

    /// Keyboard zoom is centered on the viewport. Return whether the view changed.
    pub fn zoom_to(&mut self, to: ZoomTo, viewport: (f32, f32)) -> bool {
        let Some(full) = self.full() else {
            return false;
        };
        let middle = (viewport.0 / 2.0, viewport.1 / 2.0);
        let zoom = match to {
            ZoomTo::Fit => Zoom::Fit,
            ZoomTo::Scale(scale) => zoom_to(self.zoom, scale, full, viewport),
            ZoomTo::In => zoom_at(self.zoom, WHEEL_STEP.powi(3), middle, full, viewport),
            ZoomTo::Out => zoom_at(self.zoom, WHEEL_STEP.powi(-3), middle, full, viewport),
        };
        self.set_zoom(zoom)
    }

    pub fn zoom_wheel(&mut self, lines: f32, at: (f32, f32), viewport: (f32, f32)) -> bool {
        let Some(full) = self.full() else {
            return false;
        };
        self.set_zoom(zoom_at(
            self.zoom,
            WHEEL_STEP.powf(lines),
            at,
            full,
            viewport,
        ))
    }

    pub fn pan_to(&mut self, at: (f32, f32), viewport: (f32, f32)) -> bool {
        let (Some(last), Some(full)) = (self.panning, self.full()) else {
            return false;
        };
        self.panning = Some(at);
        self.set_zoom(pan(
            self.zoom,
            (at.0 - last.0, at.1 - last.1),
            full,
            viewport,
        ))
    }

    pub fn set_zoom(&mut self, zoom: Zoom) -> bool {
        std::mem::replace(&mut self.zoom, zoom) != zoom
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
    use crema_core::{CameraInfo, CaptureTime, ExposureInfo};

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
