use crema_core::{LinearImage, WhiteBalance};

use crate::color::{NEUTRAL_TEMPERATURE_K, TEMPERATURE_RANGE_K, mul_vec, white_balance_matrix};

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

/// Grey world: the setting that makes the average of the unclipped, not-black pixels grey.
pub fn auto_white_balance(image: &LinearImage) -> WhiteBalance {
    let (sum, n) = image
        .pixels
        .iter()
        .filter(|p| p.iter().all(|v| v.is_finite() && *v > 0.002 && *v < 0.98))
        .fold(([0.0f64; 3], 0usize), |(sum, n), p| {
            (std::array::from_fn(|c| sum[c] + f64::from(p[c])), n + 1)
        });
    if n == 0 {
        return WhiteBalance::default();
    }
    neutral_white_balance(sum.map(|v| (v / n as f64) as f32))
}
