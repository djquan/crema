//! The mask tool: which mask is in hand, where its handles lie on screen, and what dragging
//! one does to its shape. Unlike the crop tool, every change goes to the history at once.

use crema_core::{AreaKind, Brush, LinearGradient, Mask, MaskShape, RadialGradient, Stroke};
use crema_pipeline::Place;

use crate::viewer::View;

/// How close to a handle, in logical pixels, a press grabs it.
pub const REACH: f32 = 14.0;
/// How far past the ellipse, in logical pixels, the handle that turns it sits.
const TURN_ARM: f32 = 26.0;
/// How far a stroke goes, in brush radii, before it stores another point.
const POINT_SPACING: f64 = 0.15;
/// Shapes may reach this far outside the picture, in picture widths and heights.
const OUTSIDE: f32 = 2.0;
/// The farthest from the stage's corner an outline is drawn, in logical pixels. A shape
/// placed by hand stays within it at any zoom.
const FARTHEST: f32 = 1e7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Linear,
    Radial,
    Brush,
    /// Found in the picture instead of drawn on it.
    Area(AreaKind),
}

impl Kind {
    /// The kinds drawn by hand.
    pub const DRAWN: [Kind; 3] = [Kind::Linear, Kind::Radial, Kind::Brush];
    /// The kinds looked for in the picture.
    pub const FOUND: [Kind; 2] = [Kind::Area(AreaKind::Subject), Kind::Area(AreaKind::Sky)];

    pub fn of(shape: &MaskShape) -> Kind {
        match shape {
            MaskShape::Linear(_) => Kind::Linear,
            MaskShape::Radial(_) => Kind::Radial,
            MaskShape::Brush(_) => Kind::Brush,
            MaskShape::Area(area) => Kind::Area(area.of),
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::Linear => "Linear",
            Kind::Radial => "Radial",
            Kind::Brush => "Brush",
            Kind::Area(AreaKind::Sky) => "Sky",
            Kind::Area(AreaKind::Subject) => "Subject",
        }
    }

    /// How scripts name it.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Linear => "linear",
            Kind::Radial => "radial",
            Kind::Brush => "brush",
            Kind::Area(AreaKind::Sky) => "sky",
            Kind::Area(AreaKind::Subject) => "subject",
        }
    }

    pub fn parse(name: &str) -> Option<Kind> {
        let mut kinds = Kind::DRAWN.into_iter().chain(Kind::FOUND);
        kinds.find(|kind| kind.name() == name)
    }
}

/// What the brush paints with next.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tip {
    /// In the picture's long sides.
    pub radius: f32,
    pub feather: f32,
    pub strength: f32,
    pub erase: bool,
}

impl Default for Tip {
    fn default() -> Tip {
        Tip {
            radius: 0.05,
            feather: 0.5,
            strength: 1.0,
            erase: false,
        }
    }
}

impl Tip {
    pub const RADII: (f32, f32) = (0.002, 0.5);

    /// Where the size sits on its slider, 0 to 1, which moves on a log scale.
    pub fn size_position(self) -> f32 {
        (self.radius / Self::RADII.0).ln() / (Self::RADII.1 / Self::RADII.0).ln()
    }

    /// The brush with its size slider at `t`.
    pub fn sized(self, t: f32) -> Tip {
        let (least, most) = Self::RADII;
        Tip {
            radius: (least * (most / least).powf(t)).clamp(least, most),
            ..self
        }
    }

    /// The brush a step larger or smaller.
    pub fn resized(self, larger: bool) -> Tip {
        let by = if larger { 1.25 } else { 0.8 };
        Tip {
            radius: (self.radius * by).clamp(Self::RADII.0, Self::RADII.1),
            ..self
        }
    }
}

/// The open mask panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MaskSession {
    pub selected: Option<usize>,
    /// What is being looked for, for a mask of it.
    pub finding: Option<(AreaKind, u64)>,
}

/// The place of `selected` once its list has gone from `before` to `after` by undo, redo, or
/// an edit from outside: that of the same item, or none when it is gone. A place past the end
/// of `before` is for an item about to be added, and stays.
pub fn follow<T: PartialEq>(selected: Option<usize>, before: &[T], after: &[T]) -> Option<usize> {
    let index = selected?;
    if index >= before.len() || before.len() == after.len() {
        return selected;
    }
    let alike =
        |pairs: &mut dyn Iterator<Item = (&T, &T)>| pairs.take_while(|(a, b)| a == b).count();
    let first = alike(&mut before.iter().zip(after));
    let last = alike(&mut before.iter().rev().zip(after.iter().rev()));
    if index < first {
        selected
    } else if before.len() - index <= last {
        Some(index + after.len() - before.len())
    } else {
        None
    }
}

/// A mask that would not change the picture wherever it lies.
pub fn is_neutral(mask: &Mask) -> bool {
    *mask
        == Mask {
            enabled: mask.enabled,
            inverted: mask.inverted,
            ..Mask::new(mask.shape.clone())
        }
}

/// What a drag on the picture holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    /// The end of a linear gradient where it is full, or where it is gone.
    Full,
    Gone,
    /// The whole shape.
    Whole,
    /// The ellipse's width (0) or height (1).
    Side(usize),
    Turn,
}

/// Between the picture and the stage: source fractions to logical pixels from the stage's
/// top-left corner and back.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    place: Place,
    view: View,
    scale_factor: f32,
}

impl Screen {
    /// `place` must be for `view.frame`.
    pub fn new(place: Place, view: View, scale_factor: f32) -> Screen {
        Screen {
            place,
            view,
            scale_factor,
        }
    }

    pub fn on_screen(&self, p: [f64; 2]) -> (f32, f32) {
        let [x, y] = self.place.frame_at(p);
        let v = &self.view;
        (
            (x as f32 - v.window.x as f32 + v.offset.0) / self.scale_factor,
            (y as f32 - v.window.y as f32 + v.offset.1) / self.scale_factor,
        )
    }

    pub fn on_picture(&self, at: (f32, f32)) -> [f64; 2] {
        let v = &self.view;
        self.place.source_at([
            f64::from(at.0 * self.scale_factor - v.offset.0 + v.window.x as f32),
            f64::from(at.1 * self.scale_factor - v.offset.1 + v.window.y as f32),
        ])
    }

    /// Whether a brush of `radius` long sides at `at` reaches the picture on screen.
    pub fn reaches(&self, at: (f32, f32), radius: f32) -> bool {
        let ((left, top), (width, height)) = self.shown();
        let beside = |v: f32, low: f32, size: f32| (low - v).max(v - low - size).max(0.0);
        beside(at.0, left, width).hypot(beside(at.1, top, height)) < radius * self.long_side()
    }

    /// Logical pixels in the picture's long side.
    pub fn long_side(&self) -> f32 {
        self.place.pixels_per_long_side() as f32 / self.scale_factor
    }

    /// The source fraction `along` (in long sides) away from `p`.
    fn beside(&self, p: [f32; 2], along: [f64; 2]) -> [f64; 2] {
        let aspect = self.place.aspect();
        std::array::from_fn(|i| f64::from(p[i]) + along[i] / aspect[i])
    }

    /// From `a` to `b` in long sides.
    fn between(&self, a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
        let aspect = self.place.aspect();
        std::array::from_fn(|i| (b[i] - a[i]) * aspect[i])
    }

    /// The part of the stage the picture covers: its corner and size.
    fn shown(&self) -> ((f32, f32), (f32, f32)) {
        let k = self.scale_factor;
        let v = &self.view;
        (
            (v.offset.0 / k, v.offset.1 / k),
            (v.window.width as f32 / k, v.window.height as f32 / k),
        )
    }
}

/// A new shape in the middle of what is on screen. `None` for an area, which has to be found.
pub fn fresh(kind: Kind, screen: &Screen) -> Option<MaskShape> {
    let ((x, y), (w, h)) = screen.shown();
    let at = |fx: f32, fy: f32| {
        screen
            .on_picture((x + w * fx, y + h * fy))
            .map(|v| v as f32)
    };
    Some(match kind {
        Kind::Linear => MaskShape::Linear(LinearGradient {
            full: at(0.5, 0.25),
            none: at(0.5, 0.6),
        }),
        Kind::Radial => MaskShape::Radial(RadialGradient {
            center: at(0.5, 0.5),
            radius: [w.min(h) * 0.25 / screen.long_side(); 2],
            angle_deg: 0.0,
            feather: 0.5,
        }),
        Kind::Brush => MaskShape::Brush(Brush::default()),
        Kind::Area(_) => return None,
    })
}

/// Unit vectors along the ellipse's width and height.
fn axes(g: &RadialGradient) -> [[f64; 2]; 2] {
    let (sin, cos) = f64::from(g.angle_deg).to_radians().sin_cos();
    [[cos, sin], [-sin, cos]]
}

/// A point on the ellipse at `turn` radians from its width axis.
fn on_ellipse(g: &RadialGradient, scale: f64, turn: f64, screen: &Screen) -> (f32, f32) {
    let [across, down] = axes(g);
    let (sin, cos) = turn.sin_cos();
    let (a, b) = (
        cos * f64::from(g.radius[0]) * scale,
        sin * f64::from(g.radius[1]) * scale,
    );
    let along = std::array::from_fn(|i| across[i] * a + down[i] * b);
    screen.on_screen(screen.beside(g.center, along))
}

/// Where a shape's handles are on screen.
pub fn handles(shape: &MaskShape, screen: &Screen) -> Vec<(Grip, (f32, f32))> {
    let at = |p: [f32; 2]| screen.on_screen(p.map(f64::from));
    match shape {
        MaskShape::Linear(g) => {
            let (full, gone) = (at(g.full), at(g.none));
            let middle = ((full.0 + gone.0) / 2.0, (full.1 + gone.1) / 2.0);
            vec![
                (Grip::Full, full),
                (Grip::Gone, gone),
                (Grip::Whole, middle),
            ]
        }
        MaskShape::Radial(g) => {
            use std::f64::consts::{FRAC_PI_2, PI};
            let center = at(g.center);
            let side = |turn| on_ellipse(g, 1.0, turn, screen);
            let top = side(-FRAC_PI_2);
            let (dx, dy) = (top.0 - center.0, top.1 - center.1);
            let length = dx.hypot(dy).max(1e-3);
            let arm = 1.0 + TURN_ARM / length;
            vec![
                (Grip::Whole, center),
                (Grip::Side(0), side(0.0)),
                (Grip::Side(0), side(PI)),
                (Grip::Side(1), side(FRAC_PI_2)),
                (Grip::Side(1), top),
                (Grip::Turn, (center.0 + dx * arm, center.1 + dy * arm)),
            ]
        }
        MaskShape::Brush(_) | MaskShape::Area(_) => Vec::new(),
    }
}

/// A shape as drawn over the picture, in logical pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outline {
    /// Each a run of points, and how strongly it shows.
    pub lines: Vec<(Vec<(f32, f32)>, f32)>,
    pub dots: Vec<(f32, f32)>,
}

/// A linear gradient's two ends as lines across it, joined; a radial one's edge and, where
/// its feather starts, a fainter one inside. Nothing for a shape from a damaged sidecar
/// that lies nowhere near the picture, which the renderer cannot draw.
pub fn outline(shape: &MaskShape, screen: &Screen) -> Outline {
    let outline = lines_and_dots(shape, screen);
    let drawable = |&(x, y): &(f32, f32)| x.abs() < FARTHEST && y.abs() < FARTHEST;
    let points = outline.lines.iter().flat_map(|(points, _)| points);
    if points.chain(&outline.dots).all(drawable) {
        outline
    } else {
        Outline::default()
    }
}

fn lines_and_dots(shape: &MaskShape, screen: &Screen) -> Outline {
    let dots: Vec<(f32, f32)> = handles(shape, screen).into_iter().map(|(_, p)| p).collect();
    let lines = match shape {
        MaskShape::Linear(_) => {
            let (full, gone) = (dots[0], dots[1]);
            let (dx, dy) = (gone.0 - full.0, gone.1 - full.1);
            let far = 4000.0 / dx.hypot(dy).max(1e-3);
            let across = |p: (f32, f32)| {
                vec![
                    (p.0 - dy * far, p.1 + dx * far),
                    (p.0 + dy * far, p.1 - dx * far),
                ]
            };
            vec![
                (across(full), 0.95),
                (across(gone), 0.5),
                (vec![full, gone], 0.5),
            ]
        }
        MaskShape::Radial(g) => {
            let ring = |scale: f64| {
                (0..=96)
                    .map(|i| {
                        let turn = f64::from(i) / 96.0 * std::f64::consts::TAU;
                        on_ellipse(g, scale, turn, screen)
                    })
                    .collect()
            };
            let mut lines = vec![(ring(1.0), 0.95), (vec![dots[4], dots[5]], 0.5)];
            if g.feather > 0.0 {
                lines.push((ring(f64::from(1.0 - g.feather.min(1.0))), 0.45));
            }
            lines
        }
        MaskShape::Brush(_) | MaskShape::Area(_) => Vec::new(),
    };
    Outline { lines, dots }
}

/// What a press at `at` takes hold of: the nearest handle in reach.
pub fn grip_at(shape: &MaskShape, screen: &Screen, at: (f32, f32)) -> Option<Grip> {
    handles(shape, screen)
        .into_iter()
        .map(|(grip, p)| (grip, (p.0 - at.0).hypot(p.1 - at.1)))
        .filter(|(_, distance)| *distance <= REACH)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(grip, _)| grip)
}

/// `shape` after a drag of `grip` from one source fraction to another.
pub fn dragged(
    shape: &MaskShape,
    grip: Grip,
    from: [f64; 2],
    to: [f64; 2],
    screen: &Screen,
) -> MaskShape {
    let moved = |p: [f32; 2]| -> [f32; 2] {
        std::array::from_fn(|i| (p[i] + (to[i] - from[i]) as f32).clamp(-OUTSIDE, 1.0 + OUTSIDE))
    };
    match (shape, grip) {
        (MaskShape::Linear(g), Grip::Full) => MaskShape::Linear(LinearGradient {
            full: moved(g.full),
            ..*g
        }),
        (MaskShape::Linear(g), Grip::Gone) => MaskShape::Linear(LinearGradient {
            none: moved(g.none),
            ..*g
        }),
        (MaskShape::Linear(g), Grip::Whole) => MaskShape::Linear(LinearGradient {
            full: moved(g.full),
            none: moved(g.none),
        }),
        (MaskShape::Radial(g), Grip::Whole) => MaskShape::Radial(RadialGradient {
            center: moved(g.center),
            ..*g
        }),
        (MaskShape::Radial(g), Grip::Side(side)) => {
            let out = screen.between(g.center.map(f64::from), to);
            let axis = axes(g)[side];
            let mut radius = g.radius;
            radius[side] =
                ((out[0] * axis[0] + out[1] * axis[1]).abs() as f32).clamp(0.005, OUTSIDE);
            MaskShape::Radial(RadialGradient { radius, ..*g })
        }
        (MaskShape::Radial(g), Grip::Turn) => {
            let out = screen.between(g.center.map(f64::from), to);
            MaskShape::Radial(RadialGradient {
                angle_deg: out[0].atan2(-out[1]).to_degrees() as f32,
                ..*g
            })
        }
        (shape, _) => shape.clone(),
    }
}

/// A ten-thousandth of the picture is finer than a pixel of any camera's, and keeps
/// sidecars short.
fn rounded(p: [f64; 2]) -> [f32; 2] {
    p.map(|v| ((v * 1e4).round() / 1e4) as f32)
}

/// Starts a stroke at `p`, a source fraction.
pub fn start_stroke(brush: &mut Brush, tip: Tip, p: [f64; 2]) {
    brush.strokes.push(Stroke {
        erase: tip.erase,
        radius: tip.radius,
        feather: tip.feather,
        strength: tip.strength,
        points: vec![rounded(p)],
    });
}

/// Carries the last stroke on to `p`. Says whether it went far enough to matter.
pub fn extend_stroke(brush: &mut Brush, p: [f64; 2], screen: &Screen) -> bool {
    let Some(stroke) = brush.strokes.last_mut() else {
        return false;
    };
    let Some(last) = stroke.points.last() else {
        return false;
    };
    let gone = screen.between(last.map(f64::from), p);
    let far = gone[0].hypot(gone[1]) >= f64::from(stroke.radius) * POINT_SPACING;
    if far {
        stroke.points.push(rounded(p));
    }
    far
}

#[cfg(test)]
mod tests {
    use crema_core::{EditParams, Geometry, Module, Rotation, Tone};

    use super::*;
    use crate::viewer::{Zoom, view};

    /// A 600 by 400 picture turned a quarter, on a stage of 500 by 500 at double scale.
    fn turned() -> Screen {
        let edits = EditParams {
            geometry: Module {
                enabled: true,
                params: Geometry {
                    rotation: Rotation::Deg90,
                    ..Geometry::default()
                },
            },
            ..EditParams::default()
        };
        let view = view(Zoom::Fit, (400, 600), (1000.0, 1000.0));
        Screen::new(
            Place::new((600, 400), &edits, view.frame).unwrap(),
            view,
            2.0,
        )
    }

    fn close(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01
    }

    #[test]
    fn the_screen_and_the_picture_agree_both_ways() {
        let screen = turned();
        for at in [(0.0, 0.0), (250.0, 250.0), (170.0, 333.0)] {
            assert!(close(screen.on_screen(screen.on_picture(at)), at));
        }
        assert!(close(screen.on_screen([0.5, 0.5]), (250.0, 250.0)));
        assert!((screen.long_side() - 300.0).abs() < 0.01);
    }

    #[test]
    fn a_new_shape_lies_in_the_middle_of_the_view_upright_on_screen() {
        let screen = turned();
        let shape = fresh(Kind::Linear, &screen).unwrap();
        let [(_, full), (_, gone), _] = handles(&shape, &screen)[..] else {
            panic!("a gradient has three handles");
        };
        assert!((full.0 - 250.0).abs() < 0.01 && (gone.0 - 250.0).abs() < 0.01);
        assert!(full.1 < gone.1, "full above, gone below");
        let shape = fresh(Kind::Radial, &screen).unwrap();
        assert!(close(handles(&shape, &screen)[0].1, (250.0, 250.0)));
    }

    #[test]
    fn a_dragged_handle_ends_up_under_the_pointer() {
        let screen = turned();
        for kind in [Kind::Linear, Kind::Radial] {
            let shape = fresh(kind, &screen).unwrap();
            for (index, (grip, at)) in handles(&shape, &screen).into_iter().enumerate() {
                if grip == Grip::Turn {
                    continue;
                }
                let to = (at.0 + (at.0 - 250.0) * 0.4, at.1 + (at.1 - 250.0) * 0.4);
                let after = dragged(
                    &shape,
                    grip,
                    screen.on_picture(at),
                    screen.on_picture(to),
                    &screen,
                );
                let now = handles(&after, &screen)[index];
                assert!(close(now.1, to), "{grip:?}: {:?} is not {to:?}", now.1);
            }
        }
    }

    #[test]
    fn turning_points_the_arm_at_the_pointer() {
        let screen = turned();
        let shape = fresh(Kind::Radial, &screen).unwrap();
        let to = (400.0, 330.0);
        let after = dragged(
            &shape,
            Grip::Turn,
            [0.0, 0.0],
            screen.on_picture(to),
            &screen,
        );
        let arm = handles(&after, &screen)
            .into_iter()
            .find(|(grip, _)| *grip == Grip::Turn)
            .unwrap()
            .1;
        let angle = |p: (f32, f32)| (p.1 - 250.0).atan2(p.0 - 250.0);
        assert!((angle(arm) - angle(to)).abs() < 1e-3);
    }

    #[test]
    fn a_press_takes_the_nearest_handle_in_reach_or_none() {
        let screen = turned();
        let shape = fresh(Kind::Linear, &screen).unwrap();
        let full = handles(&shape, &screen)[0].1;
        assert_eq!(
            grip_at(&shape, &screen, (full.0 + 5.0, full.1)),
            Some(Grip::Full)
        );
        assert_eq!(grip_at(&shape, &screen, (full.0 + 60.0, full.1)), None);
    }

    #[test]
    fn a_stroke_stores_points_a_share_of_its_radius_apart() {
        let screen = turned();
        let mut brush = Brush::default();
        start_stroke(&mut brush, Tip::default(), [0.1, 0.1]);
        for i in 1..=1000 {
            extend_stroke(&mut brush, [0.1 + 0.0005 * f64::from(i), 0.1], &screen);
        }
        let held = brush.strokes[0].points.len();
        assert!((50..80).contains(&held), "{held} points for ten radii");
        assert_eq!(brush.strokes[0].points[0], [0.1, 0.1]);
    }

    #[test]
    fn the_selection_stays_on_its_mask_while_others_come_and_go() {
        let mask = |x: f32| {
            Mask::new(MaskShape::Linear(LinearGradient {
                full: [x, 0.0],
                none: [x, 1.0],
            }))
        };
        let [a, b, c] = [0.1, 0.2, 0.3].map(mask);
        let after = |selected, before: &[&Mask], now: &[&Mask]| {
            let list = |masks: &[&Mask]| masks.iter().map(|m| (*m).clone()).collect::<Vec<_>>();
            follow(selected, &list(before), &list(now))
        };
        assert_eq!(after(Some(0), &[&b], &[&a, &b]), Some(1));
        assert_eq!(after(Some(1), &[&a, &b], &[&b]), Some(0));
        assert_eq!(after(Some(0), &[&a, &c], &[&a, &b, &c]), Some(0));
        assert_eq!(after(Some(1), &[&a, &c], &[&a, &b, &c]), Some(2));
        assert_eq!(after(Some(1), &[&a, &b, &c], &[&a, &c]), None);
        assert_eq!(after(Some(1), &[&a, &b], &[&a, &c]), Some(1), "it changed");
        assert_eq!(after(Some(0), &[&a], &[]), None);
        assert_eq!(after(None, &[&a], &[&a, &b]), None);
        assert_eq!(after(Some(1), &[&a], &[&a, &b]), Some(1), "it is new");
    }

    #[test]
    fn a_shape_too_far_away_to_draw_has_no_outline() {
        let screen = turned();
        let good = RadialGradient {
            center: [0.5, 0.5],
            radius: [0.1, 0.1],
            angle_deg: 0.0,
            feather: 0.5,
        };
        assert!(!outline(&MaskShape::Radial(good), &screen).lines.is_empty());
        for bad in [f32::NAN, f32::INFINITY, 1e38] {
            for shape in [
                MaskShape::Radial(RadialGradient {
                    center: [bad, 0.5],
                    ..good
                }),
                MaskShape::Radial(RadialGradient {
                    radius: [0.1, bad],
                    ..good
                }),
                MaskShape::Linear(LinearGradient {
                    full: [0.5, bad],
                    none: [0.5, 0.5],
                }),
            ] {
                assert_eq!(outline(&shape, &screen), Outline::default(), "{shape:?}");
            }
        }
    }

    #[test]
    fn only_a_mask_without_adjustments_is_neutral() {
        let mut mask = Mask::new(MaskShape::Brush(Brush::default()));
        mask.inverted = true;
        assert!(is_neutral(&mask));
        mask.tone = Tone {
            shadows: 0.1,
            ..Tone::default()
        };
        assert!(!is_neutral(&mask));
    }

    #[test]
    fn the_size_slider_lands_where_it_was_put() {
        for t in [0.0, 0.3, 0.77, 1.0] {
            assert!((Tip::default().sized(t).size_position() - t).abs() < 1e-5);
        }
    }

    #[test]
    fn the_brush_stays_within_its_sizes() {
        let mut tip = Tip::default();
        for _ in 0..60 {
            tip = tip.resized(true);
        }
        assert_eq!(tip.radius, Tip::RADII.1);
        for _ in 0..60 {
            tip = tip.resized(false);
        }
        assert_eq!(tip.radius, Tip::RADII.0);
    }
}
