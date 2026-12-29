use crema_core::{Geometry, LinearImage};
use rayon::prelude::*;

use crate::{Part, Window, geometry};

/// Output rows a task resizes at a time.
const BAND_ROWS: usize = 16;

/// Which source pixels each output pixel along one axis averages, and how much of each.
struct Footprints {
    /// Per output pixel: its first source index, and where its weights end in `weights`.
    prints: Vec<(usize, usize)>,
    weights: Vec<f32>,
}

/// The same rounded endpoints must guide both the partial decode and the filter.
fn footprint(i: usize, scale: f64, src: usize) -> (f64, f64, std::ops::Range<usize>) {
    let (a, b) = (i as f64 * scale, (i + 1) as f64 * scale);
    let first = a.floor() as usize;
    let last = (b.ceil() as usize).min(src).max(first + 1);
    (a, b, first..last)
}

impl Footprints {
    /// The footprints of `len` of `dst` output pixels from `start`, over `src` source
    /// pixels. The weights of each sum to 1.
    fn new(src: usize, dst: usize, start: usize, len: usize) -> Footprints {
        let scale = src as f64 / dst as f64;
        let mut weights = Vec::with_capacity(len * (scale.ceil() as usize + 1));
        let prints = (start..start + len)
            .map(|i| {
                let (a, b, under) = footprint(i, scale, src);
                let first = under.start;
                weights.extend(
                    under.map(|j| ((b.min(j as f64 + 1.0) - a.max(j as f64)) / scale) as f32),
                );
                (first, weights.len())
            })
            .collect();
        Footprints { prints, weights }
    }

    fn for_window(source: (u32, u32), frame: (u32, u32), window: Window) -> (Self, Self) {
        let axis = |src: u32, dst: u32, start: u32, len: u32| {
            Self::new(src as usize, dst as usize, start as usize, len as usize)
        };
        (
            axis(source.0, frame.0, window.x, window.width),
            axis(source.1, frame.1, window.y, window.height),
        )
    }

    fn narrow(&self, src_row: &[[f32; 3]], start: usize, row: &mut [[f32; 3]]) {
        for (p, (first, weights)) in row.iter_mut().zip(self.after(0)) {
            let under = &src_row[first - start..][..weights.len()];
            *p = under.iter().zip(weights).fold([0.0; 3], |acc, (s, wt)| {
                std::array::from_fn(|c| acc[c] + s[c] * wt)
            });
        }
    }

    /// The first source index and the weights of each output pixel after the first `skip`.
    fn after(&self, skip: usize) -> impl Iterator<Item = (usize, &[f32])> {
        let mut start = match skip {
            0 => 0,
            n => self.prints[n - 1].1,
        };
        self.prints[skip..].iter().map(move |&(first, end)| {
            let weights = &self.weights[start..end];
            start = end;
            (first, weights)
        })
    }
}

/// Area-average resample: each output pixel is the mean of the source area it covers.
pub fn resize(src: &LinearImage, width: u32, height: u32) -> LinearImage {
    resize_window(src, width, height, Window::whole(width, height))
}

/// The `window` of `resize(src, width, height)`, computing only its pixels and reading only
/// the source rows under it.
pub fn resize_window(src: &LinearImage, width: u32, height: u32, window: Window) -> LinearImage {
    let whole = Window::whole(src.width, src.height);
    resize_part(src, whole, (src.width, src.height), width, height, window)
}

/// The rectangle of a `source`-sized image that `resize_window(.., width, height, window)`
/// reads.
pub fn source_rect(source: (u32, u32), width: u32, height: u32, window: Window) -> Window {
    let span = |src: u32, dst: u32, start: u32, len: u32| {
        if src == 0 || dst == 0 || len == 0 {
            return (0, 0);
        }
        let scale = f64::from(src) / f64::from(dst);
        let (_, _, first) = footprint(start as usize, scale, src as usize);
        let (_, _, last) = footprint((start + len - 1) as usize, scale, src as usize);
        (first.start as u32, (last.end - first.start) as u32)
    };
    let (x, w) = span(source.0, width, window.x, window.width);
    let (y, h) = span(source.1, height, window.y, window.height);
    Window {
        x,
        y,
        width: w,
        height: h,
    }
}

/// `resize_window` for a `source`-sized image of which only `part`, its `rect`, is at
/// hand. `rect` must cover `source_rect(source, width, height, window)`.
pub fn resize_part(
    part: &LinearImage,
    rect: Window,
    source: (u32, u32),
    width: u32,
    height: u32,
    window: Window,
) -> LinearImage {
    let (sw, sh) = (source.0 as usize, source.1 as usize);
    let (ww, wh) = (window.width as usize, window.height as usize);
    if sw == 0 || sh == 0 || ww == 0 || wh == 0 {
        return part
            .with_pixels(window.width, window.height, vec![[0.0; 3]; ww * wh])
            .expect("sized to match");
    }
    if source == (width, height) {
        return crate::trim(
            part,
            Window {
                x: window.x - rect.x,
                y: window.y - rect.y,
                ..window
            },
        );
    }
    if width.checked_mul(2) == Some(source.0) && height.checked_mul(2) == Some(source.1) {
        return halve(part, rect, window);
    }
    let (xs, ys) = Footprints::for_window(source, (width, height), window);
    let (px, py, pw) = (rect.x as usize, rect.y as usize, part.width as usize);
    filtered(part, window, &ys, 0, |y, _, row| {
        let src_row = &part.pixels[(y - py) * pw..(y - py + 1) * pw];
        xs.narrow(src_row, px, row);
    })
}

/// Resize a shaped window without materializing a second full-size image.
pub fn resize_shaped(
    part: Part<'_>,
    geometry: &Geometry,
    shaped: (u32, u32),
    frame: (u32, u32),
    window: Window,
) -> LinearImage {
    if window.width == 0 || window.height == 0 {
        return part
            .image
            .with_pixels(window.width, window.height, Vec::new())
            .expect("empty window");
    }
    let rect = source_rect(shaped, frame.0, frame.1, window);
    let draw = geometry::rows(part, geometry, rect.x);
    let (xs, ys) = Footprints::for_window(shaped, frame, window);
    filtered(
        part.image,
        window,
        &ys,
        rect.width as usize,
        |y, scratch, row| {
            draw(y, scratch);
            xs.narrow(scratch, rect.x as usize, row);
        },
    )
}

/// Each band keeps the last filtered row and, for transformed sources, one input row.
fn filtered(
    part: &LinearImage,
    window: Window,
    ys: &Footprints,
    scratch_width: usize,
    narrow: impl Fn(usize, &mut [[f32; 3]], &mut [[f32; 3]]) + Sync,
) -> LinearImage {
    let (ww, wh) = (window.width as usize, window.height as usize);
    let mut pixels = vec![[0.0f32; 3]; ww * wh];
    pixels
        .par_chunks_mut(ww * BAND_ROWS)
        .enumerate()
        .for_each(|(band, rows)| {
            let mut scratch = vec![[0.0; 3]; scratch_width];
            let mut held = vec![[0.0f32; 3]; ww];
            let mut held_y = None;
            let rows = rows.chunks_exact_mut(ww);
            for (row, (first, weights)) in rows.zip(ys.after(band * BAND_ROWS)) {
                for (y, wt) in (first..).zip(weights) {
                    if held_y != Some(y) {
                        narrow(y, &mut scratch, &mut held);
                        held_y = Some(y);
                    }
                    for (p, s) in row.iter_mut().zip(&held) {
                        *p = std::array::from_fn(|c| p[c] + s[c] * wt);
                    }
                }
            }
        });
    part.with_pixels(window.width, window.height, pixels)
        .expect("sized to match")
}

/// An exact half scale has disjoint 2 by 2 footprints. Keep the separable
/// filter's order of operations, including scaling before addition.
fn halve(part: &LinearImage, rect: Window, window: Window) -> LinearImage {
    let stride = part.width as usize;
    let width = window.width as usize;
    let first = (2 * window.y - rect.y) as usize * stride + (2 * window.x - rect.x) as usize;
    let mut pixels = vec![[0.0; 3]; width * window.height as usize];
    pixels
        .par_chunks_mut(width)
        .enumerate()
        .for_each(|(y, row)| {
            let start = first + 2 * y * stride;
            let pairs = |i| part.pixels[i..i + 2 * width].as_chunks::<2>().0;
            let average = |a: f32, b: f32| (0.0 + a * 0.5) + b * 0.5;
            for ((pixel, [a, b]), [c, d]) in
                row.iter_mut().zip(pairs(start)).zip(pairs(start + stride))
            {
                *pixel = std::array::from_fn(|i| average(average(a[i], b[i]), average(c[i], d[i])));
            }
        });
    part.with_pixels(window.width, window.height, pixels)
        .expect("sized to match")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resizing_shaped_rows_matches_resizing_the_whole_crop() {
        use crema_core::{CropRect, Rotation};
        let (width, height) = (240, 160);
        let pixels = (0..width * height)
            .map(|i| [i % 13, i % 61, i % 101].map(|v| v as f32 / 100.0))
            .collect();
        let image = LinearImage::new(width, height, pixels).unwrap();
        for rotation in [
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg180,
            Rotation::Deg270,
        ] {
            for angle in [0.0, -5.7] {
                let geometry = Geometry {
                    rotation,
                    straighten_deg: angle,
                    crop: Some(CropRect {
                        x: 0.1,
                        y: 0.1,
                        width: 0.8,
                        height: 0.8,
                    }),
                    ..Geometry::default()
                };
                let size = geometry::shaped_size(width, height, &geometry);
                let whole = Window::whole(size.0, size.1);
                let crop = geometry::window(&image, &geometry, whole);
                for frame in [(size.0 / 2, size.1 / 2), (103, 97), (1, 1), (4, 0), (0, 8)] {
                    let all = Window::whole(frame.0, frame.1);
                    let inner = Window {
                        x: 7,
                        y: 11,
                        width: 31,
                        height: 47,
                    }
                    .clamp(frame.0, frame.1);
                    for window in [all, inner] {
                        let expected = resize_window(&crop, frame.0, frame.1, window);
                        let actual =
                            resize_shaped(Part::whole(&image), &geometry, size, frame, window);
                        assert!(
                            actual.pixels == expected.pixels,
                            "{geometry:?} {frame:?} {window:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn footprint_weights_sum_to_one() {
        for (src, dst) in [(10, 3), (9504, 1188), (7, 7), (3, 8), (1, 1), (5, 2)] {
            for (first, w) in Footprints::new(src, dst, 0, dst).after(0) {
                let sum: f32 = w.iter().sum();
                assert!((sum - 1.0).abs() < 1e-5, "{src}->{dst}: {sum}");
                assert!(first + w.len() <= src);
                assert!(w.iter().all(|v| *v >= 0.0));
            }
        }
    }

    #[test]
    fn requesting_one_pixel_of_a_panorama_needs_no_per_source_pixel_storage() {
        let pixel = Window::whole(1, 1);
        assert_eq!(
            source_rect((u32::MAX, 1), 1, 1, pixel),
            Window::whole(u32::MAX, 1)
        );
    }

    #[test]
    fn halving_averages_blocks() {
        let src = LinearImage::new(4, 2, (0..8).map(|i| [i as f32, 1.0, 0.0]).collect()).unwrap();
        let out = resize(&src, 2, 1);
        assert_eq!(out.pixels, vec![[2.5, 1.0, 0.0], [4.5, 1.0, 0.0]]);
    }

    #[test]
    fn a_half_size_window_reads_only_its_pairs_even_in_a_padded_region() {
        let source = (102, 78);
        let window = Window {
            x: 3,
            y: 2,
            width: 48,
            height: 37,
        };
        let rect = Window {
            x: 5,
            y: 1,
            width: 97,
            height: 77,
        };
        let pixels = (0..rect.width * rect.height)
            .map(|i| [i as f32, f32::MAX, -0.0])
            .collect();
        let part = LinearImage::new(rect.width, rect.height, pixels).unwrap();
        let out = resize_part(&part, rect, source, 51, 39, window);
        for (i, pixel) in out.pixels.iter().enumerate() {
            let first = (3 + 2 * (i / 48)) * 97 + 1 + 2 * (i % 48);
            assert_eq!(
                pixel.map(f32::to_bits),
                [(first + 49) as f32, f32::MAX, 0.0].map(f32::to_bits)
            );
        }
    }

    #[test]
    fn odd_sizes_weight_partial_pixels() {
        let src = LinearImage::new(3, 1, vec![[0.0; 3], [3.0; 3], [6.0; 3]]).unwrap();
        let out = resize(&src, 2, 1);
        for (p, want) in out.pixels.iter().zip([1.0, 5.0]) {
            assert!(p.iter().all(|v| (v - want).abs() < 1e-5), "{p:?} vs {want}");
        }
    }

    #[test]
    fn preserves_mean_and_flat_fields() {
        let (w, h) = (37u32, 23u32);
        let src = LinearImage::new(
            w,
            h,
            (0..w * h).map(|i| [(i % 13) as f32, 0.5, 2.0]).collect(),
        )
        .unwrap();
        let mean = |img: &LinearImage| {
            img.pixels.iter().map(|p| f64::from(p[0])).sum::<f64>() / img.pixels.len() as f64
        };
        for (dw, dh) in [(10, 7), (37, 23), (1, 1), (36, 22)] {
            let out = resize(&src, dw, dh);
            assert_eq!(out.pixels.len(), (dw * dh) as usize);
            assert!(
                out.pixels
                    .iter()
                    .all(|p| (p[1] - 0.5).abs() < 1e-6 && (p[2] - 2.0).abs() < 1e-5)
            );
            if w % dw == 0 && h % dh == 0 {
                assert!((mean(&out) - mean(&src)).abs() < 1e-4);
            }
        }
        assert_eq!(resize(&src, w, h), src);
    }

    #[test]
    fn a_resize_of_many_bands_averages_the_area_under_each_pixel() {
        let (w, h) = (31usize, 211usize);
        let pixels: Vec<[f32; 3]> = (0..w * h)
            .map(|i| [7919, 104_729, 31].map(|n| (i * n % 101) as f32 / 100.0))
            .collect();
        let src = LinearImage::new(w as u32, h as u32, pixels).unwrap();
        for (dw, dh) in [(9usize, 97usize), (31, 40), (12, 211), (45, 300)] {
            let out = resize(&src, dw as u32, dh as u32);
            let (across, down) = (w as f64 / dw as f64, h as f64 / dh as f64);
            let covered = |i: usize, scale: f64, source: usize| {
                let (a, b) = (i as f64 * scale, (i + 1) as f64 * scale);
                (b.min(source as f64 + 1.0) - a.max(source as f64)).max(0.0) / scale
            };
            for y in 0..dh {
                for x in 0..dw {
                    let mut want = [0.0f64; 3];
                    for sy in 0..h {
                        for sx in 0..w {
                            let share = covered(x, across, sx) * covered(y, down, sy);
                            for (sum, v) in want.iter_mut().zip(src.pixels[sy * w + sx]) {
                                *sum += share * f64::from(v);
                            }
                        }
                    }
                    for (got, want) in out.pixels[y * dw + x].iter().zip(want) {
                        assert!(
                            (f64::from(*got) - want).abs() < 1e-5,
                            "{dw}x{dh} at ({x}, {y}): {got}, not {want}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_window_matches_the_same_pixels_of_the_whole_resize() {
        let (w, h) = (53u32, 31u32);
        let src = LinearImage::new(
            w,
            h,
            (0..w * h)
                .map(|i| [(i % 17) as f32, (i / 7) as f32, 1.0])
                .collect(),
        )
        .unwrap();
        for (dw, dh) in [(20, 11), (53, 31), (80, 47), (7, 5)] {
            let whole = resize(&src, dw, dh);
            for window in [
                Window::whole(dw, dh),
                Window {
                    x: 3,
                    y: 2,
                    width: 4,
                    height: 3,
                },
                Window {
                    x: dw - 1,
                    y: dh - 1,
                    width: 1,
                    height: 1,
                },
                Window {
                    x: 0,
                    y: 1,
                    width: dw,
                    height: dh - 1,
                },
            ] {
                let part = resize_window(&src, dw, dh, window);
                assert_eq!((part.width, part.height), (window.width, window.height));
                for y in 0..window.height {
                    for x in 0..window.width {
                        let got = part.pixels[(y * window.width + x) as usize];
                        let want = whole.pixels[((y + window.y) * dw + x + window.x) as usize];
                        assert_eq!(got, want, "{dw}x{dh} {window:?} at ({x}, {y})");
                    }
                }
                let rect = source_rect((w, h), dw, dh, window);
                let cut = LinearImage::new(
                    rect.width,
                    rect.height,
                    (rect.y..rect.y + rect.height)
                        .flat_map(|y| {
                            src.pixels
                                [(y * w + rect.x) as usize..(y * w + rect.x + rect.width) as usize]
                                .iter()
                                .copied()
                        })
                        .collect(),
                )
                .unwrap();
                assert_eq!(
                    resize_part(&cut, rect, (w, h), dw, dh, window),
                    part,
                    "{dw}x{dh} {window:?} from its source rect {rect:?} alone"
                );
            }
        }
    }

    #[test]
    fn the_source_rect_is_only_what_the_window_covers() {
        let rect = source_rect(
            (100, 50),
            10,
            5,
            Window {
                x: 2,
                y: 1,
                width: 3,
                height: 2,
            },
        );
        assert_eq!(
            rect,
            Window {
                x: 20,
                y: 10,
                width: 30,
                height: 20
            }
        );
        let up = source_rect(
            (10, 10),
            30,
            30,
            Window {
                x: 4,
                y: 4,
                width: 1,
                height: 1,
            },
        );
        assert_eq!(
            (up.x, up.y, up.width, up.height),
            (1, 1, 1, 1),
            "enlarging reads one pixel"
        );
        assert_eq!(
            source_rect((0, 5), 3, 3, Window::whole(3, 3)),
            Window::whole(0, 5)
        );
    }
}
