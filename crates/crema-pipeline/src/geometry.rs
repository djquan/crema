use std::borrow::Cow;

use crema_core::{CropRect, Geometry, LinearImage, Orientation, Rotation};
use rayon::prelude::*;

use crate::param;

/// Quarter turn, then straighten, then crop. An identity geometry borrows the source.
pub fn apply<'a>(src: &'a LinearImage, geometry: &Geometry) -> Cow<'a, LinearImage> {
    let mut image = Cow::Borrowed(src);
    if geometry.rotation != Rotation::Deg0 {
        image = Cow::Owned(rotate_quarter(&image, geometry.rotation));
    }
    if image.pixels.is_empty() {
        return image;
    }
    let angle = param::straighten_deg(geometry.straighten_deg);
    if angle != 0.0 {
        image = Cow::Owned(straighten(&image, angle));
    }
    if let Some(rect) = geometry.crop {
        image = Cow::Owned(crop(&image, rect));
    }
    image
}

/// The size `apply` gives a `width` by `height` source, without touching pixels.
pub fn shaped_size(width: u32, height: u32, geometry: &Geometry) -> (u32, u32) {
    let (mut w, mut h) = match geometry.rotation {
        Rotation::Deg0 | Rotation::Deg180 => (width as usize, height as usize),
        Rotation::Deg90 | Rotation::Deg270 => (height as usize, width as usize),
    };
    if w == 0 || h == 0 {
        return (w as u32, h as u32);
    }
    let angle = param::straighten_deg(geometry.straighten_deg);
    if angle != 0.0 {
        (w, h) = straightened_size(w, h, angle);
    }
    if let Some(rect) = geometry.crop {
        let (x0, x1) = span(rect.x, rect.width, w);
        let (y0, y1) = span(rect.y, rect.height, h);
        (w, h) = (x1 - x0, y1 - y0);
    }
    (w as u32, h as u32)
}

fn image(src: &LinearImage, width: usize, height: usize, pixels: Vec<[f32; 3]>) -> LinearImage {
    src.with_pixels(width as u32, height as u32, pixels)
        .expect("sized to match")
}

/// Exact clockwise quarter turns.
pub fn rotate_quarter(src: &LinearImage, rotation: Rotation) -> LinearImage {
    orient(
        src,
        match rotation {
            Rotation::Deg0 => Orientation::Normal,
            Rotation::Deg90 => Orientation::Rotate90,
            Rotation::Deg180 => Orientation::Rotate180,
            Rotation::Deg270 => Orientation::Rotate270,
        },
    )
}

/// Turns stored pixels upright as their EXIF orientation says. Exact: pixels are moved,
/// never resampled.
pub fn orient(src: &LinearImage, orientation: Orientation) -> LinearImage {
    let (w, h) = (src.width as usize, src.height as usize);
    let (dw, dh) = match orientation {
        Orientation::Normal
        | Orientation::FlipHorizontal
        | Orientation::Rotate180
        | Orientation::FlipVertical => (w, h),
        Orientation::Transpose
        | Orientation::Rotate90
        | Orientation::Transverse
        | Orientation::Rotate270 => (h, w),
    };
    let mut pixels = vec![[0.0; 3]; dw * dh];
    if dw > 0 {
        pixels.par_chunks_mut(dw).enumerate().for_each(|(dy, row)| {
            for (dx, p) in row.iter_mut().enumerate() {
                let (sx, sy) = match orientation {
                    Orientation::Normal => (dx, dy),
                    Orientation::FlipHorizontal => (w - 1 - dx, dy),
                    Orientation::Rotate180 => (w - 1 - dx, h - 1 - dy),
                    Orientation::FlipVertical => (dx, h - 1 - dy),
                    Orientation::Transpose => (dy, dx),
                    Orientation::Rotate90 => (dy, h - 1 - dx),
                    Orientation::Transverse => (w - 1 - dy, h - 1 - dx),
                    Orientation::Rotate270 => (w - 1 - dy, dx),
                };
                *p = src.pixels[sy * w + sx];
            }
        });
    }
    image(src, dw, dh, pixels)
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

fn bilinear(src: &LinearImage, x: f64, y: f64) -> [f32; 3] {
    let (w, h) = (src.width as usize, src.height as usize);
    let x = (x - 0.5).clamp(0.0, (w - 1) as f64);
    let y = (y - 0.5).clamp(0.0, (h - 1) as f64);
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = ((x - x0 as f64) as f32, (y - y0 as f64) as f32);
    let at = |x: usize, y: usize| src.pixels[y * w + x];
    let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    std::array::from_fn(|i| {
        let top = a[i] + (b[i] - a[i]) * fx;
        let bottom = c[i] + (d[i] - c[i]) * fx;
        top + (bottom - top) * fy
    })
}

/// Turns the image clockwise by `degrees` and keeps the largest same-aspect rectangle
/// with no empty corners.
pub fn straighten(src: &LinearImage, degrees: f64) -> LinearImage {
    let (w, h) = (f64::from(src.width), f64::from(src.height));
    let (dw, dh) = straightened_size(src.width as usize, src.height as usize, degrees);
    let (sin, cos) = degrees.to_radians().sin_cos();
    let mut pixels = vec![[0.0; 3]; dw * dh];
    pixels.par_chunks_mut(dw).enumerate().for_each(|(y, row)| {
        let v = y as f64 + 0.5 - dh as f64 / 2.0;
        for (x, p) in row.iter_mut().enumerate() {
            let u = x as f64 + 0.5 - dw as f64 / 2.0;
            *p = bilinear(
                src,
                cos * u + sin * v + w / 2.0,
                -sin * u + cos * v + h / 2.0,
            );
        }
    });
    image(src, dw, dh, pixels)
}

/// Pixel bounds `[start, end)` of a fractional span, at least one pixel wide.
fn span(start: f32, len: f32, size: usize) -> (usize, usize) {
    let start = if start.is_finite() {
        f64::from(start).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let len = if len.is_finite() {
        f64::from(len).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let s = ((start * size as f64).round() as usize).min(size - 1);
    let e = (((start + len).min(1.0) * size as f64).round() as usize).clamp(s + 1, size);
    (s, e)
}

pub fn crop(src: &LinearImage, rect: CropRect) -> LinearImage {
    let (w, h) = (src.width as usize, src.height as usize);
    let (x0, x1) = span(rect.x, rect.width, w);
    let (y0, y1) = span(rect.y, rect.height, h);
    let pixels = (y0..y1)
        .flat_map(|y| src.pixels[y * w + x0..y * w + x1].iter().copied())
        .collect();
    image(src, x1 - x0, y1 - y0, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(w: u32, h: u32) -> LinearImage {
        let pixels = (0..w * h).map(|i| [i as f32, 0.0, 1.0]).collect();
        LinearImage::new(w, h, pixels).unwrap()
    }

    #[test]
    fn quarter_turn_moves_corners_clockwise() {
        let src = numbered(3, 2);
        let r = rotate_quarter(&src, Rotation::Deg90);
        assert_eq!((r.width, r.height), (2, 3));
        let order: Vec<f32> = r.pixels.iter().map(|p| p[0]).collect();
        assert_eq!(order, [3.0, 0.0, 4.0, 1.0, 5.0, 2.0]);
        let r180: Vec<f32> = rotate_quarter(&src, Rotation::Deg180)
            .pixels
            .iter()
            .map(|p| p[0])
            .collect();
        assert_eq!(r180, [5.0, 4.0, 3.0, 2.0, 1.0, 0.0]);
        let r270: Vec<f32> = rotate_quarter(&src, Rotation::Deg270)
            .pixels
            .iter()
            .map(|p| p[0])
            .collect();
        assert_eq!(r270, [2.0, 5.0, 1.0, 4.0, 0.0, 3.0]);
    }

    #[test]
    fn four_quarter_turns_are_the_identity() {
        let src = numbered(7, 4);
        let mut img = src.clone();
        for _ in 0..4 {
            img = rotate_quarter(&img, Rotation::Deg90);
        }
        assert_eq!(img, src);
        let twice = rotate_quarter(&rotate_quarter(&src, Rotation::Deg90), Rotation::Deg90);
        assert_eq!(twice, rotate_quarter(&src, Rotation::Deg180));
        let thrice = rotate_quarter(&twice, Rotation::Deg90);
        assert_eq!(thrice, rotate_quarter(&src, Rotation::Deg270));
    }

    fn values(img: &LinearImage) -> Vec<f32> {
        img.pixels.iter().map(|p| p[0]).collect()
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
    fn identity_geometry_borrows() {
        let src = numbered(4, 4);
        assert!(matches!(
            apply(&src, &Geometry::default()),
            Cow::Borrowed(_)
        ));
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
        let out = apply(&src, &g);
        assert_eq!((out.width, out.height, out.pixels.len()), (3, 0, 0));
    }

    #[test]
    fn straighten_turns_clockwise_and_fills_the_frame() {
        let (w, h) = (201u32, 101u32);
        let mut pixels = vec![[0.0; 3]; (w * h) as usize];
        pixels[(50 * w + 140) as usize] = [1.0; 3];
        let src = LinearImage::new(w, h, pixels).unwrap();
        let out = straighten(&src, 10.0);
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
            straighten(&flat, -30.0)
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
        let out = crop(
            &src,
            CropRect {
                x: 0.2,
                y: 0.5,
                width: 0.3,
                height: 0.2,
            },
        );
        assert_eq!((out.width, out.height), (3, 2));
        assert_eq!(out.pixels[0][0], 52.0);
        assert_eq!(out.pixels[5][0], 64.0);
        let tiny = crop(
            &src,
            CropRect {
                x: 1.5,
                y: f32::NAN,
                width: 0.0,
                height: -1.0,
            },
        );
        assert_eq!((tiny.width, tiny.height), (1, 1));
    }
}
