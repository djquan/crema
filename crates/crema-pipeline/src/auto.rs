use crema_core::{EditParams, Enhance, LinearImage, Module, Tone};

use crate::color::{decode, encode, luma};
use crate::{OutputSpec, Render16Output, hue_saturation, render_linear, render16};

const RENDER_BUDGET: usize = 48;
const MIN_IMPROVEMENT: f64 = 0.0001;

/// The two modules replaced together by an automatic correction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AutoAdjustments {
    pub tone: Tone,
    pub enhance: Enhance,
}

/// Fits a gentle correction to the cropped output, ignoring previous Tone and Enhance.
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
    if baseline.q[4] - baseline.q[0] < 0.02 {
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
    chroma_pixels: Vec<usize>,
}

impl<'a> Evaluator<'a> {
    fn new(image: &'a LinearImage, context: &EditParams) -> Self {
        let mut context = context.clone();
        context.geometry.enabled = false;
        Self {
            image,
            context,
            renders: 0,
            chroma_pixels: Vec::new(),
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
        let output = render16(self.image, &self.context, OutputSpec::Full);
        if self.renders == 0 && !self.context.black_white.enabled {
            self.chroma_pixels = output
                .rgb16
                .as_chunks::<3>()
                .0
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    let rgb = linear_rgb(p);
                    let y = encode(f64::from(luma(rgb)));
                    let sat = hue_saturation(rgb).1;
                    ((0.15..=0.85).contains(&y) && (0.03..=0.45).contains(&sat)).then_some(i)
                })
                .collect();
        }
        self.renders += 1;
        Some(Metrics::read(&output, &self.chroma_pixels))
    }
}

fn linear_rgb(pixel: &[u16]) -> [f32; 3] {
    std::array::from_fn(|c| decode(f64::from(pixel[c]) / 65535.0) as f32)
}

#[derive(Clone, Copy)]
struct Metrics {
    q: [f64; 5],
    clipped: f64,
    black: f64,
    saturation: f64,
}

impl Metrics {
    fn read(output: &Render16Output, chroma_pixels: &[usize]) -> Self {
        let mut values = Vec::with_capacity(output.rgb16.len() / 3);
        let mut clipped = 0usize;
        let mut black = 0usize;
        for p in output.rgb16.as_chunks::<3>().0 {
            values.push(encode(f64::from(luma(linear_rgb(p)))));
            clipped += usize::from(p.contains(&u16::MAX));
            black += usize::from(*p == [0, 0, 0]);
        }
        values.sort_unstable_by(f64::total_cmp);
        let count = values.len();
        let q =
            [0.01, 0.1, 0.5, 0.9, 0.99].map(|p| values[((count - 1) as f64 * p).round() as usize]);
        let saturation = chroma_pixels
            .iter()
            .map(|i| f64::from(hue_saturation(linear_rgb(&output.rgb16[i * 3..i * 3 + 3])).1))
            .sum::<f64>()
            / chroma_pixels.len().max(1) as f64;
        Self {
            q,
            clipped: clipped as f64 / count as f64,
            black: black as f64 / count as f64,
            saturation,
        }
    }

    fn span(self) -> f64 {
        self.q[3] - self.q[1]
    }
}

struct Goal {
    median: (f64, f64),
    span: f64,
    exposure: f32,
    shadows: f32,
    contrast: f32,
}

impl Goal {
    fn new(baseline: Metrics) -> Self {
        let high = baseline.q[1] > 0.4 && baseline.q[2] > 0.7;
        let low = baseline.q[3] < 0.45 && baseline.q[2] < 0.22;
        let median = if high {
            (baseline.q[2] - 0.03, baseline.q[2] + 0.03)
        } else if low {
            (baseline.q[2] - 0.04, baseline.q[2] + 0.04)
        } else {
            (0.42, 0.62)
        };
        let span = if high || low || !(0.25..=0.55).contains(&baseline.span()) {
            0.0
        } else {
            (baseline.span() + 0.04).min(0.55)
        };
        Self {
            median,
            span,
            exposure: if high {
                0.35
            } else if low {
                0.5
            } else {
                1.5
            },
            shadows: if high {
                0.0
            } else if low {
                0.15
            } else {
                0.5
            },
            contrast: if high { 0.0 } else { 0.25 },
        }
    }

    fn endpoints(&self, metrics: Metrics) -> f64 {
        (0.07 - metrics.q[1]).max(0.0).powi(2) + (metrics.q[3] - 0.96).max(0.0).powi(2)
    }

    fn score(&self, candidate: AutoAdjustments, metrics: Metrics, baseline: Metrics) -> f64 {
        if metrics.clipped > baseline.clipped + 0.005
            || metrics.black > baseline.black + 0.005
            || (metrics.span() < baseline.span() * 0.9
                && self.endpoints(metrics) >= self.endpoints(baseline))
        {
            return f64::INFINITY;
        }
        let median = (self.median.0 - metrics.q[2])
            .max(0.0)
            .max(metrics.q[2] - self.median.1);
        let size = [
            candidate.tone.exposure_ev / self.exposure,
            candidate.tone.recovery / 0.75,
            candidate.tone.shadows / 0.5,
            candidate.tone.highlights / 0.5,
            candidate.enhance.contrast / 0.25,
        ]
        .map(|v| f64::from(v).powi(2))
        .iter()
        .sum::<f64>();
        4.0 * median.powi(2)
            + self.endpoints(metrics)
            + 0.5 * (self.span - metrics.span()).max(0.0).powi(2)
            + 0.001 * size
    }
}

fn fit(evaluator: &mut Evaluator<'_>, baseline: Metrics) -> AutoAdjustments {
    let goal = Goal::new(baseline);
    let neutral = AutoAdjustments::default();
    let baseline_score = goal.score(neutral, baseline, baseline);
    let mut best = neutral;
    let mut measured = baseline;
    let mut score = baseline_score;
    let mut previous_exposure = None;
    for step in -6..=6 {
        let mut candidate = neutral;
        candidate.tone.exposure_ev = (step as f32 * 0.25).clamp(-goal.exposure, goal.exposure);
        let exposure = candidate.tone.exposure_ev;
        if exposure == 0.0 || previous_exposure == Some(exposure) {
            continue;
        }
        previous_exposure = Some(exposure);
        if let Some(metrics) = evaluator.measure(candidate) {
            let next = goal.score(candidate, metrics, baseline);
            if next < score {
                (best, measured, score) = (candidate, metrics, next);
            }
        }
    }
    for scale in [1.0, 0.25] {
        for coordinate in 0..5 {
            let center = best;
            for direction in [-1.0, 1.0] {
                let mut candidate = center;
                let offset = direction * scale;
                match coordinate {
                    0 => {
                        candidate.tone.exposure_ev = (center.tone.exposure_ev + offset * 0.25)
                            .clamp(-goal.exposure, goal.exposure)
                    }
                    1 => {
                        candidate.tone.recovery =
                            (center.tone.recovery + offset * 0.25).clamp(0.0, 0.75)
                    }
                    2 => {
                        candidate.tone.shadows =
                            (center.tone.shadows + offset * 0.2).clamp(0.0, goal.shadows)
                    }
                    3 => {
                        candidate.tone.highlights =
                            (center.tone.highlights + offset * 0.2).clamp(-0.5, 0.0)
                    }
                    _ => {
                        candidate.enhance.contrast =
                            (center.enhance.contrast + offset * 0.1).clamp(-0.25, goal.contrast)
                    }
                }
                if candidate == best || candidate == center {
                    continue;
                }
                if let Some(metrics) = evaluator.measure(candidate) {
                    let next = goal.score(candidate, metrics, baseline);
                    if next < score {
                        (best, measured, score) = (candidate, metrics, next);
                    }
                }
            }
        }
    }
    if baseline_score - score < MIN_IMPROVEMENT {
        (best, measured, score) = (neutral, baseline, baseline_score);
    }
    if evaluator.chroma_pixels.len() * 20 >= evaluator.image.pixels.len() {
        let target = (measured.saturation * 1.05).min(measured.saturation + 0.02);
        let mut distance = (target - measured.saturation).abs();
        let center = best;
        for vibrancy in [0.05, 0.1, 0.15] {
            let mut candidate = center;
            candidate.enhance.vibrancy = vibrancy;
            if let Some(metrics) = evaluator.measure(candidate) {
                let next_distance = (target - metrics.saturation).abs();
                if next_distance < distance
                    && goal.score(candidate, metrics, baseline) <= score + MIN_IMPROVEMENT
                {
                    best = candidate;
                    distance = next_distance;
                }
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crema_core::{BaseLook, CropRect, Referred};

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
        assert!((metrics.q[2] - middle_gray).abs() < 2.0 / 65535.0);
        assert_eq!(metrics.clipped, 0.0);
        let render = render16(&image, &EditParams::default(), OutputSpec::Full);
        assert_eq!(render.clipped.count(), 1);
    }
}
