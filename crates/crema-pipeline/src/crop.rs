//! The crop tool's geometry: a crop rectangle kept inside the straightened image.
//!
//! Everything here works in canvas coordinates: pixels of the turned image, measured from
//! its center, x to the right and y down. The straightened image is the turned image
//! turned clockwise by the straighten angle about that center. A crop is an axis-aligned
//! rectangle that must lie inside it, so no output pixel falls in an empty corner.
//!
//! ```text
//!   canvas.bounds()
//!   +------------------------------+
//!   |          /\                  |    image: the turned picture, tilted
//!   |        /    \                |    rect:  the crop; all four corners
//!   |      / +----+ \              |           must lie inside the image
//!   |    /   |rect|   \            |
//!   |    \   +----+   /            |
//!   |      \        /              |
//!   |        \    /                |
//!   +------------------------------+
//! ```
//!
//! A tilted rectangle is convex, so a segment between two points inside it stays inside.
//! Every operation leans on that: a rectangle grown from a point inside along a straight
//! line fits up to the first corner that reaches an edge, and that reach has a closed form.

use crema_core::{Aspect, CropRect, Geometry, Rotation};

use crate::geometry::Shape;

/// Slack for points that are on an edge up to rounding.
const EPS: f64 = 1e-6;
/// The shortest crop side, as a fraction of the turned image's shorter side.
const MIN_SIDE: f64 = 0.02;

/// An axis-aligned rectangle in canvas coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn center(self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn right(self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(self) -> f64 {
        self.y + self.height
    }

    fn corners(self) -> [(f64, f64); 4] {
        [
            (self.x, self.y),
            (self.right(), self.y),
            (self.right(), self.bottom()),
            (self.x, self.bottom()),
        ]
    }

    fn around(center: (f64, f64), width: f64, height: f64) -> Rect {
        Rect {
            x: center.0 - width / 2.0,
            y: center.1 - height / 2.0,
            width,
            height,
        }
    }

    /// The rectangle with corners at `a` and `b`, in either order.
    fn spanning(a: (f64, f64), b: (f64, f64)) -> Rect {
        Rect {
            x: a.0.min(b.0),
            y: a.1.min(b.1),
            width: (a.0 - b.0).abs(),
            height: (a.1 - b.1).abs(),
        }
    }
}

/// The straightened image a crop is drawn on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    /// Half the turned image's width and height.
    half: (f64, f64),
    sin: f64,
    cos: f64,
    /// How far outside the image a corner may be and still count as inside. The pipeline
    /// rounds its frame to whole pixels, half a pixel at most on each canvas axis, which
    /// is up to `(|cos| + |sin|) / 2` along the image's own axes.
    slack: f64,
    /// The pipeline's straightened frame, which a `CropRect` is a fraction of.
    frame: (f64, f64),
    bounds: Rect,
}

impl Canvas {
    /// The canvas of a `width` by `height` upright source under `geometry`'s quarter turn
    /// and straighten angle. Its crop does not matter.
    pub fn new(width: u32, height: u32, geometry: &Geometry) -> Canvas {
        let shape = Shape::new(width as usize, height as usize, geometry);
        let (w, h) = (shape.turned.0 as f64, shape.turned.1 as f64);
        let frame = (shape.frame.0 as f64, shape.frame.1 as f64);
        let [(x0, x1), (y0, y1)] = shape.bounds;
        let (sin, cos) = shape.angle.to_radians().sin_cos();
        Canvas {
            half: (w / 2.0, h / 2.0),
            sin,
            cos,
            slack: (sin.abs() + cos.abs()) / 2.0,
            frame,
            bounds: Rect {
                x: x0 as f64 - frame.0 / 2.0,
                y: y0 as f64 - frame.1 / 2.0,
                width: (x1 - x0) as f64,
                height: (y1 - y0) as f64,
            },
        }
    }

    /// The whole straightened image's bounding box, as the pipeline renders it.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// What no crop shows: the largest rectangle of the image's shape inside it.
    pub fn full(&self) -> Rect {
        Rect::around((0.0, 0.0), self.frame.0, self.frame.1)
    }

    /// The turned image's own width over height.
    pub fn ratio(&self) -> f64 {
        self.half.0 / self.half.1.max(EPS)
    }

    /// The shortest side a crop may have.
    pub fn min_side(&self) -> f64 {
        (2.0 * self.half.0.min(self.half.1) * MIN_SIDE).max(1.0)
    }

    /// The rectangle a stored crop covers; no crop covers `full()`.
    pub fn rect(&self, crop: Option<CropRect>) -> Rect {
        let Some(c) = crop else {
            return self.full();
        };
        let (fw, fh) = self.frame;
        Rect {
            x: (f64::from(c.x) - 0.5) * fw,
            y: (f64::from(c.y) - 0.5) * fh,
            width: f64::from(c.width) * fw,
            height: f64::from(c.height) * fh,
        }
    }

    /// `rect` as a stored crop, `None` when it is `full()` to within a hundredth of a pixel.
    pub fn crop(&self, rect: Rect) -> Option<CropRect> {
        let full = self.full();
        let same = |a: f64, b: f64| (a - b).abs() < 0.01;
        if same(rect.x, full.x)
            && same(rect.y, full.y)
            && same(rect.width, full.width)
            && same(rect.height, full.height)
        {
            return None;
        }
        let (fw, fh) = self.frame;
        Some(CropRect {
            x: (rect.x / fw + 0.5) as f32,
            y: (rect.y / fh + 0.5) as f32,
            width: (rect.width / fw) as f32,
            height: (rect.height / fh) as f32,
        })
    }

    /// A canvas point in the turned image's own axes.
    fn upright(&self, p: (f64, f64)) -> (f64, f64) {
        (
            self.cos * p.0 + self.sin * p.1,
            -self.sin * p.0 + self.cos * p.1,
        )
    }

    /// A point in the turned image's own axes, back on the canvas.
    fn tilted(&self, p: (f64, f64)) -> (f64, f64) {
        (
            self.cos * p.0 - self.sin * p.1,
            self.sin * p.0 + self.cos * p.1,
        )
    }

    /// The tilted picture's corners, clockwise from its top-left.
    pub fn corners(&self) -> [(f64, f64); 4] {
        let (hw, hh) = self.half;
        [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)].map(|p| self.tilted(p))
    }

    pub fn contains(&self, p: (f64, f64)) -> bool {
        let (u, v) = self.upright(p);
        u.abs() <= self.half.0 + self.slack && v.abs() <= self.half.1 + self.slack
    }

    /// Every corner of `rect` lies inside the image.
    pub fn fits(&self, rect: Rect) -> bool {
        rect.corners().into_iter().all(|p| self.contains(p))
    }

    /// The values of `t` for which `from + t * dir` lies inside the image, if any.
    fn line(&self, from: (f64, f64), dir: (f64, f64)) -> Option<(f64, f64)> {
        let (a, d) = (self.upright(from), self.upright(dir));
        let mut range = (f64::NEG_INFINITY, f64::INFINITY);
        for (a, d, half) in [(a.0, d.0, self.half.0), (a.1, d.1, self.half.1)] {
            if d.abs() < 1e-12 {
                if a.abs() > half + EPS {
                    return None;
                }
            } else {
                let (t0, t1) = ((-half - a) / d, (half - a) / d);
                range = (range.0.max(t0.min(t1)), range.1.min(t0.max(t1)));
            }
        }
        (range.0 <= range.1 + EPS).then_some(range)
    }

    /// How far a shape grows from `from`, inside the image, when each of its corners moves
    /// by `t * dir`: the largest such `t`, or 0 when `from` is outside.
    fn reach(&self, from: (f64, f64), dirs: &[(f64, f64)]) -> f64 {
        dirs.iter()
            .map(|&dir| self.line(from, dir).map_or(0.0, |(_, t)| t.max(0.0)))
            .fold(f64::INFINITY, f64::min)
    }

    /// The x values at which the horizontal line at `y` crosses the image.
    fn across(&self, y: f64) -> Option<(f64, f64)> {
        self.line((0.0, y), (1.0, 0.0))
    }

    /// The y values at which the vertical line at `x` crosses the image.
    fn down(&self, x: f64) -> Option<(f64, f64)> {
        self.line((x, 0.0), (0.0, 1.0))
    }

    /// The point inside the image `margin` or more from its edges nearest `p`.
    fn nearest_inside(&self, p: (f64, f64), margin: f64) -> (f64, f64) {
        let (u, v) = self.upright(p);
        let (mu, mv) = (
            (self.half.0 - margin).max(0.0),
            (self.half.1 - margin).max(0.0),
        );
        self.tilted((u.clamp(-mu, mu), v.clamp(-mv, mv)))
    }

    /// The largest rectangle `width / height = ratio` centered at `center` inside the image.
    fn largest_at(&self, center: (f64, f64), ratio: f64) -> Rect {
        let (hx, hy) = (0.5, 0.5 / ratio);
        let width = self.reach(center, &[(hx, hy), (-hx, hy), (hx, -hy), (-hx, -hy)]);
        Rect::around(center, width, width / ratio)
    }
}

/// A resize grip: four corners and four edge midpoints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Handle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl Handle {
    pub const ALL: [Handle; 8] = [
        Handle::TopLeft,
        Handle::Top,
        Handle::TopRight,
        Handle::Right,
        Handle::BottomRight,
        Handle::Bottom,
        Handle::BottomLeft,
        Handle::Left,
    ];

    /// Which way the handle moves its edges: -1 the left or top, 1 the right or bottom,
    /// 0 neither on that axis.
    pub fn sides(self) -> (i8, i8) {
        match self {
            Handle::TopLeft => (-1, -1),
            Handle::Top => (0, -1),
            Handle::TopRight => (1, -1),
            Handle::Right => (1, 0),
            Handle::BottomRight => (1, 1),
            Handle::Bottom => (0, 1),
            Handle::BottomLeft => (-1, 1),
            Handle::Left => (-1, 0),
        }
    }

    /// Where the handle sits on `rect`.
    pub fn point(self, rect: Rect) -> (f64, f64) {
        let (sx, sy) = self.sides();
        let at = |side: i8, start: f64, len: f64| start + len * (f64::from(side) + 1.0) / 2.0;
        (at(sx, rect.x, rect.width), at(sy, rect.y, rect.height))
    }
}

/// The aspect lock `aspect` puts on a crop shaped like `like`: width over height, turned
/// to `like`'s orientation, so a portrait crop under 3:2 stays 2:3. `None` is freeform.
pub fn lock(aspect: Aspect, canvas: &Canvas, like: Rect) -> Option<f64> {
    let ratio = match aspect {
        Aspect::Free => return None,
        Aspect::Original => canvas.ratio(),
        Aspect::Fixed { width, height } if width > 0 && height > 0 => {
            f64::from(width) / f64::from(height)
        }
        Aspect::Fixed { .. } => return None,
    };
    let long = ratio.max(1.0 / ratio);
    // A square crop counts as landscape, even one a stored fraction's rounding left a
    // hair taller than wide.
    Some(if like.width >= like.height * (1.0 - 1e-4) {
        long
    } else {
        1.0 / long
    })
}

/// `start` with `handle` dragged to `to`, kept inside the image, never narrower or shorter
/// than `canvas.min_side()`, and `ratio` wide per unit of height when locked. The opposite
/// corner or edge stays put; a locked edge handle keeps the crop centered across it.
pub fn resize(
    canvas: &Canvas,
    start: Rect,
    handle: Handle,
    to: (f64, f64),
    ratio: Option<f64>,
) -> Rect {
    let min = canvas.min_side();
    let (sx, sy) = handle.sides();
    let (fx, fy) = (f64::from(sx), f64::from(sy));
    let anchor = Handle::ALL
        .into_iter()
        .find(|h| h.sides() == (-sx, -sy))
        .expect("every handle has an opposite")
        .point(start);
    let grown = match (ratio, sx != 0 && sy != 0) {
        (None, true) => free_corner(canvas, anchor, (fx, fy), to, min),
        (None, false) => free_edge(canvas, start, (sx, sy), to, min),
        (Some(r), true) => {
            let want = (fx * (to.0 - anchor.0)).max(fy * (to.1 - anchor.1) * r);
            let dirs = [(fx, 0.0), (0.0, fy / r), (fx, fy / r)];
            let width = clamp_reach(want, min * r.max(1.0), canvas.reach(anchor, &dirs));
            width.map(|w| Rect::spanning(anchor, (anchor.0 + fx * w, anchor.1 + fy * w / r)))
        }
        (Some(r), false) if sx != 0 => {
            let want = fx * (to.0 - anchor.0);
            let k = 0.5 / r;
            let dirs = [(0.0, k), (0.0, -k), (fx, k), (fx, -k)];
            let width = clamp_reach(want, min * r.max(1.0), canvas.reach(anchor, &dirs));
            width.map(|w| Rect {
                x: anchor.0.min(anchor.0 + fx * w),
                y: anchor.1 - w / r / 2.0,
                width: w,
                height: w / r,
            })
        }
        (Some(r), false) => {
            let want = fy * (to.1 - anchor.1);
            let k = 0.5 * r;
            let dirs = [(k, 0.0), (-k, 0.0), (k, fy), (-k, fy)];
            let height = clamp_reach(want, min * (1.0 / r).max(1.0), canvas.reach(anchor, &dirs));
            height.map(|h| Rect {
                x: anchor.0 - h * r / 2.0,
                y: anchor.1.min(anchor.1 + fy * h),
                width: h * r,
                height: h,
            })
        }
    };
    grown.unwrap_or(start)
}

/// `want` kept between `min` and `max`, or `None` when even `min` does not fit.
fn clamp_reach(want: f64, min: f64, max: f64) -> Option<f64> {
    (max + EPS >= min).then(|| want.clamp(min, max.max(min)))
}

/// A free corner drag. The moving corner may go anywhere that keeps the other two moving
/// corners inside, so the pointer is pulled to the nearest such point. That set is the
/// image cut by four lines, a convex polygon.
fn free_corner(
    canvas: &Canvas,
    anchor: (f64, f64),
    (fx, fy): (f64, f64),
    to: (f64, f64),
    min: f64,
) -> Option<Rect> {
    let (x0, x1) = canvas.across(anchor.1)?;
    let (y0, y1) = canvas.down(anchor.0)?;
    let mut region = canvas.corners().to_vec();
    // Each half-plane is n · p <= d.
    for (n, d) in [
        ((1.0, 0.0), x1),
        ((-1.0, 0.0), -x0),
        ((0.0, 1.0), y1),
        ((0.0, -1.0), -y0),
        ((-fx, 0.0), -(fx * anchor.0 + min)),
        ((0.0, -fy), -(fy * anchor.1 + min)),
    ] {
        region = clip(&region, n, d);
    }
    let corner = nearest_in_polygon(&region, to)?;
    Some(Rect::spanning(anchor, corner))
}

/// A free edge drag: the edge's two corners stay inside, and the edge at least `min` from
/// the one across.
fn free_edge(
    canvas: &Canvas,
    start: Rect,
    (sx, sy): (i8, i8),
    to: (f64, f64),
    min: f64,
) -> Option<Rect> {
    let mut rect = start;
    if sx != 0 {
        let (a, b) = (canvas.across(start.y)?, canvas.across(start.bottom())?);
        let (lo, hi) = (a.0.max(b.0), a.1.min(b.1));
        if sx > 0 {
            let right = to.0.clamp(start.x + min, hi.max(start.x + min));
            rect.width = right - start.x;
        } else {
            let left = to.0.clamp(lo.min(start.right() - min), start.right() - min);
            rect.x = left;
            rect.width = start.right() - left;
        }
    } else {
        let (a, b) = (canvas.down(start.x)?, canvas.down(start.right())?);
        let (lo, hi) = (a.0.max(b.0), a.1.min(b.1));
        if sy > 0 {
            let bottom = to.1.clamp(start.y + min, hi.max(start.y + min));
            rect.height = bottom - start.y;
        } else {
            let top =
                to.1.clamp(lo.min(start.bottom() - min), start.bottom() - min);
            rect.y = top;
            rect.height = start.bottom() - top;
        }
    }
    canvas.fits(rect).then_some(rect)
}

/// The part of a convex polygon where `n · p <= d`.
fn clip(polygon: &[(f64, f64)], n: (f64, f64), d: f64) -> Vec<(f64, f64)> {
    let side = |p: (f64, f64)| n.0 * p.0 + n.1 * p.1 - d;
    let mut out = Vec::with_capacity(polygon.len() + 1);
    for (i, &a) in polygon.iter().enumerate() {
        let b = polygon[(i + 1) % polygon.len()];
        let (sa, sb) = (side(a), side(b));
        if sa <= EPS {
            out.push(a);
        }
        if (sa < -EPS && sb > EPS) || (sa > EPS && sb < -EPS) {
            let t = sa / (sa - sb);
            out.push((a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1)));
        }
    }
    out
}

/// The point of a convex polygon nearest `p`: `p` itself when inside.
fn nearest_in_polygon(polygon: &[(f64, f64)], p: (f64, f64)) -> Option<(f64, f64)> {
    match polygon.len() {
        0 => return None,
        1 => return Some(polygon[0]),
        _ => {}
    }
    let cross =
        |a: (f64, f64), b: (f64, f64)| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
    let edges = || (0..polygon.len()).map(|i| (polygon[i], polygon[(i + 1) % polygon.len()]));
    let signs: Vec<f64> = edges().map(|(a, b)| cross(a, b)).collect();
    if signs.iter().all(|&s| s >= -EPS) || signs.iter().all(|&s| s <= EPS) {
        return Some(p);
    }
    edges()
        .map(|(a, b)| {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len = dx * dx + dy * dy;
            let t = if len > 0.0 {
                (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len).clamp(0.0, 1.0)
            } else {
                0.0
            };
            (a.0 + t * dx, a.1 + t * dy)
        })
        .min_by(|a, b| {
            let d = |q: &(f64, f64)| (q.0 - p.0).hypot(q.1 - p.1);
            d(a).total_cmp(&d(b))
        })
}

/// `start` moved by `by`, then as little further as keeps it inside the image.
///
/// The centers that keep a `w` by `h` rectangle inside are a smaller tilted rectangle,
/// the image less how far the crop's corners reach along each of its axes. The nearest
/// such center is a clamp in the image's own axes.
pub fn translate(canvas: &Canvas, start: Rect, by: (f64, f64)) -> Rect {
    let (cx, cy) = start.center();
    let (u, v) = canvas.upright((cx + by.0, cy + by.1));
    let (hw, hh) = (start.width / 2.0, start.height / 2.0);
    let (s, c) = (canvas.sin.abs(), canvas.cos.abs());
    let mu = (canvas.half.0 - (hw * c + hh * s)).max(0.0);
    let mv = (canvas.half.1 - (hw * s + hh * c)).max(0.0);
    let center = canvas.tilted((u.clamp(-mu, mu), v.clamp(-mv, mv)));
    Rect::around(center, start.width, start.height)
}

/// `rect` kept inside the image, as after the angle changes: shrunk about its center,
/// keeping its shape, after its center moves inside if it fell out. Neither side ends up
/// shorter than `canvas.min_side()`.
pub fn refit(canvas: &Canvas, rect: Rect) -> Rect {
    let min = canvas.min_side();
    if canvas.fits(rect) && rect.width.min(rect.height) >= min {
        return rect;
    }
    let center = canvas.nearest_inside(rect.center(), min / 2.0);
    let ratio = rect.width / rect.height.max(EPS);
    let largest = canvas.largest_at(center, ratio);
    let fitted = if largest.width < rect.width {
        largest
    } else {
        Rect::around(center, rect.width, rect.height)
    };
    at_least(canvas, fitted, min)
}

/// The largest crop of `ratio` around `rect`'s center, as picking an aspect preset makes.
pub fn with_ratio(canvas: &Canvas, rect: Rect, ratio: f64) -> Rect {
    let center = canvas.nearest_inside(rect.center(), canvas.min_side() / 2.0);
    at_least(canvas, canvas.largest_at(center, ratio), canvas.min_side())
}

/// `rect`, which fits, grown about its center until neither side is shorter than `min`,
/// keeping its shape, then moved as little as keeps it inside. Near an edge the largest
/// rectangle of a long thin shape is a sliver; grown, it needs room further in. A shape too
/// long to fit anywhere at that size gives up length instead.
fn at_least(canvas: &Canvas, rect: Rect, min: f64) -> Rect {
    let short = rect.width.min(rect.height);
    if short >= min {
        return rect;
    }
    let k = min / short.max(EPS);
    let (mut width, mut height) = (rect.width * k, rect.height * k);
    loop {
        let moved = translate(
            canvas,
            Rect::around(rect.center(), width, height),
            (0.0, 0.0),
        );
        if canvas.fits(moved) || width.max(height) <= min {
            return moved;
        }
        if width > height {
            width = (width * 0.9).max(min);
        } else {
            height = (height * 0.9).max(min);
        }
    }
}

/// `rect` turned from landscape to portrait or back about its center, shrunk to fit.
pub fn swap(canvas: &Canvas, rect: Rect) -> Rect {
    refit(canvas, Rect::around(rect.center(), rect.height, rect.width))
}

/// Where a stored crop lands when the whole picture takes a quarter turn. Quarter turns
/// and the straighten angle are both turns about the center, so they commute: the crop
/// turns with the picture and keeps covering the same pixels. The frame a crop is a
/// fraction of turns too, its sides swapped exactly, so this needs no picture size.
pub fn turn(crop: CropRect, clockwise: bool) -> CropRect {
    if clockwise {
        CropRect {
            x: 1.0 - crop.y - crop.height,
            y: crop.x,
            width: crop.height,
            height: crop.width,
        }
    } else {
        CropRect {
            x: crop.y,
            y: 1.0 - crop.x - crop.width,
            width: crop.height,
            height: crop.width,
        }
    }
}

/// The next quarter turn.
pub fn turned(rotation: Rotation, clockwise: bool) -> Rotation {
    let order = [
        Rotation::Deg0,
        Rotation::Deg90,
        Rotation::Deg180,
        Rotation::Deg270,
    ];
    let at = order.iter().position(|r| *r == rotation).unwrap_or(0);
    order[(at + if clockwise { 1 } else { 3 }) % 4]
}

/// One of the numeric fields: origin and size in source pixels, the origin from the
/// bounds' top-left corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    X,
    Y,
    Width,
    Height,
}

impl Field {
    pub const ALL: [Field; 4] = [Field::X, Field::Y, Field::Width, Field::Height];

    /// Where the field is in `ALL` and in `numbers`.
    pub fn index(self) -> usize {
        match self {
            Field::X => 0,
            Field::Y => 1,
            Field::Width => 2,
            Field::Height => 3,
        }
    }
}

/// The numeric fields for `rect`, rounded to whole pixels.
pub fn numbers(canvas: &Canvas, rect: Rect) -> [i64; 4] {
    let b = canvas.bounds;
    [
        (rect.x - b.x).round() as i64,
        (rect.y - b.y).round() as i64,
        rect.width.round() as i64,
        rect.height.round() as i64,
    ]
}

/// `rect` with one numeric field typed in. Each field behaves as dragging would: the origin
/// moves the crop, the size drags the right or bottom edge (the bottom-right corner under
/// a lock, keeping the top-left corner), all kept inside the image. The number the field
/// already shows changes nothing, though the crop behind it is a fraction of a pixel off.
pub fn with_number(
    canvas: &Canvas,
    rect: Rect,
    field: Field,
    value: f64,
    ratio: Option<f64>,
) -> Rect {
    if value == numbers(canvas, rect)[field.index()] as f64 {
        return rect;
    }
    let b = canvas.bounds;
    match field {
        Field::X => translate(canvas, rect, (b.x + value - rect.x, 0.0)),
        Field::Y => translate(canvas, rect, (0.0, b.y + value - rect.y)),
        Field::Width => match ratio {
            Some(r) => resize(
                canvas,
                rect,
                Handle::BottomRight,
                (rect.x + value, rect.y + value / r),
                ratio,
            ),
            None => resize(canvas, rect, Handle::Right, (rect.x + value, 0.0), None),
        },
        Field::Height => match ratio {
            Some(r) => resize(
                canvas,
                rect,
                Handle::BottomRight,
                (rect.x + value * r, rect.y + value),
                ratio,
            ),
            None => resize(canvas, rect, Handle::Bottom, (0.0, rect.y + value), None),
        },
    }
}

#[cfg(test)]
mod tests {
    use crema_core::LinearImage;

    use super::*;
    use crate::Window;
    use crate::geometry;

    const W: u32 = 600;
    const H: u32 = 400;
    const ANGLES: [f32; 7] = [-45.0, -20.0, -3.5, 0.0, 1.0, 12.0, 45.0];

    fn canvas(angle: f32) -> Canvas {
        Canvas::new(W, H, &tilted(angle))
    }

    fn tilted(angle: f32) -> Geometry {
        Geometry {
            straighten_deg: angle,
            ..Geometry::default()
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    /// Fits, and some corner touches an edge: it could not be any bigger that way.
    fn touches(c: &Canvas, r: Rect) -> bool {
        r.corners().into_iter().any(|p| {
            let (u, v) = c.upright(p);
            (u.abs() - c.half.0).abs() < 1e-6 || (v.abs() - c.half.1).abs() < 1e-6
        })
    }

    fn far_points() -> Vec<(f64, f64)> {
        let mut out = Vec::new();
        for x in [-5000.0, -250.0, -40.0, 0.0, 33.0, 260.0, 5000.0] {
            for y in [-5000.0, -190.0, -25.0, 0.0, 18.0, 170.0, 5000.0] {
                out.push((x, y));
            }
        }
        out
    }

    #[test]
    fn a_crop_round_trips_through_the_stored_fractions() {
        for angle in ANGLES {
            let c = canvas(angle);
            assert_eq!(c.rect(None), c.full());
            assert_eq!(c.crop(c.full()), None, "the full frame stores as no crop");
            let r = Rect {
                x: -120.25,
                y: -70.5,
                width: 150.0,
                height: 90.75,
            };
            let back = c.rect(c.crop(r));
            for (a, b) in [
                (back.x, r.x),
                (back.y, r.y),
                (back.width, r.width),
                (back.height, r.height),
            ] {
                assert!((a - b).abs() < 1e-3, "{angle}: {back:?} vs {r:?}");
            }
        }
    }

    #[test]
    fn a_stored_crop_inside_the_frame_means_what_it_always_meant() {
        // Before the crop tool, a crop was a fraction of the frame and never left it.
        let g = Geometry {
            straighten_deg: 10.0,
            crop: Some(CropRect {
                x: 0.25,
                y: 0.0,
                width: 0.5,
                height: 1.0,
            }),
            ..Geometry::default()
        };
        let c = Canvas::new(W, H, &g);
        let r = c.rect(g.crop);
        assert!(close(r.x, -c.full().width / 4.0) && close(r.y, c.full().y));
        assert!(close(r.width, c.full().width / 2.0));
        assert!(c.fits(c.full()), "the frame fits at any angle");
    }

    #[test]
    fn the_full_frame_and_bounds_hold_the_image() {
        let c = canvas(0.0);
        assert_eq!(c.full(), c.bounds());
        assert!(c.fits(c.full()));
        for angle in ANGLES.into_iter().filter(|a| *a != 0.0) {
            let c = canvas(angle);
            assert!(c.fits(c.full()), "{angle}");
            let b = c.bounds();
            assert!(!c.fits(b), "{angle}: the bounds have empty corners");
            assert!(b.width > c.full().width && b.height > c.full().height);
            for p in c.corners() {
                assert!(
                    p.0 >= b.x - 0.5
                        && p.0 <= b.right() + 0.5
                        && p.1 >= b.y - 0.5
                        && p.1 <= b.bottom() + 0.5,
                    "{angle}: corner {p:?} outside {b:?}"
                );
            }
        }
    }

    #[test]
    fn the_full_frame_fits_at_every_size_and_angle() {
        let sides = [1, 2, 3, 5, 7, 13, 50, 101, 601, 4032, 9504];
        for w in sides {
            for h in sides {
                for step in -36..=36 {
                    let angle = step as f32 * 1.25;
                    let c = Canvas::new(w, h, &tilted(angle));
                    assert!(c.fits(c.full()), "{w}x{h} at {angle}: {:?}", c.full());
                }
            }
        }
    }

    #[test]
    fn a_free_handle_drag_keeps_the_opposite_side_and_stays_inside() {
        for angle in ANGLES {
            let c = canvas(angle);
            let start = Rect::around((10.0, -5.0), 120.0, 80.0);
            assert!(c.fits(start));
            for handle in Handle::ALL {
                let opposite = Handle::ALL
                    .into_iter()
                    .find(|h| h.sides() == (-handle.sides().0, -handle.sides().1))
                    .unwrap();
                for to in far_points() {
                    let r = resize(&c, start, handle, to, None);
                    assert!(c.fits(r), "{angle} {handle:?} {to:?}: {r:?}");
                    let (a, b) = (opposite.point(start), opposite.point(r));
                    let (sx, sy) = handle.sides();
                    if sx != 0 {
                        assert!(close(a.0, b.0), "{handle:?} moved the far x edge");
                    } else {
                        assert!(close(r.x, start.x) && close(r.width, start.width));
                    }
                    if sy != 0 {
                        assert!(close(a.1, b.1), "{handle:?} moved the far y edge");
                    } else {
                        assert!(close(r.y, start.y) && close(r.height, start.height));
                    }
                    assert!(r.width >= c.min_side() - 1e-9 && r.height >= c.min_side() - 1e-9);
                }
            }
        }
    }

    #[test]
    fn a_free_drag_inside_follows_the_pointer_exactly() {
        let c = canvas(5.0);
        let start = Rect::around((0.0, 0.0), 100.0, 60.0);
        let r = resize(&c, start, Handle::BottomRight, (70.0, 45.0), None);
        assert_eq!(r, Rect::spanning((-50.0, -30.0), (70.0, 45.0)));
        let r = resize(&c, start, Handle::Left, (-80.0, 999.0), None);
        assert_eq!(
            r,
            Rect {
                x: -80.0,
                y: -30.0,
                width: 130.0,
                height: 60.0
            }
        );
        let r = resize(&c, start, Handle::Top, (5.0, -50.0), None);
        assert_eq!(
            r,
            Rect {
                x: -50.0,
                y: -50.0,
                width: 100.0,
                height: 80.0
            }
        );
    }

    #[test]
    fn a_free_drag_past_an_edge_stops_on_the_edge_and_slides_along_it() {
        let c = canvas(0.0);
        let start = Rect::around((0.0, 0.0), 100.0, 60.0);
        let r = resize(&c, start, Handle::BottomRight, (1000.0, 90.0), None);
        let want = Rect::spanning((-50.0, -30.0), (300.0, 90.0));
        assert!(
            close(r.width, want.width) && close(r.height, want.height),
            "x stops, y follows: {r:?}"
        );
        assert_eq!((r.x, r.y), (want.x, want.y));
        let tilted = canvas(20.0);
        let r = resize(&tilted, start, Handle::BottomRight, (1000.0, 1000.0), None);
        assert!(touches(&tilted, r), "{r:?} grew as far as it can");
    }

    #[test]
    fn a_free_drag_cannot_flip_or_collapse_the_crop() {
        let c = canvas(0.0);
        let start = Rect::around((0.0, 0.0), 100.0, 60.0);
        let r = resize(&c, start, Handle::BottomRight, (-500.0, -500.0), None);
        assert_eq!((r.x, r.y), (-50.0, -30.0));
        assert!(close(r.width, c.min_side()) && close(r.height, c.min_side()));
        let r = resize(&c, start, Handle::Left, (900.0, 0.0), None);
        assert!(close(r.right(), 50.0) && close(r.width, c.min_side()));
    }

    #[test]
    fn a_locked_drag_keeps_the_ratio_under_every_handle_and_angle() {
        for angle in ANGLES {
            let c = canvas(angle);
            for ratio in [1.0, 1.5, 2.0 / 3.0, 16.0 / 9.0] {
                let start = with_ratio(&c, Rect::around((0.0, 0.0), 10.0, 10.0), ratio);
                let start = Rect::around(start.center(), start.width * 0.5, start.height * 0.5);
                assert!(c.fits(start));
                for handle in Handle::ALL {
                    for to in far_points() {
                        let r = resize(&c, start, handle, to, Some(ratio));
                        assert!(c.fits(r), "{angle} {ratio} {handle:?} {to:?}: {r:?}");
                        assert!(
                            (r.width / r.height - ratio).abs() < 1e-6,
                            "{angle} {ratio} {handle:?} {to:?}: {r:?}"
                        );
                        assert!(r.width >= c.min_side() - 1e-6);
                        assert!(r.height >= c.min_side() - 1e-6);
                        let (sx, sy) = handle.sides();
                        let opposite = Handle::ALL
                            .into_iter()
                            .find(|h| h.sides() == (-sx, -sy))
                            .unwrap();
                        let (a, b) = (opposite.point(start), opposite.point(r));
                        assert!(
                            close(a.0, b.0) && close(a.1, b.1),
                            "{handle:?} anchor moved"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_locked_corner_follows_the_longer_pull_until_an_edge() {
        let c = canvas(0.0);
        let start = Rect::around((0.0, 0.0), 90.0, 60.0);
        let r = resize(&c, start, Handle::BottomRight, (100.0, 0.0), Some(1.5));
        assert_eq!(
            r,
            Rect {
                x: -45.0,
                y: -30.0,
                width: 145.0,
                height: 145.0 / 1.5
            }
        );
        let r = resize(&c, start, Handle::BottomRight, (0.0, 100.0), Some(1.5));
        assert_eq!(
            r,
            Rect {
                x: -45.0,
                y: -30.0,
                width: 195.0,
                height: 130.0
            }
        );
        let r = resize(&c, start, Handle::BottomRight, (9999.0, 9999.0), Some(1.5));
        assert!(close(r.bottom(), 200.0), "the bottom edge stops it: {r:?}");
        let r = resize(&c, start, Handle::Right, (200.0, 0.0), Some(1.5));
        assert_eq!(
            r.center().1,
            0.0,
            "an edge handle keeps the crop centered across it"
        );
        assert!(close(r.width, 245.0) && close(r.height, 245.0 / 1.5));
    }

    #[test]
    fn moving_keeps_the_size_and_stops_at_the_edges() {
        for angle in ANGLES {
            let c = canvas(angle);
            let start = Rect::around((0.0, 0.0), 80.0, 50.0);
            for by in far_points() {
                let r = translate(&c, start, by);
                assert!(c.fits(r), "{angle} {by:?}: {r:?}");
                assert!(close(r.width, 80.0) && close(r.height, 50.0));
            }
        }
        let c = canvas(0.0);
        let start = Rect::around((0.0, 0.0), 80.0, 50.0);
        assert_eq!(
            translate(&c, start, (30.0, -20.0)),
            Rect::around((30.0, -20.0), 80.0, 50.0)
        );
        assert_eq!(
            translate(&c, start, (900.0, 10.0)),
            Rect::around((260.0, 10.0), 80.0, 50.0),
            "x stops at the edge, y still moves"
        );
    }

    #[test]
    fn changing_the_angle_shrinks_a_crop_about_its_center_to_fit() {
        let start = canvas(0.0).full();
        for angle in ANGLES {
            let c = canvas(angle);
            let r = refit(&c, start);
            assert!(c.fits(r), "{angle}: {r:?}");
            assert!((r.width / r.height - 1.5).abs() < 1e-9, "the shape stays");
            assert!(close(r.center().0, 0.0) && close(r.center().1, 0.0));
            if angle != 0.0 {
                assert!(touches(&c, r), "{angle}: shrunk no more than needed");
            }
        }
        let c = canvas(30.0);
        let small = Rect::around((0.0, 0.0), 40.0, 40.0);
        assert_eq!(refit(&c, small), small, "a crop that fits is left alone");
        let off = Rect::around((290.0, 190.0), 10.0, 10.0);
        let r = refit(&c, off);
        assert!(
            c.fits(r),
            "a crop whose center fell out comes back in: {r:?}"
        );
    }

    /// Strips and specks along every edge and corner of the upright image.
    fn awkward_crops() -> Vec<Rect> {
        let mut out = Vec::new();
        for (w, h) in [
            (500.0, 10.0),
            (10.0, 380.0),
            (590.0, 8.0),
            (9.0, 9.0),
            (0.5, 0.25),
        ] {
            for (cx, cy) in [
                (0.0, 0.0),
                (-1.0, -1.0),
                (1.0, -1.0),
                (1.0, 1.0),
                (-1.0, 0.0),
            ] {
                let x = cx * (300.0 - w / 2.0);
                let y = cy * (200.0 - h / 2.0);
                out.push(Rect::around((x, y), w, h));
            }
        }
        out
    }

    #[test]
    fn refits_keep_both_sides_at_least_the_minimum() {
        for angle in ANGLES {
            let c = canvas(angle);
            let min = c.min_side() - 1e-9;
            for start in awkward_crops() {
                let ratio = start.width / start.height;
                for (how, r) in [
                    ("refit", refit(&c, start)),
                    ("swap", swap(&c, start)),
                    ("ratio", with_ratio(&c, start, ratio)),
                ] {
                    assert!(
                        c.fits(r) && r.width >= min && r.height >= min,
                        "{angle} {how} {start:?}: {r:?}, min {}",
                        c.min_side()
                    );
                }
            }
        }
    }

    #[test]
    fn a_preset_takes_the_largest_crop_of_its_ratio_around_the_crop() {
        for angle in ANGLES {
            let c = canvas(angle);
            for ratio in [1.0, 1.5, 0.75, 16.0 / 9.0, 1.4] {
                let r = with_ratio(&c, c.full(), ratio);
                assert!(c.fits(r) && touches(&c, r), "{angle} {ratio}: {r:?}");
                assert!((r.width / r.height - ratio).abs() < 1e-9);
            }
        }
        let r = with_ratio(&canvas(0.0), canvas(0.0).full(), 1.0);
        assert_eq!(r, Rect::around((0.0, 0.0), 400.0, 400.0));
    }

    #[test]
    fn swap_turns_the_shape_about_its_center() {
        let c = canvas(0.0);
        let r = swap(&c, Rect::around((0.0, 0.0), 150.0, 100.0));
        assert_eq!(r, Rect::around((0.0, 0.0), 100.0, 150.0));
        let wide = Rect::around((0.0, 0.0), 600.0, 400.0);
        let r = swap(&c, wide);
        assert!(
            c.fits(r) && (r.height / r.width - 1.5).abs() < 1e-9,
            "{r:?}"
        );
        assert!(close(r.height, 400.0), "as tall as the image allows");
        for angle in ANGLES {
            let c = canvas(angle);
            let shape = c.full().width / c.full().height;
            let r = swap(&c, c.full());
            assert!(
                c.fits(r) && (r.height / r.width - shape).abs() < 1e-9,
                "{angle}"
            );
            let back = swap(&c, r);
            assert!(c.fits(back) && (back.width / back.height - shape).abs() < 1e-9);
        }
    }

    #[test]
    fn the_lock_follows_the_crops_orientation() {
        let c = canvas(0.0);
        let wide = Rect::around((0.0, 0.0), 20.0, 10.0);
        let tall = Rect::around((0.0, 0.0), 10.0, 20.0);
        let three_two = Aspect::Fixed {
            width: 3,
            height: 2,
        };
        assert_eq!(lock(Aspect::Free, &c, wide), None);
        assert_eq!(lock(three_two, &c, wide), Some(1.5));
        assert_eq!(lock(three_two, &c, tall), Some(2.0 / 3.0));
        assert_eq!(
            lock(
                Aspect::Fixed {
                    width: 2,
                    height: 3
                },
                &c,
                wide
            ),
            Some(1.5)
        );
        assert_eq!(lock(Aspect::Original, &c, tall), Some(400.0 / 600.0));
        assert_eq!(
            lock(
                Aspect::Fixed {
                    width: 0,
                    height: 3
                },
                &c,
                wide
            ),
            None
        );
        let square = Rect::around((0.0, 0.0), 299.99998, 300.0);
        assert_eq!(
            lock(three_two, &c, square),
            Some(1.5),
            "a square is landscape"
        );
    }

    #[test]
    fn numbers_round_trip_and_clamp_like_a_drag() {
        for angle in ANGLES {
            let c = canvas(angle);
            let start = Rect::around((5.0, 3.0), 100.0, 70.0);
            let n = numbers(&c, start);
            let mut r = start;
            for (field, value) in Field::ALL.into_iter().zip(n) {
                r = with_number(&c, r, field, value as f64, None);
            }
            assert_eq!(numbers(&c, r), n, "{angle}");
            let moved = with_number(&c, start, Field::X, n[0] as f64 + 7.0, None);
            assert_eq!(numbers(&c, moved)[0], n[0] + 7);
            assert_eq!(numbers(&c, moved)[2], n[2], "moving keeps the size");
            let wider = with_number(&c, start, Field::Width, 130.0, None);
            assert_eq!(numbers(&c, wider)[..3], [n[0], n[1], 130]);
            let huge = with_number(&c, start, Field::Width, 1e6, None);
            assert!(c.fits(huge) && touches(&c, huge), "{angle}: {huge:?}");
            let locked = with_number(&c, start, Field::Height, 50.0, Some(2.0));
            assert_eq!(numbers(&c, locked), [n[0], n[1], 100, 50], "{angle}");
            let off = with_number(&c, start, Field::Y, -1e6, None);
            assert!(c.fits(off) && close(off.height, 70.0));
        }
        let c = canvas(0.0);
        assert_eq!(numbers(&c, c.full()), [0, 0, 600, 400]);
    }

    #[test]
    fn submitting_a_field_with_the_number_it_shows_changes_nothing() {
        let sizes = [
            (601, 401),
            (3023, 4031),
            (1001, 7),
            (9503, 6335),
            (13, 13),
            (W, H),
        ];
        for (w, h) in sizes {
            for angle in [-45.0, -44.9, -17.3, 0.0, 0.7, 29.99, 45.0] {
                for rotation in [Rotation::Deg0, Rotation::Deg90] {
                    let c = Canvas::new(
                        w,
                        h,
                        &Geometry {
                            rotation,
                            ..tilted(angle)
                        },
                    );
                    let full = c.full();
                    let starts = [
                        full,
                        with_ratio(&c, full, 1.4),
                        refit(
                            &c,
                            Rect::around(
                                (full.x * 0.3, full.y * 0.6),
                                full.width * 0.6,
                                full.height * 0.3,
                            ),
                        ),
                    ];
                    for start in starts {
                        let n = numbers(&c, start);
                        for (field, value) in Field::ALL.into_iter().zip(n) {
                            for ratio in [None, Some(start.width / start.height)] {
                                let r = with_number(&c, start, field, value as f64, ratio);
                                assert_eq!(
                                    numbers(&c, r),
                                    n,
                                    "{w}x{h} {angle} {rotation:?} {field:?}={value} {ratio:?}: {start:?} became {r:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    /// A canvas rectangle turned a quarter clockwise about the center, as the picture is.
    fn turned_clockwise(r: Rect) -> Rect {
        Rect {
            x: -r.bottom(),
            y: r.x,
            width: r.height,
            height: r.width,
        }
    }

    #[test]
    fn a_turned_crop_is_the_same_rectangle_turned_at_every_size_and_angle() {
        let crop = CropRect {
            x: 0.1,
            y: -0.05,
            width: 0.55,
            height: 0.8,
        };
        for (w, h) in [(W, H), (601, 401), (1, 50), (4032, 3024), (13, 7)] {
            for angle in ANGLES {
                let mut g = Geometry {
                    crop: Some(crop),
                    ..tilted(angle)
                };
                for _ in 0..4 {
                    let before = Canvas::new(w, h, &g).rect(g.crop);
                    g.rotation = turned(g.rotation, true);
                    g.crop = g.crop.map(|c| turn(c, true));
                    let after = Canvas::new(w, h, &g).rect(g.crop);
                    let want = turned_clockwise(before);
                    let tol = 1e-5 * (w.max(h) as f64);
                    assert!(
                        (after.x - want.x).abs() < tol
                            && (after.y - want.y).abs() < tol
                            && (after.width - want.width).abs() < tol
                            && (after.height - want.height).abs() < tol,
                        "{w}x{h} {angle} {:?}: {after:?} is not {want:?}",
                        g.rotation
                    );
                }
                assert_eq!(g.rotation, Rotation::Deg0);
                let undone = turn(turn(crop, true), false);
                for back in [g.crop.unwrap(), undone] {
                    let pairs = [
                        (back.x, crop.x),
                        (back.y, crop.y),
                        (back.width, crop.width),
                        (back.height, crop.height),
                    ];
                    assert!(
                        pairs.iter().all(|(a, b)| (a - b).abs() < 1e-6),
                        "{back:?} is not {crop:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_turned_crop_covers_the_same_pixels() {
        let src = LinearImage::new(
            W,
            H,
            (0..W * H)
                .map(|i| [i as f32, (i % 7) as f32, 1.0])
                .collect(),
        )
        .unwrap();
        let start = Canvas::new(W, H, &Geometry::default()).crop(Rect {
            x: -100.0,
            y: -50.0,
            width: 150.0,
            height: 90.0,
        });
        let before = Geometry::default();
        let after = Geometry {
            rotation: Rotation::Deg90,
            ..Geometry::default()
        };
        let render = |g: &Geometry, crop: Option<CropRect>| {
            let g = Geometry { crop, ..g.clone() };
            let (w, h) = geometry::shaped_size(W, H, &g);
            geometry::window(&src, &g, Window::whole(w, h))
        };
        let a = render(&before, start);
        let b = render(&after, start.map(|c| turn(c, true)));
        assert_eq!((a.width, a.height), (b.height, b.width));
        let mut corner = a.pixels.clone();
        corner.sort_by(|x, y| x[0].total_cmp(&y[0]));
        let mut turned = b.pixels.clone();
        turned.sort_by(|x, y| x[0].total_cmp(&y[0]));
        assert_eq!(corner, turned, "the same pixels, turned");
    }

    #[test]
    fn a_crop_out_to_the_tilted_edge_renders_without_empty_corners() {
        let flat = LinearImage::new(W, H, vec![[0.25, 0.5, 0.75]; (W * H) as usize]).unwrap();
        for angle in ANGLES {
            let g = tilted(angle);
            let c = Canvas::new(W, H, &g);
            for ratio in [0.3, 1.0, 1.5, 4.0] {
                let r = with_ratio(&c, c.full(), ratio);
                let g = Geometry {
                    crop: c.crop(r),
                    ..g.clone()
                };
                let (w, h) = geometry::shaped_size(W, H, &g);
                let out = geometry::window(&flat, &g, Window::whole(w, h));
                assert!(
                    out.pixels.iter().all(|p| *p == [0.25, 0.5, 0.75]),
                    "{angle} {ratio}: {w}x{h} shows an empty corner"
                );
            }
            let whole = Geometry {
                crop: c.crop(c.bounds()),
                ..g.clone()
            };
            let (w, h) = geometry::shaped_size(W, H, &whole);
            assert_eq!(
                (f64::from(w), f64::from(h)),
                (c.bounds().width, c.bounds().height),
                "{angle}: the bounds render at their own size"
            );
            let out = geometry::window(&flat, &whole, Window::whole(w, h));
            let black = out.pixels.iter().filter(|p| **p == [0.0; 3]).count();
            if angle == 0.0 {
                assert_eq!(black, 0);
            } else if angle.abs() > 3.0 {
                assert!(
                    out.pixels[0] == [0.0; 3],
                    "{angle}: an empty corner is black"
                );
                let middle = out.pixels[(h / 2 * w + w / 2) as usize];
                assert_eq!(
                    middle,
                    [0.25, 0.5, 0.75],
                    "{angle}: the image is in the middle"
                );
            }
        }
    }
}
