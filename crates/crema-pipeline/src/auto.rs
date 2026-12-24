use std::sync::LazyLock;

use crema_core::{EditParams, Enhance, LinearImage, Module, Referred, Tone};

use crate::color::decode;
use crate::local::brightness;
use crate::{OutputSpec, Render16Output, hue_saturation, render_linear, render16};

const RENDER_BUDGET: usize = 64;

/// The two modules replaced together by an automatic correction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AutoAdjustments {
    pub tone: Tone,
    pub enhance: Enhance,
}

/// Brightness percentiles that describe a picture's tones.
const PERCENTILES: [f64; 7] = [0.01, 0.1, 0.25, 0.5, 0.75, 0.9, 0.99];

const MIDTONES: std::ops::RangeInclusive<f32> = 0.15..=0.85;

/// How far a retoucher moves each percentile: a constant, then a weight for each percentile
/// of the picture as it stands. Fitted by ridge regression to 141 photos and one
/// professional's finished version of each, from the MIT-Adobe FiveK set. The last three
/// weigh how far black is lifted, how near white the brightest parts are, and how far they
/// stand above the middle, as behind a subject in shade.
type Rule = [[f64; 11]; 7];

/// For a RAW under its base look.
const SCENE: Rule = [
    [
        0.045, -0.175, -0.142, 0.010, 0.021, -0.013, -0.039, -0.025, -0.034, -0.008, 0.006,
    ],
    [
        0.195, -0.095, -0.137, 0.010, 0.049, -0.037, -0.012, -0.205, -0.039, -0.010, 0.007,
    ],
    [
        0.322, -0.049, -0.133, -0.028, 0.057, -0.084, 0.043, -0.347, -0.040, -0.024, 0.009,
    ],
    [
        0.444, -0.077, -0.112, 0.033, -0.029, -0.145, 0.055, -0.440, -0.025, -0.050, 0.026,
    ],
    [
        0.525, -0.178, -0.072, 0.045, 0.020, -0.182, -0.002, -0.507, 0.005, -0.044, 0.025,
    ],
    [
        0.554, -0.183, -0.065, 0.049, -0.058, -0.052, -0.009, -0.595, 0.030, -0.001, -0.011,
    ],
    [
        0.485, -0.063, -0.098, 0.079, -0.069, -0.002, 0.109, -0.658, 0.014, 0.146, -0.004,
    ],
];

/// For a picture already rendered, such as a JPEG. Fitted to flat renderings and to finished
/// pictures, which it leaves close to where they are.
const DISPLAY: Rule = [
    [
        -0.028, -0.226, -0.028, 0.019, 0.031, 0.008, -0.021, 0.031, -0.037, -0.019, 0.002,
    ],
    [
        0.075, -0.060, 0.006, 0.037, 0.015, 0.004, -0.008, -0.102, -0.027, 0.015, -0.001,
    ],
    [
        0.197, 0.167, -0.087, 0.136, -0.009, -0.005, -0.006, -0.243, -0.045, 0.058, 0.002,
    ],
    [
        0.340, 0.357, -0.072, 0.031, 0.050, -0.042, -0.011, -0.378, -0.060, 0.093, 0.011,
    ],
    [
        0.449, 0.419, -0.048, 0.018, -0.010, -0.118, 0.016, -0.445, -0.062, 0.093, 0.007,
    ],
    [
        0.520, 0.337, -0.047, 0.045, -0.071, -0.032, -0.089, -0.477, -0.047, 0.086, -0.009,
    ],
    [
        0.587, 0.212, -0.144, 0.079, -0.050, 0.012, 0.042, -0.717, -0.015, 0.102, 0.002,
    ],
];

/// The furthest a percentile is asked to move, however unlike the fitted photos a picture is.
const MOST_CHANGE: f64 = 0.2;

/// The share of the fitted darkening that the middle and bright tones get. The full amount
/// is no closer to the professional's versions and leaves bright pictures dull.
const DARKENING: f64 = 0.7;

/// Fits a correction to the cropped output, ignoring previous Tone and Enhance.
/// Empty, non-finite, black, and nearly uniform images have no useful correction.
pub fn auto_adjust(source: &LinearImage, context: &EditParams) -> Option<AutoAdjustments> {
    let count = usize::try_from(source.width)
        .ok()?
        .checked_mul(usize::try_from(source.height).ok()?)?;
    if count == 0
        || source.pixels.len() != count
        || source.pixels.iter().flatten().any(|v| !v.is_finite())
    {
        return None;
    }
    let image = analysis_image(source, context);
    let mut evaluator = Evaluator::new(&image, context);
    let baseline = evaluator.measure(AutoAdjustments::default())?;
    if baseline.q[6] - baseline.q[0] < 0.02 {
        return None;
    }
    Some(fit(&mut evaluator, baseline))
}

fn analysis_image(source: &LinearImage, context: &EditParams) -> LinearImage {
    let geometry = EditParams {
        geometry: context.geometry.clone(),
        ..EditParams::default()
    };
    render_linear(source, &geometry, OutputSpec::LongEdge(256))
}

struct Evaluator<'a> {
    image: &'a LinearImage,
    context: EditParams,
    renders: usize,
}

impl<'a> Evaluator<'a> {
    fn new(image: &'a LinearImage, context: &EditParams) -> Self {
        let mut context = context.clone();
        context.geometry.enabled = false;
        context.masks.enabled = false;
        context.noise.enabled = false;
        context.spots.enabled = false;
        Self {
            image,
            context,
            renders: 0,
        }
    }

    fn measure(&mut self, candidate: AutoAdjustments) -> Option<Metrics> {
        if self.renders >= RENDER_BUDGET {
            return None;
        }
        self.context.tone = Module {
            enabled: true,
            params: candidate.tone,
        };
        self.context.enhance = Module {
            enabled: true,
            params: candidate.enhance,
        };
        self.renders += 1;
        let output = render16(self.image, &self.context, OutputSpec::Full);
        Some(Metrics::read(&output))
    }
}

static LINEAR: LazyLock<Vec<f32>> = LazyLock::new(|| {
    (0..=u16::MAX)
        .map(|v| decode(f64::from(v) / 65535.0) as f32)
        .collect()
});

#[derive(Clone, Copy)]
struct Metrics {
    q: [f64; 7],
    clipped: f64,
    black: f64,
    /// The mean over midtones, where color is neither noise nor washed out.
    saturation: f64,
}

impl Metrics {
    fn read(output: &Render16Output) -> Self {
        let mut values = Vec::with_capacity(output.rgb16.len() / 3);
        let mut black = 0usize;
        let (mut saturation, mut midtones) = (0.0, 0usize);
        for p in output.rgb16.as_chunks::<3>().0 {
            let rgb = p.map(|v| LINEAR[usize::from(v)]);
            let brightness = brightness(rgb);
            values.push(brightness);
            black += usize::from(*p == [0, 0, 0]);
            if MIDTONES.contains(&brightness) {
                saturation += f64::from(hue_saturation(rgb).1);
                midtones += 1;
            }
        }
        let count = values.len();
        let mut from = 0;
        let q = PERCENTILES.map(|p| {
            let at = ((count - 1) as f64 * p).round() as usize;
            let (_, value, _) = values[from..].select_nth_unstable_by(at - from, f32::total_cmp);
            from = at;
            f64::from(*value)
        });
        Self {
            q,
            clipped: output.clipped.count() as f64 / count as f64,
            black: black as f64 / count as f64,
            saturation: saturation / midtones.max(1) as f64,
        }
    }
}

/// The percentiles a retoucher would give a picture that has `q`. None of the fitted photos
/// was pale throughout, as snow or fog can be, so such a picture is changed less, down to not
/// at all.
fn target(referred: Referred, q: [f64; 7]) -> [f64; 7] {
    let rule = match referred {
        Referred::Scene(_) => &SCENE,
        Referred::Display => &DISPLAY,
    };
    let lifted = 10.0 * (q[0] - 0.08).max(0.0);
    let white = 10.0 * (q[6] - 0.92).max(0.0);
    let backlit = 10.0 * (q[5] - q[3] - 0.4).max(0.0);
    let trust = ((0.6 - q[0]) / 0.3).clamp(0.0, 1.0);
    let mut floor = 0.0f64;
    std::array::from_fn(|i| {
        let weighed = rule[i][1..]
            .iter()
            .zip(q.into_iter().chain([lifted, white, backlit]));
        let mut change = rule[i][0] + weighed.map(|(w, v)| w * v).sum::<f64>();
        if change < 0.0 && PERCENTILES[i] >= 0.5 {
            change *= DARKENING;
        }
        floor = (q[i] + trust * change.clamp(-MOST_CHANGE, MOST_CHANGE)).clamp(floor, 1.0);
        floor
    })
}

/// A slider Auto sets, and the range it keeps to.
struct Slider {
    value: fn(&mut AutoAdjustments) -> &mut f32,
    range: (f32, f32),
}

const SLIDERS: [Slider; 5] = [
    Slider {
        value: |a| &mut a.tone.exposure_ev,
        range: (-2.0, 2.0),
    },
    Slider {
        value: |a| &mut a.enhance.contrast,
        range: (-0.5, 0.5),
    },
    Slider {
        value: |a| &mut a.tone.shadows,
        range: (-0.6, 0.6),
    },
    Slider {
        value: |a| &mut a.tone.highlights,
        range: (-0.6, 0.6),
    },
    Slider {
        value: |a| &mut a.tone.recovery,
        range: (0.0, 1.0),
    },
];

/// Weight of the sliders' size against the squared distance to the target, so that of two
/// corrections about as good the gentler wins.
const GENTLENESS: f64 = 0.0004;
/// The share of the picture a correction may newly take to white or to black.
const NEW_CLIPPING: f64 = 0.005;

const MOST_VIBRANCY: f64 = 0.4;
/// Mean midtone saturation from which a picture gets no more color.
const VIVID: f64 = 0.5;

fn fit(evaluator: &mut Evaluator<'_>, baseline: Metrics) -> AutoAdjustments {
    let goal = target(evaluator.image.referred, baseline.q);
    let score = |mut candidate: AutoAdjustments, metrics: Metrics| {
        if metrics.clipped > baseline.clipped + NEW_CLIPPING
            || metrics.black > baseline.black + NEW_CLIPPING
        {
            return f64::INFINITY;
        }
        let miss = goal.iter().zip(metrics.q).map(|(t, q)| (t - q).powi(2));
        let size = SLIDERS.iter().map(|slider| {
            let reach = f64::from(slider.range.1);
            (f64::from(*(slider.value)(&mut candidate)) / reach).powi(2)
        });
        miss.sum::<f64>() / goal.len() as f64 + GENTLENESS * size.sum::<f64>()
    };
    let mut best = AutoAdjustments::default();
    let mut toned = baseline;
    let mut lowest = score(best, baseline);
    for step in [0.4, 0.2, 0.1, 0.05, 0.025] {
        for slider in &SLIDERS {
            for direction in [-1.0, 1.0] {
                loop {
                    let mut candidate = best;
                    let value = (slider.value)(&mut candidate);
                    *value = (*value + direction * step * slider.range.1)
                        .clamp(slider.range.0, slider.range.1);
                    if candidate == best {
                        break;
                    }
                    let Some(metrics) = evaluator.measure(candidate) else {
                        break;
                    };
                    let next = score(candidate, metrics);
                    if next >= lowest {
                        break;
                    }
                    (best, toned, lowest) = (candidate, metrics, next);
                }
            }
        }
    }
    best.enhance.vibrancy = vibrancy(toned.saturation);
    for value in SLIDERS.map(|slider| slider.value) {
        round(value(&mut best));
    }
    round(&mut best.enhance.vibrancy);
    best
}

/// To the hundredths a slider shows.
fn round(value: &mut f32) {
    *value = (*value * 100.0).round() / 100.0;
}

/// Retouchers add color to a muted picture and leave a vivid one alone. A picture without
/// color, such as a black and white one, has none to strengthen.
fn vibrancy(saturation: f64) -> f32 {
    if saturation < 0.02 {
        return 0.0;
    }
    (MOST_VIBRANCY * (1.0 - saturation / VIVID).max(0.0)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::encode;
    use crema_core::{BaseLook, CropRect};

    #[test]
    fn prepared_analysis_matches_the_normal_render_with_preserved_modules() {
        let source = LinearImage::new(
            320,
            280,
            (0..320 * 280)
                .map(|i| {
                    let v = i as f32 / (320.0 * 280.0);
                    [v * 0.8, v, v * 1.2]
                })
                .collect(),
        )
        .unwrap()
        .with_referred(Referred::Scene(BaseLook::default()));
        let mut context = EditParams::default();
        context.geometry.enabled = true;
        context.geometry.params.straighten_deg = 1.5;
        context.geometry.params.crop = Some(CropRect {
            x: 0.05,
            y: 0.1,
            width: 0.9,
            height: 0.8,
        });
        context.white_balance.enabled = true;
        context.white_balance.params.temperature_k = 5300.0;
        context.detail.enabled = true;
        context.detail.params.clarity = 0.2;
        context.detail.params.sharpen = 0.1;
        context.vignette.enabled = true;
        context.vignette.params.amount = 0.2;
        context.levels.enabled = true;
        context.levels.params.gamma = 1.1;
        context.curves.enabled = true;
        context.curves.params.red.points[1].y = 0.95;
        context.hsl.enabled = true;
        context.hsl.params.bands[0].saturation = -0.2;
        context.split_toning.enabled = true;
        context.split_toning.params.highlight_saturation = 0.1;
        let before = context.clone();
        let prepared = analysis_image(&source, &context);
        assert!(prepared.width.max(prepared.height) <= 256);
        assert_eq!(prepared.referred, source.referred);
        let mut evaluator = Evaluator::new(&prepared, &context);
        evaluator.measure(AutoAdjustments::default()).unwrap();
        let actual = render16(&prepared, &evaluator.context, OutputSpec::Full);
        let direct = render16(&source, &context, OutputSpec::LongEdge(256));
        assert_eq!(actual.rgb16, direct.rgb16);
        assert_eq!(context, before);
    }

    #[test]
    fn the_actual_renderer_stays_within_the_fixed_evaluation_budget() {
        let image = LinearImage::new(
            32,
            32,
            (0..1024)
                .map(|i| {
                    let v = i as f32 / 1023.0;
                    [v * 0.4, v * 0.45, v * 0.5]
                })
                .collect(),
        )
        .unwrap();
        let mut evaluator = Evaluator::new(&image, &EditParams::default());
        let baseline = evaluator.measure(AutoAdjustments::default()).unwrap();
        let auto = fit(&mut evaluator, baseline);
        assert!(evaluator.renders > 10);
        assert!(evaluator.renders <= RENDER_BUDGET);
        for _ in 0..RENDER_BUDGET {
            evaluator.measure(auto);
        }
        assert_eq!(evaluator.renders, RENDER_BUDGET);
        assert!(evaluator.measure(auto).is_none());
    }

    #[test]
    fn scene_metrics_include_exactly_one_base_look_and_count_display_clipping() {
        let look = BaseLook::new(1.0, 1.0, 1.0, 1.0).unwrap();
        let image = LinearImage::new(3, 1, vec![[0.045; 3], [0.09; 3], [2.0; 3]])
            .unwrap()
            .with_referred(Referred::Scene(look));
        let mut evaluator = Evaluator::new(&image, &EditParams::default());
        let metrics = evaluator.measure(AutoAdjustments::default()).unwrap();
        let middle_gray = encode(0.18);
        assert!((metrics.q[3] - middle_gray).abs() < 2.0 / 65535.0);
        assert_eq!(metrics.clipped, 0.0);
    }
}
