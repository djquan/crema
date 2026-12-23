//! Timings on a synthetic 61 MP frame. Run with
//! `cargo test -p crema-pipeline --release --test bench -- --ignored --nocapture`.

use std::time::{Duration, Instant};

use crema_core::{
    BlackWhite, Brush, CurvePoint, Curves, Detail, EditParams, Enhance, Hsl, HslBand,
    LinearGradient, LinearImage, Mask, MaskShape, Masks, Module, RadialGradient, SplitToning,
    Stroke, Tone, Vignette, WhiteBalance,
};
use crema_pipeline::{OutputSpec, Pyramid, render, render16};

const WIDTH: u32 = 9504;
const HEIGHT: u32 = 6336;

fn on<T>(params: T) -> Module<T> {
    Module {
        enabled: true,
        params,
    }
}

fn synthetic() -> LinearImage {
    let pixels = (0..HEIGHT)
        .flat_map(|y| {
            (0..WIDTH).map(move |x| {
                let fx = x as f32 / WIDTH as f32;
                let fy = y as f32 / HEIGHT as f32;
                let ripple = ((x ^ y) & 31) as f32 / 31.0;
                [fx * 1.2, fy * 0.9, 0.2 + 0.6 * ripple]
            })
        })
        .collect();
    LinearImage::new(WIDTH, HEIGHT, pixels).expect("sized to match")
}

/// Every per-pixel module enabled with values that keep every op in the kernel.
fn kernel_edits() -> EditParams {
    let mut curves = Curves::default();
    curves.rgb.points.insert(1, CurvePoint { x: 0.4, y: 0.5 });
    let mut hsl = Hsl::default();
    hsl.bands[0] = HslBand {
        hue: 0.2,
        saturation: -0.3,
        luminance: 0.1,
        range: 1.0,
    };
    EditParams {
        white_balance: on(WhiteBalance {
            temperature_k: 5600.0,
            tint: 0.1,
        }),
        tone: on(Tone {
            exposure_ev: 0.3,
            highlights: -0.4,
            shadows: 0.3,
            midtones: 0.1,
            recovery: 0.5,
        }),
        enhance: on(Enhance {
            deepen: 0.1,
            lighten: 0.1,
            contrast: 0.2,
            saturation: 0.1,
            vibrancy: 0.2,
        }),
        curves: on(curves),
        hsl: on(hsl),
        split_toning: on(SplitToning {
            highlight_hue: 40.0,
            highlight_saturation: 0.2,
            shadow_hue: 220.0,
            shadow_saturation: 0.2,
            balance: 0.0,
        }),
        vignette: on(Vignette {
            amount: -0.3,
            ..Vignette::default()
        }),
        ..EditParams::default()
    }
}

fn everything() -> EditParams {
    EditParams {
        detail: on(Detail {
            clarity: 0.3,
            sharpen: 0.4,
        }),
        black_white: on(BlackWhite::default()),
        ..kernel_edits()
    }
}

/// The kernel modules and a sky gradient, a lit face, and a subject painted in twenty strokes.
fn masked() -> EditParams {
    let strokes = (0..20)
        .map(|s| Stroke {
            erase: s % 5 == 4,
            radius: 0.04,
            feather: 0.5,
            strength: 1.0,
            points: (0..60)
                .map(|p| {
                    let t = p as f32 / 60.0;
                    [
                        0.3 + 0.4 * t,
                        0.2 + 0.03 * s as f32 + 0.02 * (t * 20.0).sin(),
                    ]
                })
                .collect(),
        })
        .collect();
    let shapes = [
        MaskShape::Linear(LinearGradient {
            full: [0.5, 0.1],
            none: [0.5, 0.5],
        }),
        MaskShape::Radial(RadialGradient {
            center: [0.4, 0.4],
            radius: [0.2, 0.25],
            angle_deg: 20.0,
            feather: 0.5,
        }),
        MaskShape::Brush(Brush { strokes }),
    ];
    let list = shapes
        .into_iter()
        .map(|shape| Mask {
            tone: Tone {
                exposure_ev: 0.5,
                shadows: 0.2,
                ..Tone::default()
            },
            enhance: Enhance {
                contrast: 0.2,
                saturation: 0.2,
                ..Enhance::default()
            },
            ..Mask::new(shape)
        })
        .collect();
    EditParams {
        masks: on(Masks { list }),
        ..kernel_edits()
    }
}

fn best_of<T>(runs: usize, mut f: impl FnMut() -> T) -> Duration {
    (0..runs)
        .map(|_| {
            let start = Instant::now();
            std::hint::black_box(f());
            start.elapsed()
        })
        .min()
        .expect("at least one run")
}

#[test]
#[ignore = "timing run; use --release --ignored --nocapture"]
fn time_full_and_proxy_renders() {
    let start = Instant::now();
    let full = synthetic();
    eprintln!("synthesize {WIDTH}x{HEIGHT}: {:?}", start.elapsed());

    let start = Instant::now();
    let pyramid = Pyramid::build(full);
    eprintln!("pyramid build: {:?}", start.elapsed());
    let full = pyramid.top();
    let proxy = &pyramid.levels()[3];
    eprintln!("proxy 1/8: {}x{}", proxy.width, proxy.height);

    let cases = [
        ("identity", EditParams::default()),
        ("kernel modules + vignette", kernel_edits()),
        ("kernel modules + vignette + 3 masks", masked()),
        ("every module incl. clarity, sharpen, b&w", everything()),
    ];
    for (name, edits) in &cases {
        let t = best_of(3, || render(full, edits, OutputSpec::Full));
        eprintln!("full 8-bit, {name}: {t:?}");
        let t = best_of(10, || render(proxy, edits, OutputSpec::Full));
        eprintln!("1/8 proxy 8-bit, {name}: {t:?}");
        let half = &pyramid.levels()[2];
        let t = best_of(10, || render(half, edits, OutputSpec::LongEdge(1600)));
        eprintln!("1/4 proxy to 1600 long edge, {name}: {t:?}");
    }
    let t = best_of(2, || render16(full, &everything(), OutputSpec::Full));
    eprintln!("full 16-bit, every module: {t:?}");
    let t = best_of(3, || {
        render(full, &everything(), OutputSpec::LongEdge(2560))
    });
    eprintln!("full source to 2560 long edge, every module: {t:?}");
}
