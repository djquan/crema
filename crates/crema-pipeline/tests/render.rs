mod common;

use common::{Rng, exact_srgb, noise_image};
use crema_core::{
    Area, AreaKind, BaseLook, BlackWhite, Brush, CropRect, Curve, CurvePoint, Curves, Detail,
    EditParams, Enhance, Geometry, Hsl, HslBand, Lens, Levels, LinearGradient, LinearImage, Mask,
    MaskShape, Masks, Module, Noise, RadialGradient, Referred, Rotation, SplitToning, Spot, Spots,
    Stroke, Tone, Vignette, WhiteBalance,
};
use crema_pipeline::{
    CLEAN_REACH, Kernel, NoiseProfile, OutputSpec, Part, Pyramid, RenderOutput, Window,
    auto_white_balance, base_look, clean, clean_part, curve_values, export16, frame_size,
    neutral_white_balance, render, render_linear, render_part, render16, source_window,
};

fn on<T>(params: T) -> Module<T> {
    Module {
        enabled: true,
        params,
    }
}

/// `window` of `src` as the viewer renders it, from a cleaned copy it already holds.
fn render_window(
    src: &LinearImage,
    edits: &EditParams,
    frame: (u32, u32),
    window: Window,
    mark_clipping: bool,
) -> RenderOutput {
    let part = Part {
        cleaned: Some(&clean(src)),
        ..Part::whole(src)
    };
    render_part(part, edits, frame, window, mark_clipping)
}

fn flat(width: u32, height: u32, p: [f32; 3]) -> LinearImage {
    LinearImage::new(width, height, vec![p; (width * height) as usize]).unwrap()
}

fn row(pixels: Vec<[f32; 3]>) -> LinearImage {
    LinearImage::new(pixels.len() as u32, 1, pixels).unwrap()
}

fn one(src: [f32; 3], edits: &EditParams) -> [f32; 3] {
    render_linear(&row(vec![src]), edits, OutputSpec::Full).pixels[0]
}

fn luma(p: [f32; 3]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

fn grey_ramp(n: usize, max: f32) -> LinearImage {
    row((0..n)
        .map(|i| [max * i as f32 / (n - 1) as f32; 3])
        .collect())
}

fn random_curve(rng: &mut Rng) -> Curve {
    let n = 2 + rng.below(5) as usize;
    let mut xs: Vec<f32> = (0..n).map(|_| rng.unit()).collect();
    let mut ys: Vec<f32> = (0..n).map(|_| rng.unit()).collect();
    xs.sort_by(f32::total_cmp);
    ys.sort_by(f32::total_cmp);
    Curve {
        points: xs
            .into_iter()
            .zip(ys)
            .map(|(x, y)| CurvePoint { x, y })
            .collect(),
    }
}

/// Every module enabled with arbitrary in-range or wildly out-of-range values.
/// `edits` as the viewer gives them to a render of a part.
fn sourced(src: &LinearImage, edits: EditParams) -> EditParams {
    let filled = Pyramid::build(src.clone()).sourced(&edits);
    filled.unwrap_or(edits)
}

fn random_edits(rng: &mut Rng) -> EditParams {
    let wild = |rng: &mut Rng, lo: f32, hi: f32| {
        if rng.chance(0.05) {
            [f32::NAN, f32::INFINITY, -1e9, 1e9][rng.below(4) as usize]
        } else {
            rng.range(lo, hi)
        }
    };
    let rotation = [
        Rotation::Deg0,
        Rotation::Deg90,
        Rotation::Deg180,
        Rotation::Deg270,
    ][rng.below(4) as usize];
    let crop = rng.chance(0.5).then(|| CropRect {
        x: wild(rng, -0.2, 1.0),
        y: wild(rng, -0.2, 1.0),
        width: wild(rng, 0.0, 1.2),
        height: wild(rng, 0.0, 1.2),
    });
    let mut edits = EditParams {
        geometry: on(Geometry {
            rotation,
            straighten_deg: if rng.chance(0.5) {
                wild(rng, -50.0, 50.0)
            } else {
                0.0
            },
            crop,
            ..Geometry::default()
        }),
        lens: Lens::default(),
        white_balance: on(WhiteBalance {
            temperature_k: wild(rng, 1000.0, 30000.0),
            tint: wild(rng, -1.5, 1.5),
        }),
        tone: on(Tone {
            exposure_ev: wild(rng, -6.0, 6.0),
            highlights: wild(rng, -1.2, 1.2),
            shadows: wild(rng, -1.2, 1.2),
            midtones: wild(rng, -1.2, 1.2),
            recovery: wild(rng, -0.2, 1.2),
        }),
        enhance: on(Enhance {
            deepen: wild(rng, -0.2, 1.2),
            lighten: wild(rng, -0.2, 1.2),
            contrast: wild(rng, -1.2, 1.2),
            saturation: wild(rng, -1.2, 1.2),
            vibrancy: wild(rng, -1.2, 1.2),
        }),
        noise: on(Noise {
            grain: wild(rng, -0.2, 1.2),
            color: wild(rng, -0.2, 1.2),
        }),
        spots: on(Spots {
            list: (0..rng.below(5))
                .map(|_| Spot {
                    at: [wild(rng, -0.05, 1.05), wild(rng, -0.05, 1.05)],
                    from: (rng.unit() < 0.8)
                        .then(|| [wild(rng, -0.05, 1.05), wild(rng, -0.05, 1.05)]),
                    radius: wild(rng, 0.0, 0.11),
                })
                .collect(),
        }),
        detail: on(Detail {
            clarity: wild(rng, -1.2, 1.2),
            sharpen: wild(rng, -0.2, 1.2),
        }),
        levels: on(Levels {
            black: wild(rng, -0.1, 1.0),
            white: wild(rng, 0.0, 1.1),
            gamma: wild(rng, 0.0, 12.0),
        }),
        curves: on(Curves {
            rgb: random_curve(rng),
            red: random_curve(rng),
            green: random_curve(rng),
            blue: random_curve(rng),
        }),
        hsl: on(Hsl {
            bands: std::array::from_fn(|_| HslBand {
                hue: wild(rng, -1.2, 1.2),
                saturation: wild(rng, -1.2, 1.2),
                luminance: wild(rng, -1.2, 1.2),
                range: wild(rng, -0.5, 2.5),
            }),
        }),
        black_white: on(BlackWhite {
            mix: std::array::from_fn(|_| wild(rng, -1.2, 1.2)),
        }),
        split_toning: on(SplitToning {
            highlight_hue: wild(rng, -400.0, 400.0),
            highlight_saturation: wild(rng, -0.2, 1.2),
            shadow_hue: wild(rng, -400.0, 400.0),
            shadow_saturation: wild(rng, -0.2, 1.2),
            balance: wild(rng, -1.2, 1.2),
        }),
        vignette: on(Vignette {
            amount: wild(rng, -1.2, 1.2),
            midpoint: wild(rng, -0.2, 1.2),
            roundness: wild(rng, -0.2, 1.2),
            feather: wild(rng, -0.2, 1.2),
        }),
        masks: on(Masks {
            list: (0..rng.below(4)).map(|_| random_mask(rng)).collect(),
        }),
    };
    if rng.chance(0.2) {
        edits.black_white.enabled = false;
    }
    edits
}

fn random_mask(rng: &mut Rng) -> Mask {
    let wild = |rng: &mut Rng, lo: f32, hi: f32| {
        if rng.chance(0.02) {
            [f32::NAN, f32::INFINITY, -1e9, 1e9][rng.below(4) as usize]
        } else {
            rng.range(lo, hi)
        }
    };
    let point = |rng: &mut Rng| [wild(rng, -0.2, 1.2), wild(rng, -0.2, 1.2)];
    let shape = match rng.below(4) {
        0 => MaskShape::Linear(LinearGradient {
            full: point(rng),
            none: point(rng),
        }),
        1 => MaskShape::Radial(RadialGradient {
            center: point(rng),
            radius: [wild(rng, 0.0, 0.8), wild(rng, 0.0, 0.8)],
            angle_deg: wild(rng, -400.0, 400.0),
            feather: wild(rng, -0.2, 1.2),
        }),
        2 => {
            let (w, h) = (1 + rng.below(9), 1 + rng.below(9));
            let alpha: Vec<u8> = (0..w * h).map(|_| rng.below(256) as u8).collect();
            MaskShape::Area(Area::new(AreaKind::Sky, w, h, &alpha).unwrap())
        }
        _ => MaskShape::Brush(Brush {
            strokes: (0..rng.below(4))
                .map(|_| Stroke {
                    erase: rng.chance(0.3),
                    radius: wild(rng, -0.05, 0.4),
                    feather: wild(rng, -0.2, 1.2),
                    strength: wild(rng, -0.2, 1.2),
                    points: (0..rng.below(6)).map(|_| point(rng)).collect(),
                })
                .collect(),
        }),
    };
    Mask {
        enabled: rng.chance(0.9),
        inverted: rng.chance(0.3),
        white_balance: WhiteBalance {
            temperature_k: wild(rng, 1000.0, 30000.0),
            tint: wild(rng, -1.5, 1.5),
        },
        tone: Tone {
            exposure_ev: wild(rng, -6.0, 6.0),
            shadows: wild(rng, -1.2, 1.2),
            ..Tone::default()
        },
        enhance: Enhance {
            contrast: wild(rng, -1.2, 1.2),
            saturation: wild(rng, -1.2, 1.2),
            ..Enhance::default()
        },
        ..Mask::new(shape)
    }
}

/// Looks to anchor scene-referred renders on: the default and one unlike it, so no test
/// passes only because the default happens to be gentle.
fn looks() -> [BaseLook; 2] {
    [
        BaseLook::default(),
        BaseLook::new(1.5, 1.7, 1.2, 1.0).unwrap(),
    ]
}

fn exposure(ev: f32) -> EditParams {
    EditParams {
        tone: on(Tone {
            exposure_ev: ev,
            ..Tone::default()
        }),
        ..EditParams::default()
    }
}

#[test]
fn default_edits_compile_to_an_empty_kernel() {
    assert!(Kernel::compile(&EditParams::default()).is_identity());
}

#[test]
fn identity_reproduces_input_within_one_16_bit_code() {
    let mut rng = Rng::new(1);
    let src = noise_image(&mut rng, 97, 61);
    assert_eq!(
        render_linear(&src, &EditParams::default(), OutputSpec::Full),
        src
    );

    let out16 = render16(&src, &EditParams::default(), OutputSpec::Full);
    let out8 = render(&src, &EditParams::default(), OutputSpec::Full);
    assert_eq!(
        (out16.width, out16.height, out8.width, out8.height),
        (97, 61, 97, 61)
    );
    for (i, p) in src.pixels.iter().enumerate() {
        for (c, v) in p.iter().enumerate() {
            let exact = exact_srgb(*v);
            let got16 = f64::from(out16.rgb16[i * 3 + c]) / 65535.0;
            assert!(
                (got16 - exact).abs() <= 1.0 / 65535.0,
                "16-bit pixel {i} channel {c}"
            );
            let got8 = f64::from(out8.rgba8[i * 4 + c]) / 255.0;
            assert!(
                (got8 - exact).abs() <= 0.5 / 255.0 + 1e-6,
                "8-bit pixel {i} channel {c}"
            );
        }
        assert_eq!(out8.rgba8[i * 4 + 3], 255);
    }
}

/// The anchor for a scene-referred source: identity edits leave the linear values alone and
/// the output is the base look alone, followed by the sRGB curve.
#[test]
fn scene_referred_identity_is_the_base_look_alone() {
    let mut rng = Rng::new(21);
    for look in looks() {
        let src = noise_image(&mut rng, 61, 37).with_referred(Referred::Scene(look));
        let linear = render_linear(&src, &EditParams::default(), OutputSpec::Full);
        assert_eq!(linear, src, "{look:?}: render_linear applies no look");

        let out16 = render16(&src, &EditParams::default(), OutputSpec::Full);
        let out8 = render(&src, &EditParams::default(), OutputSpec::Full);
        for (i, p) in src.pixels.iter().enumerate() {
            for (c, v) in p.iter().enumerate() {
                let exact = exact_srgb(base_look(&look, f64::from(*v)) as f32);
                let got16 = f64::from(out16.rgb16[i * 3 + c]) / 65535.0;
                assert!(
                    (got16 - exact).abs() <= 1.0 / 65535.0,
                    "{look:?}: 16-bit pixel {i} channel {c}: {got16} vs {exact}"
                );
                let got8 = f64::from(out8.rgba8[i * 4 + c]) / 255.0;
                assert!(
                    (got8 - exact).abs() <= 0.5 / 255.0 + 1e-6,
                    "{look:?}: 8-bit pixel {i} channel {c}: {got8} vs {exact}"
                );
            }
        }
    }
}

/// Exposure doubles the linear values before the look, so +1 EV on the edit is the same
/// picture as +1 EV in the look's own exposure.
#[test]
fn exposure_doubles_scene_values_before_the_look() {
    let mut rng = Rng::new(22);
    for look in looks() {
        let src = noise_image(&mut rng, 31, 17).with_referred(Referred::Scene(look));
        let doubled = render_linear(&src, &exposure(1.0), OutputSpec::Full);
        assert_eq!(doubled.referred, src.referred);
        for (a, b) in src.pixels.iter().zip(&doubled.pixels) {
            assert_eq!(b.map(|v| v / 2.0), *a);
        }
        let edited = render(&src, &exposure(1.0), OutputSpec::Full);
        let relit = render(
            &src.clone()
                .with_referred(Referred::Scene(look.plus_exposure(1.0))),
            &EditParams::default(),
            OutputSpec::Full,
        );
        assert_eq!(edited.rgba8, relit.rgba8, "{look:?}");
    }
}

/// Every output path encodes a scene-referred source the same way: a window of the frame,
/// the whole frame, and the 16-bit export agree, and the look changes the picture.
#[test]
fn scene_referred_outputs_agree_across_paths_and_differ_from_display() {
    let mut rng = Rng::new(23);
    let plain = noise_image(&mut rng, 70, 50);
    for look in looks() {
        let src = plain.clone().with_referred(Referred::Scene(look));
        let edits = EditParams {
            detail: on(Detail {
                clarity: 0.4,
                sharpen: 0.3,
            }),
            ..exposure(0.3)
        };
        let whole = render(&src, &edits, OutputSpec::Full);
        let part = render_window(&src, &edits, (70, 50), Window::whole(70, 50), false);
        assert_eq!(whole.rgba8, part.rgba8, "{look:?}");
        let out16 = render16(&src, &edits, OutputSpec::Full);
        for (p8, p16) in whole.rgba8.chunks(4).zip(out16.rgb16.chunks(3)) {
            for c in 0..3 {
                let diff = (f64::from(p8[c]) / 255.0 - f64::from(p16[c]) / 65535.0).abs();
                assert!(diff <= 0.5 / 255.0 + 1e-5, "{look:?}");
            }
        }
        let display = render(&plain, &edits, OutputSpec::Full);
        assert_ne!(whole.rgba8, display.rgba8, "{look:?}");
    }
}

/// Enabled modules at their default values, plus curves forced through the baked-table
/// path with an extra point on the diagonal. Black & white is left out: its default is a
/// conversion, not a no-op.
#[test]
fn neutral_enabled_modules_reproduce_input() {
    let mut rng = Rng::new(2);
    let src = noise_image(&mut rng, 64, 48);
    let mut curves = Curves::default();
    curves.rgb.points.insert(1, CurvePoint { x: 0.5, y: 0.5 });
    curves
        .green
        .points
        .insert(1, CurvePoint { x: 0.25, y: 0.25 });
    let edits = EditParams {
        geometry: on(Geometry::default()),
        white_balance: on(WhiteBalance::default()),
        tone: on(Tone::default()),
        enhance: on(Enhance::default()),
        detail: on(Detail::default()),
        levels: on(Levels::default()),
        curves: on(curves),
        hsl: on(Hsl::default()),
        split_toning: on(SplitToning::default()),
        vignette: on(Vignette::default()),
        ..EditParams::default()
    };
    let out = render16(&src, &edits, OutputSpec::Full);
    for (i, p) in src.pixels.iter().enumerate() {
        for (c, v) in p.iter().enumerate() {
            let got = f64::from(out.rgb16[i * 3 + c]) / 65535.0;
            assert!(
                (got - exact_srgb(*v)).abs() <= 1.0 / 65535.0,
                "pixel {i} channel {c}"
            );
        }
    }
}

#[test]
fn exposure_scales_linear_values_by_powers_of_two() {
    let mut rng = Rng::new(3);
    let src = noise_image(&mut rng, 31, 17);
    for (ev, factor) in [(1.0, 2.0), (-2.0, 0.25), (3.0, 8.0)] {
        let edits = EditParams {
            tone: on(Tone {
                exposure_ev: ev,
                ..Tone::default()
            }),
            ..EditParams::default()
        };
        let out = render_linear(&src, &edits, OutputSpec::Full);
        for (a, b) in src.pixels.iter().zip(&out.pixels) {
            assert_eq!(b.map(|v| v / factor), *a, "{ev} EV");
        }
    }
}

#[test]
fn exposure_composes_with_white_balance() {
    let p = [0.2, 0.3, 0.4];
    let wb = on(WhiteBalance {
        temperature_k: 4000.0,
        tint: 0.2,
    });
    let base = one(
        p,
        &EditParams {
            white_balance: wb.clone(),
            ..EditParams::default()
        },
    );
    let lifted = one(
        p,
        &EditParams {
            white_balance: wb,
            tone: on(Tone {
                exposure_ev: 1.0,
                ..Tone::default()
            }),
            ..EditParams::default()
        },
    );
    for c in 0..3 {
        assert!((lifted[c] - 2.0 * base[c]).abs() < 1e-6);
    }
}

#[test]
fn neutral_white_balance_is_identity_and_continuous() {
    let mut rng = Rng::new(4);
    let src = noise_image(&mut rng, 40, 30);
    let neutral = EditParams {
        white_balance: on(WhiteBalance::default()),
        ..EditParams::default()
    };
    assert_eq!(render_linear(&src, &neutral, OutputSpec::Full), src);

    let nudged = EditParams {
        white_balance: on(WhiteBalance {
            temperature_k: 6500.0,
            tint: 1e-6,
        }),
        ..EditParams::default()
    };
    let out = render_linear(&src, &nudged, OutputSpec::Full);
    for (a, b) in src.pixels.iter().zip(&out.pixels) {
        for c in 0..3 {
            assert!((a[c] - b[c]).abs() <= 1e-5 * a[c].abs().max(1.0));
        }
    }
}

#[test]
fn white_balance_directions_match_the_sliders() {
    let grey = [0.4, 0.4, 0.4];
    let at = |temperature_k: f32, tint: f32| {
        one(
            grey,
            &EditParams {
                white_balance: on(WhiteBalance {
                    temperature_k,
                    tint,
                }),
                ..EditParams::default()
            },
        )
    };
    let cool = at(3200.0, 0.0);
    assert!(
        cool[2] > cool[0],
        "a warm illuminant setting corrects toward blue: {cool:?}"
    );
    let warm = at(12000.0, 0.0);
    assert!(
        warm[0] > warm[2],
        "a cool illuminant setting corrects toward red: {warm:?}"
    );
    let magenta = at(6500.0, 1.0);
    assert!(
        magenta[1] < magenta[0] && magenta[1] < magenta[2],
        "positive tint adds magenta: {magenta:?}"
    );
    let green = at(6500.0, -1.0);
    assert!(
        green[1] > green[0] && green[1] > green[2],
        "negative tint adds green: {green:?}"
    );
    for p in [cool, warm, magenta, green] {
        assert!(
            (luma(p) - 0.4).abs() < 0.08,
            "roughly keeps brightness: {p:?}"
        );
    }
}

#[test]
fn curves_and_levels_keep_tonal_order() {
    let mut rng = Rng::new(5);
    let ramp = grey_ramp(2048, 1.5);
    for _ in 0..200 {
        let edits = EditParams {
            levels: Module {
                enabled: rng.chance(0.5),
                params: Levels {
                    black: rng.range(0.0, 0.4),
                    white: rng.range(0.6, 1.0),
                    gamma: rng.range(0.2, 5.0),
                },
            },
            curves: on(Curves {
                rgb: random_curve(&mut rng),
                red: random_curve(&mut rng),
                green: random_curve(&mut rng),
                blue: random_curve(&mut rng),
            }),
            ..EditParams::default()
        };
        let out = render_linear(&ramp, &edits, OutputSpec::Full);
        for pair in out.pixels.windows(2) {
            for c in 0..3 {
                assert!(
                    pair[1][c] >= pair[0][c] - 1e-6,
                    "channel {c} decreased: {pair:?}"
                );
            }
        }
    }
}

#[test]
fn tone_and_enhance_curves_keep_tonal_order() {
    let mut rng = Rng::new(6);
    let ramp = grey_ramp(4096, 8.0);
    for _ in 0..200 {
        let edits = EditParams {
            tone: on(Tone {
                exposure_ev: rng.range(-2.0, 2.0),
                highlights: rng.range(-1.0, 1.0),
                shadows: rng.range(-1.0, 1.0),
                midtones: rng.range(-1.0, 1.0),
                recovery: rng.range(0.0, 1.0),
            }),
            enhance: on(Enhance {
                deepen: rng.range(0.0, 1.0),
                lighten: rng.range(0.0, 1.0),
                contrast: rng.range(-1.0, 1.0),
                ..Enhance::default()
            }),
            ..EditParams::default()
        };
        let out = render_linear(&ramp, &edits, OutputSpec::Full);
        for pair in out.pixels.windows(2) {
            assert!(
                pair[1][0] >= pair[0][0] * (1.0 - 1e-5) - 1e-7,
                "{edits:?}\n{pair:?}"
            );
        }
    }
}

#[test]
fn levels_and_curves_move_values_the_expected_way() {
    let mid = [0.2140, 0.2140, 0.2140];
    let levels = |black, white, gamma| {
        one(
            mid,
            &EditParams {
                levels: on(Levels {
                    black,
                    white,
                    gamma,
                }),
                ..EditParams::default()
            },
        )[0]
    };
    assert!(
        (levels(0.0, 0.5, 1.0) - 1.0).abs() < 1e-3,
        "encoded 0.5 lands on white"
    );
    assert!(levels(0.0, 1.0, 2.0) > mid[0]);
    assert!(levels(0.0, 1.0, 0.5) < mid[0]);
    assert!(levels(0.6, 1.0, 1.0) == 0.0);

    let mut curves = Curves::default();
    curves.red.points.insert(1, CurvePoint { x: 0.5, y: 0.75 });
    let out = one(
        mid,
        &EditParams {
            curves: on(curves),
            ..EditParams::default()
        },
    );
    assert!(
        (out[0] - 0.5225).abs() < 2e-3,
        "red follows its curve: {out:?}"
    );
    assert!((out[1] - mid[1]).abs() < 1e-5 && (out[2] - mid[2]).abs() < 1e-5);
}

#[test]
fn tone_sliders_move_the_tones_they_name() {
    let tone = |t: Tone, v: f32| {
        one(
            [v; 3],
            &EditParams {
                tone: on(t),
                ..EditParams::default()
            },
        )[0]
    };
    let (dark, mid, bright) = (0.02, 0.18, 0.7);
    assert!(
        tone(
            Tone {
                shadows: 1.0,
                ..Tone::default()
            },
            dark
        ) > dark * 1.5
    );
    assert!(
        tone(
            Tone {
                shadows: 1.0,
                ..Tone::default()
            },
            bright
        ) < bright * 1.05
    );
    assert!(
        tone(
            Tone {
                highlights: -1.0,
                ..Tone::default()
            },
            bright
        ) < bright * 0.9
    );
    assert!(
        tone(
            Tone {
                highlights: -1.0,
                ..Tone::default()
            },
            0.01
        ) > 0.01 * 0.97
    );
    assert!(
        tone(
            Tone {
                midtones: 1.0,
                ..Tone::default()
            },
            mid
        ) > mid * 1.3
    );
    let recovered = |v| {
        tone(
            Tone {
                recovery: 1.0,
                ..Tone::default()
            },
            v,
        )
    };
    assert!(recovered(2.0) < 1.0);
    assert!((recovered(4.0) - 1.0).abs() < 1e-3);
    assert!(
        (recovered(0.1) - 0.1).abs() < 1e-6,
        "below the knee recovery changes nothing"
    );
}

#[test]
fn enhance_sliders_move_values_the_expected_way() {
    let enhance = |e: Enhance, p: [f32; 3]| {
        one(
            p,
            &EditParams {
                enhance: on(e),
                ..EditParams::default()
            },
        )
    };
    let contrast = Enhance {
        contrast: 1.0,
        ..Enhance::default()
    };
    assert!(enhance(contrast, [0.05; 3])[0] < 0.05);
    assert!(enhance(contrast, [0.6; 3])[0] > 0.6);
    assert!(
        enhance(
            Enhance {
                deepen: 1.0,
                ..Enhance::default()
            },
            [0.2; 3]
        )[0] < 0.2
    );
    assert!(
        enhance(
            Enhance {
                lighten: 1.0,
                ..Enhance::default()
            },
            [0.2; 3]
        )[0] > 0.2
    );

    let red = [0.6, 0.1, 0.1];
    let grey = enhance(
        Enhance {
            saturation: -1.0,
            ..Enhance::default()
        },
        red,
    );
    assert!(
        grey.iter().all(|v| (v - luma(red)).abs() < 1e-6),
        "{grey:?}"
    );
    let vivid = enhance(
        Enhance {
            saturation: 0.5,
            ..Enhance::default()
        },
        red,
    );
    assert!(vivid[0] > red[0] && vivid[1] < red[1]);
    assert!((luma(vivid) - luma(red)).abs() < 1e-6);

    let spread = |p: [f32; 3]| p[0] - p[2];
    let muted = [0.3, 0.27, 0.25];
    let boost = |p| {
        spread(enhance(
            Enhance {
                vibrancy: 1.0,
                ..Enhance::default()
            },
            p,
        )) / spread(p)
    };
    assert!(boost(muted) > boost(red), "vibrancy favors muted colors");
}

#[test]
fn hsl_adjusts_only_its_band() {
    let hsl = |band: usize, b: HslBand| {
        let mut h = Hsl::default();
        h.bands[band] = b;
        EditParams {
            hsl: on(h),
            ..EditParams::default()
        }
    };
    let red = [0.5, 0.05, 0.05];
    let blue = [0.05, 0.05, 0.5];

    let hue_shift = hsl(
        0,
        HslBand {
            hue: 1.0,
            ..HslBand::default()
        },
    );
    let shifted = one(red, &hue_shift);
    assert!(
        shifted[1] > shifted[2] + 0.01,
        "red turns toward orange: {shifted:?}"
    );
    assert!(
        (luma(shifted) - luma(red)).abs() < 1e-5,
        "hue shift keeps luminance"
    );
    let untouched = one(blue, &hue_shift);
    assert!(
        untouched
            .iter()
            .zip(blue)
            .all(|(a, b)| (a - b).abs() < 1e-6),
        "{untouched:?}"
    );

    let desat = one(
        red,
        &hsl(
            0,
            HslBand {
                saturation: -1.0,
                ..HslBand::default()
            },
        ),
    );
    assert!(
        desat.iter().all(|v| (v - luma(red)).abs() < 1e-5),
        "{desat:?}"
    );

    let brighter = one(
        blue,
        &hsl(
            5,
            HslBand {
                luminance: 1.0,
                ..HslBand::default()
            },
        ),
    );
    assert!(luma(brighter) > luma(blue) * 1.5);
    let grey = one(
        [0.3; 3],
        &hsl(
            5,
            HslBand {
                luminance: 1.0,
                ..HslBand::default()
            },
        ),
    );
    assert!(
        grey.iter().all(|v| (v - 0.3).abs() < 1e-6),
        "greys have no hue to adjust"
    );
}

#[test]
fn black_and_white_outputs_neutral_and_mixes_by_hue() {
    let red = [0.5, 0.05, 0.05];
    let bw = |mix: [f32; 8]| {
        one(
            red,
            &EditParams {
                black_white: on(BlackWhite { mix }),
                ..EditParams::default()
            },
        )
    };
    let plain = bw([0.0; 8]);
    assert!(plain[0] == plain[1] && plain[1] == plain[2]);
    assert!((plain[0] - luma(red)).abs() < 1e-6);
    let mut mix = [0.0; 8];
    mix[0] = 1.0;
    assert!(
        bw(mix)[0] > plain[0] * 1.5,
        "raising red's mix brightens red"
    );
    mix[0] = 0.0;
    mix[5] = 1.0;
    assert!(
        (bw(mix)[0] - plain[0]).abs() < 1e-6,
        "blue's mix leaves red alone"
    );
}

#[test]
fn split_toning_tints_highlights_and_shadows_separately() {
    let split = EditParams {
        split_toning: on(SplitToning {
            highlight_hue: 40.0,
            highlight_saturation: 1.0,
            shadow_hue: 220.0,
            shadow_saturation: 1.0,
            balance: 0.0,
        }),
        ..EditParams::default()
    };
    let bright = one([0.8; 3], &split);
    let dark = one([0.01; 3], &split);
    assert!(bright[0] > bright[2], "warm highlights: {bright:?}");
    assert!(dark[2] > dark[0], "cool shadows: {dark:?}");
    assert!((luma(bright) - 0.8).abs() < 1e-5, "tint keeps luminance");
    assert_eq!(one([0.0; 3], &split), [0.0; 3]);
}

#[test]
fn disabled_modules_are_bit_identical_to_omitting_them() {
    let mut rng = Rng::new(7);
    let src = noise_image(&mut rng, 53, 37);
    let spec = OutputSpec::LongEdge(40);
    for _ in 0..12 {
        let mut all_off = random_edits(&mut rng);
        for flag in enabled_flags(&mut all_off) {
            *flag = false;
        }
        assert_same(
            &render(&src, &all_off, spec),
            &render(&src, &EditParams::default(), spec),
        );

        let full = random_edits(&mut rng);
        for module in 0..EditParams::MODULE_KEYS.len() {
            let mut disabled = full.clone();
            *enabled_flags(&mut disabled)[module] = false;
            let mut omitted = disabled.clone();
            reset_module(&mut omitted, module);
            assert_same(
                &render(&src, &disabled, spec),
                &render(&src, &omitted, spec),
            );
        }
    }
}

fn enabled_flags(e: &mut EditParams) -> [&mut bool; 15] {
    [
        &mut e.geometry.enabled,
        &mut e.lens.enabled,
        &mut e.white_balance.enabled,
        &mut e.tone.enabled,
        &mut e.enhance.enabled,
        &mut e.noise.enabled,
        &mut e.spots.enabled,
        &mut e.detail.enabled,
        &mut e.levels.enabled,
        &mut e.curves.enabled,
        &mut e.hsl.enabled,
        &mut e.black_white.enabled,
        &mut e.split_toning.enabled,
        &mut e.vignette.enabled,
        &mut e.masks.enabled,
    ]
}

fn reset_module(e: &mut EditParams, module: usize) {
    let d = EditParams::default();
    match module {
        0 => e.geometry = d.geometry,
        1 => e.lens = d.lens,
        2 => e.white_balance = d.white_balance,
        3 => e.tone = d.tone,
        4 => e.enhance = d.enhance,
        5 => e.noise = d.noise,
        6 => e.spots = d.spots,
        7 => e.detail = d.detail,
        8 => e.levels = d.levels,
        9 => e.curves = d.curves,
        10 => e.hsl = d.hsl,
        11 => e.black_white = d.black_white,
        12 => e.split_toning = d.split_toning,
        13 => e.vignette = d.vignette,
        _ => e.masks = d.masks,
    }
}

fn assert_same(a: &RenderOutput, b: &RenderOutput) {
    assert_eq!((a.width, a.height), (b.width, b.height));
    assert!(a.rgba8 == b.rgba8, "pixels differ");
    assert_eq!(a.histogram, b.histogram);
    assert_eq!(a.clipped, b.clipped);
}

#[test]
fn four_quarter_turns_are_the_identity() {
    let mut rng = Rng::new(8);
    let src = noise_image(&mut rng, 13, 7);
    let turn = |r| EditParams {
        geometry: on(Geometry {
            rotation: r,
            ..Geometry::default()
        }),
        ..EditParams::default()
    };
    let mut img = src.clone();
    for turns in 1..=4 {
        img = render_linear(&img, &turn(Rotation::Deg90), OutputSpec::Full);
        assert_eq!(img == src, turns == 4, "after {turns} turns");
    }
    assert_eq!(img, src);
    let back = render_linear(
        &render_linear(&src, &turn(Rotation::Deg270), OutputSpec::Full),
        &turn(Rotation::Deg90),
        OutputSpec::Full,
    );
    assert_eq!(back, src);
}

#[test]
fn crop_is_relative_to_the_turned_frame() {
    let src = flat(40, 20, [0.5; 3]);
    let edits = EditParams {
        geometry: on(Geometry {
            rotation: Rotation::Deg90,
            crop: Some(CropRect {
                x: 0.0,
                y: 0.5,
                width: 0.5,
                height: 0.5,
            }),
            ..Geometry::default()
        }),
        ..EditParams::default()
    };
    let out = render(&src, &edits, OutputSpec::Full);
    assert_eq!((out.width, out.height), (10, 20));
}

#[test]
fn output_spec_sizes() {
    let src = flat(400, 300, [0.5; 3]);
    let size = |spec| {
        let o = render(&src, &EditParams::default(), spec);
        assert_eq!(o.rgba8.len(), (o.width * o.height * 4) as usize);
        (o.width, o.height)
    };
    assert_eq!(size(OutputSpec::Full), (400, 300));
    assert_eq!(size(OutputSpec::LongEdge(200)), (200, 150));
    assert_eq!(
        size(OutputSpec::LongEdge(1000)),
        (400, 300),
        "never upscales"
    );
    assert_eq!(size(OutputSpec::LongEdge(1)), (1, 1));
    assert_eq!(
        size(OutputSpec::Exact {
            width: 33,
            height: 44
        }),
        (33, 44)
    );
    let small = render(&src, &EditParams::default(), OutputSpec::LongEdge(100));
    assert!(small.rgba8.chunks(4).all(|p| p == [188, 188, 188, 255]));
}

#[test]
fn histogram_counts_every_rendered_pixel() {
    let mut rng = Rng::new(9);
    for i in 0..20 {
        let (w, h) = (1 + rng.below(80), 1 + rng.below(60));
        let src = noise_image(&mut rng, w, h);
        let edits = if i % 2 == 0 {
            EditParams::default()
        } else {
            random_edits(&mut rng)
        };
        let out = render(&src, &edits, OutputSpec::Full);
        let n = out.width * out.height;
        let mut recount = [[0u32; 256]; 3];
        for p in out.rgba8.chunks(4) {
            for c in 0..3 {
                recount[c][usize::from(p[c])] += 1;
            }
        }
        assert_eq!(out.histogram.channels, recount);
        for channel in out.histogram.channels {
            assert_eq!(channel.iter().sum::<u32>(), n);
        }
        let out16 = render16(&src, &edits, OutputSpec::Full);
        for channel in out16.histogram.channels {
            assert_eq!(channel.iter().sum::<u32>(), n);
        }
    }
}

#[test]
fn clip_mask_marks_exactly_the_pixels_that_come_out_white() {
    let values = [0.0, 0.5, 0.99, 1.0, 1.5, 40.0];
    let pixels: Vec<[f32; 3]> = (0..values.len().pow(3))
        .map(|i| [values[i % 6], values[i / 6 % 6], values[i / 36]])
        .collect();
    let src = LinearImage::new(36, 6, pixels).unwrap();
    let mut rng = Rng::new(10);
    let wide = noise_image(&mut rng, 131, 9);
    let edits = EditParams {
        tone: on(Tone {
            exposure_ev: 0.5,
            ..Tone::default()
        }),
        vignette: on(Vignette {
            amount: -0.5,
            ..Vignette::default()
        }),
        ..EditParams::default()
    };
    let expect = |image: &LinearImage, edits: &EditParams| {
        let eight = render(image, edits, OutputSpec::Full);
        let mut count = 0;
        for (i, p) in eight.rgba8.as_chunks::<4>().0.iter().enumerate() {
            let white = p[..3].contains(&255);
            count += usize::from(white);
            let (x, y) = (i as u32 % image.width, i as u32 / image.width);
            assert_eq!(
                eight.clipped.is_clipped(x, y),
                white,
                "{:?}",
                image.pixels[i]
            );
        }
        assert_eq!(eight.clipped.count(), count);
        assert!(0 < count && count < image.pixels.len(), "{count}");
        assert_eq!(
            render16(image, edits, OutputSpec::Full).clipped,
            eight.clipped
        );
    };
    expect(&src, &EditParams::default());
    expect(&wide, &edits);
    let raw = Referred::Scene(BaseLook::default());
    expect(&src.clone().with_referred(raw), &EditParams::default());
}

#[test]
fn a_raw_highlight_the_look_still_holds_is_not_called_clipped() {
    let scene = row(vec![[1.0; 3], [2.0; 3]]).with_referred(Referred::Scene(BaseLook::default()));
    let out = render(&scene, &EditParams::default(), OutputSpec::Full);
    assert!(out.rgba8[0] < out.rgba8[4] && out.rgba8[4] < 255);
    assert_eq!(out.clipped.count(), 0);
}

#[test]
fn white_balance_changes_color_but_not_the_brightness_of_a_grey() {
    for temperature_k in [2000.0, 3000.0, 5000.0, 9000.0, 25000.0] {
        for tint in [-1.0, 0.0, 1.0] {
            let edits = EditParams {
                white_balance: on(WhiteBalance {
                    temperature_k,
                    tint,
                }),
                ..EditParams::default()
            };
            let y = luma(one([0.18; 3], &edits));
            assert!(
                (y - 0.18).abs() < 1e-4,
                "{temperature_k} K, tint {tint}: {y}"
            );
        }
    }
}

#[test]
fn eight_and_sixteen_bit_renders_agree() {
    let mut rng = Rng::new(11);
    let src = noise_image(&mut rng, 50, 40);
    let edits = random_edits(&mut rng);
    let a = render(&src, &edits, OutputSpec::Full);
    let b = render16(&src, &edits, OutputSpec::Full);
    assert_eq!((a.width, a.height), (b.width, b.height));
    for (p8, p16) in a.rgba8.chunks(4).zip(b.rgb16.chunks(3)) {
        for c in 0..3 {
            let diff = (f64::from(p8[c]) / 255.0 - f64::from(p16[c]) / 65535.0).abs();
            assert!(diff <= 0.5 / 255.0 + 1e-5);
        }
    }
}

#[test]
fn random_edits_never_panic_or_produce_non_finite_values() {
    let mut rng = Rng::new(0xC0FFEE);
    for _ in 0..400 {
        let (w, h) = (1 + rng.below(48), 1 + rng.below(48));
        let src = noise_image(&mut rng, w, h);
        let edits = random_edits(&mut rng);
        let spec = match rng.below(3) {
            0 => OutputSpec::Full,
            1 => OutputSpec::LongEdge(1 + rng.below(40)),
            _ => OutputSpec::Exact {
                width: 1 + rng.below(40),
                height: 1 + rng.below(40),
            },
        };
        let linear = render_linear(&src, &edits, spec);
        assert!(linear.width >= 1 && linear.height >= 1, "{edits:?}");
        assert_eq!(linear.pixels.len(), (linear.width * linear.height) as usize);
        assert!(
            linear.pixels.iter().flatten().all(|v| v.is_finite()),
            "non-finite output for {edits:?}"
        );

        let out = render(&src, &edits, spec);
        assert_eq!((out.width, out.height), (linear.width, linear.height));
        assert_eq!(
            frame_size(src.width, src.height, &edits, spec),
            (out.width, out.height),
            "frame_size predicts the render for {edits:?}"
        );
        assert_eq!(out.rgba8.len(), (out.width * out.height * 4) as usize);
        assert!(out.rgba8.chunks(4).all(|p| p[3] == 255));
        for channel in out.histogram.channels {
            assert_eq!(channel.iter().sum::<u32>(), out.width * out.height);
        }
    }
}

#[test]
fn empty_source_renders_empty_output() {
    let src = LinearImage::new(0, 0, Vec::new()).unwrap();
    let mut rng = Rng::new(12);
    let out = render(&src, &random_edits(&mut rng), OutputSpec::LongEdge(10));
    assert!(out.rgba8.is_empty());
    assert_eq!(out.clipped.count(), 0);
}

/// `rect` of `image`.
fn cut(image: &LinearImage, rect: Window) -> LinearImage {
    let pixels = (rect.y..rect.y + rect.height)
        .flat_map(|y| {
            let row = (y * image.width) as usize;
            image.pixels[row + rect.x as usize..row + (rect.x + rect.width) as usize].to_vec()
        })
        .collect();
    image.with_pixels(rect.width, rect.height, pixels).unwrap()
}

#[test]
fn a_detail_margin_stops_at_the_last_pixel_even_on_the_widest_frame() {
    let mut edits = EditParams::default();
    edits.detail.enabled = true;
    edits.detail.params.clarity = 0.0;
    edits.detail.params.sharpen = 0.6;
    let size = (u32::MAX, 53);
    let edge = Window {
        x: u32::MAX - 5,
        y: 37,
        width: 5,
        height: 16,
    };
    assert_eq!(
        source_window(size, &edits, size, edge),
        Window {
            x: u32::MAX - 7,
            y: 35,
            width: 7,
            height: 18
        },
    );
}

#[test]
fn a_part_holding_the_source_window_renders_exactly_what_the_whole_source_does() {
    let mut rng = Rng::new(0xD37A);
    let mut smaller = 0;
    for case in 0..300 {
        let (w, h) = (20 + rng.below(180), 20 + rng.below(180));
        let src = noise_image(&mut rng, w, h);
        let mut edits = random_edits(&mut rng);
        if rng.chance(0.3) {
            edits.geometry.enabled = false;
        }
        edits.detail.enabled = rng.chance(0.5);
        let (sw, sh) = frame_size(w, h, &edits, OutputSpec::Full);
        let zoom = [0.4, 1.0, 1.0, 2.0, 3.7][rng.below(5) as usize];
        let frame = (
            ((sw as f32 * zoom) as u32).max(1),
            ((sh as f32 * zoom) as u32).max(1),
        );
        let x = rng.below(frame.0);
        let y = rng.below(frame.1);
        let window = Window {
            x,
            y,
            width: 1 + rng.below((frame.0 - x).min(60)),
            height: 1 + rng.below((frame.1 - y).min(60)),
        };
        let rect = source_window((w, h), &edits, frame, window);
        assert!(
            rect.x + rect.width <= w && rect.y + rect.height <= h,
            "case {case}: {rect:?} runs off {w}x{h}"
        );
        if rect.width < w || rect.height < h {
            smaller += 1;
        }
        let part = cut(&src, rect);
        let cleaned = cut(&clean(&src), rect);
        let got = render_part(
            Part {
                image: &part,
                cleaned: Some(&cleaned),
                rect,
                size: (w, h),
            },
            &edits,
            frame,
            window,
            false,
        );
        let want = render_window(&src, &edits, frame, window, false);
        assert!(
            got.rgba8 == want.rgba8,
            "case {case}: {w}x{h} {frame:?} {window:?} from {rect:?} for {edits:?}"
        );
    }
    assert!(
        smaller > 200,
        "only {smaller} cases read less than the whole source"
    );
}

#[test]
fn a_window_renders_the_same_pixels_as_the_whole_frame() {
    let mut rng = Rng::new(0x5EED);
    for case in 0..60 {
        let (w, h) = (40 + rng.below(160), 40 + rng.below(160));
        let src = noise_image(&mut rng, w, h);
        let mut edits = sourced(&src, random_edits(&mut rng));
        edits.detail.params.clarity = rng.range(-1.0, 1.0);
        edits.detail.params.sharpen = rng.range(0.0, 1.0);
        edits.vignette.params.amount = rng.range(-1.0, 1.0);
        let (sw, sh) = frame_size(w, h, &edits, OutputSpec::Full);
        let frame = (
            (sw as f32 * rng.range(0.3, 2.0)).max(1.0) as u32,
            (sh as f32 * rng.range(0.3, 2.0)).max(1.0) as u32,
        );
        let whole = render(
            &src,
            &edits,
            OutputSpec::Exact {
                width: frame.0,
                height: frame.1,
            },
        );
        let x = rng.below(frame.0);
        let y = rng.below(frame.1);
        let window = Window {
            x,
            y,
            width: 1 + rng.below(frame.0 - x),
            height: 1 + rng.below(frame.1 - y),
        };
        let part = render_window(&src, &edits, frame, window, false);
        assert_eq!((part.width, part.height), (window.width, window.height));
        let mut worst = 0;
        for py in 0..window.height {
            for px in 0..window.width {
                let at = |img: &[u8], stride: u32, x: u32, y: u32| {
                    let i = ((y * stride + x) * 4) as usize;
                    [img[i], img[i + 1], img[i + 2]]
                };
                let got = at(&part.rgba8, window.width, px, py);
                let want = at(&whole.rgba8, frame.0, px + window.x, py + window.y);
                for c in 0..3 {
                    worst = worst.max(got[c].abs_diff(want[c]));
                }
            }
        }
        assert!(
            worst <= 1,
            "case {case}: {frame:?} {window:?} differs by {worst} codes for {edits:?}"
        );
    }
}

#[test]
fn a_window_under_every_geometry_is_exact_at_every_size() {
    let mut rng = Rng::new(0xC0FFEE);
    let crops = [
        None,
        Some(CropRect {
            x: 0.2,
            y: 0.1,
            width: 0.5,
            height: 0.7,
        }),
    ];
    let mut cases = 0;
    for (w, h) in [(1, 1), (3, 2), (31, 47), (120, 80)] {
        let src = noise_image(&mut rng, w, h);
        for rotation in [
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg180,
            Rotation::Deg270,
        ] {
            for straighten_deg in [0.0, 3.0, -12.5] {
                for crop in crops {
                    let mut edits = sourced(&src, random_edits(&mut rng));
                    edits.geometry = on(Geometry {
                        rotation,
                        straighten_deg,
                        crop,
                        ..Geometry::default()
                    });
                    edits.detail.enabled = false;
                    let (sw, sh) = frame_size(w, h, &edits, OutputSpec::Full);
                    for frame in [
                        (sw, sh),
                        (sw.div_ceil(3), sh.div_ceil(2)),
                        (sw * 2 + 1, sh + 3),
                    ] {
                        let whole = render(
                            &src,
                            &edits,
                            OutputSpec::Exact {
                                width: frame.0,
                                height: frame.1,
                            },
                        );
                        for window in [
                            Window::whole(frame.0, frame.1),
                            Window {
                                x: frame.0 / 3,
                                y: frame.1 / 5,
                                width: (frame.0 / 2).max(1),
                                height: (frame.1 / 2).max(1),
                            },
                            Window {
                                x: frame.0 - 1,
                                y: frame.1 - 1,
                                width: 1,
                                height: 1,
                            },
                        ] {
                            let part = render_window(&src, &edits, frame, window, false);
                            assert_eq!((part.width, part.height), (window.width, window.height));
                            for py in 0..window.height {
                                let start = (((py + window.y) * frame.0 + window.x) * 4) as usize;
                                let row = &whole.rgba8[start..start + (window.width * 4) as usize];
                                let ours = &part.rgba8[(py * window.width * 4) as usize
                                    ..((py + 1) * window.width * 4) as usize];
                                assert_eq!(
                                    ours, row,
                                    "{w}x{h} {rotation:?} {straighten_deg} {crop:?} frame {frame:?} {window:?} row {py}"
                                );
                                for px in 0..window.width {
                                    assert_eq!(
                                        part.clipped.is_clipped(px, py),
                                        whole.clipped.is_clipped(px + window.x, py + window.y)
                                    );
                                }
                            }
                            cases += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(cases, 4 * 4 * 3 * 2 * 3 * 3);
}

#[test]
fn a_window_without_neighbourhood_ops_is_exact() {
    let mut rng = Rng::new(77);
    let src = noise_image(&mut rng, 90, 70);
    let mut edits = random_edits(&mut rng);
    edits.detail.enabled = false;
    let frame = (61, 47);
    let whole = render(
        &src,
        &edits,
        OutputSpec::Exact {
            width: frame.0,
            height: frame.1,
        },
    );
    let window = Window {
        x: 10,
        y: 5,
        width: 30,
        height: 20,
    };
    let part = render_window(&src, &edits, frame, window, false);
    for py in 0..window.height {
        let start = (((py + window.y) * frame.0 + window.x) * 4) as usize;
        let row = &whole.rgba8[start..start + (window.width * 4) as usize];
        let ours =
            &part.rgba8[(py * window.width * 4) as usize..((py + 1) * window.width * 4) as usize];
        assert_eq!(ours, row, "row {py}");
        for px in 0..window.width {
            assert_eq!(
                part.clipped.is_clipped(px, py),
                whole.clipped.is_clipped(px + window.x, py + window.y),
                "clipping at ({px}, {py})"
            );
        }
    }
}

#[test]
fn straightening_and_clarity_keep_the_same_pixels_and_counts_across_worker_counts() {
    let src = noise_image(&mut Rng::new(0x5EED), 741, 493);
    let mut edits = EditParams::default();
    edits.geometry.enabled = true;
    edits.geometry.params.straighten_deg = 3.25;
    edits.detail.enabled = true;
    edits.detail.params.clarity = 0.8;
    let draw = |threads| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| {
                (
                    render(&src, &edits, OutputSpec::Full),
                    render16(&src, &edits, OutputSpec::Full),
                )
            })
    };
    let (preview, export) = draw(1);
    let (parallel, parallel_export) = draw(6);
    assert!(preview.rgba8 == parallel.rgba8);
    assert!(export.rgb16 == parallel_export.rgb16);
    assert_eq!(preview.histogram, parallel.histogram);
    assert_eq!(export.histogram, parallel_export.histogram);
    assert!(preview.clipped == parallel.clipped);
    assert!(export.clipped == parallel_export.clipped);
    let pixels = preview.width * preview.height;
    assert!((1..pixels as usize).contains(&preview.clipped.count()));
    for histogram in [preview.histogram, export.histogram] {
        for channel in histogram.channels {
            assert_eq!(channel.iter().sum::<u32>(), pixels);
        }
    }
}

#[test]
fn a_native_window_keeps_its_pixels_histogram_and_clip_mask_inside_a_larger_part() {
    let mut rng = Rng::new(0xC0FFEE);
    let mut src = noise_image(&mut rng, 183, 37);
    let rect = Window {
        x: 9,
        y: 4,
        width: 160,
        height: 29,
    };
    let window = Window {
        x: 19,
        y: 11,
        width: 129,
        height: 21,
    };
    for x in [0, 63, 64, 128] {
        src.pixels[(window.y * src.width + window.x + x) as usize] = [100.0; 3];
    }
    let edits = EditParams::default();
    for referred in [Referred::Display, Referred::Scene(BaseLook::default())] {
        src.referred = referred;
        let piece = cut(&src, rect);
        let visible = cut(&src, window);
        let part = Part {
            image: &piece,
            rect,
            size: (src.width, src.height),
            cleaned: None,
        };
        for mark in [false, true] {
            let got = render_part(part, &edits, part.size, window, mark);
            let want = render_part(
                Part::whole(&visible),
                &edits,
                (window.width, window.height),
                Window::whole(window.width, window.height),
                mark,
            );
            assert_eq!((got.width, got.height), (window.width, window.height));
            assert_eq!(got.rgba8, want.rgba8);
            assert_eq!(got.histogram, want.histogram);
            assert_eq!(got.clipped, want.clipped);
            for x in [0, 63, 64, 128] {
                assert!(got.clipped.is_clipped(x, 0));
            }
        }
    }
}

#[test]
fn a_window_reaching_past_the_frame_is_cut_to_it() {
    let src = flat(20, 10, [0.5; 3]);
    let out = render_window(
        &src,
        &EditParams::default(),
        (20, 10),
        Window {
            x: 15,
            y: 8,
            width: 50,
            height: 50,
        },
        false,
    );
    assert_eq!((out.width, out.height), (5, 2));
    let out = render_window(
        &src,
        &EditParams::default(),
        (20, 10),
        Window {
            x: 30,
            y: 0,
            width: 5,
            height: 5,
        },
        false,
    );
    assert_eq!((out.width, out.height), (0, 5));
}

fn balanced(color: [f32; 3], wb: WhiteBalance) -> [f32; 3] {
    one(
        color,
        &EditParams {
            white_balance: on(wb),
            ..EditParams::default()
        },
    )
}

fn spread(p: [f32; 3]) -> f32 {
    let mean = (p[0] + p[1] + p[2]) / 3.0;
    p.iter().map(|v| (v / mean - 1.0).abs()).fold(0.0, f32::max)
}

#[test]
fn neutral_white_balance_turns_a_cast_grey() {
    for color in [
        [0.6, 0.45, 0.3],
        [0.3, 0.4, 0.6],
        [0.5, 0.42, 0.5],
        [0.4, 0.5, 0.38],
        [0.2, 0.2, 0.2],
    ] {
        let wb = neutral_white_balance(color);
        assert!(
            (2000.0..=25000.0).contains(&wb.temperature_k) && (-1.0..=1.0).contains(&wb.tint),
            "{wb:?}"
        );
        let out = balanced(color, wb);
        assert!(spread(out) < 0.01, "{color:?} -> {wb:?} -> {out:?}");
    }
    let warm = neutral_white_balance([0.6, 0.45, 0.3]);
    assert!(
        warm.temperature_k < 6500.0,
        "a warm cast names a warm light: {warm:?}"
    );
    let cool = neutral_white_balance([0.3, 0.4, 0.6]);
    assert!(
        cool.temperature_k > 6500.0,
        "a blue cast names a cool light: {cool:?}"
    );
    let magenta = neutral_white_balance([0.5, 0.42, 0.5]);
    assert!(
        magenta.tint < 0.0,
        "a magenta cast corrects toward green: {magenta:?}"
    );
}

#[test]
fn neutral_white_balance_of_grey_is_the_default() {
    let wb = neutral_white_balance([0.3, 0.3, 0.3]);
    assert!(
        (wb.temperature_k - 6500.0).abs() < 20.0 && wb.tint.abs() < 0.002,
        "{wb:?}"
    );
    for bad in [[0.0, 0.5, 0.5], [f32::NAN, 0.1, 0.1], [-1.0, 1.0, 1.0]] {
        assert_eq!(neutral_white_balance(bad), WhiteBalance::default());
    }
}

/// `scene` lit by `light`, 64 by 64.
fn lit(light: [f32; 3], scene: impl Fn(u32, u32) -> [f32; 3]) -> LinearImage {
    let pixels = (0..64 * 64)
        .map(|i| {
            let color = scene(i % 64, i / 64);
            std::array::from_fn(|c| color[c] * light[c])
        })
        .collect();
    LinearImage::new(64, 64, pixels).unwrap()
}

fn grey_checks(x: u32, y: u32) -> [f32; 3] {
    [if (x / 8 + y / 8).is_multiple_of(2) {
        0.2
    } else {
        0.6
    }; 3]
}

#[test]
fn auto_white_balance_takes_the_cast_of_the_light_out() {
    for light in [[1.0, 0.8, 0.5], [0.7, 0.85, 1.0], [1.0, 1.0, 1.0]] {
        let wb = auto_white_balance(&lit(light, grey_checks));
        let grey = balanced(light.map(|v| v * 0.4), wb);
        assert!(spread(grey) < 0.01, "{light:?}: {wb:?} gives {grey:?}");
    }
}

#[test]
fn auto_white_balance_does_not_take_a_plain_lawn_for_a_cast() {
    let scene = |x, y| {
        if y < 40 {
            [0.1, 0.4, 0.05]
        } else {
            grey_checks(x, y)
        }
    };
    let grey = balanced([0.4; 3], auto_white_balance(&lit([1.0; 3], scene)));
    assert!(spread(grey) < 0.08, "{grey:?}");
}

#[test]
fn auto_white_balance_ignores_clipped_pixels() {
    let light = [0.5, 0.4, 0.25];
    let scene = |x, y| match (x, y) {
        (20..30, 20..30) => [8.0, 0.1, 0.1],
        _ => grey_checks(x, y),
    };
    let grey = balanced(light, auto_white_balance(&lit(light, scene)));
    assert!(spread(grey) < 0.01, "{grey:?}");
}

#[test]
fn resizing_a_uniform_patch_cannot_give_it_a_white_balance_cast() {
    for (w, h) in [(129, 129), (301, 213), (1024, 682)] {
        let image = flat(w, h, [0.08, 0.17, 0.55]);
        assert_eq!(auto_white_balance(&image), WhiteBalance::default());
    }
    let pyramid = Pyramid::build(flat(1031, 1031, [0.19, 0.63, 0.15]));
    assert_eq!(
        auto_white_balance(pyramid.levels().last().unwrap()),
        WhiteBalance::default()
    );
}

#[test]
fn a_faint_edge_in_the_shadows_still_guides_auto_white_balance() {
    let light = [1.0, 0.8, 0.5];
    let image = lit(light, |x, _| [if x < 32 { 0.004 } else { 0.004_01 }; 3]);
    let neutral = balanced(light.map(|x| x * 0.4), auto_white_balance(&image));
    assert!(spread(neutral) < 0.01, "{neutral:?}");
}

#[test]
fn auto_white_balance_of_a_picture_without_edges_is_the_default() {
    for image in [
        flat(4, 4, [0.0; 3]),
        flat(4, 4, [0.5, 0.4, 0.25]),
        flat(1, 1, [0.5, 0.4, 0.25]),
        flat(4, 4, [f32::NAN; 3]),
        LinearImage::new(0, 0, vec![]).unwrap(),
    ] {
        assert_eq!(auto_white_balance(&image), WhiteBalance::default());
    }
}

#[test]
fn curve_values_follow_the_curve_the_kernel_applies() {
    assert_eq!(
        curve_values(&Curve::default(), 5),
        [0.0, 0.25, 0.5, 0.75, 1.0]
    );
    let lifted = Curve {
        points: vec![
            CurvePoint { x: 0.0, y: 0.0 },
            CurvePoint { x: 0.5, y: 0.7 },
            CurvePoint { x: 1.0, y: 1.0 },
        ],
    };
    let values = curve_values(&lifted, 101);
    assert_eq!(values.len(), 101);
    assert!((values[50] - 0.7).abs() < 1e-6, "{}", values[50]);
    assert!(values.windows(2).all(|w| w[1] >= w[0]), "monotone");
    let edits = EditParams {
        curves: on(Curves {
            rgb: lifted,
            ..Curves::default()
        }),
        ..EditParams::default()
    };
    let out = one([0.2140411; 3], &edits);
    assert!(
        (exact_srgb(out[0]) - 0.7).abs() < 2e-3,
        "the kernel maps display 0.5 to the drawn 0.7: {}",
        exact_srgb(out[0])
    );
    assert_eq!(
        curve_values(&Curve { points: Vec::new() }, 3),
        [0.0, 0.5, 1.0]
    );
}

#[test]
fn zooming_past_the_picture_s_own_size_magnifies_the_pixels_an_export_holds() {
    let mut rng = Rng::new(0x200);
    let src = noise_image(&mut rng, 60, 40);
    for straighten_deg in [0.0, 4.0] {
        let edits = EditParams {
            geometry: on(Geometry {
                straighten_deg,
                ..Geometry::default()
            }),
            detail: on(Detail {
                clarity: 0.6,
                sharpen: 1.0,
            }),
            ..EditParams::default()
        };
        let export = render(&src, &edits, OutputSpec::Full);
        let (width, height) = (export.width * 3, export.height * 3);
        let spec = OutputSpec::Exact { width, height };
        let zoomed = render(&src, &edits, spec);
        let expected = render16(&src, &edits, spec);
        let enlarged = export16(src.clone(), &edits, spec);
        assert!(enlarged.rgb16 == expected.rgb16, "angle {straighten_deg}");
        assert_eq!(enlarged.histogram, expected.histogram);
        assert_eq!(enlarged.clipped, expected.clipped);
        for y in 0..height {
            for x in 0..width {
                let pixel = |out: &[u8], stride: u32, x: u32, y: u32| {
                    let i = ((y * stride + x) * 4) as usize;
                    [out[i], out[i + 1], out[i + 2]]
                };
                let got = pixel(&zoomed.rgba8, width, x, y);
                let want = pixel(&export.rgba8, export.width, x / 3, y / 3);
                assert!(
                    got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1),
                    "({x}, {y}) at {straighten_deg}: {got:?} is not {want:?}"
                );
            }
        }
    }
}

#[test]
fn a_crop_of_the_empty_corners_around_a_long_thin_picture_stays_picture_sized() {
    let src = flat(20_000, 20, [0.4; 3]);
    let edits = EditParams {
        geometry: on(Geometry {
            straighten_deg: 45.0,
            crop: Some(CropRect {
                x: -1e6,
                y: -1e6,
                width: 2e6,
                height: 2e6,
            }),
            ..Geometry::default()
        }),
        ..EditParams::default()
    };
    for spec in [OutputSpec::Full, OutputSpec::LongEdge(512)] {
        let out = render(&src, &edits, spec);
        assert!(
            u64::from(out.width) * u64::from(out.height) <= 20_000 * 20,
            "{}x{}",
            out.width,
            out.height
        );
        let grey = out.rgba8[0];
        assert!(grey > 0 && out.rgba8.chunks(4).all(|p| p[0] == grey));
    }
    let out = export16(src, &edits, OutputSpec::Full);
    assert!(u64::from(out.width) * u64::from(out.height) <= 20_000 * 20);
}

#[test]
fn giving_up_the_source_exports_the_same_picture() {
    let mut rng = Rng::new(0xE0);
    for case in 0..80 {
        let (w, h) = (1 + rng.below(90), 1 + rng.below(90));
        let src = noise_image(&mut rng, w, h);
        let mut edits = random_edits(&mut rng);
        if rng.chance(0.5) {
            edits.geometry.enabled = false;
        }
        let spec = if rng.chance(0.5) {
            OutputSpec::Full
        } else {
            OutputSpec::LongEdge(1 + rng.below(100))
        };
        let want = render16(&src, &edits, spec);
        let size = crema_pipeline::export_size(src.width, src.height, &edits, spec);
        assert_eq!(size, (want.width, want.height));
        let pixels = crema_pipeline::export_pixels16(src.clone(), &edits, spec);
        assert_eq!(pixels, want.rgb16, "case {case}");
        let got = export16(src, &edits, spec);
        assert_eq!((got.width, got.height), (want.width, want.height));
        assert!(got.rgb16 == want.rgb16, "case {case}: {spec:?} {edits:?}");
        assert_eq!(got.histogram, want.histogram);
    }
}

/// A picture with something in it: a slope, a hard edge, and thin lines.
fn scene(width: u32, height: u32) -> LinearImage {
    let pixels = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| {
            let slope = 0.05 + 0.3 * x as f32 / width as f32;
            let side = if y > height / 2 { 0.25 } else { 0.0 };
            let line = if y > 3 * height / 4 && x % 32 < 2 {
                0.3
            } else {
                0.0
            };
            let v = slope + side + line;
            [v, v, 0.6 * v]
        })
        .collect();
    LinearImage::new(width, height, pixels).unwrap()
}

/// `image` with the noise a sensor adds: a floor, and more where there is more light.
fn speckled(image: &LinearImage, rng: &mut Rng, strength: f32) -> LinearImage {
    let mut bell = || (0..12).map(|_| rng.unit()).sum::<f32>() - 6.0;
    let pixels = image
        .pixels
        .iter()
        .map(|p| p.map(|v| v + strength * (0.0004 + 0.004 * v).sqrt() * bell()))
        .collect();
    image
        .with_pixels(image.width, image.height, pixels)
        .unwrap()
}

/// The root mean square of brightness and of color (red and blue against green) between two
/// pictures.
fn apart(a: &LinearImage, b: &LinearImage) -> (f64, f64) {
    let (mut light, mut color) = (0.0, 0.0);
    for (a, b) in a.pixels.iter().zip(&b.pixels) {
        let [r, g, b] = std::array::from_fn(|c| f64::from(a[c]) - f64::from(b[c]));
        light += (0.25 * (r + 2.0 * g + b)).powi(2);
        color += 0.5 * ((r - g).powi(2) + (b - g).powi(2));
    }
    let n = a.pixels.len() as f64;
    ((light / n).sqrt(), (color / n).sqrt())
}

fn reduced(src: &LinearImage, grain: f32, color: f32) -> LinearImage {
    let edits = EditParams {
        noise: on(Noise { grain, color }),
        ..EditParams::default()
    };
    render_linear(src, &edits, OutputSpec::Full)
}

#[test]
fn noise_reduction_brings_a_noisy_picture_nearer_the_one_without_noise() {
    let mut rng = Rng::new(71);
    let still = scene(640, 512);
    for strength in [0.3, 1.0, 3.0] {
        let noisy = speckled(&still, &mut rng, strength);
        let before = apart(&noisy, &still);
        let after = apart(&reduced(&noisy, 1.0, 1.0), &still);
        assert!(
            after.0 < 0.45 * before.0 && after.1 < 0.35 * before.1,
            "at {strength}: {before:?} became {after:?}"
        );
    }
}

#[test]
fn a_border_a_frame_or_a_flat_area_does_not_hide_the_noise_beside_it() {
    let mut rng = Rng::new(77);
    let (w, h) = (1000, 800);
    let still = scene(w, h);
    let noisy = speckled(&still, &mut rng, 1.0);
    let plain = apart(&reduced(&noisy, 1.0, 1.0), &still);
    type Place = fn(u32, u32) -> bool;
    let places: [(&str, f32, Place); 6] = [
        ("a thin black band", 0.0, |_, y| y < 9),
        ("a black band", 0.0, |_, y| y < 17),
        ("bars", 0.0, |_, y| !(80..720).contains(&y)),
        ("a gray band", 0.2, |_, y| y < 35),
        ("a gray frame", 0.2, |x, y| {
            !(16..984).contains(&x) || !(16..784).contains(&y)
        }),
        ("a gray corner", 0.2, |x, y| x < 300 && y < 300),
    ];
    for (name, value, inside) in places {
        let drawn = |image: &LinearImage| {
            let mut image = image.clone();
            for (i, p) in image.pixels.iter_mut().enumerate() {
                if inside(i as u32 % w, i as u32 / w) {
                    *p = [value; 3];
                }
            }
            image
        };
        let after = apart(&reduced(&drawn(&noisy), 1.0, 1.0), &drawn(&still));
        assert!(
            after.0 < 1.15 * plain.0 && after.1 < 1.15 * plain.1,
            "{name}: {after:?} is left, and {plain:?} without it"
        );
    }
}

#[test]
fn a_night_with_crushed_blacks_loses_its_noise_where_it_shows() {
    let mut rng = Rng::new(78);
    let (w, h) = (1000, 800);
    let pixels = (0..w * h)
        .map(|i| [0.4 * (i % w) as f32 / w as f32 - 0.18; 3])
        .collect();
    let still = LinearImage::new(w, h, pixels).unwrap();
    // The camera cuts off below black, noise and all.
    let bright = still.with_pixels(
        w,
        h,
        still.pixels.iter().map(|p| p.map(|v| v + 0.18)).collect(),
    );
    let mut noisy = speckled(&bright.unwrap(), &mut rng, 1.0);
    for v in noisy.pixels.iter_mut().flatten() {
        *v -= 0.18;
    }
    for v in noisy.pixels.iter_mut().flatten() {
        *v = v.max(0.0);
    }
    let lit = |image: &LinearImage| {
        let rect = Window {
            x: 600,
            y: 0,
            width: 400,
            height: h,
        };
        cut(image, rect)
    };
    let before = apart(&lit(&noisy), &lit(&still));
    let after = apart(&lit(&reduced(&noisy, 1.0, 1.0)), &lit(&still));
    assert!(
        after.0 < 0.45 * before.0 && after.1 < 0.35 * before.1,
        "{before:?} became {after:?}"
    );
}

#[test]
fn a_sky_cut_off_at_white_does_not_hide_the_noise_below_it() {
    let (w, h) = (1000, 800);
    let land = Window {
        x: 0,
        y: h / 2,
        width: w,
        height: h / 2,
    };
    let left = |sky: Option<f32>| {
        let mut still = scene(w, h);
        if let Some(sky) = sky {
            still.pixels[..(w * h / 3) as usize].fill([sky; 3]);
        }
        let mut noisy = speckled(&still, &mut Rng::new(79), 1.0);
        for v in noisy.pixels.iter_mut().flatten() {
            *v = v.min(1.0);
        }
        apart(&cut(&reduced(&noisy, 1.0, 1.0), land), &cut(&still, land))
    };
    let (plain, under) = (left(None), left(Some(1.05)));
    assert!(
        under.0 < 1.15 * plain.0 && under.1 < 1.15 * plain.1,
        "{under:?} is left, and {plain:?} without the sky"
    );
}

#[test]
fn noise_reduction_leaves_a_picture_without_noise_alone() {
    let still = scene(640, 512);
    let (light, color) = apart(&reduced(&still, 1.0, 1.0), &still);
    assert!(light < 2e-4 && color < 2e-4, "{light} {color}");
}

#[test]
fn a_thin_line_keeps_its_contrast_through_noise_reduction() {
    let mut rng = Rng::new(72);
    let still = scene(640, 512);
    let quiet = reduced(&speckled(&still, &mut rng, 1.0), 1.0, 1.0);
    let contrast = |image: &LinearImage| {
        let mean = |from: u32| {
            let at = |x: u32, y: u32| image.pixels[(y * 640 + x) as usize][0];
            let sum: f32 = (400..500)
                .flat_map(|y| (0..20).map(move |i| at(i * 32 + from, y)))
                .sum();
            sum / 2000.0
        };
        mean(0) - mean(16)
    };
    let (kept, was) = (contrast(&quiet), contrast(&still));
    assert!(kept > 0.85 * was, "{kept} of {was}");
}

#[test]
fn the_grain_slider_leaves_color_alone_and_the_color_slider_brightness() {
    let mut rng = Rng::new(73);
    let noisy = speckled(&scene(300, 200), &mut rng, 1.0);
    let (light, color) = apart(&reduced(&noisy, 1.0, 0.0), &noisy);
    assert!(light > 1e-2 && color < 1e-6, "{light} {color}");
    let (light, color) = apart(&reduced(&noisy, 0.0, 1.0), &noisy);
    assert!(light < 1e-6 && color > 1e-2, "{light} {color}");
}

#[test]
fn half_a_slider_takes_out_half_as_much() {
    let mut rng = Rng::new(74);
    let noisy = speckled(&scene(300, 200), &mut rng, 1.0);
    let whole = apart(&reduced(&noisy, 1.0, 1.0), &noisy);
    let half = apart(&reduced(&noisy, 0.5, 0.5), &noisy);
    assert!((half.0 / whole.0 - 0.5).abs() < 1e-3, "{half:?} {whole:?}");
    assert!((half.1 / whole.1 - 0.5).abs() < 1e-3, "{half:?} {whole:?}");
}

#[test]
fn a_part_cleans_the_same_as_the_whole_picture_away_from_its_edges() {
    let mut rng = Rng::new(75);
    let noisy = speckled(&scene(900, 700), &mut rng, 1.0);
    let whole = clean(&noisy);
    let sample = NoiseProfile::sample((900, 700));
    let profile = NoiseProfile::measure(&cut(&noisy, sample));
    let rect = Window {
        x: 300,
        y: 250,
        width: 600,
        height: 450,
    };
    let part = clean_part(&cut(&noisy, rect), &profile);
    let expected = cut(&whole, rect);
    let (mut worst, mut beyond) = (0.0f32, 0.0f32);
    for (i, (a, b)) in part.pixels.iter().zip(&expected.pixels).enumerate() {
        let (x, y) = (i as u32 % rect.width, i as u32 / rect.width);
        let off = (0..3).map(|c| (a[c] - b[c]).abs()).fold(0.0, f32::max);
        // The right and bottom edges are the picture's own.
        if x >= CLEAN_REACH && y >= CLEAN_REACH {
            worst = worst.max(off);
        } else {
            beyond = beyond.max(off);
        }
    }
    assert!(worst < 1e-5, "{worst}");
    assert!(
        beyond > 1e-5,
        "the edges agree too, so the reach is untested"
    );
}

#[test]
fn a_picture_wider_than_the_sample_is_measured_in_its_middle() {
    assert_eq!(NoiseProfile::sample((900, 700)), Window::whole(900, 700));
    assert_eq!(
        NoiseProfile::sample((10_000, 3000)),
        Window {
            x: 2952,
            y: 0,
            width: 4096,
            height: 3000,
        }
    );
}

#[test]
fn a_picture_of_any_size_or_of_broken_floats_can_be_cleaned() {
    let mut rng = Rng::new(76);
    for (w, h) in [(1, 1), (1, 300), (300, 1), (2, 3), (17, 40), (127, 5)] {
        let out = clean(&noise_image(&mut rng, w, h));
        assert_eq!((out.width, out.height), (w, h));
        assert!(out.pixels.iter().flatten().all(|v| v.is_finite()));
    }
    let mut broken = speckled(&scene(200, 200), &mut rng, 1.0);
    let far = 150 * 200 + 190;
    let whole = clean(&broken).pixels[far];
    for (i, v) in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX]
        .into_iter()
        .enumerate()
    {
        broken.pixels[20 * 200 + 5 + i] = [v; 3];
    }
    let out = clean(&broken);
    assert!(out.pixels.iter().flatten().all(|v| v.is_finite()));
    for (a, b) in out.pixels[far].iter().zip(whole) {
        assert!((a - b).abs() < 0.02, "{a} {b}");
    }
}
