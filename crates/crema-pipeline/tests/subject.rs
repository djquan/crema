//! Fitting what a model found to the picture, with pictures drawn here in place of photos and
//! their true shape, coarsened, in place of a model's answer.

mod common;

use std::convert::Infallible;

use common::Rng;
use crema_core::{Area, AreaKind, EditParams, Geometry, LinearImage, Module, Rotation, Tone};
use crema_pipeline::{Found, Shown, find_subject};

const WIDTH: usize = 1800;
const HEIGHT: usize = 1200;
/// The side of the maps a model makes.
const SIDE: usize = 512;

/// Whether the place at these fractions of the picture is on the leaf: a disc left of the
/// middle with teeth around it.
fn on_leaf(x: f32, y: f32) -> bool {
    let (dx, dy) = ((x - 0.35) * 1.5, y - 0.55);
    let teeth = (dy.atan2(dx) * 40.0).sin() * 0.015;
    dx.hypot(dy) < 0.27 + teeth
}

fn leaf() -> LinearImage {
    let mut rng = Rng::new(11);
    let pixels = (0..WIDTH * HEIGHT).map(|at| {
        let x = ((at % WIDTH) as f32 + 0.5) / WIDTH as f32;
        let y = ((at / WIDTH) as f32 + 0.5) / HEIGHT as f32;
        let grain = rng.unit() * 0.03;
        let color = if on_leaf(x, y) {
            [0.55, 0.12, 0.1]
        } else {
            [0.08, 0.14, 0.09]
        };
        color.map(|v| v + grain)
    });
    LinearImage::new(WIDTH as u32, HEIGHT as u32, pixels.collect()).unwrap()
}

/// How much of each place of a map `width` by `height` lies on `shape`, blurred by a place or
/// so as a model's answer is.
fn coarse(width: usize, height: usize, shape: impl Fn(f32, f32) -> bool) -> Found {
    let share = (0..width * height).map(|at| {
        let (x, y) = ((at % width) as f32, (at / width) as f32);
        let inside = (0..64).filter(|i| {
            let (i, j) = ((i % 8) as f32 / 4.0 - 0.4, (i / 8) as f32 / 4.0 - 0.4);
            shape((x + i) / width as f32, (y + j) / height as f32)
        });
        inside.count() as f32 / 64.0
    });
    Found {
        width,
        height,
        share: share.collect(),
    }
}

fn found(edits: &EditParams, answer: impl FnOnce(Shown) -> Found) -> Option<Area> {
    find_subject(&leaf(), edits, |shown| Ok::<_, Infallible>(answer(shown))).unwrap()
}

/// The mean difference between a map and `shape`, over the whole picture.
fn wrong(width: usize, height: usize, map: &[f32], shape: impl Fn(f32, f32) -> bool) -> f64 {
    let off = |(at, share): (usize, &f32)| {
        let x = ((at % width) as f32 + 0.5) / width as f32;
        let y = ((at / width) as f32 + 0.5) / height as f32;
        f64::from((share - f32::from(u8::from(shape(x, y)))).abs())
    };
    map.iter().enumerate().map(off).sum::<f64>() / map.len() as f64
}

fn shares(area: &Area) -> Vec<f32> {
    let alpha = area.alpha().unwrap();
    alpha.iter().map(|v| f32::from(*v) / 255.0).collect()
}

#[test]
fn a_coarse_answer_is_moved_onto_the_edges_of_the_picture() {
    let area = found(&EditParams::default(), |_| coarse(SIDE, SIDE, on_leaf)).unwrap();
    assert_eq!(area.of, AreaKind::Subject);
    assert_eq!((area.width, area.height), (1536, 1024));
    let fitted = wrong(1536, 1024, &shares(&area), on_leaf);
    let answer = coarse(SIDE, SIDE, on_leaf);
    let given = wrong(SIDE, SIDE, &answer.share, on_leaf);
    println!("fitted {fitted:.5}, as given {given:.5}");
    assert!(fitted < 0.4 * given, "{fitted} against {given}");
}

#[test]
fn the_model_sees_the_picture_upright_and_the_map_lies_on_it_as_stored() {
    let edits = EditParams {
        geometry: Module {
            enabled: true,
            params: Geometry {
                rotation: Rotation::Deg90,
                ..Geometry::default()
            },
        },
        ..EditParams::default()
    };
    // Turned clockwise, what was at (x, y) is at (1 - y, x).
    let turned = |x: f32, y: f32| on_leaf(y, 1.0 - x);
    let mut seen = None;
    let area = found(&edits, |shown| {
        let share: Vec<f32> = shown
            .rgb
            .as_chunks::<3>()
            .0
            .iter()
            .map(|[red, _, _]| f32::from(u8::from(*red > 150)))
            .collect();
        let (width, height) = (shown.width as usize, shown.height as usize);
        seen = Some((width, height, wrong(width, height, &share, turned)));
        coarse(SIDE, SIDE, turned)
    })
    .unwrap();
    let (width, height, off) = seen.unwrap();
    assert_eq!((width, height), (1024, 1536));
    assert!(off < 0.01, "the picture shown is off by {off}");
    assert_eq!((area.width, area.height), (1536, 1024));
    let off = wrong(1536, 1024, &shares(&area), on_leaf);
    assert!(off < 0.01, "{off}");
}

#[test]
fn a_dark_picture_is_shown_as_bright_as_it_was_made() {
    let shown = |ev: f32| {
        let edits = EditParams {
            tone: Module {
                enabled: true,
                params: Tone {
                    exposure_ev: ev,
                    ..Tone::default()
                },
            },
            ..EditParams::default()
        };
        let mut mean = 0;
        found(&edits, |shown| {
            mean = shown.rgb.iter().map(|v| u64::from(*v)).sum::<u64>() / shown.rgb.len() as u64;
            coarse(SIDE, SIDE, on_leaf)
        });
        mean
    };
    let (dark, bright) = (shown(-3.0), shown(0.0));
    assert!(bright > dark + 30, "{dark} and {bright}");
}

#[test]
fn an_answer_of_next_to_nothing_is_no_subject() {
    assert_eq!(
        found(&EditParams::default(), |_| coarse(SIDE, SIDE, |_, _| false)),
        None
    );
    let speck = |x: f32, y: f32| (x - 0.5).hypot(y - 0.5) < 0.01;
    assert_eq!(
        found(&EditParams::default(), |_| coarse(SIDE, SIDE, speck)),
        None
    );
    let bird = |x: f32, y: f32| (x - 0.5).hypot(y - 0.5) < 0.03;
    assert!(found(&EditParams::default(), |_| coarse(SIDE, SIDE, bird)).is_some());
}

#[test]
fn an_answer_too_faint_to_show_anywhere_is_no_subject() {
    for faint in [0.002, 0.05, 0.14, f32::NAN] {
        let answer = Found {
            width: SIDE,
            height: SIDE,
            share: vec![faint; SIDE * SIDE],
        };
        assert_eq!(found(&EditParams::default(), |_| answer), None, "{faint}");
    }
}

#[test]
fn a_model_that_fails_is_told_apart_from_one_that_finds_nothing() {
    let failed = find_subject(&leaf(), &EditParams::default(), |_| Err("no memory"));
    assert_eq!(failed, Err("no memory"));
}
