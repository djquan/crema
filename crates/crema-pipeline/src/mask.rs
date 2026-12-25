//! Adjustments to a part of the picture. Each mask weighs every output pixel from where that
//! pixel lies in the upright source, so any window can be computed alone and a mask stays
//! put through crop, turn, and straighten.
//!
//! ```text
//!   output pixel --Place--> source units --Weight--> 0..1
//!                                                     |
//!   picture ------------------+--> own Kernel --------x--> mixed in by weight
//!                             +---------------------------/
//! ```
//!
//! Source units measure both axes in the picture's long side, so a circle is a circle.

use std::sync::Arc;

use crema_core::{
    Area, EditParams, Geometry, LinearGradient, LinearImage, Mask, MaskShape, Masks, Module,
    RadialGradient, Rotation, Stroke,
};
use rayon::prelude::*;

use crate::geometry::Shape;
use crate::kernel::Kernel;
use crate::{RenderOutput, Window, param};

/// The most points a render reads from one brush mask.
pub const MOST_POINTS: usize = 20_000;
/// How many times over the brush masks of one picture may cover it. Laying a stroke takes
/// time in proportion, so with `MOST_POINTS` this keeps any sidecar from stalling a render.
/// At the widest brush it is some 75 trips along the picture.
const MOST_COVER: f64 = 1000.0;
/// The narrowest fade, as a share of what it fades over. Zero would divide by it.
const LEAST_FADE: f64 = 1e-3;
/// Radii a stroke or an ellipse may have, in source units.
const RADII: (f64, f64) = (1e-4, 4.0);
/// Which color a mask shows in, and how much of the picture it covers where it is full.
const TINT: [f32; 3] = [235.0, 45.0, 45.0];
const TINT_STRENGTH: f32 = 0.55;

/// Between the pixels of a rendered frame and the upright source picture, as fractions of
/// its width and height. The map is affine: turns, straightening, crop, and scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    origin: [f64; 2],
    across: [f64; 2],
    down: [f64; 2],
    /// The source's width and height over its long side.
    aspect: [f64; 2],
}

impl Place {
    /// For `render(source, edits, frame)` of a `source`-sized picture. `None` when either
    /// is empty.
    pub fn new(source: (u32, u32), edits: &EditParams, frame: (u32, u32)) -> Option<Place> {
        if source.0 == 0 || source.1 == 0 || frame.0 == 0 || frame.1 == 0 {
            return None;
        }
        let none = Geometry::default();
        let geometry = if edits.geometry.enabled {
            &edits.geometry.params
        } else {
            &none
        };
        let (w, h) = (f64::from(source.0), f64::from(source.1));
        let shape = Shape::new(source.0 as usize, source.1 as usize, geometry);
        let (tw, th) = (shape.turned.0 as f64, shape.turned.1 as f64);
        let (sin, cos) = shape.angle.to_radians().sin_cos();
        let scale = [
            shape.size.0 as f64 / f64::from(frame.0),
            shape.size.1 as f64 / f64::from(frame.1),
        ];
        let source_at = |x: f64, y: f64| {
            let u = x * scale[0] + shape.origin.0 as f64 - shape.frame.0 as f64 / 2.0;
            let v = y * scale[1] + shape.origin.1 as f64 - shape.frame.1 as f64 / 2.0;
            let (tx, ty) = (cos * u + sin * v + tw / 2.0, -sin * u + cos * v + th / 2.0);
            match geometry.rotation {
                Rotation::Deg0 => [tx / w, ty / h],
                Rotation::Deg90 => [ty / w, (h - tx) / h],
                Rotation::Deg180 => [(w - tx) / w, (h - ty) / h],
                Rotation::Deg270 => [(w - ty) / w, tx / h],
            }
        };
        let origin = source_at(0.0, 0.0);
        let step = |x, y| {
            let to = source_at(x, y);
            [to[0] - origin[0], to[1] - origin[1]]
        };
        let long = w.max(h);
        Some(Place {
            origin,
            across: step(1.0, 0.0),
            down: step(0.0, 1.0),
            aspect: [w / long, h / long],
        })
    }

    /// The source fraction under frame position `at`, pixel `(i, j)` covering
    /// `[i, i + 1)` by `[j, j + 1)`.
    pub fn source_at(&self, at: [f64; 2]) -> [f64; 2] {
        std::array::from_fn(|i| self.origin[i] + self.across[i] * at[0] + self.down[i] * at[1])
    }

    /// Where the source fraction `p` lies in the frame.
    pub fn frame_at(&self, p: [f64; 2]) -> [f64; 2] {
        let (a, b) = (self.across, self.down);
        let det = a[0] * b[1] - a[1] * b[0];
        let d = [p[0] - self.origin[0], p[1] - self.origin[1]];
        [
            (d[0] * b[1] - d[1] * b[0]) / det,
            (a[0] * d[1] - a[1] * d[0]) / det,
        ]
    }

    /// The width and height of the source over its long side: what turns a difference of
    /// fractions into a length masks are measured in.
    pub fn aspect(&self) -> [f64; 2] {
        self.aspect
    }

    /// Frame pixels in the source's long side.
    pub fn pixels_per_long_side(&self) -> f64 {
        let step = self.units(self.across);
        1.0 / step[0].hypot(step[1])
    }

    fn units(&self, p: [f64; 2]) -> [f64; 2] {
        [p[0] * self.aspect[0], p[1] * self.aspect[1]]
    }
}

/// `point` in units, or `None` when it is no number.
fn units(point: [f32; 2], place: &Place) -> Option<[f64; 2]> {
    point
        .iter()
        .all(|v| v.is_finite())
        .then(|| place.units(point.map(f64::from)))
}

/// The points a render reads from each mask of `list`, in order, and the cover left over.
/// Measured on the source, so that no crop or output size changes what a mask covers.
fn allotted(list: &[Mask], source: (u32, u32)) -> (Vec<usize>, f64) {
    let long = f64::from(source.0.max(source.1)).max(1.0);
    let size = [f64::from(source.0) / long, f64::from(source.1) / long];
    let mut cover = MOST_COVER;
    let points = list
        .iter()
        .map(|mask| {
            let MaskShape::Brush(brush) = &mask.shape else {
                return 0;
            };
            let mut read = 0;
            for stroke in &brush.strokes {
                let radius = f64::from(stroke.radius).clamp(RADII.0, RADII.1);
                let mut last = None;
                for point in &stroke.points {
                    if read == MOST_POINTS || cover <= 0.0 {
                        return read;
                    }
                    let to = [0, 1].map(|i| f64::from(point[i]) * size[i]);
                    let from = last.replace(to).unwrap_or(to);
                    cover -= [0, 1]
                        .map(|i| {
                            let low = (from[i].min(to[i]) - radius).max(0.0);
                            let high = (from[i].max(to[i]) + radius).min(size[i]);
                            (high - low).max(0.0) / size[i]
                        })
                        .iter()
                        .product::<f64>();
                    read += 1;
                }
            }
            read
        })
        .collect();
    (points, cover)
}

/// Whether a render of a `source`-sized picture would show more paint on mask `index`.
pub fn takes_paint(masks: &Masks, index: usize, source: (u32, u32)) -> bool {
    let (read, cover) = allotted(used(masks), source);
    cover > 0.0 && read.get(index).is_some_and(|read| *read < MOST_POINTS)
}

/// How much of a mask each pixel of a row gets.
struct Weight {
    place: Place,
    field: Field,
    inverted: bool,
}

enum Field {
    /// `t` rises by `slope` along the gradient from 0 at `from`.
    Linear {
        from: [f64; 2],
        slope: [f64; 2],
    },
    Radial {
        center: [f64; 2],
        /// Source units to the unit circle.
        to_circle: [[f64; 2]; 2],
        fade: f64,
    },
    Brush(Vec<Painted>),
    Area(Map),
}

/// An area's map, read between its places.
struct Map {
    width: usize,
    height: usize,
    alpha: Arc<[u8]>,
    /// Source units to places.
    scale: [f64; 2],
}

impl Map {
    fn new(area: &Area, place: &Place) -> Option<Map> {
        Some(Map {
            width: area.width as usize,
            height: area.height as usize,
            alpha: area.shared_alpha()?,
            scale: [
                f64::from(area.width) / place.aspect[0],
                f64::from(area.height) / place.aspect[1],
            ],
        })
    }

    fn at(&self, p: [f64; 2]) -> f32 {
        let between = |v: f64, size: usize| {
            let v = (v - 0.5).clamp(0.0, (size - 1) as f64);
            let low = v as usize;
            (low, (low + 1).min(size - 1), (v - low as f64) as f32)
        };
        let (x0, x1, fx) = between(p[0] * self.scale[0], self.width);
        let (y0, y1, fy) = between(p[1] * self.scale[1], self.height);
        let row = |y: usize| {
            let at = |x: usize| f32::from(self.alpha[y * self.width + x]);
            at(x0) + (at(x1) - at(x0)) * fx
        };
        (row(y0) + (row(y1) - row(y0)) * fy) / 255.0
    }
}

/// A stroke ready to weigh rows.
struct Painted {
    erase: bool,
    strength: f32,
    radius_squared: f32,
    /// The square of the radius at which the soft edge starts, and one over its width.
    hard: f32,
    per_fade: f32,
    segments: Vec<Segment>,
    /// The frame pixels the stroke can reach, `[low, high]` on each axis.
    columns: (f64, f64),
    rows: (f64, f64),
}

struct Segment {
    from: [f32; 2],
    along: [f32; 2],
    /// One over the squared length, 0 for a dot.
    per_length: f32,
    /// The frame pixels it can reach, `[low, high]` on each axis.
    x: (f64, f64),
    y: (f64, f64),
}

impl Weight {
    /// Reads at most `points` of a brush. `None` when the shape covers nothing, or cannot be
    /// placed.
    fn new(mask: &Mask, points: usize, place: Place) -> Option<Weight> {
        let field = match &mask.shape {
            MaskShape::Linear(g) => linear(g, &place)?,
            MaskShape::Radial(g) => radial(g, &place)?,
            MaskShape::Brush(brush) => {
                let mut left = points;
                let strokes: Vec<Painted> = brush
                    .strokes
                    .iter()
                    .filter_map(|stroke| {
                        let points = &stroke.points[..stroke.points.len().min(left)];
                        left -= points.len();
                        painted(stroke, points, &place)
                    })
                    .collect();
                if strokes.is_empty() && !mask.inverted {
                    return None;
                }
                Field::Brush(strokes)
            }
            MaskShape::Area(area) => Field::Area(Map::new(area, &place)?),
        };
        Some(Weight {
            place,
            field,
            inverted: mask.inverted,
        })
    }

    /// The weights of frame pixels `(left.., y)`. `near` is scratch space of the same length.
    fn row(&self, y: u32, left: u32, out: &mut [f32], near: &mut [f32]) {
        let start = self
            .place
            .units(self.place.source_at([0.0, f64::from(y) + 0.5]));
        let step = self.place.units(self.place.across);
        let at = |i: usize| {
            let x = f64::from(left) + i as f64 + 0.5;
            [start[0] + step[0] * x, start[1] + step[1] * x]
        };
        match &self.field {
            Field::Linear { from, slope } => {
                for (i, w) in out.iter_mut().enumerate() {
                    let p = at(i);
                    let t = (p[0] - from[0]) * slope[0] + (p[1] - from[1]) * slope[1];
                    *w = ease(t.clamp(0.0, 1.0) as f32);
                }
            }
            Field::Radial {
                center,
                to_circle: m,
                fade,
            } => {
                for (i, w) in out.iter_mut().enumerate() {
                    let p = at(i);
                    let d = [p[0] - center[0], p[1] - center[1]];
                    let r =
                        (m[0][0] * d[0] + m[0][1] * d[1]).hypot(m[1][0] * d[0] + m[1][1] * d[1]);
                    *w = ease(((1.0 - r) / fade).clamp(0.0, 1.0) as f32);
                }
            }
            Field::Area(map) => {
                for (i, w) in out.iter_mut().enumerate() {
                    *w = map.at(at(i));
                }
            }
            Field::Brush(strokes) => {
                out.fill(0.0);
                for stroke in strokes {
                    stroke.over(f64::from(y), left, at, out, near);
                }
            }
        }
        if self.inverted {
            for w in out {
                *w = 1.0 - *w;
            }
        }
    }
}

/// Smoothstep of a `t` already inside 0 to 1.
fn ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn linear(g: &LinearGradient, place: &Place) -> Option<Field> {
    let (from, full) = (units(g.none, place)?, units(g.full, place)?);
    let d = [full[0] - from[0], full[1] - from[1]];
    let length = d[0].powi(2) + d[1].powi(2);
    (length > 1e-12).then(|| Field::Linear {
        from,
        slope: [d[0] / length, d[1] / length],
    })
}

fn radial(g: &RadialGradient, place: &Place) -> Option<Field> {
    let center = units(g.center, place)?;
    let [rx, ry] = g.radius.map(f64::from);
    if !(rx.is_finite() && ry.is_finite() && g.angle_deg.is_finite()) {
        return None;
    }
    let (rx, ry) = (rx.clamp(RADII.0, RADII.1), ry.clamp(RADII.0, RADII.1));
    let (sin, cos) = f64::from(g.angle_deg).to_radians().sin_cos();
    Some(Field::Radial {
        center,
        to_circle: [[cos / rx, sin / rx], [-sin / ry, cos / ry]],
        fade: param::fraction(g.feather).max(LEAST_FADE),
    })
}

fn painted(stroke: &Stroke, points: &[[f32; 2]], place: &Place) -> Option<Painted> {
    let strength = param::fraction(stroke.strength) as f32;
    let radius = f64::from(stroke.radius);
    if !radius.is_finite() || radius <= 0.0 || strength == 0.0 || points.is_empty() {
        return None;
    }
    let radius = radius.clamp(RADII.0, RADII.1);
    let points: Vec<[f64; 2]> = points
        .iter()
        .map(|&p| units(p, place))
        .collect::<Option<_>>()?;
    let reach = radius * place.pixels_per_long_side() + 1.0;
    let in_frame = |p: [f64; 2]| place.frame_at([p[0] / place.aspect[0], p[1] / place.aspect[1]]);
    let segment = |a: [f64; 2], b: [f64; 2]| {
        let along = [b[0] - a[0], b[1] - a[1]];
        let length = along[0].powi(2) + along[1].powi(2);
        let (pa, pb) = (in_frame(a), in_frame(b));
        let span = |i: usize| (pa[i].min(pb[i]) - reach, pa[i].max(pb[i]) + reach);
        Segment {
            from: a.map(|v| v as f32),
            along: along.map(|v| v as f32),
            per_length: if length > 1e-12 {
                (1.0 / length) as f32
            } else {
                0.0
            },
            x: span(0),
            y: span(1),
        }
    };
    let segments: Vec<Segment> = match points[..] {
        [only] => vec![segment(only, only)],
        _ => points.windows(2).map(|p| segment(p[0], p[1])).collect(),
    };
    let reached = |axis: fn(&Segment) -> (f64, f64)| {
        segments
            .iter()
            .map(axis)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), s| {
                (low.min(s.0), high.max(s.1))
            })
    };
    let (columns, rows) = (reached(|s| s.x), reached(|s| s.y));
    let fade = radius * param::fraction(stroke.feather).max(LEAST_FADE);
    Some(Painted {
        erase: stroke.erase,
        strength,
        radius_squared: (radius * radius) as f32,
        hard: (radius - fade) as f32,
        per_fade: (1.0 / fade) as f32,
        segments,
        columns,
        rows,
    })
}

impl Painted {
    /// Lays the stroke over the weights `out` of row `y`. The stroke covers a pixel by how
    /// near its line comes, so going over the same place within one stroke adds nothing.
    fn over(
        &self,
        y: f64,
        left: u32,
        at: impl Fn(usize) -> [f64; 2],
        out: &mut [f32],
        near: &mut [f32],
    ) {
        if y < self.rows.0 || y > self.rows.1 {
            return;
        }
        let clip = |x: f64| (x - f64::from(left)).clamp(0.0, out.len() as f64) as usize;
        let reach = |x: (f64, f64)| (clip(x.0.floor()), clip(x.1.ceil()));
        let (a, b) = reach(self.columns);
        if a >= b {
            return;
        }
        near[a..b].fill(f32::INFINITY);
        for s in &self.segments {
            if y < s.y.0 || y > s.y.1 {
                continue;
            }
            let (a, b) = reach(s.x);
            if a >= b {
                continue;
            }
            for (i, d) in (a..).zip(&mut near[a..b]) {
                let p = at(i);
                let v = [p[0] as f32 - s.from[0], p[1] as f32 - s.from[1]];
                let t = ((v[0] * s.along[0] + v[1] * s.along[1]) * s.per_length).clamp(0.0, 1.0);
                let (dx, dy) = (v[0] - s.along[0] * t, v[1] - s.along[1] * t);
                *d = d.min(dx * dx + dy * dy);
            }
        }
        for (w, &d) in out[a..b].iter_mut().zip(&near[a..b]) {
            if d >= self.radius_squared {
                continue;
            }
            let t = ((d.sqrt() - self.hard) * self.per_fade).clamp(0.0, 1.0);
            let paint = (1.0 - ease(t)) * self.strength;
            *w = if self.erase {
                *w * (1.0 - paint)
            } else {
                *w + (1.0 - *w) * paint
            };
        }
    }
}

/// The per-pixel stages of a mask's own adjustments.
fn kernel(mask: &Mask) -> Kernel {
    fn on<T>(params: T) -> Module<T> {
        Module {
            enabled: true,
            params,
        }
    }
    Kernel::compile(&EditParams {
        white_balance: on(mask.white_balance),
        tone: on(mask.tone),
        enhance: on(mask.enhance),
        ..EditParams::default()
    })
}

fn used(masks: &Masks) -> &[Mask] {
    &masks.list[..masks.list.len().min(Masks::MOST)]
}

/// Applies the masks of `edits` to `image`, which holds the pixels from `(left, top)` of a
/// `frame`-sized render of a `source`-sized picture.
pub fn apply(
    image: &mut std::borrow::Cow<LinearImage>,
    source: (u32, u32),
    edits: &EditParams,
    frame: (u32, u32),
    (left, top): (u32, u32),
) {
    if !edits.masks.enabled || image.width == 0 {
        return;
    }
    let Some(place) = Place::new(source, edits, frame) else {
        return;
    };
    let list = used(&edits.masks.params);
    let masks: Vec<(Weight, Kernel)> = list
        .iter()
        .zip(allotted(list, source).0)
        .filter(|(mask, _)| mask.enabled)
        .map(|(mask, points)| (mask, points, kernel(mask)))
        .filter(|(_, _, kernel)| !kernel.is_identity())
        .filter_map(|(mask, points, kernel)| Some((Weight::new(mask, points, place)?, kernel)))
        .collect();
    if masks.is_empty() {
        return;
    }
    let width = image.width as usize;
    image
        .to_mut()
        .pixels
        .par_chunks_mut(width)
        .enumerate()
        .for_each_init(
            || {
                (
                    vec![0.0; width],
                    vec![0.0; width],
                    Vec::with_capacity(width),
                )
            },
            |(weights, near, adjusted), (y, row)| {
                for (weight, kernel) in &masks {
                    weight.row(top + y as u32, left, weights, near);
                    let Some(first) = weights.iter().position(|w| *w > 0.0) else {
                        continue;
                    };
                    let last = weights.iter().rposition(|w| *w > 0.0).unwrap_or(first);
                    let row = &mut row[first..=last];
                    adjusted.clear();
                    adjusted.extend_from_slice(row);
                    kernel.apply_row(adjusted);
                    for ((p, q), w) in row.iter_mut().zip(&*adjusted).zip(&weights[first..=last]) {
                        *p = std::array::from_fn(|c| p[c] + (q[c] - p[c]) * w);
                    }
                }
            },
        );
}

/// Tints `output`, the `window` of a `frame`-sized render of a `source`-sized picture, where
/// mask `index` of `edits` applies. The histogram keeps counting the picture.
pub fn show_mask(
    output: &mut RenderOutput,
    source: (u32, u32),
    edits: &EditParams,
    index: usize,
    frame: (u32, u32),
    window: Window,
) {
    let window = window.clamp(frame.0, frame.1);
    let list = used(&edits.masks.params);
    let weight = list
        .get(index)
        .zip(allotted(list, source).0.get(index))
        .and_then(|(mask, points)| Weight::new(mask, *points, Place::new(source, edits, frame)?));
    let Some(weight) = weight.filter(|_| output.width > 0 && output.width == window.width) else {
        return;
    };
    let width = output.width as usize;
    super::on_viewer(|| {
        output
            .rgba8
            .par_chunks_mut(width * 4)
            .enumerate()
            .for_each_init(
                || (vec![0.0; width], vec![0.0; width]),
                |(weights, near), (y, row)| {
                    weight.row(window.y + y as u32, window.x, weights, near);
                    for (p, w) in row.as_chunks_mut::<4>().0.iter_mut().zip(&*weights) {
                        if *w == 0.0 {
                            continue;
                        }
                        for (v, tint) in p.iter_mut().zip(TINT) {
                            let shown = f32::from(*v);
                            *v = (shown + (tint - shown) * w * TINT_STRENGTH).round() as u8;
                        }
                    }
                },
            );
    });
}
