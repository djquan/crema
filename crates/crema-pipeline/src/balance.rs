use crema_core::{EditParams, LinearImage, WhiteBalance};

use crate::color::{NEUTRAL_TEMPERATURE_K, TEMPERATURE_RANGE_K, mul_vec, white_balance_matrix};
use crate::{OutputSpec, render_linear};

/// The White Balance setting under which `color`, a working-space value as decoded, comes
/// out grey. A black or non-finite color gives the neutral setting.
pub fn neutral_white_balance(color: [f32; 3]) -> WhiteBalance {
    let c = color.map(f64::from);
    if !c.iter().all(|v| v.is_finite() && *v > 0.0) {
        return WhiteBalance::default();
    }
    let cast = |mired: f64, tint: f64| {
        let v = mul_vec(&white_balance_matrix(1e6 / mired, tint), c);
        let mean = (v[0] + v[1] + v[2]) / 3.0;
        v.iter().map(|x| (x / mean - 1.0).powi(2)).sum::<f64>()
    };
    let (lo, hi) = (1e6 / TEMPERATURE_RANGE_K.1, 1e6 / TEMPERATURE_RANGE_K.0);
    let mut best = (1e6 / NEUTRAL_TEMPERATURE_K, 0.0);
    let mut step = ((hi - lo) / 40.0, 0.05);
    let mut span = (40, 20);
    for _ in 0..6 {
        let center = best;
        for i in -span.0..=span.0 {
            for j in -span.1..=span.1 {
                let candidate = (
                    (center.0 + f64::from(i) * step.0).clamp(lo, hi),
                    (center.1 + f64::from(j) * step.1).clamp(-1.0, 1.0),
                );
                if cast(candidate.0, candidate.1) < cast(best.0, best.1) {
                    best = candidate;
                }
            }
        }
        step = (step.0 / 5.0, step.1 / 5.0);
        span = (6, 6);
    }
    WhiteBalance {
        temperature_k: (1e6 / best.0) as f32,
        tint: best.1 as f32,
    }
}

/// Grey edge (van de Weijer, Gevers and Gijsenij, 2007): the setting that makes the average
/// step between neighbouring pixels grey. Unlike the average color, it does not mistake a
/// large plain area, such as a lawn or a blue sky, for a cast. Clipped and black pixels are
/// left out. A picture without edges gives the neutral setting.
pub fn auto_white_balance(image: &LinearImage) -> WhiteBalance {
    let small = render_linear(image, &EditParams::default(), OutputSpec::LongEdge(128));
    let width = small.width as usize;
    if width == 0 {
        return WhiteBalance::default();
    }
    let usable =
        |p: &[f32; 3]| p.iter().all(|v| v.is_finite() && *v < 0.98) && p.iter().any(|v| *v > 0.002);
    let mut steps = [0.0f64; 3];
    for (upper, lower) in small
        .pixels
        .chunks_exact(width)
        .zip(small.pixels.chunks_exact(width).skip(1))
    {
        for (pair, below) in upper.windows(2).zip(lower) {
            let (here, right) = (&pair[0], &pair[1]);
            if [here, right, below].into_iter().all(usable) {
                // A flat color can differ by a few ulps after repeated resampling.
                // Keep all three channels when any one has a real edge.
                let edge = [0, 1, 2].map(|c| (right[c] - here[c]).hypot(below[c] - here[c]));
                let scale = here.iter().copied().fold(0.0, f32::max);
                if edge.iter().any(|&v| v > 32.0 * f32::EPSILON * scale) {
                    for c in 0..3 {
                        steps[c] += f64::from(edge[c]);
                    }
                }
            }
        }
    }
    let brightest = steps.into_iter().fold(0.0, f64::max);
    if brightest == 0.0 {
        return WhiteBalance::default();
    }
    neutral_white_balance(steps.map(|v| (v / brightest) as f32))
}
