//! The crop tool's working state, and how its rectangle meets the screen.
//!
//! While the tool is open the viewer shows the whole straightened image, empty corners
//! and all, with the crop drawn over it. Nothing reaches the history until Done, which
//! records the whole session as one entry; Cancel leaves the history as it was.

use crema_core::{Aspect, CropRect, Geometry};
use crema_pipeline::crop::{self, Canvas, Field, Handle, Rect};
use iced::Rectangle;

use crate::viewer::View;

/// How close to a handle, in logical pixels, a press grabs it.
pub const HANDLE_REACH: f32 = 12.0;
/// The straighten range, degrees either way.
pub const MAX_ANGLE: f32 = 45.0;

/// The lines drawn inside the crop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guides {
    None,
    Thirds,
    Grid,
}

impl Guides {
    pub const ALL: [Guides; 3] = [Guides::None, Guides::Thirds, Guides::Grid];

    pub fn label(self) -> &'static str {
        match self {
            Guides::None => "None",
            Guides::Thirds => "Thirds",
            Guides::Grid => "Grid",
        }
    }

    /// Where the lines cross each side, as fractions of it.
    pub fn lines(self) -> Vec<f32> {
        let n = match self {
            Guides::None => return Vec::new(),
            Guides::Thirds => 3,
            Guides::Grid => 6,
        };
        (1..n).map(|i| i as f32 / n as f32).collect()
    }
}

/// An aspect preset. A ratio is stored as named, landscape; the crop's own orientation
/// decides which way it applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Free,
    Original,
    Ratio(u16, u16),
}

impl Preset {
    pub const ALL: [Preset; 8] = [
        Preset::Free,
        Preset::Original,
        Preset::Ratio(1, 1),
        Preset::Ratio(3, 2),
        Preset::Ratio(4, 3),
        Preset::Ratio(5, 4),
        Preset::Ratio(16, 9),
        Preset::Ratio(7, 5),
    ];

    /// The name on its button. Ratios read the way round the crop is.
    pub fn label(self, portrait: bool) -> String {
        match self {
            Preset::Free => "Freeform".into(),
            Preset::Original => "Original".into(),
            Preset::Ratio(1, 1) => "Square".into(),
            Preset::Ratio(w, h) if portrait => format!("{h}:{w}"),
            Preset::Ratio(w, h) => format!("{w}:{h}"),
        }
    }

    pub fn aspect(self) -> Aspect {
        match self {
            Preset::Free => Aspect::Free,
            Preset::Original => Aspect::Original,
            Preset::Ratio(width, height) => Aspect::Fixed { width, height },
        }
    }

    /// The preset a stored aspect is, whichever way round it was stored.
    pub fn of(aspect: Aspect) -> Preset {
        match aspect {
            Aspect::Free => Preset::Free,
            Aspect::Original => Preset::Original,
            Aspect::Fixed { width, height } => Preset::Ratio(width.max(height), width.min(height)),
        }
    }

    /// How scripts name it: `free`, `original`, `1:1`, `3:2`.
    pub fn parse(text: &str) -> Option<Preset> {
        match text {
            "free" => Some(Preset::Free),
            "original" => Some(Preset::Original),
            _ => {
                let (w, h) = text.split_once(':')?;
                let preset = Preset::Ratio(w.parse().ok()?, h.parse().ok()?);
                Preset::ALL.contains(&preset).then_some(preset)
            }
        }
    }
}

/// What a press on the stage takes hold of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    Handle(Handle),
    /// Inside the crop: moves it.
    Move,
    /// Outside the crop: turns the picture under it.
    Rotate,
}

/// A press in progress: what it holds and how things were when it began.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Grab {
    grip: Grip,
    rect: Rect,
    angle: f32,
    from: (f64, f64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct CropSession {
    /// The working quarter turn, straighten angle, crop, and aspect.
    pub geometry: Geometry,
    /// The upright source's size.
    source: (u32, u32),
    pub guides: Guides,
    /// The numeric fields as typed: X, Y, W, H.
    pub fields: [String; 4],
    grab: Option<Grab>,
    /// The crop as it was before the angle started to change. Each new angle refits this
    /// one, not the last fit, so turning back restores the crop.
    unturned: Option<Rect>,
}

impl CropSession {
    /// A session on `geometry`, whose stored crop is taken as it would render: one with no
    /// size is no crop, and one that is too small or outside the picture is fitted to it.
    pub fn new(mut geometry: Geometry, source: (u32, u32)) -> CropSession {
        geometry.crop = geometry.crop.and_then(CropRect::normalized);
        let mut session = CropSession {
            geometry,
            source,
            guides: Guides::Thirds,
            fields: Default::default(),
            grab: None,
            unturned: None,
        };
        let canvas = session.canvas();
        session.geometry.crop = canvas.crop(crop::refit(&canvas, session.rect()));
        session.show_numbers();
        session
    }

    pub fn canvas(&self) -> Canvas {
        Canvas::new(self.source.0, self.source.1, &self.geometry)
    }

    pub fn rect(&self) -> Rect {
        self.canvas().rect(self.geometry.crop)
    }

    /// The aspect lock as width over height, `None` for freeform.
    pub fn lock(&self) -> Option<f64> {
        crop::lock(self.geometry.aspect, &self.canvas(), self.rect())
    }

    /// What the stage renders while the tool is open: the whole straightened image.
    pub fn view_geometry(&self) -> Geometry {
        let canvas = self.canvas();
        Geometry {
            crop: canvas.crop(canvas.bounds()),
            ..self.geometry.clone()
        }
    }

    pub fn grabbed(&self) -> Option<Grip> {
        self.grab.map(|g| g.grip)
    }

    fn set_rect(&mut self, rect: Rect) {
        self.geometry.crop = self.canvas().crop(rect);
        self.unturned = None;
        self.show_numbers();
    }

    fn show_numbers(&mut self) {
        let numbers = crop::numbers(&self.canvas(), self.rect());
        self.fields = numbers.map(|n| n.to_string());
    }

    /// Takes hold of `grip` at canvas point `at`.
    pub fn press(&mut self, grip: Grip, at: (f64, f64)) {
        self.grab = Some(Grab {
            grip,
            rect: self.rect(),
            angle: self.geometry.straighten_deg,
            from: at,
        });
    }

    /// The press moved to `at`. Returns whether the angle changed, which needs a render;
    /// a crop that only moves or resizes is drawn over the picture already on screen.
    pub fn drag(&mut self, at: (f64, f64)) -> bool {
        let Some(grab) = self.grab else {
            return false;
        };
        match grab.grip {
            Grip::Move => {
                let by = (at.0 - grab.from.0, at.1 - grab.from.1);
                let rect = crop::translate(&self.canvas(), grab.rect, by);
                self.set_rect(rect);
                false
            }
            Grip::Handle(handle) => {
                let ratio = crop::lock(self.geometry.aspect, &self.canvas(), grab.rect);
                let rect = crop::resize(&self.canvas(), grab.rect, handle, at, ratio);
                self.set_rect(rect);
                false
            }
            Grip::Rotate => {
                let c = grab.rect.center();
                let turn = |p: (f64, f64)| (p.1 - c.1).atan2(p.0 - c.0);
                let delta = (turn(at) - turn(grab.from)).to_degrees();
                let delta = (delta + 180.0).rem_euclid(360.0) - 180.0;
                self.turn_to(grab.angle + delta as f32, grab.rect)
            }
        }
    }

    /// Lets go. Returns whether the press was turning the picture.
    pub fn release(&mut self) -> bool {
        self.grab.take().is_some_and(|g| g.grip == Grip::Rotate)
    }

    /// Sets the straighten angle from the slider or a field.
    pub fn set_angle(&mut self, degrees: f32) -> bool {
        let basis = self.unturned.unwrap_or_else(|| self.rect());
        self.turn_to(degrees, basis)
    }

    /// Sets the angle, refitting `basis` to the new canvas. Returns whether it changed.
    fn turn_to(&mut self, degrees: f32, basis: Rect) -> bool {
        let degrees = if degrees.is_finite() {
            (degrees * 100.0).round() / 100.0
        } else {
            0.0
        }
        .clamp(-MAX_ANGLE, MAX_ANGLE);
        if degrees == self.geometry.straighten_deg {
            return false;
        }
        self.geometry.straighten_deg = degrees;
        let rect = crop::refit(&self.canvas(), basis);
        self.geometry.crop = self.canvas().crop(rect);
        self.unturned = Some(basis);
        self.show_numbers();
        true
    }

    pub fn set_preset(&mut self, preset: Preset) {
        self.geometry.aspect = preset.aspect();
        if let Some(ratio) = self.lock() {
            let rect = crop::with_ratio(&self.canvas(), self.rect(), ratio);
            self.set_rect(rect);
        }
    }

    /// The crop is taller than it is wide.
    pub fn portrait(&self) -> bool {
        let rect = self.rect();
        rect.height > rect.width
    }

    /// Turns the crop between landscape and portrait.
    pub fn swap(&mut self) {
        let rect = crop::swap(&self.canvas(), self.rect());
        self.set_rect(rect);
    }

    /// A quarter turn of the whole picture; the crop turns with it.
    pub fn turn(&mut self, clockwise: bool) {
        self.geometry = turned(&self.geometry, clockwise);
        self.grab = None;
        self.unturned = None;
        self.show_numbers();
    }

    pub fn type_field(&mut self, field: Field, text: String) {
        self.fields[field.index()] = text;
    }

    /// Applies what was typed in `field`, as dragging would, then shows the result.
    pub fn submit_field(&mut self, field: Field) {
        let text = self.fields[field.index()].trim();
        match text.parse::<f64>() {
            Ok(value) if value.is_finite() => {
                let rect =
                    crop::with_number(&self.canvas(), self.rect(), field, value, self.lock());
                self.set_rect(rect);
            }
            _ => self.show_numbers(),
        }
    }

    /// What Done records.
    pub fn result(&self) -> Geometry {
        self.geometry.clone()
    }
}

/// `geometry` after a quarter turn of the whole picture, its crop turned with it.
pub fn turned(geometry: &Geometry, clockwise: bool) -> Geometry {
    Geometry {
        rotation: crop::turned(geometry.rotation, clockwise),
        crop: geometry.crop.map(|c| crop::turn(c, clockwise)),
        ..geometry.clone()
    }
}

/// Between the canvas and the stage: canvas pixels to logical pixels from the stage's
/// top-left corner and back, through the view's zoom and pan.
#[derive(Clone, Copy, Debug)]
pub struct Mapping {
    bounds: Rect,
    view: View,
    scale_factor: f32,
}

impl Mapping {
    /// `view` must be the view of the session's `view_geometry`, whose frame is the
    /// canvas bounds.
    pub fn new(canvas: &Canvas, view: View, scale_factor: f32) -> Mapping {
        Mapping {
            bounds: canvas.bounds(),
            view,
            scale_factor,
        }
    }

    pub fn on_screen(&self, p: (f64, f64)) -> (f32, f32) {
        let b = self.bounds;
        let v = &self.view;
        let fx = ((p.0 - b.x) / b.width) as f32 * v.frame.0 as f32;
        let fy = ((p.1 - b.y) / b.height) as f32 * v.frame.1 as f32;
        (
            (fx - v.window.x as f32 + v.offset.0) / self.scale_factor,
            (fy - v.window.y as f32 + v.offset.1) / self.scale_factor,
        )
    }

    pub fn on_canvas(&self, s: (f32, f32)) -> (f64, f64) {
        let b = self.bounds;
        let v = &self.view;
        let fx = s.0 * self.scale_factor - v.offset.0 + v.window.x as f32;
        let fy = s.1 * self.scale_factor - v.offset.1 + v.window.y as f32;
        (
            b.x + f64::from(fx / v.frame.0 as f32) * b.width,
            b.y + f64::from(fy / v.frame.1 as f32) * b.height,
        )
    }

    pub fn rect(&self, r: Rect) -> Rectangle {
        let (x0, y0) = self.on_screen((r.x, r.y));
        let (x1, y1) = self.on_screen((r.right(), r.bottom()));
        Rectangle {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        }
    }
}

/// Where a handle of a crop drawn at `rect` sits on screen.
pub fn handle_point(rect: Rectangle, handle: Handle) -> (f32, f32) {
    let (sx, sy) = handle.sides();
    let at = |side: i8, start: f32, len: f32| start + len * (f32::from(side) + 1.0) / 2.0;
    (at(sx, rect.x, rect.width), at(sy, rect.y, rect.height))
}

/// What a press at `at` takes hold of on a crop drawn at `rect`: the nearest handle in
/// reach, corners before edges, else the crop inside it or the picture outside.
pub fn grip_at(rect: Rectangle, at: (f32, f32)) -> Grip {
    let distance = |h: Handle| {
        let p = handle_point(rect, h);
        (p.0 - at.0).hypot(p.1 - at.1)
    };
    let corner = |h: Handle| h.sides().0 != 0 && h.sides().1 != 0;
    let near = Handle::ALL
        .into_iter()
        .filter(|&h| distance(h) <= HANDLE_REACH)
        .min_by(|&a, &b| {
            corner(b)
                .cmp(&corner(a))
                .then(distance(a).total_cmp(&distance(b)))
        });
    match near {
        Some(handle) => Grip::Handle(handle),
        None if rect.contains(iced::Point::new(at.0, at.1)) => Grip::Move,
        None => Grip::Rotate,
    }
}

#[cfg(test)]
mod tests {
    use crema_core::Rotation;
    use crema_pipeline::Window;

    use super::*;
    use crate::viewer::{Zoom, view};

    const SOURCE: (u32, u32) = (600, 400);

    /// The same rectangle, up to the stored crop's single precision.
    #[track_caller]
    fn near(a: Rect, b: Rect) {
        let close = |x: f64, y: f64| (x - y).abs() < 1e-3;
        assert!(
            close(a.x, b.x)
                && close(a.y, b.y)
                && close(a.width, b.width)
                && close(a.height, b.height),
            "{a:?} is not {b:?}"
        );
    }

    fn session(angle: f32) -> CropSession {
        CropSession::new(
            Geometry {
                straighten_deg: angle,
                ..Geometry::default()
            },
            SOURCE,
        )
    }

    #[test]
    fn a_new_session_shows_the_frame_and_its_numbers() {
        let s = session(0.0);
        near(s.rect(), s.canvas().full());
        assert_eq!(s.fields, ["0", "0", "600", "400"].map(String::from));
        assert_eq!(
            s.view_geometry().crop,
            None,
            "nothing to show past an untilted image"
        );
        let tilted = session(10.0);
        let shown = tilted.view_geometry();
        assert!(
            shown.crop.is_some_and(|c| c.x < 0.0 && c.width > 1.0),
            "{shown:?}"
        );
    }

    fn stored(crop: CropRect) -> CropSession {
        CropSession::new(
            Geometry {
                crop: Some(crop),
                straighten_deg: 7.5,
                ..Geometry::default()
            },
            SOURCE,
        )
    }

    #[test]
    fn a_stored_crop_with_no_size_opens_as_the_whole_frame() {
        for (width, height) in [
            (f32::NAN, 0.25),
            (0.5, f32::NEG_INFINITY),
            (0.0, 0.0),
            (-0.6, -0.6),
        ] {
            let mut s = stored(CropRect {
                x: 0.1,
                y: 0.2,
                width,
                height,
            });
            near(s.rect(), s.canvas().full());
            s.press(Grip::Move, (0.0, 0.0));
            s.drag((5.0, 5.0));
            s.release();
            let crop = s.result().crop.expect("the move stores a crop");
            assert!(
                [crop.x, crop.y, crop.width, crop.height]
                    .iter()
                    .all(|v| v.is_finite()),
                "{width} x {height}: Done would store {crop:?}"
            );
            assert!(
                s.fields.iter().all(|f| f.parse::<i64>().is_ok()),
                "{:?}",
                s.fields
            );
        }
    }

    #[test]
    fn a_stored_speck_opens_at_the_minimum_size_inside_the_picture() {
        let mut s = stored(CropRect {
            x: 0.999,
            y: -0.2,
            width: 1e-6,
            height: 1e-6,
        });
        let (rect, min) = (s.rect(), s.canvas().min_side());
        assert!(s.canvas().fits(rect), "{rect:?}");
        assert!(
            rect.width >= min - 1e-3 && rect.height >= min - 1e-3,
            "{rect:?}"
        );
        s.press(
            Grip::Handle(Handle::BottomRight),
            Handle::BottomRight.point(rect),
        );
        s.drag((rect.right() - 40.0, rect.bottom() + 40.0));
        s.release();
        assert!(
            s.rect().height > rect.height,
            "its handles grow it: {:?}",
            s.rect()
        );
    }

    #[test]
    fn dragging_a_handle_resizes_and_moving_keeps_the_size() {
        let mut s = session(0.0);
        let start = s.rect();
        s.press(Grip::Handle(Handle::BottomRight), (300.0, 200.0));
        assert!(!s.drag((200.0, 150.0)), "no render for a handle");
        near(
            s.rect(),
            Rect {
                x: -300.0,
                y: -200.0,
                width: 500.0,
                height: 350.0,
            },
        );
        assert!(!s.release());
        s.press(Grip::Move, (0.0, 0.0));
        s.drag((-20.0, 400.0));
        let moved = s.rect();
        near(
            moved,
            Rect {
                x: -300.0,
                y: -150.0,
                width: 500.0,
                height: 350.0,
            },
        );

        assert_eq!(s.fields, ["0", "50", "500", "350"].map(String::from));
        assert_ne!(start, moved);
    }

    #[test]
    fn a_locked_preset_holds_the_ratio_through_handle_drags() {
        let mut s = session(0.0);
        s.set_preset(Preset::Ratio(1, 1));
        near(
            s.rect(),
            Rect {
                x: -200.0,
                y: -200.0,
                width: 400.0,
                height: 400.0,
            },
        );
        s.press(Grip::Handle(Handle::Left), (-200.0, 0.0));
        s.drag((-100.0, 50.0));
        s.release();
        let r = s.rect();
        assert!(
            (r.width - 300.0).abs() < 1e-3 && (r.height - 300.0).abs() < 1e-3,
            "{r:?}"
        );
        s.set_preset(Preset::Ratio(3, 2));
        let r = s.rect();
        assert!((r.width / r.height - 1.5).abs() < 1e-4, "{r:?}");
        s.swap();
        let r = s.rect();
        assert!((r.height / r.width - 1.5).abs() < 1e-4, "swapped: {r:?}");
        assert_eq!(s.lock(), Some(2.0 / 3.0), "the lock follows the swap");
        s.set_preset(Preset::Free);
        assert_eq!(s.lock(), None);
        near(s.rect(), r);
    }

    #[test]
    fn rotating_by_drag_turns_the_picture_and_turning_back_restores_the_crop() {
        let mut s = session(0.0);
        let start = s.rect();
        let c = start.center();
        s.press(Grip::Rotate, (c.0 + 400.0, c.1));
        assert!(s.drag((c.0 + 400.0, c.1 + 400.0 * 10f64.to_radians().tan())));
        assert!(
            (s.geometry.straighten_deg - 10.0).abs() < 0.05,
            "{}",
            s.geometry.straighten_deg
        );
        assert!(s.canvas().fits(s.rect()), "the crop shrank to fit");
        assert!(s.rect().width < start.width);
        assert!(s.drag((c.0 + 400.0, c.1)), "back to level");
        assert_eq!(s.geometry.straighten_deg, 0.0);
        near(s.rect(), start);
        s.drag((c.0 - 10.0, c.1 + 400.0));
        assert_eq!(
            s.geometry.straighten_deg, MAX_ANGLE,
            "the angle stops at its limit"
        );
        assert!(s.release(), "a rotation needs a full render");
    }

    #[test]
    fn the_angle_slider_refits_from_where_it_started() {
        let mut s = session(0.0);
        s.set_preset(Preset::Ratio(16, 9));
        let start = s.rect();
        for degrees in [5.0, 12.0, 30.0, 12.0, 0.0] {
            s.set_angle(degrees);
            assert!(s.canvas().fits(s.rect()), "{degrees}");
        }
        near(s.rect(), start);
        assert!(!s.set_angle(0.0), "no change, no render");
        assert!(!s.set_angle(f32::NAN), "not a number is level, which it is");
    }

    #[test]
    fn a_quarter_turn_keeps_the_crop_on_the_same_pixels() {
        let mut s = session(0.0);
        s.press(Grip::Handle(Handle::TopLeft), (-300.0, -200.0));
        s.drag((-100.0, -50.0));
        s.release();
        let before = s.rect();
        s.turn(true);
        assert_eq!(s.geometry.rotation, Rotation::Deg90);
        near(
            s.rect(),
            Rect {
                x: -before.bottom(),
                y: before.x,
                width: before.height,
                height: before.width,
            },
        );
        assert_eq!(s.fields, ["0", "200", "250", "400"].map(String::from));
        s.turn(false);
        assert_eq!(s.geometry.rotation, Rotation::Deg0);
        near(s.rect(), before);
    }

    #[test]
    fn typed_numbers_apply_on_submit_and_bad_text_shows_the_numbers_again() {
        let mut s = session(0.0);
        s.type_field(Field::Width, "300".into());
        near(s.rect(), s.canvas().full());
        s.submit_field(Field::Width);
        assert_eq!(s.fields, ["0", "0", "300", "400"].map(String::from));
        s.type_field(Field::X, "1000".into());
        s.submit_field(Field::X);
        assert_eq!(s.fields[0], "300", "kept inside");
        s.type_field(Field::Height, "tall".into());
        s.submit_field(Field::Height);
        assert_eq!(s.fields[3], "400");
    }

    #[test]
    fn a_swapped_ratio_reads_the_way_round_the_crop_is() {
        let mut s = session(0.0);
        s.set_preset(Preset::Ratio(3, 2));
        assert!(!s.portrait());
        assert_eq!(Preset::Ratio(3, 2).label(s.portrait()), "3:2");
        s.swap();
        assert!(s.portrait());
        assert_eq!(Preset::Ratio(3, 2).label(s.portrait()), "2:3");
        assert_eq!(Preset::Ratio(16, 9).label(s.portrait()), "9:16");
        assert_eq!(Preset::Ratio(1, 1).label(true), "Square");
        assert_eq!(Preset::Free.label(true), "Freeform");
    }

    #[test]
    fn presets_parse_and_read_back_from_either_orientation() {
        for preset in Preset::ALL {
            assert_eq!(Preset::of(preset.aspect()), preset);
        }
        assert_eq!(
            Preset::of(Aspect::Fixed {
                width: 2,
                height: 3
            }),
            Preset::Ratio(3, 2)
        );
        assert_eq!(Preset::parse("7:5"), Some(Preset::Ratio(7, 5)));
        assert_eq!(Preset::parse("free"), Some(Preset::Free));
        assert_eq!(Preset::parse("2:1"), None);
        assert_eq!(Preset::Ratio(1, 1).label(false), "Square");
        assert_eq!(Guides::Thirds.lines().len(), 2);
        assert_eq!(Guides::Grid.lines().len(), 5);
        assert!(Guides::None.lines().is_empty());
    }

    #[test]
    fn the_mapping_round_trips_and_follows_zoom() {
        let s = session(12.0);
        let canvas = s.canvas();
        let b = canvas.bounds();
        let full = (b.width as u32, b.height as u32);
        for zoom in [
            Zoom::Fit,
            Zoom::Scale {
                scale: 2.0,
                center: [0.3, 0.6],
            },
        ] {
            for k in [1.0, 2.0] {
                let v = view(zoom, full, (900.0 * k, 700.0 * k));
                let m = Mapping::new(&canvas, v, k);
                for p in [(0.0, 0.0), (-150.5, 80.25), (b.x, b.y)] {
                    let back = m.on_canvas(m.on_screen(p));
                    assert!((back.0 - p.0).abs() < 1e-2 && (back.1 - p.1).abs() < 1e-2);
                }
                if zoom == Zoom::Fit {
                    let r = m.rect(b);
                    assert!((r.width * k - v.frame.0 as f32).abs() < 1e-2, "{r:?}");
                    assert!((r.x * k - v.offset.0).abs() < 1e-3);
                }
            }
        }
        let v = view(Zoom::Fit, full, (900.0, 700.0));
        assert_eq!(v.window, Window::whole(v.frame.0, v.frame.1));
    }

    #[test]
    fn a_press_grabs_the_nearest_handle_then_the_crop_then_the_picture() {
        let r = Rectangle {
            x: 100.0,
            y: 100.0,
            width: 200.0,
            height: 100.0,
        };
        assert_eq!(grip_at(r, (102.0, 98.0)), Grip::Handle(Handle::TopLeft));
        assert_eq!(grip_at(r, (200.0, 205.0)), Grip::Handle(Handle::Bottom));
        assert_eq!(grip_at(r, (309.0, 150.0)), Grip::Handle(Handle::Right));
        assert_eq!(grip_at(r, (180.0, 150.0)), Grip::Move);
        assert_eq!(grip_at(r, (50.0, 50.0)), Grip::Rotate);
        let tiny = Rectangle {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        };
        assert_eq!(
            grip_at(tiny, (5.0, 0.0)),
            Grip::Handle(Handle::TopLeft),
            "a corner wins over an edge in reach"
        );
    }
}
