//! What a mask does to a picture, and that it stays on what it was put on.

mod common;

use common::Rng;
use crema_core::{
    Area, AreaKind, Brush, CropRect, EditParams, Enhance, Geometry, LinearGradient, LinearImage,
    Mask, MaskShape, Masks, Module, RadialGradient, Rotation, Stroke, Tone,
};
use crema_pipeline::{
    MOST_POINTS, OutputSpec, Place, Window, auto_adjust, render, render_linear, show_mask,
    takes_paint,
};

const GREY: f32 = 0.2;

fn on<T>(params: T) -> Module<T> {
    Module {
        enabled: true,
        params,
    }
}

fn grey(width: u32, height: u32) -> LinearImage {
    LinearImage::new(width, height, vec![[GREY; 3]; (width * height) as usize]).unwrap()
}

fn brighter(shape: MaskShape) -> Mask {
    Mask {
        tone: Tone {
            exposure_ev: 1.0,
            ..Tone::default()
        },
        ..Mask::new(shape)
    }
}

fn with(masks: Vec<Mask>) -> EditParams {
    EditParams {
        masks: on(Masks { list: masks }),
        ..EditParams::default()
    }
}

/// How much of a one stop brightening each pixel of a grey picture got.
fn weights(width: u32, height: u32, edits: &EditParams) -> Vec<f32> {
    render_linear(&grey(width, height), edits, OutputSpec::Full)
        .pixels
        .iter()
        .map(|p| p[0] / GREY - 1.0)
        .collect()
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

fn stroke(points: &[[f32; 2]], radius: f32) -> Stroke {
    Stroke {
        erase: false,
        radius,
        feather: 0.2,
        strength: 1.0,
        points: points.to_vec(),
    }
}

fn brush(strokes: Vec<Stroke>) -> MaskShape {
    MaskShape::Brush(Brush { strokes })
}

fn spot() -> MaskShape {
    MaskShape::Radial(RadialGradient {
        center: [0.3, 0.4],
        radius: [0.2, 0.1],
        angle_deg: 25.0,
        feather: 0.6,
    })
}

#[test]
fn a_linear_gradient_is_full_on_one_side_and_nothing_on_the_other() {
    let shape = MaskShape::Linear(LinearGradient {
        full: [0.5, 0.25],
        none: [0.5, 0.75],
    });
    let w = weights(10, 100, &with(vec![brighter(shape)]));
    let row = |y: usize| w[y * 10 + 5];
    assert!(near(row(0), 1.0) && near(row(24), 1.0));
    assert!((row(49) - 0.5).abs() < 0.03, "{}", row(49));
    assert!(near(row(76), 0.0) && near(row(99), 0.0));
    assert!((1..100).all(|y| row(y) <= row(y - 1) + 1e-6));
}

#[test]
fn an_ellipse_is_round_in_pixels_whatever_the_shape_of_the_picture() {
    let shape = MaskShape::Radial(RadialGradient {
        center: [0.5, 0.5],
        radius: [0.1, 0.1],
        angle_deg: 0.0,
        feather: 0.0,
    });
    let w = weights(200, 80, &with(vec![brighter(shape)]));
    let across = (0..200).filter(|x| w[40 * 200 + x] > 0.5).count();
    let down = (0..80).filter(|y| w[y * 200 + 100] > 0.5).count();
    assert!(
        across.abs_diff(40) <= 1 && down.abs_diff(40) <= 1,
        "{across} by {down}"
    );
}

/// The left half of a picture, on a map much smaller than it.
fn left_half() -> Area {
    let alpha: Vec<u8> = (0..20 * 10)
        .map(|at| if at % 20 < 10 { 255 } else { 0 })
        .collect();
    Area::new(AreaKind::Sky, 20, 10, &alpha).unwrap()
}

#[test]
fn an_area_applies_where_its_map_says_and_blends_between_its_places() {
    let w = weights(
        200,
        100,
        &with(vec![brighter(MaskShape::Area(left_half()))]),
    );
    for y in [0, 50, 99] {
        let row = &w[y * 200..][..200];
        assert!(row[..95].iter().all(|w| near(*w, 1.0)));
        assert!(row[105..].iter().all(|w| near(*w, 0.0)));
        assert!(
            (row[99] + row[100] - 1.0).abs() < 0.02,
            "{} {}",
            row[99],
            row[100]
        );
    }
}

#[test]
fn an_area_stays_on_its_part_of_a_picture_that_is_turned_and_cropped() {
    let mut edits = with(vec![brighter(MaskShape::Area(left_half()))]);
    edits.geometry = on(Geometry {
        rotation: Rotation::Deg90,
        crop: Some(CropRect {
            x: 0.0,
            y: 0.25,
            width: 1.0,
            height: 0.5,
        }),
        ..Geometry::default()
    });
    // Turned clockwise the left half is the upper one, and the crop keeps its lower half.
    let w = weights(200, 100, &edits);
    assert_eq!(w.len(), 100 * 100);
    let row = |y: usize| &w[y * 100..][..100];
    assert!(row(44).iter().all(|w| near(*w, 1.0)));
    assert!(row(56).iter().all(|w| near(*w, 0.0)));
}

#[test]
fn an_area_whose_map_is_damaged_changes_nothing() {
    let mut area = left_half();
    area.width = 21;
    for inverted in [false, true] {
        let mask = Mask {
            inverted,
            ..brighter(MaskShape::Area(area.clone()))
        };
        let w = weights(60, 40, &with(vec![mask]));
        assert!(w.iter().all(|w| *w == 0.0), "inverted {inverted}");
    }
}

#[test]
fn turning_an_ellipse_a_quarter_swaps_its_sides() {
    let ellipse = |radius, angle_deg| {
        weights(
            90,
            90,
            &with(vec![brighter(MaskShape::Radial(RadialGradient {
                center: [0.5, 0.5],
                radius,
                angle_deg,
                feather: 0.5,
            }))]),
        )
    };
    let (a, b) = (ellipse([0.4, 0.1], 90.0), ellipse([0.1, 0.4], 0.0));
    assert!(a.iter().zip(&b).all(|(a, b)| near(*a, *b)));
}

#[test]
fn inverting_a_mask_adjusts_everything_else() {
    let mask = brighter(spot());
    let inverted = Mask {
        inverted: true,
        ..mask.clone()
    };
    let a = weights(80, 60, &with(vec![mask]));
    let b = weights(80, 60, &with(vec![inverted]));
    assert!(a.iter().any(|w| *w > 0.99) && a.contains(&0.0));
    assert!(a.iter().zip(&b).all(|(a, b)| near(a + b, 1.0)));
}

#[test]
fn an_inverted_brush_without_paint_adjusts_the_whole_picture() {
    let mask = Mask {
        inverted: true,
        ..brighter(brush(Vec::new()))
    };
    assert!(
        weights(9, 7, &with(vec![mask]))
            .iter()
            .all(|w| near(*w, 1.0))
    );
}

#[test]
fn a_stroke_over_itself_adds_nothing_and_a_second_stroke_does() {
    let mut half = stroke(&[[0.2, 0.5], [0.8, 0.5]], 0.1);
    half.strength = 0.5;
    let mut back = half.clone();
    back.points.extend([[0.2, 0.5], [0.8, 0.5]]);
    let middle = |strokes| weights(100, 100, &with(vec![brighter(brush(strokes))]))[50 * 100 + 50];
    assert!(near(middle(vec![half.clone()]), 0.5));
    assert!(near(middle(vec![back]), 0.5));
    assert!(near(middle(vec![half.clone(), half]), 0.75));
}

#[test]
fn erasing_takes_paint_away_only_where_it_goes() {
    let paint = stroke(&[[0.1, 0.5], [0.9, 0.5]], 0.1);
    let eraser = Stroke {
        erase: true,
        ..stroke(&[[0.5, 0.5]], 0.1)
    };
    let w = weights(100, 100, &with(vec![brighter(brush(vec![paint, eraser]))]));
    assert!(near(w[50 * 100 + 50], 0.0));
    assert!(near(w[50 * 100 + 20], 1.0) && near(w[50 * 100 + 80], 1.0));
}

#[test]
fn a_click_paints_a_dot() {
    let w = weights(
        100,
        50,
        &with(vec![brighter(brush(vec![stroke(&[[0.5, 0.5]], 0.1)]))]),
    );
    let covered = w.iter().filter(|w| **w > 0.5).count() as f32;
    let expected = std::f32::consts::PI * 9.0f32.powi(2);
    assert!(
        (covered / expected - 1.0).abs() < 0.08,
        "{covered} against {expected}"
    );
}

#[test]
fn masks_follow_the_picture_through_crop_turn_and_straighten() {
    let (w, h) = (240, 160);
    let shapes = [
        spot(),
        MaskShape::Linear(LinearGradient {
            full: [0.2, 0.3],
            none: [0.7, 0.6],
        }),
        brush(vec![
            stroke(&[[0.2, 0.3], [0.5, 0.6], [0.8, 0.4]], 0.12),
            stroke(&[[0.6, 0.6]], 0.2),
        ]),
    ];
    let crop = Some(CropRect {
        x: 0.1,
        y: 0.2,
        width: 0.7,
        height: 0.6,
    });
    for shape in shapes {
        let masks = with(vec![brighter(shape)]).masks;
        let baked = render_linear(
            &grey(w, h),
            &EditParams {
                masks: masks.clone(),
                ..EditParams::default()
            },
            OutputSpec::Full,
        );
        for rotation in [
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg180,
            Rotation::Deg270,
        ] {
            for straighten_deg in [0.0, 7.0, -20.0] {
                for crop in [None, crop] {
                    let geometry = on(Geometry {
                        rotation,
                        straighten_deg,
                        crop,
                        ..Geometry::default()
                    });
                    let moved = EditParams {
                        geometry: geometry.clone(),
                        ..EditParams::default()
                    };
                    let expected = render_linear(&baked, &moved, OutputSpec::Full);
                    let edits = EditParams {
                        masks: masks.clone(),
                        ..moved
                    };
                    let got = render_linear(&grey(w, h), &edits, OutputSpec::Full);
                    let worst = got
                        .pixels
                        .iter()
                        .zip(&expected.pixels)
                        .map(|(a, b)| (a[0] - b[0]).abs() / GREY)
                        .fold(0.0, f32::max);
                    assert!(
                        worst < 0.04,
                        "{rotation:?} {straighten_deg} {crop:?}: off by {worst}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_smaller_render_shows_the_mask_in_the_same_place() {
    let edits = with(vec![
        brighter(spot()),
        brighter(brush(vec![stroke(&[[0.5, 0.8], [0.9, 0.2]], 0.1)])),
    ]);
    let full = render_linear(&grey(400, 300), &edits, OutputSpec::Full);
    let shrunk = render_linear(&full, &EditParams::default(), OutputSpec::LongEdge(100));
    let small = render_linear(&grey(400, 300), &edits, OutputSpec::LongEdge(100));
    let worst = small
        .pixels
        .iter()
        .zip(&shrunk.pixels)
        .map(|(a, b)| (a[0] - b[0]).abs() / GREY)
        .fold(0.0, f32::max);
    assert!(worst < 0.1, "off by {worst}");
}

#[test]
fn masks_apply_in_order_each_on_top_of_the_last() {
    let mono = Mask {
        enhance: Enhance {
            saturation: -1.0,
            ..Enhance::default()
        },
        inverted: true,
        ..Mask::new(brush(Vec::new()))
    };
    let two = with(vec![
        Mask {
            inverted: true,
            ..brighter(brush(Vec::new()))
        },
        mono,
    ]);
    let src = LinearImage::new(1, 1, vec![[0.1, 0.2, 0.3]]).unwrap();
    let [r, g, b] = render_linear(&src, &two, OutputSpec::Full).pixels[0];
    let luma = 2.0 * (0.2126 * 0.1 + 0.7152 * 0.2 + 0.0722 * 0.3);
    assert!(
        [r, g, b].iter().all(|v| (v - luma).abs() < 1e-3),
        "{r} {g} {b}"
    );
}

#[test]
fn a_mask_that_is_off_or_changes_nothing_leaves_every_pixel_alone() {
    let mut rng = Rng::new(3);
    let src = common::noise_image(&mut rng, 40, 30);
    let off = Mask {
        enabled: false,
        ..brighter(spot())
    };
    let plain = render_linear(&src, &EditParams::default(), OutputSpec::Full);
    for mask in [off, Mask::new(spot())] {
        assert_eq!(
            render_linear(&src, &with(vec![mask]), OutputSpec::Full),
            plain
        );
    }
}

#[test]
fn shapes_no_picture_could_have_do_nothing() {
    let broken = [
        MaskShape::Linear(LinearGradient {
            full: [0.5, 0.5],
            none: [0.5, 0.5],
        }),
        MaskShape::Linear(LinearGradient {
            full: [f32::NAN, 0.5],
            none: [0.5, 0.0],
        }),
        MaskShape::Radial(RadialGradient {
            center: [0.5, 0.5],
            radius: [f32::INFINITY, 0.1],
            angle_deg: 0.0,
            feather: 0.5,
        }),
        brush(vec![stroke(&[], 0.2)]),
        brush(vec![stroke(&[[0.5, 0.5]], -1.0)]),
        brush(vec![stroke(&[[0.5, f32::NAN], [0.1, 0.1]], 0.2)]),
    ];
    for shape in broken {
        let w = weights(20, 20, &with(vec![brighter(shape.clone())]));
        assert!(w.iter().all(|w| *w == 0.0), "{shape:?}");
    }
}

#[test]
fn masks_and_paint_past_the_limits_are_ignored_not_rendered() {
    let everywhere = Mask {
        inverted: true,
        ..brighter(brush(Vec::new()))
    };
    let w = weights(2, 2, &with(vec![everywhere; Masks::MOST + 5]));
    let gain = (Masks::MOST as f32).exp2();
    assert!(((w[0] + 1.0) / gain - 1.0).abs() < 1e-3, "{}", w[0]);

    let mut long = stroke(&vec![[0.1, 0.1]; MOST_POINTS], 0.05);
    long.points.push([0.9, 0.9]);
    let w = weights(50, 50, &with(vec![brighter(brush(vec![long]))]));
    assert!(near(w[5 * 50 + 5], 1.0) && near(w[45 * 50 + 45], 0.0));
}

/// A brush as wide as they come dragged from side to side `points` times.
fn scribble(points: usize) -> MaskShape {
    let ends = [[0.0, 0.1], [1.0, 0.1]];
    let points: Vec<[f32; 2]> = ends.into_iter().cycle().take(points).collect();
    brush(vec![stroke(&points, 4.0)])
}

#[test]
fn paint_that_covers_the_picture_too_many_times_is_ignored_in_every_mask_after_it() {
    let dab = || brush(vec![stroke(&[[0.5, 0.5]], 0.1)]);
    let darker = |shape| {
        let mut mask = brighter(shape);
        mask.tone.exposure_ev = 0.0;
        mask
    };
    let painted = |points: usize| {
        let edits = with(vec![darker(scribble(points)), brighter(dab())]);
        (weights(40, 40, &edits)[20 * 40 + 20], edits)
    };
    let (shown, edits) = painted(900);
    assert!(near(shown, 1.0));
    assert!(takes_paint(&edits.masks.params, 1, (40, 40)));
    let (shown, edits) = painted(1100);
    assert!(near(shown, 0.0));
    assert!(!takes_paint(&edits.masks.params, 1, (40, 40)));
    assert!(!takes_paint(&edits.masks.params, 0, (40, 40)));
}

#[test]
fn a_crop_does_not_change_which_paint_is_shown() {
    let mut edits = with(vec![
        brighter(scribble(1100)),
        brighter(brush(vec![stroke(&[[0.5, 0.5]], 0.05)])),
    ]);
    edits.masks.params.list[0].tone.exposure_ev = 0.0;
    edits.geometry = on(Geometry {
        crop: Some(CropRect {
            x: 0.45,
            y: 0.45,
            width: 0.1,
            height: 0.1,
        }),
        ..Geometry::default()
    });
    assert!(weights(200, 200, &edits).iter().all(|w| near(*w, 0.0)));
    edits.masks.params.list.remove(0);
    assert!(weights(200, 200, &edits).iter().any(|w| near(*w, 1.0)));
}

#[test]
fn a_brush_mask_takes_paint_until_it_holds_the_most_points() {
    let held = |points: usize| Masks {
        list: vec![brighter(brush(vec![stroke(
            &vec![[0.1, 0.1]; points],
            0.01,
        )]))],
    };
    assert!(takes_paint(&held(MOST_POINTS - 1), 0, (300, 200)));
    assert!(!takes_paint(&held(MOST_POINTS), 0, (300, 200)));
    assert!(!takes_paint(&held(1), 1, (300, 200)));
}

#[test]
fn place_finds_the_same_point_both_ways() {
    let edits = EditParams {
        geometry: on(Geometry {
            rotation: Rotation::Deg90,
            straighten_deg: 12.0,
            crop: Some(CropRect {
                x: 0.2,
                y: 0.1,
                width: 0.5,
                height: 0.7,
            }),
            ..Geometry::default()
        }),
        ..EditParams::default()
    };
    let place = Place::new((600, 400), &edits, (333, 512)).unwrap();
    for at in [[0.0, 0.0], [333.0, 512.0], [100.5, 20.25]] {
        let back = place.frame_at(place.source_at(at));
        assert!((back[0] - at[0]).abs() < 1e-6 && (back[1] - at[1]).abs() < 1e-6);
    }
    let upright = Place::new((600, 400), &EditParams::default(), (300, 200)).unwrap();
    assert_eq!(upright.source_at([150.0, 50.0]), [0.5, 0.25]);
    assert!((upright.pixels_per_long_side() - 300.0).abs() < 1e-6);
    assert_eq!(Place::new((0, 4), &edits, (1, 1)), None);
}

#[test]
fn showing_a_mask_tints_only_what_it_covers_and_keeps_the_histogram() {
    let src = grey(80, 60);
    let edits = with(vec![Mask::new(spot())]);
    let plain = render(&src, &edits, OutputSpec::Full);
    let mut shown = plain.clone();
    show_mask(
        &mut shown,
        (80, 60),
        &edits,
        0,
        (80, 60),
        Window::whole(80, 60),
    );
    let at = |out: &crema_pipeline::RenderOutput, x: usize, y: usize| {
        let i = (y * 80 + x) * 4;
        [out.rgba8[i], out.rgba8[i + 1], out.rgba8[i + 2]]
    };
    let [r, g, _] = at(&shown, 24, 24);
    assert!(r > g + 60, "{r} {g}");
    assert_eq!(at(&shown, 75, 55), at(&plain, 75, 55));
    assert_eq!(shown.histogram, plain.histogram);

    let mut other = plain.clone();
    show_mask(
        &mut other,
        (80, 60),
        &edits,
        7,
        (80, 60),
        Window::whole(80, 60),
    );
    assert_eq!(other.rgba8, plain.rgba8, "there is no eighth mask");
}

#[test]
fn auto_judges_the_picture_without_its_masks() {
    let mut rng = Rng::new(11);
    let src = common::noise_image(&mut rng, 64, 48);
    let dark = Mask {
        tone: Tone {
            exposure_ev: -4.0,
            ..Tone::default()
        },
        ..Mask::new(spot())
    };
    assert_eq!(
        auto_adjust(&src, &with(vec![dark])),
        auto_adjust(&src, &EditParams::default())
    );
}
