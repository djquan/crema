use crate::color::smoothstep;

// The grid fits in a small index, so sampling avoids a float-to-usize
// conversion for each color channel.
const LUT_SIZE: u16 = 4096;

/// A function of a non-negative linear value, sampled on a square-root grid so the dark
/// end, where the eye is most sensitive, gets most of the entries. Inputs past `max`
/// clamp to the last entry.
#[derive(Clone, Debug)]
pub struct SqrtLut<const K: usize> {
    table: Box<[[f32; K]; LUT_SIZE as usize + 1]>,
    index_scale: f32,
}

impl<const K: usize> SqrtLut<K> {
    pub fn bake(max: f64, f: impl Fn(f64) -> [f64; K]) -> SqrtLut<K> {
        let table = (0..=LUT_SIZE)
            .map(|i| {
                let t = i as f64 / LUT_SIZE as f64;
                f(max * t * t).map(|v| v as f32)
            })
            .collect::<Vec<_>>()
            .try_into()
            .expect("one entry at every grid point");
        SqrtLut {
            table,
            index_scale: (LUT_SIZE as f64 / max.sqrt()) as f32,
        }
    }

    #[inline]
    pub fn sample(&self, x: f32) -> [f32; K] {
        let t = (x.max(0.0).sqrt() * self.index_scale).min(LUT_SIZE as f32);
        let i = usize::from((t as u16).min(LUT_SIZE - 1));
        let frac = t - i as f32;
        let (a, b) = (self.table[i], self.table[i + 1]);
        std::array::from_fn(|k| a[k] + (b[k] - a[k]) * frac)
    }
}

/// HSL and black & white band centers in degrees: red, orange, yellow, green, aqua, blue,
/// purple, magenta.
pub const BAND_CENTERS: [f64; 8] = [0.0, 30.0, 60.0, 120.0, 180.0, 240.0, 270.0, 300.0];

/// How much each band claims `hue_deg`. With every `range` at 1 the weights of the two
/// neighboring bands sum to 1, so moving all bands together moves every hue together.
/// `range` widens or narrows a band's reach toward each neighbor.
pub fn band_weights(hue_deg: f64, ranges: [f64; 8]) -> [f64; 8] {
    std::array::from_fn(|i| {
        let center = BAND_CENTERS[i];
        let next = BAND_CENTERS[(i + 1) % 8] + if i == 7 { 360.0 } else { 0.0 };
        let prev = BAND_CENTERS[(i + 7) % 8] - if i == 0 { 360.0 } else { 0.0 };
        let d = (hue_deg - center + 540.0).rem_euclid(360.0) - 180.0;
        let span = if d >= 0.0 {
            next - center
        } else {
            center - prev
        };
        1.0 - smoothstep(0.0, 1.0, d.abs() / (span * ranges[i]))
    })
}

pub const HUE_SIZE: usize = 360;

/// A function of hue, one entry per degree, wrapping at 360. Hue is given in hexcone
/// sector units, 0 to 6.
#[derive(Clone, Debug)]
pub struct HueTable<const K: usize> {
    table: Vec<[f32; K]>,
}

impl<const K: usize> HueTable<K> {
    pub fn bake(f: impl Fn(f64) -> [f64; K]) -> HueTable<K> {
        let mut table: Vec<[f32; K]> = (0..HUE_SIZE)
            .map(|d| f(d as f64).map(|v| v as f32))
            .collect();
        table.push(table[0]);
        HueTable { table }
    }

    #[inline]
    pub fn sample(&self, sector: f32) -> [f32; K] {
        let t = (sector * (HUE_SIZE as f32 / 6.0)).clamp(0.0, HUE_SIZE as f32);
        let i = (t as usize).min(HUE_SIZE - 1);
        let frac = t - i as f32;
        let (a, b) = (self.table[i], self.table[i + 1]);
        std::array::from_fn(|k| a[k] + (b[k] - a[k]) * frac)
    }
}

/// Hexcone hue in sectors (0 to 6, red at 0) and saturation (0 to 1) of the non-negative
/// part of a pixel.
#[inline]
pub fn hue_saturation(p: [f32; 3]) -> (f32, f32) {
    let [r, g, b] = p.map(|v| v.max(0.0));
    let max = r.max(g).max(b);
    let d = max - r.min(g).min(b);
    if d <= 0.0 {
        return (0.0, 0.0);
    }
    let hue = if max == r {
        let h = (g - b) / d;
        if h < 0.0 { h + 6.0 } else { h }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (hue, d / max)
}

/// A monotone piecewise cubic through control points (Fritsch-Carlson), flat before the
/// first point and continuing with slope 1 after the last.
#[derive(Clone, Debug)]
pub struct MonotoneCubic {
    xs: Vec<f64>,
    ys: Vec<f64>,
    slopes: Vec<f64>,
}

impl MonotoneCubic {
    /// `None` when fewer than two distinct finite x positions remain after sorting.
    pub fn new(points: impl IntoIterator<Item = (f64, f64)>) -> Option<MonotoneCubic> {
        let mut pts: Vec<(f64, f64)> = points
            .into_iter()
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .map(|(x, y)| (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)))
            .collect();
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        pts.dedup_by(|later, earlier| {
            let same = later.0 - earlier.0 < 1e-6;
            if same {
                *earlier = *later;
            }
            same
        });
        if pts.len() < 2 {
            return None;
        }
        let (xs, ys): (Vec<f64>, Vec<f64>) = pts.into_iter().unzip();
        let n = xs.len();
        let secants: Vec<f64> = (0..n - 1)
            .map(|k| (ys[k + 1] - ys[k]) / (xs[k + 1] - xs[k]))
            .collect();
        let mut slopes = vec![0.0; n];
        slopes[0] = secants[0];
        slopes[n - 1] = secants[n - 2];
        for k in 1..n - 1 {
            let (d0, d1) = (secants[k - 1], secants[k]);
            if d0 * d1 > 0.0 {
                let (h0, h1) = (xs[k] - xs[k - 1], xs[k + 1] - xs[k]);
                slopes[k] = 3.0 * (h0 + h1) / ((2.0 * h1 + h0) / d0 + (h1 + 2.0 * h0) / d1);
            }
        }
        for k in 0..n - 1 {
            let d = secants[k];
            if d == 0.0 {
                slopes[k] = 0.0;
                slopes[k + 1] = 0.0;
                continue;
            }
            let (a, b) = (slopes[k] / d, slopes[k + 1] / d);
            let r = a.hypot(b);
            if r > 3.0 {
                slopes[k] *= 3.0 / r;
                slopes[k + 1] *= 3.0 / r;
            }
        }
        Some(MonotoneCubic { xs, ys, slopes })
    }

    pub fn eval(&self, x: f64) -> f64 {
        let n = self.xs.len();
        if x <= self.xs[0] {
            return self.ys[0];
        }
        if x >= self.xs[n - 1] {
            return self.ys[n - 1] + (x - self.xs[n - 1]);
        }
        let k = self.xs.partition_point(|&p| p <= x) - 1;
        let h = self.xs[k + 1] - self.xs[k];
        let t = (x - self.xs[k]) / h;
        let (t2, t3) = (t * t, t * t * t);
        (2.0 * t3 - 3.0 * t2 + 1.0) * self.ys[k]
            + (t3 - 2.0 * t2 + t) * h * self.slopes[k]
            + (-2.0 * t3 + 3.0 * t2) * self.ys[k + 1]
            + (t3 - t2) * h * self.slopes[k + 1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqrt_lut_reproduces_identity_tightly() {
        let lut = SqrtLut::bake(16.0, |x| [x]);
        for i in 0..=100_000 {
            let x = i as f32 / 100_000.0 * 16.0;
            assert!((lut.sample(x)[0] - x).abs() <= 1e-6 * x.max(1.0), "x = {x}");
        }
        assert_eq!(lut.sample(-3.0)[0], 0.0);
        assert_eq!(lut.sample(1e9)[0], 16.0);
    }

    #[test]
    fn band_weights_partition_unity_at_default_range() {
        for d in 0..3600 {
            let w = band_weights(f64::from(d) / 10.0, [1.0; 8]);
            let sum: f64 = w.iter().sum();
            assert!((sum - 1.0).abs() < 1e-12, "hue {d}: {w:?}");
        }
        for (i, c) in BAND_CENTERS.iter().enumerate() {
            let w = band_weights(*c, [1.0; 8]);
            assert_eq!(w[i], 1.0);
            assert_eq!(w.iter().sum::<f64>(), 1.0);
        }
    }

    #[test]
    fn narrow_range_confines_a_band() {
        let mut ranges = [1.0; 8];
        ranges[3] = 0.25;
        assert_eq!(band_weights(150.0, ranges)[3], 0.0);
        assert!(band_weights(125.0, ranges)[3] > 0.5);
    }

    #[test]
    fn hexcone_hue_of_primaries() {
        let cases = [
            ([1.0, 0.0, 0.0], 0.0),
            ([1.0, 1.0, 0.0], 1.0),
            ([0.0, 1.0, 0.0], 2.0),
            ([0.0, 1.0, 1.0], 3.0),
            ([0.0, 0.0, 1.0], 4.0),
            ([1.0, 0.0, 1.0], 5.0),
            ([1.0, 0.0, 0.5], 5.5),
        ];
        for (p, hue) in cases {
            assert_eq!(hue_saturation(p), (hue, 1.0), "{p:?}");
        }
        assert_eq!(hue_saturation([0.3, 0.3, 0.3]), (0.0, 0.0));
        assert_eq!(hue_saturation([0.0, 0.0, 0.0]), (0.0, 0.0));
        assert_eq!(hue_saturation([0.5, 0.25, 0.25]), (0.0, 0.5));
    }

    #[test]
    fn hue_table_wraps() {
        let table = HueTable::bake(|deg| [deg]);
        assert_eq!(table.sample(1.0)[0], 60.0);
        assert!((table.sample(6.0 - 1.0 / 120.0)[0] - 179.5).abs() < 1e-4);
        assert_eq!(table.sample(6.0)[0], 0.0);
    }

    #[test]
    fn cubic_interpolates_and_extends() {
        let c = MonotoneCubic::new([(0.0, 0.0), (0.5, 0.7), (1.0, 1.0)]).unwrap();
        assert!((c.eval(0.5) - 0.7).abs() < 1e-12);
        assert_eq!(c.eval(-1.0), 0.0);
        assert!((c.eval(1.5) - 1.5).abs() < 1e-12);
        let d = MonotoneCubic::new([(0.0, 0.0), (1.0, 1.0)]).unwrap();
        for i in 0..=100 {
            let x = f64::from(i) / 100.0;
            assert!((d.eval(x) - x).abs() < 1e-12);
        }
    }

    #[test]
    fn cubic_rejects_degenerate_input_and_dedups() {
        assert!(MonotoneCubic::new([]).is_none());
        assert!(MonotoneCubic::new([(0.5, 0.5)]).is_none());
        assert!(MonotoneCubic::new([(0.5, 0.1), (0.5, 0.9)]).is_none());
        assert!(MonotoneCubic::new([(f64::NAN, 0.0), (1.0, 1.0)]).is_none());
        let c = MonotoneCubic::new([(1.0, 1.0), (0.0, 0.2), (0.0, 0.0)]).unwrap();
        assert_eq!(c.eval(0.0), 0.0);
    }

    #[test]
    fn cubic_stays_monotone_and_never_overshoots() {
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for _ in 0..2000 {
            let n = 2 + (next() * 6.0) as usize;
            let mut xs: Vec<f64> = (0..n).map(|_| next()).collect();
            let mut ys: Vec<f64> = (0..n).map(|_| next()).collect();
            xs.sort_by(f64::total_cmp);
            ys.sort_by(f64::total_cmp);
            let Some(c) = MonotoneCubic::new(xs.iter().copied().zip(ys.iter().copied())) else {
                continue;
            };
            let mut prev = f64::NEG_INFINITY;
            for i in 0..=1000 {
                let x = f64::from(i) / 1000.0;
                let y = c.eval(x);
                let ceiling = ys[n - 1] + (x - xs[n - 1]).max(0.0);
                assert!(y >= prev - 1e-12, "not monotone at {x}");
                assert!(
                    y >= ys[0] - 1e-12 && y <= ceiling + 1e-12,
                    "overshoot at {x}"
                );
                prev = y;
            }
        }
    }
}
