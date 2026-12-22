use crema_core::LinearImage;
use rayon::prelude::*;

use crate::Window;

/// For each of `len` output indices from `start`, the first source index and the weights of
/// the source pixels its footprint overlaps. Weights sum to 1.
fn footprints(src: usize, dst: usize, start: usize, len: usize) -> Vec<(usize, Vec<f32>)> {
    let scale = src as f64 / dst as f64;
    (start..start + len)
        .map(|i| {
            let (a, b) = (i as f64 * scale, (i + 1) as f64 * scale);
            let first = a.floor() as usize;
            let last = (b.ceil() as usize).min(src).max(first + 1);
            let weights = (first..last)
                .map(|j| ((b.min(j as f64 + 1.0) - a.max(j as f64)) / scale) as f32)
                .collect();
            (first, weights)
        })
        .collect()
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
        let print = |i: u32| {
            let (first, weights) = &footprints(src as usize, dst as usize, i as usize, 1)[0];
            (*first, first + weights.len())
        };
        let (first, _) = print(start);
        let (_, last) = print(start + len - 1);
        (first as u32, (last - first) as u32)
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
    let xs = &footprints(sw, width as usize, window.x as usize, ww);
    let ys = &footprints(sh, height as usize, window.y as usize, wh);
    let top = ys[0].0;
    let bottom = ys
        .last()
        .map_or(top, |(first, weights)| first + weights.len());
    let (px, py, pw) = (rect.x as usize, rect.y as usize, part.width as usize);
    let mut wide = vec![[0.0f32; 3]; ww * (bottom - top)];
    wide.par_chunks_mut(ww).enumerate().for_each(|(i, row)| {
        let y = top + i - py;
        let src_row = &part.pixels[y * pw..(y + 1) * pw];
        for (p, (first, weights)) in row.iter_mut().zip(xs) {
            *p = weights.iter().enumerate().fold([0.0; 3], |acc, (k, wt)| {
                let s = src_row[first + k - px];
                std::array::from_fn(|c| acc[c] + s[c] * wt)
            });
        }
    });
    let mut pixels = vec![[0.0f32; 3]; ww * wh];
    pixels
        .par_chunks_mut(ww)
        .zip(ys)
        .for_each(|(row, (first, weights))| {
            for (k, wt) in weights.iter().enumerate() {
                let y = first + k - top;
                let src_row = &wide[y * ww..(y + 1) * ww];
                for (p, s) in row.iter_mut().zip(src_row) {
                    *p = std::array::from_fn(|c| p[c] + s[c] * wt);
                }
            }
        });
    part.with_pixels(window.width, window.height, pixels)
        .expect("sized to match")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footprint_weights_sum_to_one() {
        for (src, dst) in [(10, 3), (9504, 1188), (7, 7), (3, 8), (1, 1), (5, 2)] {
            for (first, w) in footprints(src, dst, 0, dst) {
                let sum: f32 = w.iter().sum();
                assert!((sum - 1.0).abs() < 1e-5, "{src}->{dst}: {sum}");
                assert!(first + w.len() <= src);
                assert!(w.iter().all(|v| *v >= 0.0));
            }
        }
    }

    #[test]
    fn halving_averages_blocks() {
        let src = LinearImage::new(4, 2, (0..8).map(|i| [i as f32, 1.0, 0.0]).collect()).unwrap();
        let out = resize(&src, 2, 1);
        assert_eq!(out.pixels, vec![[2.5, 1.0, 0.0], [4.5, 1.0, 0.0]]);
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
