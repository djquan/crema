pub const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

pub fn luma(p: [f32; 3]) -> f32 {
    LUMA[0] * p[0] + LUMA[1] * p[1] + LUMA[2] * p[2]
}

/// The sRGB transfer curve, continued past 1 by its power segment so scene values above
/// white keep a perceptual encoding. Negative input maps to 0.
pub fn encode(linear: f64) -> f64 {
    if linear <= 0.0031308 {
        12.92 * linear.max(0.0)
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

pub fn decode(encoded: f64) -> f64 {
    if encoded <= 0.04045 {
        encoded.max(0.0) / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

pub fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub type Mat3 = [[f64; 3]; 3];

pub fn mul(a: &Mat3, b: &Mat3) -> Mat3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

pub fn mul_vec(a: &Mat3, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| a[i][0] * v[0] + a[i][1] * v[1] + a[i][2] * v[2])
}

fn inverse(m: &Mat3) -> Mat3 {
    let cof =
        |r0: usize, r1: usize, c0: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
    let adj = [
        [cof(1, 2, 1, 2), -cof(0, 2, 1, 2), cof(0, 1, 1, 2)],
        [-cof(1, 2, 0, 2), cof(0, 2, 0, 2), -cof(0, 1, 0, 2)],
        [cof(1, 2, 0, 1), -cof(0, 2, 0, 1), cof(0, 1, 0, 1)],
    ];
    let det = m[0][0] * adj[0][0] + m[0][1] * adj[1][0] + m[0][2] * adj[2][0];
    adj.map(|row| row.map(|v| v / det))
}

const REC709_TO_XYZ: Mat3 = [
    [0.4124564, 0.3575761, 0.1804375],
    [0.2126729, 0.7151522, 0.0721750],
    [0.0193339, 0.1191920, 0.9503041],
];

const BRADFORD: Mat3 = [
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
];

pub const NEUTRAL_TEMPERATURE_K: f64 = 6500.0;
pub const TEMPERATURE_RANGE_K: (f64, f64) = (2000.0, 25000.0);
/// Distance from the Planckian locus in CIE 1960 uv at full tint.
const TINT_DUV: f64 = 0.03;

/// Planckian locus chromaticity, Kim et al. 2002 cubic fit (valid 1667 K to 25000 K).
fn planckian_xy(t: f64) -> (f64, f64) {
    let x = if t <= 4000.0 {
        -0.2661239e9 / t.powi(3) - 0.2343589e6 / t.powi(2) + 0.8776956e3 / t + 0.179910
    } else {
        -3.0258469e9 / t.powi(3) + 2.1070379e6 / t.powi(2) + 0.2226347e3 / t + 0.240390
    };
    let y = if t <= 2222.0 {
        -1.1063814 * x.powi(3) - 1.34811020 * x.powi(2) + 2.18555832 * x - 0.20219683
    } else if t <= 4000.0 {
        -0.9549476 * x.powi(3) - 1.37418593 * x.powi(2) + 2.09137015 * x - 0.16748867
    } else {
        3.0817580 * x.powi(3) - 5.87338670 * x.powi(2) + 3.75112997 * x - 0.37001483
    };
    (x, y)
}

fn xy_to_uv((x, y): (f64, f64)) -> (f64, f64) {
    let d = -2.0 * x + 12.0 * y + 3.0;
    (4.0 * x / d, 6.0 * y / d)
}

fn uv_to_xy((u, v): (f64, f64)) -> (f64, f64) {
    let d = 2.0 * u - 8.0 * v + 4.0;
    (3.0 * u / d, 2.0 * v / d)
}

/// The illuminant at `temperature_k`, moved off the locus by `tint` (positive toward green).
fn illuminant_xyz(temperature_k: f64, tint: f64) -> [f64; 3] {
    let t = temperature_k.clamp(TEMPERATURE_RANGE_K.0, TEMPERATURE_RANGE_K.1);
    let (u, v) = xy_to_uv(planckian_xy(t));
    let (u2, v2) = xy_to_uv(planckian_xy(t + 1.0));
    let (du, dv) = (u2 - u, v2 - v);
    let len = du.hypot(dv);
    let normal = if du >= 0.0 {
        (-dv / len, du / len)
    } else {
        (dv / len, -du / len)
    };
    let (x, y) = uv_to_xy((
        u + tint * TINT_DUV * normal.0,
        v + tint * TINT_DUV * normal.1,
    ));
    [x / y, 1.0, (1.0 - x - y) / y]
}

/// The blue-cone response below which `blue_response` starts to bend.
const BLUE_KNEE: f64 = 0.1;

/// A warm illuminant with a strong green tint lies past the edge of real colors, where its
/// blue response reaches zero and then turns negative. Dividing by that sends blue to
/// infinity and back in from the other side, so the response levels off at half the knee.
fn blue_response(s: f64) -> f64 {
    if s >= BLUE_KNEE {
        s
    } else {
        BLUE_KNEE / 2.0 * (1.0 + (2.0 * (s - BLUE_KNEE) / BLUE_KNEE).exp())
    }
}

/// Bradford adaptation from the illuminant the slider names to the neutral illuminant,
/// expressed on linear Rec.709 and scaled so a grey keeps its luminance: the sliders change
/// color, not exposure. The neutral setting yields the identity.
pub fn white_balance_matrix(temperature_k: f64, tint: f64) -> Mat3 {
    let mut src = mul_vec(&BRADFORD, illuminant_xyz(temperature_k, tint));
    src[2] = blue_response(src[2]);
    let dst = mul_vec(&BRADFORD, illuminant_xyz(NEUTRAL_TEMPERATURE_K, 0.0));
    let scale: Mat3 = std::array::from_fn(|i| {
        std::array::from_fn(|j| if i == j { dst[i] / src[i] } else { 0.0 })
    });
    let to_lms = mul(&BRADFORD, &REC709_TO_XYZ);
    let adapt = mul(&inverse(&to_lms), &mul(&scale, &to_lms));
    let grey = mul_vec(&adapt, [1.0; 3]);
    let luminance: f64 = grey.iter().zip(LUMA).map(|(v, w)| v * f64::from(w)).sum();
    adapt.map(|row| row.map(|v| v / luminance))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_curve_round_trips_including_above_white() {
        for i in 0..=2000 {
            let x = f64::from(i) / 500.0;
            assert!(
                (decode(encode(x)) - x).abs() < 1e-12 * x.max(1.0),
                "x = {x}"
            );
        }
        assert_eq!(encode(-1.0), 0.0);
        assert!((encode(0.18) - 0.4613561).abs() < 1e-6);
    }

    #[test]
    fn inverse_is_inverse() {
        let p = mul(&inverse(&REC709_TO_XYZ), &REC709_TO_XYZ);
        for (i, row) in p.iter().enumerate() {
            for (j, v) in row.iter().enumerate() {
                assert!((v - f64::from(u8::from(i == j))).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn locus_passes_near_d65_at_6500k() {
        let (x, y) = planckian_xy(6504.0);
        assert!(
            (x - 0.3135).abs() < 0.002 && (y - 0.3237).abs() < 0.002,
            "{x} {y}"
        );
    }

    #[test]
    fn more_green_tint_always_means_more_blue_gain_and_never_flips_a_channel() {
        for kelvin in (2000..=25000).step_by(50) {
            let mut last = 0.0;
            for tint in -100..=100 {
                let m = white_balance_matrix(f64::from(kelvin), f64::from(tint) / 100.0);
                let [_, green, blue] = mul_vec(&m, [1.0; 3]);
                assert!(green > 0.0, "{kelvin} K, tint {tint}: green gain {green}");
                assert!(
                    blue > last && blue < 40.0,
                    "{kelvin} K, tint {tint}: blue gain {blue} after {last}"
                );
                last = blue;
            }
        }
    }

    #[test]
    fn positive_tint_moves_the_illuminant_toward_green() {
        let neutral = illuminant_xyz(5000.0, 0.0);
        let green = illuminant_xyz(5000.0, 1.0);
        let gn = mul_vec(&inverse(&REC709_TO_XYZ), neutral);
        let gg = mul_vec(&inverse(&REC709_TO_XYZ), green);
        assert!(gg[1] / gg[0] > gn[1] / gn[0]);
        assert!(gg[1] / gg[2] > gn[1] / gn[2]);
    }
}
