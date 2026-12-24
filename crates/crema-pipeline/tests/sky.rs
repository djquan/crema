//! Finding the sky in pictures drawn here, where it is known to the pixel.

mod common;

use common::Rng;
use crema_core::{Area, EditParams, Geometry, LinearImage, Module, Rotation, Tone};
use crema_pipeline::find_sky;

const WIDTH: usize = 600;
const HEIGHT: usize = 400;

/// Where the hills start in column `x`.
fn ridge(x: usize) -> usize {
    (170.0 + 40.0 * (x as f32 / 70.0).sin()) as usize
}

fn linear(shown: [f32; 3]) -> [f32; 3] {
    shown.map(|v| v.powf(2.2))
}

/// Hills under a sky that pales toward them and has clouds, with a lake of the sky's color.
fn landscape() -> LinearImage {
    let mut rng = Rng::new(3);
    let pixels = (0..WIDTH * HEIGHT).map(|at| {
        let (x, y) = (at % WIDTH, at / WIDTH);
        let grain = rng.unit() * 0.02;
        let lake = y > 300 && (100..500).contains(&x);
        if y < ridge(x) || lake {
            let pale = (y as f32 / 220.0).min(1.0) * 0.3;
            let cloud = ((x as f32 / 60.0).sin() * (y as f32 / 25.0).cos()).max(0.0) * 0.25;
            let light = [0.35, 0.55, 0.85].map(|v| v + (1.0 - v) * (pale + cloud) + grain);
            linear(light)
        } else {
            let leaf = rng.unit() * 0.2;
            linear([0.15 + leaf, 0.25 + leaf, 0.1 + leaf * 0.5])
        }
    });
    LinearImage::new(WIDTH as u32, HEIGHT as u32, pixels.collect()).unwrap()
}

/// The share of the picture where `area` and `is_sky` differ.
fn wrong(area: &Area, is_sky: impl Fn(f32, f32) -> bool) -> f64 {
    let (w, h) = (area.width as usize, area.height as usize);
    let alpha = area.alpha().unwrap();
    let off: f64 = (0..w * h)
        .map(|at| {
            let x = ((at % w) as f32 + 0.5) / w as f32;
            let y = ((at / w) as f32 + 0.5) / h as f32;
            let full = if is_sky(x, y) { 255.0 } else { 0.0 };
            (f64::from(alpha[at]) - full).abs() / 255.0
        })
        .sum();
    off / (w * h) as f64
}

fn over_the_hills(x: f32, y: f32) -> bool {
    ((y * HEIGHT as f32) as usize) < ridge((x * WIDTH as f32) as usize)
}

#[test]
fn the_sky_is_found_down_to_the_hills_and_not_in_the_lake() {
    let area = find_sky(&landscape(), &EditParams::default()).unwrap();
    let wrong = wrong(&area, over_the_hills);
    assert!(wrong < 0.01, "{wrong}");
}

/// Hills with bare trees on them under clouds from edge to edge.
fn overcast() -> LinearImage {
    let mut rng = Rng::new(4);
    let pixels = (0..WIDTH * HEIGHT).map(|at| {
        let (x, y) = (at % WIDTH, at / WIDTH);
        if above_the_trees(x, y) {
            let cloud = ((x as f32 / 90.0).sin() * (y as f32 / 40.0).cos()) * 0.05;
            let light = 0.82 + cloud + rng.unit() * 0.01;
            linear([light, light, light + 0.01])
        } else {
            linear([0.2, 0.18, 0.14].map(|v| v + rng.unit() * 0.1))
        }
    });
    LinearImage::new(WIDTH as u32, HEIGHT as u32, pixels.collect()).unwrap()
}

/// Trunks 3 pixels wide stand 60 pixels over the hills.
fn above_the_trees(x: usize, y: usize) -> bool {
    y < ridge(x) - if x % 40 < 3 { 60 } else { 0 }
}

#[test]
fn an_overcast_sky_is_found_and_the_trees_before_it_are_left_out() {
    let picture = overcast();
    let area = find_sky(&picture, &EditParams::default()).unwrap();
    let at = |v: f32, side: usize| (v * side as f32) as usize;
    let off = wrong(&area, |x, y| above_the_trees(at(x, WIDTH), at(y, HEIGHT)));
    assert!(off < 0.004, "{off}");
    let (w, h) = (area.width as usize, area.height as usize);
    let alpha = area.alpha().unwrap();
    // The middle of each trunk, halfway up.
    let trunks: Vec<u8> = (0..WIDTH / 40)
        .map(|i| (i * 40 + 1, ridge(i * 40 + 1) - 30))
        .map(|(x, y)| alpha[(y * h / HEIGHT) * w + (2 * x + 1) * w / WIDTH / 2])
        .collect();
    let mean = trunks.iter().map(|a| f64::from(*a)).sum::<f64>() / trunks.len() as f64;
    assert!(mean < 90.0, "the trunks are sky by {trunks:?}");
}

/// `picture` as it lies before `rotation` puts it upright.
fn lying(picture: &LinearImage, rotation: Rotation) -> LinearImage {
    let (w, h) = (picture.width as usize, picture.height as usize);
    let (lw, lh) = match rotation {
        Rotation::Deg0 | Rotation::Deg180 => (w, h),
        Rotation::Deg90 | Rotation::Deg270 => (h, w),
    };
    let pixels = (0..w * h).map(|at| {
        let (x, y) = upright(rotation, at % lw, at / lw, (lw, lh));
        picture.pixels[y * w + x]
    });
    LinearImage::new(lw as u32, lh as u32, pixels.collect()).unwrap()
}

/// Where a place of a lying picture of `lw` by `lh` comes to once `rotation` turned it.
fn upright(rotation: Rotation, x: usize, y: usize, (lw, lh): (usize, usize)) -> (usize, usize) {
    match rotation {
        Rotation::Deg0 => (x, y),
        Rotation::Deg90 => (lh - 1 - y, x),
        Rotation::Deg180 => (lw - 1 - x, lh - 1 - y),
        Rotation::Deg270 => (y, lw - 1 - x),
    }
}

#[test]
fn a_picture_the_user_turned_upright_has_its_sky_at_the_top_too() {
    for rotation in [Rotation::Deg90, Rotation::Deg180, Rotation::Deg270] {
        let picture = lying(&landscape(), rotation);
        let edits = EditParams {
            geometry: Module {
                enabled: true,
                params: Geometry {
                    rotation,
                    ..Geometry::default()
                },
            },
            ..EditParams::default()
        };
        let size = (picture.width as usize, picture.height as usize);
        let area = find_sky(&picture, &edits).unwrap();
        assert_eq!(
            area.width < area.height,
            size.0 < size.1,
            "stored the way the picture lies"
        );
        let wrong = wrong(&area, |x, y| {
            let at = ((x * size.0 as f32) as usize, (y * size.1 as f32) as usize);
            let (x, y) = upright(rotation, at.0, at.1, size);
            y < ridge(x)
        });
        assert!(wrong < 0.01, "{rotation:?}: {wrong}");
    }
}

#[test]
fn a_dark_picture_shows_its_sky_once_it_is_brightened() {
    let mut dark = landscape();
    for pixel in &mut dark.pixels {
        *pixel = pixel.map(|v| v / 64.0);
    }
    assert_eq!(find_sky(&dark, &EditParams::default()), None);
    let edits = EditParams {
        tone: Module {
            enabled: true,
            params: Tone {
                exposure_ev: 5.0,
                ..Tone::default()
            },
        },
        ..EditParams::default()
    };
    let wrong = wrong(&find_sky(&dark, &edits).unwrap(), over_the_hills);
    assert!(wrong < 0.03, "{wrong}");
}

#[test]
fn a_picture_without_a_sky_gives_none() {
    let mut rng = Rng::new(9);
    let mut noise = |low: f32, high: f32| {
        let pixels = (0..300 * 200).map(|_| [0; 3].map(|_| low + rng.unit() * (high - low)));
        LinearImage::new(300, 200, pixels.collect()).unwrap()
    };
    let flat =
        |w: u32, h: u32, v: [f32; 3]| LinearImage::new(w, h, vec![v; (w * h) as usize]).unwrap();
    let without = [
        noise(0.0, 0.05),
        noise(0.0, 1.0),
        flat(300, 200, [0.0; 3]),
        flat(300, 200, [0.3, 0.1, 0.05]),
        flat(300, 200, [f32::NAN; 3]),
        flat(0, 0, [0.0; 3]),
    ];
    for (i, picture) in without.iter().enumerate() {
        assert_eq!(find_sky(picture, &EditParams::default()), None, "{i}");
    }
}

#[test]
fn a_picture_of_any_size_is_looked_at() {
    for (w, h) in [(1, 1), (1, 900), (900, 1), (2, 3), (40, 31)] {
        let picture = LinearImage::new(w, h, vec![[0.1, 0.3, 0.7]; (w * h) as usize]).unwrap();
        let area = find_sky(&picture, &EditParams::default()).expect("it is all blue");
        assert!(
            area.alpha().unwrap().iter().all(|a| *a == 255),
            "{w} by {h}"
        );
    }
}
