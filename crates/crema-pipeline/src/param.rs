//! Slider values arrive from sidecars and the UI unchecked. Each reader clamps to the
//! range documented on the `crema_core` field and maps anything non-finite to neutral.

use crema_core::Levels;

use crate::color::{NEUTRAL_TEMPERATURE_K, TEMPERATURE_RANGE_K};

pub const EXPOSURE_RANGE_EV: f64 = 5.0;
pub const HSL_MAX_HUE_SHIFT_DEG: f64 = 30.0;
pub const SPLIT_TONE_STRENGTH: f64 = 0.4;
pub const STRAIGHTEN_MAX_DEG: f64 = 45.0;
pub const VIGNETTE_MAX_EV: f64 = 2.0;

fn clamp(v: f32, lo: f64, hi: f64, neutral: f64) -> f64 {
    if v.is_finite() {
        f64::from(v).clamp(lo, hi)
    } else {
        neutral
    }
}

pub fn signed(v: f32) -> f64 {
    clamp(v, -1.0, 1.0, 0.0)
}

pub fn fraction(v: f32) -> f64 {
    clamp(v, 0.0, 1.0, 0.0)
}

pub fn exposure(v: f32) -> f64 {
    clamp(v, -EXPOSURE_RANGE_EV, EXPOSURE_RANGE_EV, 0.0)
}

pub fn temperature(v: f32) -> f64 {
    clamp(
        v,
        TEMPERATURE_RANGE_K.0,
        TEMPERATURE_RANGE_K.1,
        NEUTRAL_TEMPERATURE_K,
    )
}

pub fn range(v: f32) -> f64 {
    clamp(v, 0.05, 2.0, 1.0)
}

pub fn hue_deg(v: f32) -> f64 {
    clamp(v, f64::MIN, f64::MAX, 0.0).rem_euclid(360.0)
}

pub fn straighten_deg(v: f32) -> f64 {
    clamp(v, -STRAIGHTEN_MAX_DEG, STRAIGHTEN_MAX_DEG, 0.0)
}

/// Black and white points at least 1/1000 apart, gamma within 0.1 to 10.
pub fn levels(l: &Levels) -> (f64, f64, f64) {
    let black = clamp(l.black, 0.0, 0.999, 0.0);
    let white = clamp(l.white, 0.0, 1.0, 1.0).max(black + 0.001);
    (black, white, clamp(l.gamma, 0.1, 10.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_finite_values_read_as_neutral() {
        for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(signed(v), 0.0);
            assert_eq!(fraction(v), 0.0);
            assert_eq!(exposure(v), 0.0);
            assert_eq!(temperature(v), NEUTRAL_TEMPERATURE_K);
            assert_eq!(range(v), 1.0);
            assert_eq!(hue_deg(v), 0.0);
            assert_eq!(straighten_deg(v), 0.0);
        }
    }

    #[test]
    fn values_clamp_to_documented_ranges() {
        assert_eq!(signed(3.0), 1.0);
        assert_eq!(signed(-3.0), -1.0);
        assert_eq!(fraction(-0.5), 0.0);
        assert_eq!(exposure(9.0), 5.0);
        assert_eq!(temperature(100.0), 2000.0);
        assert_eq!(temperature(1e6), 25000.0);
        assert_eq!(range(0.0), 0.05);
        assert_eq!(hue_deg(-90.0), 270.0);
        assert_eq!(hue_deg(725.0), 5.0);
        assert_eq!(straighten_deg(90.0), 45.0);
    }

    #[test]
    fn levels_keep_white_above_black() {
        let (b, w, g) = levels(&Levels {
            black: 0.8,
            white: 0.2,
            gamma: 0.0,
        });
        assert!(w > b);
        assert_eq!(g, 0.1);
        let (b, w, _) = levels(&Levels {
            black: 1.0,
            white: 1.0,
            gamma: 1.0,
        });
        assert!(w > b && w <= 1.0 + 1e-9, "{b} {w}");
        let (b, w, _) = levels(&Levels {
            black: 0.5,
            white: 0.5,
            gamma: 1.0,
        });
        assert!((b - 0.5).abs() < 1e-9 && (w - 0.501).abs() < 1e-9);
        assert_eq!(levels(&Levels::default()), (0.0, 1.0, 1.0));
    }
}
