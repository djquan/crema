//! Spot removal, against pictures whose clean version is known.

mod common;

use common::Rng;
use crema_core::{CropRect, EditParams, Geometry, LinearImage, Module, Rotation, Spot, Spots};
use crema_pipeline::{
    OutputSpec, Part, Pyramid, Window, export16, render, render_linear, render_part, render16,
    source_window,
};

type Pixel = [f32; 3];

fn picture(w: u32, h: u32, mut at: impl FnMut(f32, f32) -> Pixel) -> LinearImage {
    let pixels = (0..w * h)
        .map(|i| at((i % w) as f32 + 0.5, (i / w) as f32 + 0.5))
        .collect();
    LinearImage::new(w, h, pixels).unwrap()
}

/// A sky: brighter toward the horizon, bluer above, a little darker to the left.
fn sky(x: f32, y: f32) -> Pixel {
    let glow = 0.25 + 0.0015 * y + 0.0004 * x + 0.000002 * x * y;
    [glow * 0.7, glow * 0.85, glow * 1.1]
}

/// `image` with a dark disc of `radius` pixels at each place.
fn dusty(image: &LinearImage, radius: f32, places: &[(f32, f32)]) -> LinearImage {
    let w = image.width;
    let mut out = image.clone();
    for (i, p) in out.pixels.iter_mut().enumerate() {
        let (x, y) = ((i as u32 % w) as f32 + 0.5, (i as u32 / w) as f32 + 0.5);
        if places.iter().any(|c| (x - c.0).hypot(y - c.1) < radius) {
            *p = p.map(|v| v * 0.4);
        }
    }
    out
}

fn spot(image: &LinearImage, at: (f32, f32), from: (f32, f32), radius: f32) -> Spot {
    let (w, h) = (image.width as f32, image.height as f32);
    Spot {
        at: [at.0 / w, at.1 / h],
        from: Some([from.0 / w, from.1 / h]),
        radius: radius / w.max(h),
    }
}

fn without(spots: Vec<Spot>) -> EditParams {
    EditParams {
        spots: Module {
            enabled: true,
            params: Spots { list: spots },
        },
        ..EditParams::default()
    }
}

fn healed(image: &LinearImage, spots: Vec<Spot>) -> LinearImage {
    render_linear(image, &without(spots), OutputSpec::Full)
}

/// The largest difference between two pictures, as a share of the first's value.
fn worst(a: &LinearImage, b: &LinearImage) -> f32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    a.pixels
        .iter()
        .zip(&b.pixels)
        .flat_map(|(a, b)| (0..3).map(move |c| ((a[c] - b[c]) / a[c].max(0.01)).abs()))
        .fold(0.0, f32::max)
}

#[test]
fn dust_on_a_sky_leaves_no_trace_wherever_its_cover_comes_from() {
    let clean = picture(300, 200, sky);
    let dust = dusty(&clean, 7.0, &[(120.0, 90.0)]);
    assert!(worst(&clean, &dust) > 0.5);
    for from in [(150.0, 90.0), (120.0, 160.0), (40.0, 30.0), (260.0, 170.0)] {
        let after = healed(&dust, vec![spot(&dust, (120.0, 90.0), from, 9.0)]);
        let left = worst(&clean, &after);
        assert!(
            left < 0.004,
            "{left} of the dust is left, covered from {from:?}"
        );
    }
}

#[test]
fn dust_at_an_edge_and_in_a_corner_comes_out_too() {
    let clean = picture(300, 200, sky);
    for at in [
        (0.5, 100.0),
        (299.0, 60.0),
        (150.0, 1.0),
        (2.0, 2.0),
        (298.0, 198.0),
    ] {
        let dust = dusty(&clean, 7.0, &[at]);
        let after = healed(&dust, vec![spot(&dust, at, (150.0, 100.0), 9.0)]);
        let left = worst(&clean, &after);
        assert!(left < 0.01, "{left} of the dust at {at:?} is left");
    }
}

#[test]
fn only_the_spot_and_its_edge_change() {
    let mut rng = Rng::new(3);
    let image = picture(120, 90, |_, _| std::array::from_fn(|_| rng.range(0.1, 0.9)));
    let after = healed(&image, vec![spot(&image, (50.0, 40.0), (90.0, 40.0), 8.0)]);
    let mut changed = 0;
    for (i, (a, b)) in image.pixels.iter().zip(&after.pixels).enumerate() {
        let (x, y) = ((i % 120) as f32 + 0.5, (i / 120) as f32 + 0.5);
        if (x - 50.0).hypot(y - 40.0) >= 10.0 {
            assert_eq!(a, b, "({x}, {y}) changed");
        } else {
            changed += usize::from(a != b);
        }
    }
    assert!(changed > 280, "only {changed} pixels changed");
}

#[test]
fn a_spot_keeps_the_texture_of_its_source() {
    let mut rng = Rng::new(4);
    let grain: Vec<f32> = (0..200 * 200).map(|_| rng.range(0.9, 1.1)).collect();
    let image = picture(200, 200, |x, y| {
        sky(x, y).map(|v| v * grain[y as usize * 200 + x as usize])
    });
    let dust = dusty(&image, 12.0, &[(100.0, 100.0)]);
    let after = healed(
        &dust,
        vec![spot(&dust, (100.0, 100.0), (145.0, 100.0), 15.0)],
    );
    let roughness = |image: &LinearImage| {
        let mut sum = 0.0;
        for y in 92..108 {
            for x in 92..108 {
                let at = |x: usize| image.pixels[y * 200 + x][1];
                sum += (at(x) - at(x + 1)).abs();
            }
        }
        sum
    };
    let ratio = roughness(&after) / roughness(&image);
    assert!((0.85..1.15).contains(&ratio), "{ratio} times the grain");
}

#[test]
fn a_later_spot_sees_what_an_earlier_one_left() {
    let clean = picture(300, 200, sky);
    let dust = dusty(&clean, 7.0, &[(100.0, 100.0), (140.0, 100.0)]);
    // The second is covered from the place of the first.
    let first = spot(&dust, (100.0, 100.0), (60.0, 100.0), 9.0);
    let second = spot(&dust, (140.0, 100.0), (100.0, 100.0), 9.0);
    let good = worst(&clean, &healed(&dust, vec![first, second]));
    assert!(good < 0.004, "{good} is left");
    assert!(worst(&clean, &healed(&dust, vec![second, first])) > 0.3);
}

#[test]
fn a_spot_stays_on_its_place_through_crop_turn_and_straighten() {
    let clean = picture(300, 200, sky);
    let dust = dusty(&clean, 6.0, &[(170.0, 110.0)]);
    let mut edits = without(vec![spot(&dust, (170.0, 110.0), (140.0, 90.0), 9.0)]);
    edits.geometry = Module {
        enabled: true,
        params: Geometry {
            rotation: Rotation::Deg90,
            straighten_deg: 7.0,
            crop: Some(CropRect {
                x: 0.2,
                y: 0.2,
                width: 0.6,
                height: 0.6,
            }),
            ..Geometry::default()
        },
    };
    let mut plain = edits.clone();
    plain.spots = Module::default();
    for spec in [OutputSpec::Full, OutputSpec::LongEdge(90)] {
        let want = render_linear(&clean, &plain, spec);
        assert!(worst(&want, &render_linear(&dust, &plain, spec)) > 0.3);
        let left = worst(&want, &render_linear(&dust, &edits, spec));
        assert!(left < 0.01, "{left} of the dust is left at {spec:?}");
    }
}

#[test]
fn a_shrunk_picture_loses_its_spots_as_the_whole_one_does() {
    let clean = picture(1200, 800, sky);
    let dust = dusty(&clean, 14.0, &[(500.0, 400.0), (900.0, 200.0)]);
    let spots = vec![
        spot(&dust, (500.0, 400.0), (560.0, 430.0), 20.0),
        spot(&dust, (900.0, 200.0), (850.0, 240.0), 20.0),
    ];
    let pyramid = Pyramid::build(dust);
    for level in pyramid.levels() {
        let want = render_linear(
            &clean,
            &EditParams::default(),
            OutputSpec::Exact {
                width: level.width,
                height: level.height,
            },
        );
        let left = worst(&want, &healed(level, spots.clone()));
        assert!(left < 0.01, "{left} is left at {} wide", level.width);
    }
}

#[test]
fn a_scene_brighter_than_white_and_a_black_one_stay_finite() {
    for value in [0.0, -0.01, 40.0] {
        let image = picture(60, 60, |_, _| [value; 3]);
        let after = healed(&image, vec![spot(&image, (30.0, 30.0), (45.0, 30.0), 6.0)]);
        for p in &after.pixels {
            assert!(
                p.iter()
                    .all(|v| (v - value).abs() <= 1e-4 * value.abs().max(1.0))
            );
        }
    }
}

#[test]
fn a_spot_no_tool_makes_does_nothing() {
    let image = picture(120, 80, sky);
    let good = Spot {
        at: [0.5, 0.5],
        from: Some([0.7, 0.5]),
        radius: 0.05,
    };
    for bad in [
        Spot {
            radius: 0.0,
            ..good
        },
        Spot {
            radius: -0.05,
            ..good
        },
        Spot {
            radius: 0.4,
            ..good
        },
        Spot {
            radius: f32::NAN,
            ..good
        },
        Spot {
            radius: f32::INFINITY,
            ..good
        },
        Spot {
            at: [f32::NAN, 0.5],
            ..good
        },
        Spot {
            at: [1.2, 0.5],
            ..good
        },
        Spot {
            from: Some([0.5, -0.1]),
            ..good
        },
        Spot {
            from: Some([f32::INFINITY, 0.5]),
            ..good
        },
    ] {
        let after = healed(&image, vec![bad]);
        assert!(after.pixels == image.pixels, "{bad:?} changed the picture");
    }
}

#[test]
fn a_picture_a_few_pixels_big_survives_spots() {
    for (w, h) in [(1, 1), (2, 1), (1, 9), (5, 4)] {
        let image = picture(w, h, |_, _| [0.5; 3]);
        for radius in [0.0005, 0.03, 0.1] {
            let at = [0.4, 0.6];
            let from = image_source(&image, at, radius);
            let after = healed(
                &image,
                vec![Spot {
                    at,
                    from: Some(from),
                    radius,
                }],
            );
            assert!(
                after
                    .pixels
                    .iter()
                    .flatten()
                    .all(|v| (v - 0.5).abs() < 1e-5)
            );
        }
    }
}

#[test]
fn spots_past_the_most_are_kept_and_do_nothing() {
    let clean = picture(300, 200, sky);
    let dust = dusty(&clean, 7.0, &[(120.0, 90.0)]);
    let last = spot(&dust, (120.0, 90.0), (160.0, 90.0), 9.0);
    let elsewhere = spot(&dust, (30.0, 30.0), (60.0, 30.0), 4.0);
    let mut list = vec![elsewhere; Spots::MOST];
    list.push(last);
    assert!(worst(&clean, &healed(&dust, list.clone())) > 0.5);
    list.remove(0);
    assert!(worst(&clean, &healed(&dust, list)) < 0.01);
}

fn image_source(image: &LinearImage, at: [f32; 2], radius: f32) -> [f32; 2] {
    Pyramid::build(image.clone()).source_for(at, radius)
}

/// Where Crema would cover a spot of `radius` pixels from, in pixels.
fn chosen(image: &LinearImage, at: (f32, f32), radius: f32) -> (f32, f32) {
    let (w, h) = (image.width as f32, image.height as f32);
    let from = image_source(image, [at.0 / w, at.1 / h], radius / w.max(h));
    (from[0] * w, from[1] * h)
}

#[test]
fn the_source_crema_chooses_is_clean_inside_the_picture_and_apart_from_the_spot() {
    let mut rng = Rng::new(9);
    let clean = picture(900, 600, sky);
    for _ in 0..40 {
        let at = (rng.range(5.0, 895.0), rng.range(5.0, 595.0));
        let others: Vec<(f32, f32)> = (0..12)
            .map(|_| (rng.range(5.0, 895.0), rng.range(5.0, 595.0)))
            .filter(|p| (p.0 - at.0).hypot(p.1 - at.1) > 30.0)
            .collect();
        let dust = dusty(&clean, 10.0, &[&others[..], &[at]].concat());
        let from = chosen(&dust, at, 13.0);
        assert!((0.0..900.0).contains(&from.0) && (0.0..600.0).contains(&from.1));
        assert!(
            (from.0 - at.0).hypot(from.1 - at.1) > 26.0,
            "{from:?} touches {at:?}"
        );
        for other in &others {
            let near = (from.0 - other.0).hypot(from.1 - other.1);
            assert!(near > 20.0, "{from:?} takes in the dust at {other:?}");
        }
    }
}

#[test]
fn something_smaller_than_the_spot_is_not_copied_over_it() {
    let clean = picture(900, 600, sky);
    let mut rng = Rng::new(10);
    let at = (450.0, 300.0);
    // Dots so close together that few clean places are left.
    let dots: Vec<(f32, f32)> = (0..70)
        .map(|_| (rng.range(330.0, 570.0), rng.range(180.0, 420.0)))
        .filter(|p| (p.0 - at.0).hypot(p.1 - at.1) > 30.0)
        .collect();
    let from = chosen(&dusty(&clean, 3.0, &dots), at, 13.0);
    for dot in &dots {
        let near = (from.0 - dot.0).hypot(from.1 - dot.1);
        assert!(near > 14.0, "{from:?} takes in the dot at {dot:?}");
    }
}

#[test]
fn a_spot_on_an_edge_at_any_angle_leaves_no_step_in_it() {
    for (radius, size) in [(13.0, 1.0), (40.0, 2.0)] {
        let (w, h) = ((450.0 * size) as u32, (400.0 * size) as u32);
        let at = (w as f32 / 2.0, h as f32 / 2.0);
        for tenths in (0..1800).step_by(75) {
            let (sin, cos) = (tenths as f32 / 10.0).to_radians().sin_cos();
            let clean = picture(w, h, |x, y| {
                // An edge about two pixels wide, as a lens draws it.
                let side = (x - at.0) * sin - (y - at.1) * cos;
                let light = (0.5 + side / 2.0).clamp(0.0, 1.0);
                [0.1 + 0.5 * light, 0.15 + 0.55 * light, 0.05 + 0.85 * light]
            });
            let dust = dusty(&clean, radius - 3.0, &[at]);
            let from = chosen(&dust, at, radius);
            let healed = healed(&dust, vec![spot(&dust, at, from, radius)]);
            let step = clean
                .pixels
                .iter()
                .zip(&healed.pixels)
                .map(|(a, b)| f64::from(a[1] - b[1]).powi(2))
                .sum::<f64>();
            // The root mean square over the length of the edge that was covered.
            let off = (step / f64::from(2.0 * radius)).sqrt();
            assert!(
                off < 0.4,
                "{off} at {} degrees, radius {radius}",
                tenths / 10
            );
        }
    }
}

#[test]
fn a_spot_whose_source_is_left_open_gets_the_one_crema_chooses() {
    let clean = picture(900, 600, sky);
    let places = [(200.0, 300.0), (640.0, 210.0)];
    let dust = dusty(&clean, 7.0, &places);
    let open = without(
        places
            .map(|at| Spot {
                from: None,
                ..spot(&dust, at, at, 10.0)
            })
            .to_vec(),
    );
    let chosen = Pyramid::build(dust.clone())
        .sourced(&open)
        .expect("two are open");
    assert!(chosen.spots.params.list.iter().all(|s| s.from.is_some()));
    assert_eq!(Pyramid::build(dust.clone()).sourced(&chosen), None);

    let full = OutputSpec::Full;
    let left = render_linear(&dust, &open, full);
    assert_eq!(left.pixels, render_linear(&dust, &chosen, full).pixels);
    assert!(worst(&clean, &left) < 0.02);
    let exported = export16(dust.clone(), &open, full);
    assert_eq!(exported.rgb16, render16(&dust, &chosen, full).rgb16);
}

#[test]
fn a_window_sees_a_spot_whose_source_an_earlier_one_far_outside_it_covers() {
    let clean = picture(900, 600, sky);
    let (first, second) = ((700.0, 100.0), (150.0, 450.0));
    let dust = dusty(&clean, 8.0, &[first, second]);
    let edits = without(vec![
        spot(&dust, first, (760.0, 160.0), 11.0),
        spot(&dust, second, first, 11.0),
    ]);
    let whole = render(&dust, &edits, OutputSpec::Full);
    let window = Window {
        x: 100,
        y: 400,
        width: 100,
        height: 100,
    };
    let needed = source_window((900, 600), &edits, (900, 600), window);
    let read = LinearImage::new(
        needed.width,
        needed.height,
        (needed.y..needed.y + needed.height)
            .flat_map(|y| (needed.x..needed.x + needed.width).map(move |x| (x, y)))
            .map(|(x, y)| dust.pixels[(y * 900 + x) as usize])
            .collect(),
    )
    .unwrap();
    let part = Part {
        image: &read,
        cleaned: None,
        rect: needed,
        size: (900, 600),
    };
    let part = render_part(part, &edits, (900, 600), window, false);
    for (y, row) in part.rgba8.chunks(400).enumerate() {
        let start = ((400 + y) * 900 + 100) * 4;
        assert_eq!(row, &whole.rgba8[start..start + 400], "row {y}");
    }
}

#[test]
fn a_large_spot_in_a_corner_still_gets_a_source_a_render_accepts() {
    let clean = picture(300, 200, sky);
    for at in [(1.0, 1.0), (299.0, 199.0), (150.0, 100.0)] {
        let dust = dusty(&clean, 25.0, &[at]);
        let from = chosen(&dust, at, 30.0);
        let left = worst(&clean, &healed(&dust, vec![spot(&dust, at, from, 30.0)]));
        assert!(left < 0.05, "{left} of the spot at {at:?} is left");
    }
}
