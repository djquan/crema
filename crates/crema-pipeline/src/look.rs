use crema_core::BaseLook;

use crate::lut::SqrtLut;

/// Scene values past this many times sensor white take the curve's value here.
pub const SCENE_MAX: f64 = 16.0;

/// The base look on one channel: display-linear in `[0, white)` from scene-linear `x`.
/// Negative and NaN input give 0.
pub fn apply(look: &BaseLook, x: f64) -> f64 {
    let x = x.max(0.0);
    let contrast = f64::from(look.contrast());
    let skew = f64::from(look.skew());
    let white = f64::from(look.white());
    let grey_in = f64::from(BaseLook::GREY) * 2f64.powf(-f64::from(look.exposure_ev()));
    let at_grey = (f64::from(BaseLook::GREY) / white).powf(1.0 / skew);
    let k = grey_in.powf(contrast) * (1.0 / at_grey - 1.0);
    white * (1.0 / (1.0 + k / x.powf(contrast))).powf(skew)
}

/// `apply` composed with `encode`, sampled for the output loop.
pub fn transfer(look: &BaseLook, encode: impl Fn(f64) -> f64) -> SqrtLut<1> {
    SqrtLut::bake(SCENE_MAX, |x| [encode(apply(look, x))])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn looks() -> Vec<BaseLook> {
        vec![
            BaseLook::default(),
            BaseLook::new(0.0, 1.0, 1.0, 1.0).unwrap(),
            BaseLook::new(1.5, 1.6, 1.2, 1.05).unwrap(),
            BaseLook::new(-0.7, 2.5, 0.6, 0.95).unwrap(),
        ]
    }

    #[test]
    fn maps_zero_and_junk_to_zero() {
        for look in looks() {
            assert_eq!(apply(&look, 0.0), 0.0, "{look:?}");
            assert_eq!(apply(&look, -3.0), 0.0, "{look:?}");
            assert_eq!(apply(&look, f64::NAN), 0.0, "{look:?}");
        }
    }

    #[test]
    fn scene_grey_lands_on_display_grey() {
        for look in looks() {
            let grey_in = f64::from(BaseLook::GREY) * 2f64.powf(-f64::from(look.exposure_ev()));
            assert!(
                (apply(&look, grey_in) - f64::from(BaseLook::GREY)).abs() < 1e-9,
                "{look:?}: {}",
                apply(&look, grey_in)
            );
        }
    }

    #[test]
    fn rises_monotonically_and_stays_under_white() {
        for look in looks() {
            let mut previous = 0.0;
            for i in 1..=20_000 {
                let x = (i as f64 / 20_000.0).powi(3) * 1e4;
                let y = apply(&look, x);
                assert!(y > previous, "{look:?}: not rising at {x}");
                assert!(y < f64::from(look.white()), "{look:?}: {y} at {x}");
                previous = y;
            }
        }
    }

    #[test]
    fn huge_inputs_are_finite_and_approach_white() {
        for look in looks() {
            for x in [1e6, 1e12, 1e30, f64::MAX, f64::INFINITY] {
                let y = apply(&look, x);
                assert!(y.is_finite(), "{look:?} at {x}");
                assert!(
                    (y - f64::from(look.white())).abs() < 1e-3,
                    "{look:?} at {x}: {y}"
                );
            }
        }
    }

    #[test]
    fn is_continuous() {
        for look in looks() {
            for i in 0..100_000 {
                let x = i as f64 / 10_000.0;
                let step = (apply(&look, x + 1e-7) - apply(&look, x)).abs();
                assert!(step < 1e-4, "{look:?}: jump of {step} at {x}");
            }
        }
    }

    #[test]
    fn exposure_moves_the_pivot_by_powers_of_two() {
        let base = BaseLook::new(0.0, 1.4, 1.1, 1.0).unwrap();
        let lifted = base.plus_exposure(1.0);
        for x in [0.01, 0.09, 0.18, 0.5, 1.0] {
            assert!((apply(&lifted, x) - apply(&base, 2.0 * x)).abs() < 1e-12);
        }
    }

    #[test]
    fn the_sampled_transfer_matches_the_exact_one() {
        let encode = |y: f64| y.powf(1.0 / 2.2);
        for look in looks() {
            let lut = transfer(&look, encode);
            for i in 0..=100_000 {
                let x = i as f64 / 100_000.0 * SCENE_MAX;
                let exact = encode(apply(&look, x));
                let got = f64::from(lut.sample(x as f32)[0]);
                assert!((got - exact).abs() < 1.0 / 65535.0, "{look:?} at {x}");
            }
            assert_eq!(lut.sample(1e9)[0], lut.sample(SCENE_MAX as f32)[0]);
            assert_eq!(lut.sample(-1.0)[0], 0.0);
        }
    }
}
