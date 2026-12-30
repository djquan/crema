use std::sync::LazyLock;

use crema_core::{Detail, LinearImage, Vignette};
use rayon::prelude::*;

use crate::color::{decode, encode, luma, smoothstep};
use crate::lut::SqrtLut;
use crate::{Window, param};

/// Clarity's reach as a fraction of the long edge, so a proxy and the full image
/// get the same look.
const CLARITY_RADIUS: f64 = 0.01;
const CLARITY_STRENGTH: f32 = 0.5;
/// Encoded brightness changes well above the square root of this count as edges, which
/// clarity leaves alone.
const CLARITY_EDGE_VARIANCE: f32 = 0.01;
const SHARPEN_STRENGTH: f32 = 1.5;

/// Rows per band of the vertical pass. Each band sums its first rows afresh, so its height
/// decides how the running sums round; it depends on the radius alone, never on the number
/// of threads, or the same export would differ between machines.
fn band_rows(r: usize) -> usize {
    (4 * r).max(64)
}

/// One horizontal and one vertical running-sum box pass over `plane` with clamped edges.
/// `wide` is scratch of the same size.
pub(crate) fn box_pass(plane: &mut [f32], wide: &mut [f32], w: usize, h: usize, r: usize) {
    wide.par_chunks_mut(w)
        .zip(plane.par_chunks(w))
        .for_each(|(out, row)| horizontal(row, out, r));
    vertical(wide, plane, w, h, r);
}

fn horizontal(row: &[f32], out: &mut [f32], r: usize) {
    let n = (2 * r + 1) as f32;
    let w = row.len();
    let at = |i: isize| row[i.clamp(0, w as isize - 1) as usize];
    let mut acc: f32 = (-(r as isize)..=r as isize).map(at).sum();
    for (x, o) in out.iter_mut().enumerate() {
        *o = acc / n;
        acc += at(x as isize + r as isize + 1) - at(x as isize - r as isize);
    }
}

fn vertical(wide: &[f32], plane: &mut [f32], w: usize, h: usize, r: usize) {
    let n = (2 * r + 1) as f32;
    let band = band_rows(r);
    plane
        .par_chunks_mut(w * band)
        .enumerate()
        .for_each(|(b, chunk)| {
            let row = |y: isize| {
                let y = y.clamp(0, h as isize - 1) as usize;
                &wide[y * w..(y + 1) * w]
            };
            let y0 = (b * band) as isize;
            let mut acc = vec![0.0f32; w];
            for y in y0 - r as isize..=y0 + r as isize {
                acc.iter_mut().zip(row(y)).for_each(|(a, v)| *a += v);
            }
            for (i, out_row) in chunk.chunks_mut(w).enumerate() {
                let y = y0 + i as isize;
                out_row.iter_mut().zip(&acc).for_each(|(o, a)| *o = a / n);
                let (add, sub) = (row(y + r as isize + 1), row(y - r as isize));
                acc.iter_mut()
                    .zip(add.iter().zip(sub))
                    .for_each(|(a, (p, m))| *a += p - m);
            }
        });
}

fn blur(plane: &[f32], w: usize, h: usize, r: usize, passes: usize) -> Vec<f32> {
    let mut out = plane.to_vec();
    let mut wide = vec![0.0f32; w * h];
    for _ in 0..passes {
        box_pass(&mut out, &mut wide, w, h, r);
    }
    out
}

/// The brightest luminance detail works on; anything brighter is left alone.
const LUMA_MAX: f64 = 64.0;

static ENCODE: LazyLock<SqrtLut<1>> = LazyLock::new(|| SqrtLut::bake(LUMA_MAX, |y| [encode(y)]));
static DECODE: LazyLock<SqrtLut<1>> =
    LazyLock::new(|| SqrtLut::bake(encode(LUMA_MAX), |e| [decode(e)]));

/// The perceived brightness of a pixel: its luminance in the display encoding.
pub(crate) fn brightness(p: [f32; 3]) -> f32 {
    ENCODE.sample(luma(p))[0]
}

/// `p` scaled, so its color holds, from a brightness of `from` to one of `to`.
fn rebrighten(p: [f32; 3], from: f32, to: f32) -> [f32; 3] {
    let y = DECODE.sample(from)[0];
    if y <= 0.0 {
        return p;
    }
    let gain = DECODE.sample(to)[0] / y;
    p.map(|v| v * gain)
}

fn brightness_plane(image: &LinearImage) -> Vec<f32> {
    image.pixels.par_iter().map(|p| brightness(*p)).collect()
}

/// Slope and offset planes of a guided filter over the brightness of `image`: `slope * e +
/// offset` is `e` with its texture smoothed away and its edges kept, so the difference
/// holds no edge for a halo to grow from. He, Sun, and Tang, "Guided Image Filtering".
fn smooth_base(image: &LinearImage, w: usize, h: usize, r: usize) -> (Vec<f32>, Vec<f32>) {
    // Blur each row as it is produced. Each vertical pass can reuse the
    // previous pass's input, keeping the peak at three planes.
    let mut mean_rows = vec![0.0; w * h];
    let mut square_rows = vec![0.0; w * h];
    let mut mean = vec![0.0; w * h];
    (
        image.pixels.par_chunks(w),
        mean.par_chunks_mut(w),
        mean_rows.par_chunks_mut(w),
        square_rows.par_chunks_mut(w),
    )
        .into_par_iter()
        .for_each(|(pixels, row, mean, square)| {
            for (e, p) in row.iter_mut().zip(pixels) {
                *e = brightness(*p);
            }
            horizontal(row, mean, r);
            for e in row.iter_mut() {
                *e *= *e;
            }
            horizontal(row, square, r);
        });
    vertical(&mean_rows, &mut mean, w, h, r);
    let mut square = mean_rows;
    vertical(&square_rows, &mut square, w, h, r);

    let mut slope_rows = square_rows;
    (
        square.par_chunks_mut(w),
        mean.par_chunks_mut(w),
        slope_rows.par_chunks_mut(w),
    )
        .into_par_iter()
        .for_each(|(slope, offset, rows)| {
            for (s, m) in slope.iter_mut().zip(offset.iter_mut()) {
                let variance = (*s - *m * *m).max(0.0);
                *s = variance / (variance + CLARITY_EDGE_VARIANCE);
                *m *= 1.0 - *s;
            }
            horizontal(slope, rows, r);
            horizontal(offset, slope, r);
        });
    let (offset_rows, mut slope) = (square, mean);
    vertical(&slope_rows, &mut slope, w, h, r);
    let mut offset = slope_rows;
    vertical(&offset_rows, &mut offset, w, h, r);
    (slope, offset)
}

pub fn has_effect(detail: &Detail) -> bool {
    param::signed(detail.clarity) != 0.0 || param::fraction(detail.sharpen) != 0.0
}

fn clarity_radius(frame_long_edge: u32) -> usize {
    ((f64::from(frame_long_edge) * CLARITY_RADIUS).round() as usize).max(1)
}

/// How far detail reaches: pixels closer than this to the edge of a window cut from a
/// larger frame come out different from the frame's own render.
pub fn detail_margin(detail: &Detail, frame_long_edge: u32) -> u32 {
    let clarity = if param::signed(detail.clarity) != 0.0 {
        2 * clarity_radius(frame_long_edge)
    } else {
        0
    };
    let sharpen = if param::fraction(detail.sharpen) != 0.0 {
        2
    } else {
        0
    };
    (clarity + sharpen) as u32
}

/// Render `window` using the surrounding pixels for detail and the full frame for scale.
pub fn apply_detail(
    image: &mut LinearImage,
    detail: &Detail,
    frame_long_edge: u32,
    window: Window,
) {
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 {
        return;
    }
    let clarity = param::signed(detail.clarity) as f32;
    let sharpen = param::fraction(detail.sharpen) as f32;
    if clarity != 0.0 {
        let (slope, offset) = smooth_base(image, w, h, clarity_radius(frame_long_edge));
        let amount = clarity * CLARITY_STRENGTH;
        // Sharpening sums across the entire margin. Even a discarded
        // pixel can affect the rounding of a later sum.
        let area = if sharpen != 0.0 {
            Window::whole(image.width, image.height)
        } else {
            window
        };
        let columns = area.x as usize..(area.x + area.width) as usize;
        image
            .pixels
            .par_chunks_mut(w)
            .zip(slope.par_chunks(w).zip(offset.par_chunks(w)))
            .skip(area.y as usize)
            .take(area.height as usize)
            .for_each(|(row, (slope, offset))| {
                let row = &mut row[columns.clone()];
                let slope = &slope[columns.clone()];
                let offset = &offset[columns.clone()];
                for (p, (slope, offset)) in row.iter_mut().zip(slope.iter().zip(offset)) {
                    let e = brightness(*p);
                    let base = slope * e + offset;
                    *p = rebrighten(*p, e, e + amount * (e - base));
                }
            });
    }
    if sharpen != 0.0 {
        let e = brightness_plane(image);
        let soft = blur(&e, w, h, 1, 2);
        let amount = sharpen * SHARPEN_STRENGTH;
        image
            .pixels
            .par_chunks_mut(w)
            .zip(e.par_chunks(w).zip(soft.par_chunks(w)))
            .for_each(|(row, (e, soft))| {
                for (p, (e, soft)) in row.iter_mut().zip(e.iter().zip(soft)) {
                    *p = rebrighten(*p, *e, e + amount * (e - soft));
                }
            });
    }
}

pub fn vignette_has_effect(v: &Vignette) -> bool {
    param::signed(v.amount) != 0.0
}

/// Positive amount brightens the corners, negative darkens them, up to two stops. `image`
/// is the window of a `frame`-sized render whose top-left corner sits at `offset`.
pub fn apply_vignette(
    image: &mut LinearImage,
    v: &Vignette,
    frame: (u32, u32),
    offset: (u32, u32),
) {
    let w = image.width as usize;
    if w == 0 || image.height == 0 {
        return;
    }
    let ev = (param::signed(v.amount) * param::VIGNETTE_MAX_EV) as f32;
    let midpoint = param::fraction(v.midpoint);
    let feather = param::fraction(v.feather);
    let round = param::fraction(v.roundness) as f32;
    let (edge0, edge1) = (midpoint - feather / 2.0, midpoint + feather / 2.0 + 1e-3);
    let (cx, cy) = (frame.0 as f32 / 2.0, frame.1 as f32 / 2.0);
    let half_diag = cx.hypot(cy);
    let (ox, oy) = (offset.0 as usize, offset.1 as usize);
    image
        .pixels
        .par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, row)| {
            let dy = (y + oy) as f32 + 0.5 - cy;
            for (x, p) in row.iter_mut().enumerate() {
                let dx = (x + ox) as f32 + 0.5 - cx;
                let ellipse = (dx / cx).hypot(dy / cy) * std::f32::consts::FRAC_1_SQRT_2;
                let circle = dx.hypot(dy) / half_diag;
                let d = ellipse + (circle - ellipse) * round;
                let gain = (ev * smoothstep(edge0, edge1, f64::from(d)) as f32).exp2();
                *p = p.map(|c| c * gain);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_full(image: &mut LinearImage, detail: &Detail, frame_long_edge: u32) {
        apply_detail(
            image,
            detail,
            frame_long_edge,
            Window::whole(image.width, image.height),
        );
    }

    #[test]
    fn clarity_matches_separate_box_filters_across_band_and_image_edges() {
        for (w, h, r) in [(1, 151, 5), (137, 1, 1), (137, 259, 4), (29, 371, 46)] {
            let pixels = (0..w * h)
                .map(|i| [101, 73, 53].map(|n| ((i * 7919) % n) as f32 / 50.0))
                .collect();
            let mut image = LinearImage::new(w as u32, h as u32, pixels).unwrap();
            let e = brightness_plane(&image);
            let squares: Vec<_> = e.iter().map(|v| v * v).collect();
            let mean = blur(&e, w, h, r, 1);
            let mean_square = blur(&squares, w, h, r, 1);
            let (slope, offset): (Vec<_>, Vec<_>) = mean
                .iter()
                .zip(mean_square)
                .map(|(m, q)| {
                    let variance = (q - m * m).max(0.0);
                    let a = variance / (variance + CLARITY_EDGE_VARIANCE);
                    (a, m * (1.0 - a))
                })
                .unzip();
            let slope = blur(&slope, w, h, r, 1);
            let offset = blur(&offset, w, h, r, 1);
            let mut expected = image.clone();
            for (i, p) in expected.pixels.iter_mut().enumerate() {
                let base = slope[i] * e[i] + offset[i];
                *p = rebrighten(*p, e[i], e[i] + CLARITY_STRENGTH * (e[i] - base));
            }
            apply_full(
                &mut image,
                &Detail {
                    clarity: 1.0,
                    sharpen: 0.0,
                },
                (100 * r) as u32,
            );
            for (i, (actual, expected)) in image.pixels.iter().zip(expected.pixels).enumerate() {
                assert_eq!(*actual, expected, "{w}x{h}, radius {r}, pixel {i}");
            }
        }
    }

    #[test]
    fn trimming_the_clarity_margin_preserves_every_visible_pixel_with_or_without_sharpening() {
        let (w, h) = (311, 237);
        let pixels = (0..w * h)
            .map(|i| [((i * 7919) % 101) as f32 / 73.0; 3])
            .collect();
        let source = LinearImage::new(w, h, pixels).unwrap();
        for sharpen in [0.0, 0.8] {
            let detail = Detail {
                clarity: -0.75,
                sharpen,
            };
            let mut full = source.clone();
            apply_full(&mut full, &detail, 4752);
            let margin = detail_margin(&detail, 4752);
            for (x, y, right, bottom) in [
                (margin, margin, margin, margin),
                (0, margin, margin, 0),
                (margin, 0, 0, margin),
            ] {
                let window = Window {
                    x,
                    y,
                    width: w - x - right,
                    height: h - y - bottom,
                };
                let mut part = source.clone();
                apply_detail(&mut part, &detail, 4752, window);
                for y in window.y..window.y + window.height {
                    for x in window.x..window.x + window.width {
                        let i = (y * w + x) as usize;
                        assert_eq!(part.pixels[i], full.pixels[i], "{x},{y} sharpen {sharpen}");
                    }
                }
            }
        }
    }

    #[test]
    fn box_pass_matches_direct_sum() {
        let (w, h) = (23usize, 150usize);
        let plane: Vec<f32> = (0..w * h).map(|i| ((i * 7919) % 101) as f32).collect();
        for r in [1usize, 3, 40] {
            let fast = blur(&plane, w, h, r, 1);
            let at = |x: isize, y: isize| {
                plane[y.clamp(0, h as isize - 1) as usize * w + x.clamp(0, w as isize - 1) as usize]
            };
            for y in 0..h as isize {
                for x in 0..w as isize {
                    let mut sum = 0.0f64;
                    for dy in -(r as isize)..=r as isize {
                        for dx in -(r as isize)..=r as isize {
                            sum += f64::from(at(x + dx, y + dy));
                        }
                    }
                    let want = sum / ((2 * r + 1) * (2 * r + 1)) as f64;
                    let got = fast[y as usize * w + x as usize];
                    assert!(
                        (f64::from(got) - want).abs() < 1e-2,
                        "r={r} ({x},{y}): {got} vs {want}"
                    );
                }
            }
        }
    }

    #[test]
    fn blur_keeps_flat_fields_flat() {
        let plane = vec![0.3f32; 40 * 70];
        assert!(
            blur(&plane, 40, 70, 5, 3)
                .iter()
                .all(|v| (v - 0.3).abs() < 1e-5)
        );
    }

    #[test]
    fn a_blur_does_not_depend_on_how_many_threads_run_it() {
        let (w, h) = (37usize, 1500usize);
        let plane: Vec<f32> = (0..w * h)
            .map(|i| ((i * 7919) % 101) as f32 * 0.013)
            .collect();
        let on = |threads| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap()
                .install(|| blur(&plane, w, h, 9, 3))
        };
        assert_eq!(on(1), on(7));
    }

    #[test]
    fn a_vignette_follows_its_curve_from_center_to_corner() {
        let (w, h) = (300u32, 200u32);
        for (amount, midpoint, feather, roundness) in [
            (-1.0, 0.5, 0.5, 0.0),
            (1.0, 0.3, 1.0, 1.0),
            (-0.6, 0.8, 0.2, 0.4),
        ] {
            let vignette = Vignette {
                amount,
                midpoint,
                feather,
                roundness,
            };
            let mut image =
                LinearImage::new(w, h, vec![[1.0; 3]; w as usize * h as usize]).unwrap();
            apply_vignette(&mut image, &vignette, (w, h), (0, 0));
            for (i, pixel) in image.pixels.iter().enumerate() {
                let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
                let dx = (i % w as usize) as f64 + 0.5 - cx;
                let dy = (i / w as usize) as f64 + 0.5 - cy;
                let ellipse = (dx / cx).hypot(dy / cy) / 2f64.sqrt();
                let circle = dx.hypot(dy) / cx.hypot(cy);
                let (round, feather) = (f64::from(roundness), f64::from(feather));
                let start = f64::from(midpoint) - feather / 2.0;
                let along = smoothstep(
                    start,
                    start + feather + 1e-3,
                    ellipse + (circle - ellipse) * round,
                );
                let want = (f64::from(amount) * param::VIGNETTE_MAX_EV * along).exp2();
                let off = (f64::from(pixel[0]) / want - 1.0).abs();
                assert!(off < 1e-4, "{vignette:?} at {i}: {} not {want}", pixel[0]);
            }
        }
    }

    fn edge_image() -> LinearImage {
        let (w, h) = (64u32, 16u32);
        let pixels = (0..w * h)
            .map(|i| if i % w < w / 2 { [0.1; 3] } else { [0.4; 3] })
            .collect();
        LinearImage::new(w, h, pixels).unwrap()
    }

    #[test]
    fn sharpen_and_clarity_raise_edge_contrast_and_negative_clarity_softens() {
        let src = edge_image();
        let spread = |img: &LinearImage| {
            let row = &img.pixels[8 * 64..9 * 64];
            row[33][0] - row[30][0]
        };
        for detail in [
            Detail {
                clarity: 0.0,
                sharpen: 1.0,
            },
            Detail {
                clarity: 1.0,
                sharpen: 0.0,
            },
        ] {
            let mut img = src.clone();
            apply_full(&mut img, &detail, 64);
            assert!(spread(&img) > spread(&src), "{detail:?}");
        }
        let mut soft = src.clone();
        apply_full(
            &mut soft,
            &Detail {
                clarity: -1.0,
                sharpen: 0.0,
            },
            64,
        );
        assert!(spread(&soft) < spread(&src));
        let mut flat = LinearImage::new(9, 9, vec![[0.2; 3]; 81]).unwrap();
        apply_full(
            &mut flat,
            &Detail {
                clarity: 1.0,
                sharpen: 1.0,
            },
            9,
        );
        assert!(
            flat.pixels
                .iter()
                .all(|p| p.iter().all(|v| (v - 0.2).abs() < 1e-5))
        );
    }

    /// Brightness across a hard edge between two flat halves, after `detail`.
    fn across_an_edge(dark: f32, bright: f32, detail: &Detail) -> Vec<f32> {
        let (w, h) = (1000u32, 40u32);
        let pixels = (0..w * h)
            .map(|i| [if i % w < w / 2 { dark } else { bright }; 3])
            .collect();
        let mut img = LinearImage::new(w, h, pixels).unwrap();
        apply_full(&mut img, detail, w);
        img.pixels[20 * 1000..21 * 1000]
            .iter()
            .map(|p| brightness(*p))
            .collect()
    }

    #[test]
    fn clarity_leaves_no_halo_beside_a_hard_edge() {
        for clarity in [-1.0, 0.5, 1.0] {
            let detail = Detail {
                clarity,
                sharpen: 0.0,
            };
            for (dark, bright) in [(0.05, 0.8), (0.01, 0.3), (0.2, 4.0)] {
                let row = across_an_edge(dark, bright, &detail);
                for (side, flat) in [(&row[..500], row[0]), (&row[500..], row[999])] {
                    let halo = side.iter().map(|e| (e - flat).abs()).fold(0.0, f32::max);
                    assert!(
                        halo < 0.03,
                        "clarity {clarity}, {dark} to {bright}: a halo of {halo}"
                    );
                }
            }
        }
    }

    #[test]
    fn clarity_strengthens_and_softens_fine_texture() {
        let texture = |clarity: f32| {
            let (w, h) = (400u32, 40u32);
            let pixels = (0..w * h)
                .map(|i| [decode(0.5 + 0.03 * f64::from(i % w).sin()) as f32; 3])
                .collect();
            let mut img = LinearImage::new(w, h, pixels).unwrap();
            let detail = Detail {
                clarity,
                sharpen: 0.0,
            };
            apply_full(&mut img, &detail, 1000);
            let row: Vec<f32> = img.pixels[8000..8400]
                .iter()
                .map(|p| brightness(*p))
                .collect();
            row.iter().copied().fold(0.0, f32::max) - row.iter().copied().fold(1.0, f32::min)
        };
        assert!(texture(1.0) > texture(0.0) * 1.3, "{}", texture(1.0));
        assert!(texture(-1.0) < texture(0.0) * 0.7, "{}", texture(-1.0));
    }

    #[test]
    fn half_strength_sharpening_draws_no_black_line_along_an_edge() {
        let detail = Detail {
            clarity: 0.0,
            sharpen: 0.5,
        };
        let row = across_an_edge(0.05, 0.6, &detail);
        assert!(row[499] < row[0], "the dark side still darkens");
        assert!(row[499] > 0.05, "{}", row[499]);
    }

    #[test]
    fn detail_keeps_the_color_of_what_it_brightens() {
        let mut img = edge_image();
        for p in &mut img.pixels {
            *p = [p[0] * 1.5, p[0], p[0] * 0.5];
        }
        let detail = Detail {
            clarity: 1.0,
            sharpen: 1.0,
        };
        apply_full(&mut img, &detail, 64);
        for p in &img.pixels {
            assert!((p[0] / p[1] - 1.5).abs() < 1e-3, "{p:?}");
            assert!((p[2] / p[1] - 0.5).abs() < 1e-3, "{p:?}");
        }
    }

    #[test]
    fn vignette_darkens_corners_not_center() {
        let mut img = LinearImage::new(101, 61, vec![[0.5; 3]; 101 * 61]).unwrap();
        apply_vignette(
            &mut img,
            &Vignette {
                amount: -1.0,
                ..Vignette::default()
            },
            (101, 61),
            (0, 0),
        );
        let center = img.pixels[30 * 101 + 50][0];
        let corner = img.pixels[0][0];
        assert!((center - 0.5).abs() < 1e-6, "{center}");
        assert!(corner < 0.5 * 0.3, "{corner}");
        let mut bright = LinearImage::new(11, 11, vec![[0.5; 3]; 121]).unwrap();
        apply_vignette(
            &mut bright,
            &Vignette {
                amount: 1.0,
                ..Vignette::default()
            },
            (11, 11),
            (0, 0),
        );
        assert!(bright.pixels[0][0] > 0.5);
    }

    #[test]
    fn vignette_roundness_changes_the_shape_on_wide_frames() {
        let run = |roundness: f32| {
            let mut img = LinearImage::new(300, 100, vec![[1.0; 3]; 300 * 100]).unwrap();
            apply_vignette(
                &mut img,
                &Vignette {
                    amount: -1.0,
                    roundness,
                    feather: 0.2,
                    ..Vignette::default()
                },
                (300, 100),
                (0, 0),
            );
            img.pixels[50 * 300 + 230][0]
        };
        assert!(
            run(1.0) < run(0.0),
            "a circle reaches the side edges sooner than the frame's ellipse"
        );
    }
}
