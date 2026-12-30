//! Quarter turn, then straighten, then crop, computed for one window of the result.
//!
//! ```text
//!   source  --turn-->  turned (w x h)  --straighten-->  (sw x sh)  --crop-->  shaped
//!                                                                              ^
//!                                                             window: a rect of this
//! ```
//!
//! Every output pixel maps back through the chain on its own, so a window costs only its
//! own pixels: the turn is an index remap, straighten a bilinear sample of the turned
//! image, the crop an offset.

use crema_core::{CropRect, Geometry, LinearImage, Orientation, Rotation};
use rayon::prelude::*;

use crate::param;
use crate::{Part, Window};

/// Nothing to do: the turn is none, the angle rounds to 0, and there is no crop.
pub fn is_identity(geometry: &Geometry) -> bool {
    geometry.rotation == Rotation::Deg0
        && param::straighten_deg(geometry.straighten_deg) == 0.0
        && geometry.crop.is_none()
}

/// The size `window(src, geometry, ..)` works in, without touching pixels.
pub fn shaped_size(width: u32, height: u32, geometry: &Geometry) -> (u32, u32) {
    let shape = Shape::new(width as usize, height as usize, geometry);
    (shape.size.0 as u32, shape.size.1 as u32)
}

/// Where the shaped image lies in the straightened frame.
///
/// ```text
///   bounds +--------------------------+
///          |        .-'```'-.         |   the turned image, turned by
///          |   .-'`  +------+ `'-.    |   `angle`, has empty corners
///          |  <      | frame|     >   |   in its bounds; the frame is
///          |   `'-.  +------+  .-'`   |   the largest rectangle of the
///          |        `'-.,.-'`         |   image's shape inside it
///          +--------------------------+
/// ```
///
/// A crop is a fraction of the frame. Fractions outside 0 to 1 reach into the rest of the
/// straightened image, up to its bounds; the crop tool keeps them inside the image itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shape {
    pub turned: (usize, usize),
    /// Degrees clockwise.
    pub angle: f64,
    pub frame: (usize, usize),
    /// The bounds as pixel spans `[start, end)` of the frame's coordinates.
    pub bounds: [(i64, i64); 2],
    /// The shaped image's top-left corner in the frame's pixels, and its size.
    pub origin: (i64, i64),
    pub size: (usize, usize),
}

impl Shape {
    pub fn new(width: usize, height: usize, geometry: &Geometry) -> Shape {
        let (w, h) = turned_size(width, height, geometry.rotation);
        let angle = param::straighten_deg(geometry.straighten_deg);
        let frame = if angle != 0.0 && w > 0 && h > 0 {
            straightened_size(w, h, angle)
        } else {
            (w, h)
        };
        let (sin, cos) = angle.to_radians().sin_cos();
        let (sin, cos) = (sin.abs(), cos.abs());
        let reach = |size: usize, extent: f64| {
            if angle == 0.0 {
                (0, size as i64)
            } else {
                let middle = size as f64 / 2.0;
                (
                    (middle - extent / 2.0).round() as i64,
                    (middle + extent / 2.0).round() as i64,
                )
            }
        };
        let bounds = [
            reach(frame.0, w as f64 * cos + h as f64 * sin),
            reach(frame.1, w as f64 * sin + h as f64 * cos),
        ];
        let (origin, size) = match geometry.crop.and_then(CropRect::normalized) {
            Some(rect) if frame.0 > 0 && frame.1 > 0 => {
                let (x0, x1) = span(rect.x, rect.width, frame.0, bounds[0]);
                let (y0, y1) = span(rect.y, rect.height, frame.1, bounds[1]);
                ((x0, y0), ((x1 - x0) as usize, (y1 - y0) as usize))
            }
            _ => ((0, 0), frame),
        };
        Shape {
            turned: (w, h),
            angle,
            frame,
            bounds,
            origin,
            size,
        }
    }
}

/// `window` of the shaped image. A window reaching past it is cut to it. Pixels outside the
/// turned image, which only a crop past the image's edges reaches, are black.
#[cfg(test)]
pub fn window(src: &LinearImage, geometry: &Geometry, window: Window) -> LinearImage {
    window_of(Part::whole(src), geometry, window)
}

/// `window` of the shaped image of the picture `part` belongs to, reading only `part`.
/// `part` must hold `source_rect(.., geometry, window)` of the picture.
pub fn window_of(part: Part, geometry: &Geometry, window: Window) -> LinearImage {
    let size = shaped_size(part.size.0, part.size.1, geometry);
    let window = window.clamp(size.0, size.1);
    let (ww, wh) = (window.width as usize, window.height as usize);
    let draw = rows(part, geometry, window.x);
    let mut pixels = vec![[0.0f32; 3]; ww * wh];
    pixels
        .par_chunks_mut(ww.max(1))
        .with_min_len(crate::min_rows_per_job(ww))
        .enumerate()
        .for_each(|(y, row)| draw(window.y as usize + y, row));
    part.image
        .with_pixels(window.width, window.height, pixels)
        .expect("sized to match")
}

/// Read shaped rows directly into the resampler when a full intermediate would be discarded.
pub fn rows(part: Part<'_>, geometry: &Geometry, x: u32) -> impl Fn(usize, &mut [[f32; 3]]) + Sync {
    let turned = Turned::new(part, geometry.rotation);
    let shape = Shape::new(part.size.0 as usize, part.size.1 as usize, geometry);
    let (w, h) = (turned.width, turned.height);
    let (sw, sh) = shape.frame;
    let (cx, cy) = shape.origin;
    let angle = shape.angle;
    let (sin, cos) = angle.to_radians().sin_cos();
    let left = i64::from(x) + cx;
    move |y, row| {
        let sy = y as i64 + cy;
        if angle == 0.0 && geometry.rotation == Rotation::Deg0 {
            let start = (sy as usize - part.rect.y as usize) * part.image.width as usize
                + (left as usize - part.rect.x as usize);
            row.copy_from_slice(&part.image.pixels[start..start + row.len()]);
            return;
        }
        if angle == 0.0 {
            for (x, p) in row.iter_mut().enumerate() {
                *p = turned.at((left + x as i64) as usize, sy as usize);
            }
        } else {
            let v = sy as f64 + 0.5 - sh as f64 / 2.0;
            for (x, p) in row.iter_mut().enumerate() {
                let u = (left + x as i64) as f64 + 0.5 - sw as f64 / 2.0;
                *p = turned.sample(
                    cos * u + sin * v + w as f64 / 2.0,
                    -sin * u + cos * v + h as f64 / 2.0,
                );
            }
        }
    }
}

/// The source read through its quarter turn, without copying it.
struct Turned<'a> {
    src: Part<'a>,
    rotation: Rotation,
    width: usize,
    height: usize,
}

impl<'a> Turned<'a> {
    fn new(src: Part<'a>, rotation: Rotation) -> Turned<'a> {
        let (width, height) = turned_size(src.size.0 as usize, src.size.1 as usize, rotation);
        Turned {
            src,
            rotation,
            width,
            height,
        }
    }

    #[inline]
    fn at(&self, x: usize, y: usize) -> [f32; 3] {
        let (w, h) = (self.src.size.0 as usize, self.src.size.1 as usize);
        let (sx, sy) = match self.rotation {
            Rotation::Deg0 => (x, y),
            Rotation::Deg90 => (y, h - 1 - x),
            Rotation::Deg180 => (w - 1 - x, h - 1 - y),
            Rotation::Deg270 => (w - 1 - y, x),
        };
        let rect = self.src.rect;
        let px = sx.saturating_sub(rect.x as usize);
        let py = sy.saturating_sub(rect.y as usize);
        let image = self.src.image;
        image.pixels[py.min(image.height as usize - 1) * image.width as usize
            + px.min(image.width as usize - 1)]
    }

    /// The image at `(x, y)`, pixel `(i, j)` covering `[i, i + 1)` by `[j, j + 1)`, or black
    /// more than a pixel outside it. The pixel of slack keeps rounding at a crop's edge from
    /// blackening pixels that belong to the image.
    fn sample(&self, x: f64, y: f64) -> [f32; 3] {
        let (w, h) = (self.width as f64, self.height as f64);
        if x < -1.0 || y < -1.0 || x > w + 1.0 || y > h + 1.0 {
            return [0.0; 3];
        }
        self.bilinear(x, y)
    }

    fn bilinear(&self, x: f64, y: f64) -> [f32; 3] {
        let (w, h) = (self.width, self.height);
        let x = (x - 0.5).clamp(0.0, (w - 1) as f64);
        let y = (y - 0.5).clamp(0.0, (h - 1) as f64);
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
        let (a, b, c, d) = if self.rotation == Rotation::Deg0
            && self.src.rect == Window::whole(self.src.size.0, self.src.size.1)
        {
            let pixels = &self.src.image.pixels;
            let (top, bottom) = (y0 * w, y1 * w);
            (
                pixels[top + x0],
                pixels[top + x1],
                pixels[bottom + x0],
                pixels[bottom + x1],
            )
        } else {
            (
                self.at(x0, y0),
                self.at(x1, y0),
                self.at(x0, y1),
                self.at(x1, y1),
            )
        };
        std::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = c[i] + (d[i] - c[i]) * fx;
            top + (bottom - top) * fy
        })
    }
}

/// The rectangle of a `width` by `height` source that `window(.., geometry, window)` reads:
/// the turned image under the window's corners, plus the pixel bilinear sampling reaches on
/// each side, turned back to the source.
pub fn source_rect(width: u32, height: u32, geometry: &Geometry, window: Window) -> Window {
    let shape = Shape::new(width as usize, height as usize, geometry);
    let window = window.clamp(shape.size.0 as u32, shape.size.1 as u32);
    let (tw, th) = (shape.turned.0 as f64, shape.turned.1 as f64);
    if window.width == 0 || window.height == 0 || tw == 0.0 || th == 0.0 {
        return Window {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
    }
    let x0 = (i64::from(window.x) + shape.origin.0) as f64;
    let y0 = (i64::from(window.y) + shape.origin.1) as f64;
    let (x1, y1) = (x0 + f64::from(window.width), y0 + f64::from(window.height));
    let ((left, top), (right, bottom)) = if shape.angle == 0.0 {
        ((x0, y0), (x1, y1))
    } else {
        let (sin, cos) = shape.angle.to_radians().sin_cos();
        let (sw, sh) = (shape.frame.0 as f64 / 2.0, shape.frame.1 as f64 / 2.0);
        let turned = |x: f64, y: f64| {
            let (u, v) = (x - sw, y - sh);
            (cos * u + sin * v + tw / 2.0, -sin * u + cos * v + th / 2.0)
        };
        let corners = [
            turned(x0, y0),
            turned(x1, y0),
            turned(x0, y1),
            turned(x1, y1),
        ];
        let low = |f: fn(&(f64, f64)) -> f64| corners.iter().map(f).fold(f64::INFINITY, f64::min);
        let high =
            |f: fn(&(f64, f64)) -> f64| corners.iter().map(f).fold(f64::NEG_INFINITY, f64::max);
        (
            (low(|c| c.0) - 2.0, low(|c| c.1) - 2.0),
            (high(|c| c.0) + 2.0, high(|c| c.1) + 2.0),
        )
    };
    let span = |a: f64, b: f64, size: f64| {
        let a = a.floor().clamp(0.0, size) as u32;
        let b = b.ceil().clamp(0.0, size) as u32;
        (a, b.max(a))
    };
    let (a, b) = span(left, right, tw);
    let (c, d) = span(top, bottom, th);
    let (w, h) = (width, height);
    let (x, xe, y, ye) = match geometry.rotation {
        Rotation::Deg0 => (a, b, c, d),
        Rotation::Deg90 => (c, d, h - b, h - a),
        Rotation::Deg180 => (w - b, w - a, h - d, h - c),
        Rotation::Deg270 => (w - d, w - c, a, b),
    };
    Window {
        x,
        y,
        width: xe - x,
        height: ye - y,
    }
}

fn turned_size(width: usize, height: usize, rotation: Rotation) -> (usize, usize) {
    match rotation {
        Rotation::Deg0 | Rotation::Deg180 => (width, height),
        Rotation::Deg90 | Rotation::Deg270 => (height, width),
    }
}

/// Turns stored pixels upright as their EXIF orientation says. Exact: pixels are moved,
/// never resampled.
pub fn orient(src: &LinearImage, orientation: Orientation) -> LinearImage {
    let (w, h) = (src.width as usize, src.height as usize);
    let (dw, dh) = if orientation.transposes() {
        (h, w)
    } else {
        (w, h)
    };
    let mut pixels = vec![[0.0; 3]; dw * dh];
    if dw > 0 {
        pixels.par_chunks_mut(dw).enumerate().for_each(|(dy, row)| {
            for (dx, p) in row.iter_mut().enumerate() {
                let (sx, sy) = orientation.stored_at(dx, dy, w, h);
                *p = src.pixels[sy * w + sx];
            }
        });
    }
    src.with_pixels(dw as u32, dh as u32, pixels)
        .expect("sized to match")
}

fn straightened_size(w: usize, h: usize, degrees: f64) -> (usize, usize) {
    let (w, h) = (w as f64, h as f64);
    let k = inscribed_scale(w, h, degrees.to_radians());
    (
        ((w * k).round() as usize).max(1),
        ((h * k).round() as usize).max(1),
    )
}

/// Scale of the largest centered rectangle with the image's aspect that fits inside the
/// image turned by `angle` radians.
fn inscribed_scale(w: f64, h: f64, angle: f64) -> f64 {
    let (sin, cos) = (angle.abs().sin(), angle.abs().cos());
    (w / (w * cos + h * sin)).min(h / (w * sin + h * cos))
}

/// Pixel bounds `[start, end)` of a fractional span of `size` pixels, kept inside `limit`
/// and at least one pixel wide. A start that is no number is 0; a length that is none is 1.
fn span(start: f32, len: f32, size: usize, limit: (i64, i64)) -> (i64, i64) {
    let start = if start.is_finite() {
        f64::from(start)
    } else {
        0.0
    };
    let len = if len.is_finite() { f64::from(len) } else { 1.0 };
    let size = size as f64;
    let s = ((start * size).round() as i64).clamp(limit.0, limit.1 - 1);
    let e = (((start + len) * size).round() as i64).clamp(s + 1, limit.1);
    (s, e)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(w: u32, h: u32) -> LinearImage {
        let pixels = (0..w * h).map(|i| [i as f32, 0.0, 1.0]).collect();
        LinearImage::new(w, h, pixels).unwrap()
    }

    fn turn(rotation: Rotation) -> Geometry {
        Geometry {
            rotation,
            ..Geometry::default()
        }
    }

    /// The whole shaped image.
    fn apply(src: &LinearImage, g: &Geometry) -> LinearImage {
        let (w, h) = shaped_size(src.width, src.height, g);
        window(src, g, Window::whole(w, h))
    }

    fn values(img: &LinearImage) -> Vec<f32> {
        img.pixels.iter().map(|p| p[0]).collect()
    }

    #[test]
    fn quarter_turn_moves_corners_clockwise() {
        let src = numbered(3, 2);
        let r = apply(&src, &turn(Rotation::Deg90));
        assert_eq!((r.width, r.height), (2, 3));
        assert_eq!(values(&r), [3.0, 0.0, 4.0, 1.0, 5.0, 2.0]);
        assert_eq!(
            values(&apply(&src, &turn(Rotation::Deg180))),
            [5.0, 4.0, 3.0, 2.0, 1.0, 0.0]
        );
        assert_eq!(
            values(&apply(&src, &turn(Rotation::Deg270))),
            [2.0, 5.0, 1.0, 4.0, 0.0, 3.0]
        );
    }

    #[test]
    fn four_quarter_turns_are_the_identity() {
        let src = numbered(7, 4);
        let mut img = src.clone();
        for _ in 0..4 {
            img = apply(&img, &turn(Rotation::Deg90));
        }
        assert_eq!(img, src);
        let twice = apply(&apply(&src, &turn(Rotation::Deg90)), &turn(Rotation::Deg90));
        assert_eq!(twice, apply(&src, &turn(Rotation::Deg180)));
        let thrice = apply(&twice, &turn(Rotation::Deg90));
        assert_eq!(thrice, apply(&src, &turn(Rotation::Deg270)));
    }

    // 0 1 2
    // 3 4 5
    #[test]
    fn orient_matches_each_exif_definition() {
        let src = numbered(3, 2);
        for (orientation, size, expected) in [
            (
                Orientation::Normal,
                (3, 2),
                vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
            ),
            (
                Orientation::FlipHorizontal,
                (3, 2),
                vec![2.0, 1.0, 0.0, 5.0, 4.0, 3.0],
            ),
            (
                Orientation::Rotate180,
                (3, 2),
                vec![5.0, 4.0, 3.0, 2.0, 1.0, 0.0],
            ),
            (
                Orientation::FlipVertical,
                (3, 2),
                vec![3.0, 4.0, 5.0, 0.0, 1.0, 2.0],
            ),
            (
                Orientation::Transpose,
                (2, 3),
                vec![0.0, 3.0, 1.0, 4.0, 2.0, 5.0],
            ),
            (
                Orientation::Rotate90,
                (2, 3),
                vec![3.0, 0.0, 4.0, 1.0, 5.0, 2.0],
            ),
            (
                Orientation::Transverse,
                (2, 3),
                vec![5.0, 2.0, 4.0, 1.0, 3.0, 0.0],
            ),
            (
                Orientation::Rotate270,
                (2, 3),
                vec![2.0, 5.0, 1.0, 4.0, 0.0, 3.0],
            ),
        ] {
            let out = orient(&src, orientation);
            assert_eq!((out.width, out.height), size, "{orientation:?}");
            assert_eq!(values(&out), expected, "{orientation:?}");
        }
    }

    #[test]
    fn mirrored_orientations_undo_themselves() {
        let src = numbered(5, 3);
        for orientation in [
            Orientation::FlipHorizontal,
            Orientation::Rotate180,
            Orientation::FlipVertical,
            Orientation::Transpose,
            Orientation::Transverse,
        ] {
            assert_eq!(
                orient(&orient(&src, orientation), orientation),
                src,
                "{orientation:?}"
            );
        }
        let there = orient(&src, Orientation::Rotate90);
        assert_eq!(orient(&there, Orientation::Rotate270), src);
    }

    #[test]
    fn only_a_default_geometry_is_the_identity() {
        assert!(is_identity(&Geometry::default()));
        assert!(
            is_identity(&Geometry {
                straighten_deg: f32::NAN,
                ..Geometry::default()
            }),
            "an angle that is no angle"
        );
        assert!(!is_identity(&turn(Rotation::Deg180)));
        assert!(!is_identity(&Geometry {
            straighten_deg: 0.5,
            ..Geometry::default()
        }));
        assert!(!is_identity(&Geometry {
            crop: Some(CropRect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            }),
            ..Geometry::default()
        }));
    }

    #[test]
    fn empty_images_survive_every_step() {
        let src = LinearImage::new(0, 3, Vec::new()).unwrap();
        let g = Geometry {
            rotation: Rotation::Deg90,
            straighten_deg: 5.0,
            crop: Some(CropRect {
                x: 0.1,
                y: 0.1,
                width: 0.5,
                height: 0.5,
            }),
            ..Geometry::default()
        };
        assert_eq!(shaped_size(0, 3, &g), (3, 0));
        let out = window(&src, &g, Window::whole(3, 0));
        assert_eq!((out.width, out.height, out.pixels.len()), (3, 0, 0));
        let out = window(&src, &g, Window::whole(10, 10));
        assert_eq!((out.width, out.height, out.pixels.len()), (3, 0, 0));
    }

    #[test]
    fn straighten_turns_clockwise_and_fills_the_frame() {
        let (w, h) = (201u32, 101u32);
        let mut pixels = vec![[0.0; 3]; (w * h) as usize];
        pixels[(50 * w + 140) as usize] = [1.0; 3];
        let src = LinearImage::new(w, h, pixels).unwrap();
        let tilt = |degrees| Geometry {
            straighten_deg: degrees,
            ..Geometry::default()
        };
        let out = apply(&src, &tilt(10.0));
        assert!(out.width < w && out.height < h);
        let (ow, oh) = (out.width as usize, out.height as usize);
        let (idx, _) = out
            .pixels
            .iter()
            .enumerate()
            .max_by(|a, b| a.1[0].total_cmp(&b.1[0]))
            .unwrap();
        let (x, y) = (idx % ow, idx / ow);
        assert!(x > ow / 2, "marker stays right of center");
        assert!(
            y > oh / 2,
            "a point right of center moves down under a clockwise turn"
        );

        let flat = LinearImage::new(w, h, vec![[0.25, 0.5, 0.75]; (w * h) as usize]).unwrap();
        assert!(
            apply(&flat, &tilt(-30.0))
                .pixels
                .iter()
                .all(|p| *p == [0.25, 0.5, 0.75]),
            "no empty corners"
        );
    }

    #[test]
    fn inscribed_rectangle_fits() {
        assert_eq!(inscribed_scale(100.0, 50.0, 0.0), 1.0);
        let a = 20f64.to_radians();
        let k = inscribed_scale(300.0, 200.0, a);
        let (hw, hh) = (150.0 * k, 100.0 * k);
        for (cx, cy) in [(hw, hh), (hw, -hh), (-hw, hh), (-hw, -hh)] {
            let (sx, sy) = (cx * a.cos() + cy * a.sin(), -cx * a.sin() + cy * a.cos());
            assert!(sx.abs() <= 150.0 + 1e-9 && sy.abs() <= 100.0 + 1e-9);
        }
    }

    #[test]
    fn crop_selects_fractional_rect() {
        let src = numbered(10, 10);
        let cropped = |rect| Geometry {
            crop: Some(rect),
            ..Geometry::default()
        };
        let out = apply(
            &src,
            &cropped(CropRect {
                x: 0.2,
                y: 0.5,
                width: 0.3,
                height: 0.2,
            }),
        );
        assert_eq!((out.width, out.height), (3, 2));
        assert_eq!(out.pixels[0][0], 52.0);
        assert_eq!(out.pixels[5][0], 64.0);
        let tiny = apply(
            &src,
            &cropped(CropRect {
                x: 1.5,
                y: f32::NAN,
                width: 0.0,
                height: -1.0,
            }),
        );
        assert_eq!(
            (tiny.width, tiny.height),
            (10, 10),
            "a crop with no size is no crop"
        );
    }

    #[test]
    fn a_window_is_the_same_pixels_as_the_whole_shaped_image() {
        let crops = [
            None,
            Some(CropRect {
                x: 0.15,
                y: 0.3,
                width: 0.6,
                height: 0.55,
            }),
            Some(CropRect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            }),
        ];
        let rotations = [
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg180,
            Rotation::Deg270,
        ];
        let mut cases = 0;
        for (w, h) in [(1, 1), (2, 3), (17, 11), (40, 64), (101, 53)] {
            let src = LinearImage::new(
                w,
                h,
                (0..w * h)
                    .map(|i| [(i % 13) as f32, (i / 7) as f32 * 0.5, 1.0 - i as f32 * 1e-3])
                    .collect(),
            )
            .unwrap();
            for rotation in rotations {
                for straighten_deg in [0.0, 2.0, -7.5, 44.9] {
                    for crop in crops {
                        let g = Geometry {
                            rotation,
                            straighten_deg,
                            crop,
                            ..Geometry::default()
                        };
                        let (sw, sh) = shaped_size(w, h, &g);
                        let whole = apply(&src, &g);
                        assert_eq!((whole.width, whole.height), (sw, sh), "{g:?}");
                        for win in [
                            Window::whole(sw, sh),
                            Window {
                                x: sw / 3,
                                y: sh / 4,
                                width: (sw / 2).max(1),
                                height: (sh / 3).max(1),
                            },
                            Window {
                                x: sw - 1,
                                y: sh - 1,
                                width: 1,
                                height: 1,
                            },
                            Window {
                                x: 0,
                                y: sh / 2,
                                width: sw,
                                height: sh,
                            },
                        ] {
                            let part = window(&src, &g, win);
                            let cut = win.clamp(sw, sh);
                            assert_eq!((part.width, part.height), (cut.width, cut.height));
                            for y in 0..cut.height {
                                for x in 0..cut.width {
                                    let got = part.pixels[(y * cut.width + x) as usize];
                                    let want =
                                        whole.pixels[((y + cut.y) * sw + x + cut.x) as usize];
                                    assert_eq!(got, want, "{w}x{h} {g:?} {win:?} at ({x}, {y})");
                                }
                            }
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 5 * 4 * 4 * 3 * 4);
    }
}
