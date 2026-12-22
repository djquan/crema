use crema_core::{BaseLook, CropRect, EditParams, Enhance, LinearImage, Module, Referred, Tone};
use crema_pipeline::{AutoAdjustments, OutputSpec, auto_adjust, render16};

fn decode(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn chart(f: impl Fn(f32) -> [f32; 3]) -> LinearImage {
    LinearImage::new(64, 64, (0..4096).map(|i| f(i as f32 / 4095.0)).collect()).unwrap()
}

/// `chart` as a RAW that comes out about as bright under the base look.
fn raw_chart(f: impl Fn(f32) -> f32) -> LinearImage {
    chart(|x| [f(x) * 0.45; 3]).with_referred(Referred::Scene(BaseLook::default()))
}

fn apply(context: &EditParams, adjustments: AutoAdjustments) -> EditParams {
    let mut edits = context.clone();
    edits.tone = Module {
        enabled: true,
        params: adjustments.tone,
    };
    edits.enhance = Module {
        enabled: true,
        params: adjustments.enhance,
    };
    edits
}

fn luminances(image: &LinearImage, edits: &EditParams) -> Vec<f32> {
    let mut values: Vec<_> = render16(image, edits, OutputSpec::Full)
        .rgb16
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| {
            0.2126 * decode(f32::from(p[0]) / 65535.0)
                + 0.7152 * decode(f32::from(p[1]) / 65535.0)
                + 0.0722 * decode(f32::from(p[2]) / 65535.0)
        })
        .collect();
    values.sort_unstable_by(f32::total_cmp);
    values
}

fn encoded_median(image: &LinearImage, edits: &EditParams) -> f32 {
    let values = luminances(image, edits);
    let v = values[values.len() / 2];
    if v <= 0.0031308 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

#[test]
fn empty_non_finite_black_and_uniform_images_have_no_correction() {
    let context = EditParams::default();
    for image in [
        LinearImage::new(0, 0, vec![]).unwrap(),
        chart(|_| [0.0; 3]),
        chart(|_| [0.18; 3]),
        chart(|_| [1.0; 3]),
        chart(|x| [x, f32::NAN, x]),
        chart(|x| [x, f32::INFINITY, x]),
        chart(|x| [x, f32::NEG_INFINITY, x]),
    ] {
        assert_eq!(auto_adjust(&image, &context), None);
    }
    let malformed = LinearImage {
        width: 2,
        height: 3,
        pixels: vec![[0.3; 3]],
        referred: Referred::Display,
    };
    assert_eq!(auto_adjust(&malformed, &context), None);
}

#[test]
fn moderate_underexposure_gets_a_visible_brightness_correction() {
    let image = chart(|x| [decode(0.12 + 0.72 * x) * 0.4; 3]);
    let context = EditParams::default();
    let auto = auto_adjust(&image, &context).unwrap();
    let before = encoded_median(&image, &context);
    let after = encoded_median(&image, &apply(&context, auto));
    assert!(after > before + 0.05, "{before} -> {after}, {auto:?}");
    assert!((0.40..=0.64).contains(&after), "{after}");
}

#[test]
fn an_overexposed_raw_gets_its_bright_tones_back() {
    let image = raw_chart(|x| decode(0.1 + 0.88 * x) * 1.7);
    let context = EditParams::default();
    let auto = auto_adjust(&image, &context).unwrap();
    let before = luminances(&image, &context);
    let after = luminances(&image, &apply(&context, auto));
    assert!(after[3700] < before[3700] - 0.05, "{auto:?}");
    assert!(after[4000] - after[3000] > before[4000] - before[3000]);
}

#[test]
fn a_subject_against_the_light_brightens_without_new_visible_clipping() {
    let image = raw_chart(|x| {
        decode(if x < 0.7 {
            0.05 + x / 0.7 * 0.25
        } else {
            0.7 + (x - 0.7) / 0.3 * 0.25
        })
    });
    let context = EditParams::default();
    let auto = auto_adjust(&image, &context).unwrap();
    let before = encoded_median(&image, &context);
    let after = encoded_median(&image, &apply(&context, auto));
    assert!(after > before + 0.03, "{before} -> {after}, {auto:?}");
    let brightest = |edits| *luminances(&image, edits).last().unwrap();
    assert!(brightest(&apply(&context, auto)) <= brightest(&context) + 0.01);
}

#[test]
fn snow_fog_and_night_keep_their_key() {
    let context = EditParams::default();
    let snow = |x: f32| decode(0.72 + 0.26 * x);
    let snow_and_trees = |x: f32| decode(if x < 0.08 { 0.1 + x } else { 0.6 + 0.36 * x });
    let fog = |x: f32| decode(0.45 + 0.25 * x);
    let lamps_at_night = |x: f32| decode(if x < 0.96 { 0.01 + 0.2 * x } else { 0.98 });
    for (name, scene) in [
        ("snow", &snow as &dyn Fn(f32) -> f32),
        ("snow and trees", &snow_and_trees),
        ("fog", &fog),
        ("night", &lamps_at_night),
    ] {
        for image in [chart(|x| [scene(x); 3]), raw_chart(scene)] {
            let auto = auto_adjust(&image, &context).unwrap();
            let before = encoded_median(&image, &context);
            let after = encoded_median(&image, &apply(&context, auto));
            assert!(
                (after - before).abs() <= 0.07,
                "{name}: {before} -> {after}, {auto:?}"
            );
        }
    }
}

#[test]
fn a_flat_picture_gains_contrast_and_a_black() {
    for image in [
        chart(|x| [decode(0.25 + 0.4 * x); 3]),
        raw_chart(|x| decode(0.3 + 0.35 * x)),
    ] {
        let context = EditParams::default();
        let auto = auto_adjust(&image, &context).unwrap();
        let before = luminances(&image, &context);
        let after = luminances(&image, &apply(&context, auto));
        assert!(after[40] < before[40] * 0.8, "{auto:?}");
        assert!(after[4055] > before[4055], "{auto:?}");
    }
}

#[test]
fn an_even_grayscale_chart_stays_gray_and_hardly_moves() {
    let image = chart(|x| [decode(0.1 + 0.8 * x); 3]);
    let context = EditParams::default();
    let auto = auto_adjust(&image, &context).unwrap();
    let before = render16(&image, &context, OutputSpec::Full).rgb16;
    let after = render16(&image, &apply(&context, auto), OutputSpec::Full).rgb16;
    let most = before.iter().zip(&after).map(|(b, a)| b.abs_diff(*a)).max();
    assert!(most.unwrap() < 5 * 257, "{most:?}, {auto:?}");
    let pixels = after.as_chunks::<3>().0;
    assert!(pixels.iter().all(|p| p[0] == p[1] && p[1] == p[2]));
    assert!(pixels.iter().map(|p| p[0]).is_sorted());
}

#[test]
fn repeated_auto_ignores_all_previous_owned_parameters_and_flags() {
    let image = chart(|x| [decode(0.1 + 0.8 * x) * 0.45; 3]);
    let context = EditParams::default();
    let first = auto_adjust(&image, &context).unwrap();
    let applied = apply(&context, first);
    assert_eq!(auto_adjust(&image, &applied), Some(first));
    let mut different = context.clone();
    different.tone.params = Tone {
        exposure_ev: -3.0,
        shadows: 1.0,
        midtones: -1.0,
        highlights: 1.0,
        recovery: 1.0,
    };
    different.enhance.params = Enhance {
        contrast: 1.0,
        deepen: 1.0,
        lighten: 1.0,
        saturation: -1.0,
        vibrancy: 1.0,
    };
    for enabled in [false, true] {
        different.tone.enabled = enabled;
        different.enhance.enabled = enabled;
        assert_eq!(auto_adjust(&image, &different), Some(first));
    }
    assert_eq!(
        render16(&image, &applied, OutputSpec::Full).rgb16,
        render16(&image, &apply(&applied, first), OutputSpec::Full).rgb16
    );
}

#[test]
fn context_is_unchanged_and_the_crop_changes_what_auto_sees() {
    let image = chart(|x| {
        let local = (x * 64.0).fract();
        let encoded = if local < 0.5 {
            0.12 + local * 0.6
        } else {
            0.4 + local * 0.5
        };
        [decode(encoded); 3]
    });
    let mut context = EditParams::default();
    context.white_balance.enabled = true;
    context.white_balance.params.temperature_k = 5900.0;
    context.geometry.enabled = true;
    context.geometry.params.crop = Some(CropRect {
        x: 0.0,
        y: 0.0,
        width: 0.5,
        height: 1.0,
    });
    let original = context.clone();
    let dark_half = auto_adjust(&image, &context).unwrap();
    assert_eq!(context, original);
    context.geometry.params.crop.as_mut().unwrap().x = 0.5;
    let bright_half = auto_adjust(&image, &context).unwrap();
    assert!(dark_half.tone.exposure_ev > bright_half.tone.exposure_ev);
}

#[test]
fn scene_highlights_and_finite_negative_channels_produce_bounded_results() {
    let image = chart(|x| [-0.01, 0.02 + x * 2.0, 0.1 + x * 3.0]);
    for referred in [
        Referred::Display,
        Referred::Scene(BaseLook::default()),
        Referred::Scene(BaseLook::new(0.5, 1.8, 1.1, 1.0).unwrap()),
    ] {
        let auto = auto_adjust(
            &image.clone().with_referred(referred),
            &EditParams::default(),
        )
        .unwrap();
        assert!((-2.0..=2.0).contains(&auto.tone.exposure_ev));
        assert!((0.0..=1.0).contains(&auto.tone.recovery));
        assert!((-0.6..=0.6).contains(&auto.tone.shadows));
        assert!((-0.6..=0.6).contains(&auto.tone.highlights));
        assert!((-0.5..=0.5).contains(&auto.enhance.contrast));
        assert!((0.0..=0.4).contains(&auto.enhance.vibrancy));
        assert_eq!(auto.tone.midtones, 0.0);
        assert_eq!(auto.enhance.saturation, 0.0);
        assert_eq!(auto.enhance.deepen, 0.0);
        assert_eq!(auto.enhance.lighten, 0.0);
    }
}

#[test]
fn muted_colors_gain_a_little_color_but_monochrome_does_not() {
    let image = chart(|x| {
        let v = decode(0.2 + x * 0.6);
        [v * 1.1, v, v * 0.9]
    });
    let context = EditParams::default();
    let auto = auto_adjust(&image, &context).unwrap();
    let before = render16(&image, &context, OutputSpec::Full);
    let after = render16(&image, &apply(&context, auto), OutputSpec::Full);
    let chroma = |p: &[u16]| {
        let lo = p.iter().min().unwrap();
        let hi = p.iter().max().unwrap();
        f32::from(hi - lo) / f32::from(*hi)
    };
    let i = 2048 * 3;
    assert!(chroma(&after.rgb16[i..i + 3]) > chroma(&before.rgb16[i..i + 3]));
    assert!(chroma(&after.rgb16[i..i + 3]) < chroma(&before.rgb16[i..i + 3]) * 1.2);
    let mut mono = context.clone();
    mono.black_white.enabled = true;
    let auto = auto_adjust(&image, &mono).unwrap();
    assert_eq!(auto.enhance.vibrancy, 0.0);
    assert!(
        render16(&image, &apply(&mono, auto), OutputSpec::Full)
            .rgb16
            .as_chunks::<3>()
            .0
            .iter()
            .all(|p| p[0] == p[1] && p[1] == p[2])
    );
}

#[test]
fn a_single_hot_pixel_does_not_change_the_exposure_correction() {
    let image = chart(|x| [decode(0.12 + 0.72 * x) * 0.4; 3]);
    let mut with_hot_pixel = image.clone();
    with_hot_pixel.pixels[2000] = [1000.0, 1000.0, 1000.0];
    let context = EditParams::default();
    let before = auto_adjust(&image, &context).unwrap();
    let after = auto_adjust(&with_hot_pixel, &context).unwrap();
    assert!((before.tone.exposure_ev - after.tone.exposure_ev).abs() <= 0.0625);
}

#[test]
fn already_saturated_colors_get_no_vibrancy_or_additional_channel_clipping() {
    let image = chart(|x| [decode(0.2 + x * 0.7), 0.0, 0.0]);
    let context = EditParams::default();
    let auto = auto_adjust(&image, &context).unwrap();
    assert_eq!(auto.enhance.vibrancy, 0.0);
    let output = render16(&image, &apply(&context, auto), OutputSpec::Full);
    assert!(
        output
            .rgb16
            .as_chunks::<3>()
            .0
            .iter()
            .all(|p| p[1] == 0 && p[2] == 0)
    );
    assert!(output.rgb16.iter().filter(|v| **v == 65535).count() <= 21);
}

#[test]
#[ignore = "release timing measurement"]
fn auto_adjust_latency_on_a_one_megapixel_proxy() {
    let image = LinearImage::new(
        1024,
        768,
        (0..1024 * 768)
            .map(|i| {
                let v = decode(0.1 + (i % 1024) as f32 / 1023.0 * 0.8) * 0.6;
                [v * 1.05, v, v * 0.95]
            })
            .collect(),
    )
    .unwrap();
    let context = EditParams::default();
    let mut milliseconds = Vec::new();
    for _ in 0..5 {
        let start = std::time::Instant::now();
        assert!(auto_adjust(&image, &context).is_some());
        milliseconds.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    milliseconds.sort_unstable_by(f64::total_cmp);
    println!(
        "auto 1024x768 proxy, median {:.1} ms, max {:.1} ms",
        milliseconds[2], milliseconds[4]
    );
}
