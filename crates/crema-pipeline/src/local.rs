use crema_core::{Detail, LinearImage, Vignette};
use rayon::prelude::*;

use crate::color::{luma, smoothstep};
use crate::param;

/// Clarity's blur radius as a fraction of the long edge, so a proxy and the full image
/// get the same look.
const CLARITY_RADIUS: f64 = 0.01;
const CLARITY_STRENGTH: f32 = 0.5;
const SHARPEN_STRENGTH: f32 = 1.5;

/// Rows per band of the vertical pass. Each band sums its first rows afresh, so its height
/// decides how the running sums round; it depends on the radius alone, never on the number
/// of threads, or the same export would differ between machines.
fn band_rows(r: usize) -> usize {
    (4 * r).max(64)
}

/// One horizontal and one vertical running-sum box pass over `plane` with clamped edges.
/// `wide` is scratch of the same size.
fn box_pass(plane: &mut [f32], wide: &mut [f32], w: usize, h: usize, r: usize) {
    let n = (2 * r + 1) as f32;
    wide.par_chunks_mut(w)
        .zip(plane.par_chunks(w))
        .for_each(|(out, row)| {
            let at = |i: isize| row[i.clamp(0, w as isize - 1) as usize];
            let mut acc: f32 = (-(r as isize)..=r as isize).map(at).sum();
            for (x, o) in out.iter_mut().enumerate() {
                *o = acc / n;
                acc += at(x as isize + r as isize + 1) - at(x as isize - r as isize);
            }
        });
    let wide = &*wide;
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

fn luma_plane(image: &LinearImage) -> Vec<f32> {
    image.pixels.par_iter().map(|p| luma(*p)).collect()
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
        3 * clarity_radius(frame_long_edge)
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

/// `frame_long_edge` sizes the clarity radius, so a window of a frame and the frame
/// itself get the same blur.
pub fn apply_detail(image: &mut LinearImage, detail: &Detail, frame_long_edge: u32) {
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 {
        return;
    }
    let clarity = param::signed(detail.clarity) as f32;
    if clarity != 0.0 {
        let r = clarity_radius(frame_long_edge);
        let y = luma_plane(image);
        let base = blur(&y, w, h, r, 3);
        let a = clarity * CLARITY_STRENGTH;
        image
            .pixels
            .par_iter_mut()
            .zip(y.par_iter().zip(&base))
            .for_each(|(p, (y, b))| {
                if *y > 0.0 && *b > 0.0 {
                    let gain = (y / b).clamp(0.125, 8.0).powf(a);
                    *p = p.map(|v| v * gain);
                }
            });
    }
    let sharpen = param::fraction(detail.sharpen) as f32;
    if sharpen != 0.0 {
        let y = luma_plane(image);
        let soft = blur(&y, w, h, 1, 2);
        let a = sharpen * SHARPEN_STRENGTH;
        image
            .pixels
            .par_iter_mut()
            .zip(y.par_iter().zip(&soft))
            .for_each(|(p, (y, s))| {
                let d = a * (y - s);
                *p = p.map(|v| v + d);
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
            apply_detail(&mut img, &detail, 64);
            assert!(spread(&img) > spread(&src), "{detail:?}");
        }
        let mut soft = src.clone();
        apply_detail(
            &mut soft,
            &Detail {
                clarity: -1.0,
                sharpen: 0.0,
            },
            64,
        );
        assert!(spread(&soft) < spread(&src));
        let mut flat = LinearImage::new(9, 9, vec![[0.2; 3]; 81]).unwrap();
        apply_detail(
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
