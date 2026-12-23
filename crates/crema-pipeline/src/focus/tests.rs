use crema_core::cull::{Contender, Mark, Measure, Verdict, rank};

use super::*;

const W: usize = 1200;
const H: usize = 800;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    }

    fn gauss(&mut self) -> f32 {
        let (a, b) = (self.next(), self.next());
        (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
    }
}

/// A scene of overlapping rectangles of random brightness and color, with hard edges.
fn scene(seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut rgb = vec![0.5f32; W * H * 3];
    for _ in 0..90 {
        let (w, h) = (
            (rng.next() * 260.0) as usize + 30,
            (rng.next() * 200.0) as usize + 30,
        );
        let (x, y) = (
            (rng.next() * (W - w) as f32) as usize,
            (rng.next() * (H - h) as f32) as usize,
        );
        let color = [rng.next(), rng.next(), rng.next()];
        for row in y..y + h {
            for column in x..x + w {
                rgb[(row * W + column) * 3..][..3].copy_from_slice(&color);
            }
        }
    }
    rgb
}

fn gaussian(rgb: &[f32], sigma: f32) -> Vec<f32> {
    let radius = (sigma * 3.0).ceil() as i32;
    let weights: Vec<f32> = (-radius..=radius)
        .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
        .collect();
    let total: f32 = weights.iter().sum();
    let mut across = vec![0.0; rgb.len()];
    for y in 0..H {
        for x in 0..W {
            for c in 0..3 {
                let mut sum = 0.0;
                for (k, weight) in weights.iter().enumerate() {
                    let sx = (x as i32 + k as i32 - radius).clamp(0, W as i32 - 1) as usize;
                    sum += weight * rgb[(y * W + sx) * 3 + c];
                }
                across[(y * W + x) * 3 + c] = sum / total;
            }
        }
    }
    let mut out = vec![0.0; rgb.len()];
    for y in 0..H {
        for x in 0..W {
            for c in 0..3 {
                let mut sum = 0.0;
                for (k, weight) in weights.iter().enumerate() {
                    let sy = (y as i32 + k as i32 - radius).clamp(0, H as i32 - 1) as usize;
                    sum += weight * across[(sy * W + x) * 3 + c];
                }
                out[(y * W + x) * 3 + c] = sum / total;
            }
        }
    }
    out
}

fn bytes(rgb: &[f32]) -> Vec<u8> {
    rgb.iter()
        .map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8)
        .collect()
}

fn measured(rgb: &[f32]) -> Measure {
    measure(&bytes(rgb), W, H, None).expect("measurable")
}

fn noisy(rgb: &[f32], sigma_levels: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed | 1);
    rgb.iter()
        .map(|v| v + rng.gauss() * sigma_levels / 255.0)
        .collect()
}

fn pair(a: &Measure, b: &Measure) -> crema_core::cull::Ranking {
    rank(&[
        Contender {
            measure: a,
            faces: &[],
        },
        Contender {
            measure: b,
            faces: &[],
        },
    ])
}

#[test]
fn the_sharp_frame_beats_a_blurred_one_by_every_amount_from_one_pixel() {
    for seed in 1..=3 {
        let sharp = scene(seed);
        for sigma in [1.0, 1.5, 2.5, 4.0] {
            let blurred = measured(&gaussian(&sharp, sigma));
            let ranking = pair(&measured(&sharp), &blurred);
            assert_eq!(
                ranking.verdict,
                Verdict::Suggest(0),
                "scene {seed}, blur {sigma}"
            );
        }
    }
}

#[test]
fn more_blur_is_never_judged_sharper_than_less() {
    let sharp = scene(4);
    let mut previous = measured(&sharp);
    for sigma in [1.0, 2.0, 3.0, 4.0] {
        let next = measured(&gaussian(&sharp, sigma));
        assert_eq!(
            pair(&previous, &next).verdict,
            Verdict::Suggest(0),
            "blur {sigma}"
        );
        previous = next;
    }
}

#[test]
fn noise_does_not_make_a_frame_look_sharper() {
    for seed in 1..=3 {
        let sharp = scene(seed);
        let clean = measured(&sharp);
        for sigma in [4.0, 10.0, 20.0] {
            let noisy = measured(&noisy(&sharp, sigma, seed + 100));
            let ranking = pair(&clean, &noisy);
            assert!(
                !matches!(ranking.verdict, Verdict::Suggest(1)),
                "scene {seed}, noise {sigma}: {ranking:?}"
            );
        }
    }
}

#[test]
fn a_noisy_sharp_frame_beats_a_clean_soft_one() {
    let sharp = scene(5);
    let noisy = measured(&noisy(&sharp, 10.0, 77));
    let soft = measured(&gaussian(&sharp, 2.0));
    assert_eq!(pair(&noisy, &soft).verdict, Verdict::Suggest(0));
}

#[test]
fn a_picture_of_nothing_but_noise_has_no_edges_to_judge() {
    let flat = vec![0.5f32; W * H * 3];
    let noise = measured(&noisy(&flat, 12.0, 5));
    let ranking = pair(&noise, &noise);
    assert_eq!(ranking.verdict, Verdict::Unjudged);
    assert_eq!(
        ranking.marks[0],
        Mark::Left(crema_core::cull::Skip::NoEdges)
    );
}

#[test]
fn a_change_of_exposure_does_not_change_which_frame_is_sharper() {
    let sharp = scene(6);
    let darker: Vec<f32> = sharp.iter().map(|v| v * 0.6).collect();
    let ranking = pair(&measured(&sharp), &measured(&darker));
    assert!(matches!(ranking.verdict, Verdict::Tie(_)), "{ranking:?}");
    let soft_dark: Vec<f32> = gaussian(&sharp, 2.0).iter().map(|v| v * 0.6).collect();
    assert_eq!(
        pair(&measured(&soft_dark), &measured(&sharp)).verdict,
        Verdict::Suggest(1)
    );
}

#[test]
fn the_same_picture_twice_is_a_tie() {
    let sharp = scene(7);
    let ranking = pair(&measured(&sharp), &measured(&sharp));
    assert_eq!(ranking.verdict, Verdict::Tie(vec![0, 1]));
}

#[test]
fn a_preview_too_small_to_judge_has_a_look_but_no_sharpness() {
    let rgb = vec![120u8; 640 * 480 * 3];
    let small = measure(&rgb, 640, 480, None).expect("measurable");
    assert!(small.acuity.is_none());
    assert_eq!(small.size, (640, 480));
}

#[test]
fn a_large_preview_is_measured_at_a_bounded_size() {
    let rgb = vec![120u8; 4000 * 2000 * 3];
    let measured = measure(&rgb, 4000, 2000, None).expect("measurable");
    assert_eq!(measured.size, (2000, 1000));
    assert!(measured.acuity.is_some());
}

#[test]
fn pictures_that_are_not_what_they_claim_are_refused() {
    assert!(measure(&[], 0, 0, None).is_none());
    assert!(measure(&[0; 12], 2, 3, None).is_none());
    assert!(measure(&[0; 6], 0, 2, None).is_none());
    assert!(measure(&[0; 3], usize::MAX, 2, None).is_none());
}

#[test]
fn very_thin_and_very_small_pictures_do_not_panic() {
    for (w, h) in [(1, 1), (3000, 1), (1, 3000), (5000, 3), (19, 19), (2, 1000)] {
        let rgb = vec![90u8; w * h * 3];
        assert!(measure(&rgb, w, h, None).is_some(), "{w}x{h}");
    }
}

#[test]
fn the_look_of_a_scene_survives_blur_noise_and_exposure() {
    let sharp = scene(8);
    let original = measured(&sharp);
    for other in [
        gaussian(&sharp, 3.0),
        noisy(&sharp, 15.0, 3),
        sharp.iter().map(|v| v * 0.7).collect(),
    ] {
        assert!(original.look.alike(&measured(&other).look) > 0.95);
    }
    assert!(original.look.alike(&measured(&scene(9)).look) < 0.85);
}

/// Vertical stripes on gray, dark on the left and light on the right of each edge, `every`
/// pixels apart.
fn stripes(every: usize) -> Vec<f32> {
    (0..H)
        .flat_map(|_| {
            (0..W).flat_map(|x| {
                [if (x / every).is_multiple_of(2) {
                    0.2
                } else {
                    0.8
                }; 3]
            })
        })
        .collect()
}

#[test]
fn edges_count_for_the_cells_they_are_in() {
    let mut rgb = vec![0.5f32; W * H * 3];
    let detail = stripes(12);
    // Columns 18 to 21 and rows 2 to 4 of the 24.
    for y in 80..160 {
        for x in 900..1100 {
            let at = (y * W + x) * 3;
            rgb[at..at + 3].copy_from_slice(&detail[at..at + 3]);
        }
    }
    let acuity = measured(&rgb).acuity.unwrap();
    let with_edges: Vec<(usize, usize)> = (0..GRID * GRID)
        .filter(|&at| acuity.0[at] > 0)
        .map(|at| (at % GRID, at / GRID))
        .collect();
    assert!(with_edges.contains(&(20, 3)), "{with_edges:?}");
    assert!(
        with_edges
            .iter()
            .all(|(x, y)| (17..=22).contains(x) && (1..=5).contains(y)),
        "{with_edges:?}"
    );
}

#[test]
fn a_cell_with_soft_edges_among_sharp_ones_is_as_sharp_as_the_sharp_ones() {
    let sharp = stripes(12);
    let soft = gaussian(&sharp, 3.0);
    // The lower third of each cell is soft.
    let mixed: Vec<f32> = sharp
        .iter()
        .zip(&soft)
        .enumerate()
        .map(
            |(at, (&sharp, &soft))| match at / (W * 3) * GRID % H * 3 < H * 2 {
                true => sharp,
                false => soft,
            },
        )
        .collect();
    let middle = |rgb: &[f32]| i32::from(measured(rgb).acuity.unwrap().0[12 * GRID + 12]);
    let (sharp, mixed, soft) = (middle(&sharp), middle(&mixed), middle(&soft));
    assert!(sharp - soft > 12, "{sharp} {soft}");
    assert!(sharp - mixed < 4, "{sharp} {mixed}");
}

#[test]
fn the_same_scene_in_other_colors_is_another_look() {
    let gray = vec![0.5f32; W * H * 3];
    let tinted = |half: [f32; 3], other: [f32; 3]| -> Vec<f32> {
        (0..W * H)
            .flat_map(|at| if at % W < W / 2 { half } else { other })
            .collect()
    };
    // Equally bright, so only the color tells the two apart.
    let (warm, cold) = ([0.8, 0.451, 0.3], [0.3, 0.55, 0.88]);
    let look = |rgb: &[f32]| measured(rgb).look;
    let one = look(&tinted(warm, cold));
    let other = look(&tinted(cold, warm));
    assert!(one.alike(&one) > 0.99);
    assert!(one.alike(&other) < 0.85, "{}", one.alike(&other));
    assert!(look(&gray).alike(&look(&gray)) > 0.99);
}

#[test]
fn the_shot_given_is_kept() {
    let shot = Shot {
        at_ms: 5,
        camera: 6,
    };
    let rgb = vec![0u8; 30 * 30 * 3];
    assert_eq!(
        measure(&rgb, 30, 30, Some(shot)).expect("measurable").shot,
        Some(shot)
    );
}

#[test]
fn a_third_of_the_pixels_are_picked_along_edges_of_every_direction() {
    let picked = |points: &[(usize, usize)]| {
        points
            .iter()
            .filter(|&&(x, y)| scatter(x, y).is_multiple_of(ONE_IN))
            .count() as f32
            / points.len() as f32
    };
    let line = |step: fn(usize) -> (usize, usize)| -> Vec<(usize, usize)> {
        (100..1100).map(step).collect()
    };
    let directions = [
        line(|i| (i, 300)),
        line(|i| (300, i)),
        line(|i| (i, i)),
        line(|i| (i, 2000 - i)),
        line(|i| (i, i / 2)),
        line(|i| (i / 3, i)),
    ];
    for (at, points) in directions.iter().enumerate() {
        let share = picked(points);
        assert!(
            (0.25..0.42).contains(&share),
            "direction {at} picks {share} of its pixels"
        );
    }
}
