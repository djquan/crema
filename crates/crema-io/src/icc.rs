//! ICC profiles, both ways: reading a picture's own, and the sRGB one every export embeds.
//!
//! The export profile is built here rather than copied from a file so its provenance is the
//! code below: an ICC v2.1 display profile with the sRGB primaries adapted to the D50
//! connection space (Bradford, as ICC's own sRGB profiles do) and the IEC 61966-2.1 transfer
//! curve sampled at 1024 points.
//!
//! A picture's profile is read when it is a matrix and three curves, as those of cameras,
//! phones, and displays are. Profiles made of lookup tables are not.

use std::sync::LazyLock;

pub(crate) static SRGB: LazyLock<Vec<u8>> = LazyLock::new(srgb);

const DESCRIPTION: &str = "sRGB IEC61966-2.1";
const COPYRIGHT: &str = "No copyright, use freely";
const CURVE_POINTS: usize = 1024;

/// D50, the profile connection space's white.
const D50: [f64; 3] = [0.9642, 1.0, 0.8249];

/// The sRGB primaries' XYZ under D50 after Bradford adaptation from D65: red, green,
/// blue.
pub(crate) const SRGB_PRIMARIES: [[f64; 3]; 3] = [
    [0.436_066, 0.222_488, 0.013_916],
    [0.385_147, 0.716_873, 0.097_076],
    [0.143_066, 0.060_608, 0.714_096],
];

/// The sRGB decoding curve: an encoded value in 0..=1 to linear light.
fn srgb_to_linear(v: f64) -> f64 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb() -> Vec<u8> {
    let xyz = |[x, y, z]: [f64; 3]| {
        let mut tag = b"XYZ \0\0\0\0".to_vec();
        for v in [x, y, z] {
            tag.extend(s15_fixed16(v));
        }
        tag
    };
    let mut curve = b"curv\0\0\0\0".to_vec();
    curve.extend((CURVE_POINTS as u32).to_be_bytes());
    for i in 0..CURVE_POINTS {
        let linear = srgb_to_linear(i as f64 / (CURVE_POINTS - 1) as f64);
        curve.extend(((linear * 65535.0).round() as u16).to_be_bytes());
    }
    let mut cprt = b"text\0\0\0\0".to_vec();
    cprt.extend(COPYRIGHT.as_bytes());
    cprt.push(0);

    // Each tag's data, and the tags that name it: the three curves share one.
    let data: [(&[&[u8; 4]], Vec<u8>); 7] = [
        (&[b"desc"], description()),
        (&[b"cprt"], cprt),
        (&[b"wtpt"], xyz(D50)),
        (&[b"rXYZ"], xyz(SRGB_PRIMARIES[0])),
        (&[b"gXYZ"], xyz(SRGB_PRIMARIES[1])),
        (&[b"bXYZ"], xyz(SRGB_PRIMARIES[2])),
        (&[b"rTRC", b"gTRC", b"bTRC"], curve),
    ];
    let tags: usize = data.iter().map(|(names, _)| names.len()).sum();
    let mut table = (tags as u32).to_be_bytes().to_vec();
    let mut body = Vec::new();
    let mut at = 128 + 4 + 12 * tags;
    for (names, bytes) in &data {
        for name in *names {
            table.extend(*name);
            table.extend((at as u32).to_be_bytes());
            table.extend((bytes.len() as u32).to_be_bytes());
        }
        body.extend(bytes);
        let padded = bytes.len().next_multiple_of(4);
        body.resize(body.len() + padded - bytes.len(), 0);
        at += padded;
    }

    let mut profile = vec![0; 128];
    profile[8..12].copy_from_slice(&0x0210_0000u32.to_be_bytes());
    profile[12..16].copy_from_slice(b"mntr");
    profile[16..20].copy_from_slice(b"RGB ");
    profile[20..24].copy_from_slice(b"XYZ ");
    for (i, part) in [2026u16, 10, 30, 0, 0, 0].iter().enumerate() {
        profile[24 + 2 * i..26 + 2 * i].copy_from_slice(&part.to_be_bytes());
    }
    profile[36..40].copy_from_slice(b"acsp");
    for (i, v) in D50.iter().enumerate() {
        profile[68 + 4 * i..72 + 4 * i].copy_from_slice(&s15_fixed16(*v));
    }
    profile.extend(table);
    profile.extend(body);
    let size = profile.len() as u32;
    profile[..4].copy_from_slice(&size.to_be_bytes());
    profile
}

/// ICC v2's textDescriptionType: the ASCII description, and empty Unicode and ScriptCode
/// descriptions.
fn description() -> Vec<u8> {
    let mut tag = b"desc\0\0\0\0".to_vec();
    tag.extend((DESCRIPTION.len() as u32 + 1).to_be_bytes());
    tag.extend(DESCRIPTION.as_bytes());
    tag.push(0);
    tag.extend([0; 4 + 4 + 2 + 1 + 67]);
    tag
}

fn s15_fixed16(v: f64) -> [u8; 4] {
    ((v * 65536.0).round() as i32).to_be_bytes()
}

pub(crate) type Matrix = [[f64; 3]; 3];

/// How a picture's own colour turns into linear Rec.709. The default is sRGB's.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Conversion {
    /// Linear light for each possible sample at the decoded depth, for non-sRGB curves.
    pub to_linear: Option<[Vec<f32>; 3]>,
    /// Multiplies a linear pixel into linear Rec.709, when the primaries differ.
    pub to_rec709: Option<Matrix>,
}

impl Conversion {
    /// Adobe RGB (1998) and Rec.709 share D65 and the red and blue primaries.
    pub(crate) fn adobe_rgb(eight_bit: bool) -> Self {
        let max = if eight_bit {
            u16::from(u8::MAX)
        } else {
            u16::MAX
        };
        let curve: Vec<_> = (0..=max)
            .map(|v| (f64::from(v) / f64::from(max)).powf(563.0 / 256.0) as f32)
            .collect();
        Self {
            to_linear: Some([curve.clone(), curve.clone(), curve]),
            to_rec709: Some([
                [1.398_355_744, -0.398_355_744, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, -0.042_928_989, 1.042_928_989],
            ]),
        }
    }
}

/// Reads the matrix and curves of an RGB profile, or says why Crema cannot use it.
pub(crate) fn read(profile: &[u8]) -> Result<Conversion, &'static str> {
    read_to(profile, u16::MAX)
}

/// An 8-bit image can only address 256 values of each curve.
pub(crate) fn read_8(profile: &[u8]) -> Result<Conversion, &'static str> {
    read_to(profile, u16::from(u8::MAX))
}

fn read_to(profile: &[u8], maximum: u16) -> Result<Conversion, &'static str> {
    let profile = be32(profile, 0)
        .and_then(|size| profile.get(..size as usize))
        .filter(|p| p.get(36..40) == Some(b"acsp"))
        .ok_or("its profile has no complete ICC header")?;
    if profile.get(16..20) != Some(b"RGB ") {
        return Err("its profile is not for RGB pictures");
    }
    if profile.get(20..24) != Some(b"XYZ ") {
        return Err("its profile does not use XYZ coordinates");
    }
    if profile == SRGB.as_slice() {
        return Ok(Conversion::default());
    }
    let [Some(red), Some(green), Some(blue)] =
        [b"rXYZ", b"gXYZ", b"bXYZ"].map(|name| colorant(profile, name))
    else {
        return Err("its profile has no matrix");
    };
    let [Some(r), Some(g), Some(b)] = [b"rTRC", b"gTRC", b"bTRC"].map(|name| curve(profile, name))
    else {
        return Err("its profile has a curve Crema does not read");
    };
    let source = transpose([red, green, blue]);
    let from_xyz = invert(transpose(SRGB_PRIMARIES)).expect("sRGB's primaries span XYZ");
    if invert(source).is_none() {
        return Err("its profile's primaries are not three colours");
    }
    Ok(Conversion {
        to_linear: linear_tables([r, g, b], maximum),
        to_rec709: unless_identity(multiply(from_xyz, source)),
    })
}

/// The curves as tables, or `None` when all three are sRGB's.
fn linear_tables(curves: [Curve<'_>; 3], maximum: u16) -> Option<[Vec<f32>; 3]> {
    if curves.iter().all(Curve::is_srgb) {
        return None;
    }
    let table = |curve: Curve<'_>| {
        (0..=maximum)
            .map(|v| finite(curve.light(f64::from(v) / f64::from(maximum))))
            .collect::<Vec<_>>()
    };
    if curves[0] == curves[1] && curves[1] == curves[2] {
        let shared = table(curves[0]);
        return Some([shared.clone(), shared.clone(), shared]);
    }
    Some(curves.map(table))
}

/// A profile's curve, which may be nonsense, as a light level the pipeline can hold.
fn finite(light: f64) -> f32 {
    if light.is_finite() {
        light.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Curve<'a> {
    Gamma(f64),
    Sampled(&'a [[u8; 2]]),
    Parametric([f64; 7]),
}

impl Curve<'_> {
    /// Compare the actual fixed-point parameters. Spot checks can miss
    /// differences between adjacent points on a sampled curve.
    fn is_srgb(&self) -> bool {
        let srgb: [f64; 7] = [
            2.4,
            1.0 / 1.055,
            0.055 / 1.055,
            1.0 / 12.92,
            0.040_45,
            0.0,
            0.0,
        ];
        *self == Curve::Parametric(srgb.map(|x| (x * 65536.0).round() / 65536.0))
    }

    fn light(self, v: f64) -> f64 {
        match self {
            Self::Gamma(gamma) => v.powf(gamma),
            Self::Sampled(table) => {
                let value = |i| f64::from(u16::from_be_bytes(table[i])) / 65535.0;
                let place = v * (table.len() - 1) as f64;
                let low = place.floor() as usize;
                let high = (low + 1).min(table.len() - 1);
                let first = value(low);
                first + (value(high) - first) * (place - low as f64)
            }
            Self::Parametric([g, a, b, c, d, e, f]) => {
                if v >= d {
                    (a * v + b).powf(g) + e
                } else {
                    c * v + f
                }
            }
        }
    }
}

/// A channel's curve tag, `curveType` or `parametricCurveType`.
fn curve<'a>(profile: &'a [u8], name: &[u8; 4]) -> Option<Curve<'a>> {
    let data = tag(profile, name)?;
    match data.get(..4)? {
        b"curv" => sampled_curve(data),
        b"para" => parametric_curve(data),
        _ => None,
    }
}

fn sampled_curve(data: &[u8]) -> Option<Curve<'_>> {
    let count = usize::try_from(be32(data, 8)?).ok()?;
    Some(match count {
        0 => Curve::Gamma(1.0),
        1 => Curve::Gamma(f64::from(be16(data, 12)?) / 256.0),
        _ => Curve::Sampled(data.get(12..)?.as_chunks::<2>().0.get(..count)?),
    })
}

/// ICC.1:2022 table 68. Each type is type 4, `(a v + b)^g + e` from `d` up and `c v + f`
/// below it, with some of its numbers left out.
fn parametric_curve(data: &[u8]) -> Option<Curve<'_>> {
    let number = |i: usize| read_s15_fixed16(data, 12 + i * 4);
    let g = number(0)?;
    let [a, b, c, d, e, f] = match be16(data, 8)? {
        0 => return Some(Curve::Gamma(g)),
        1 => {
            let (a, b) = (number(1)?, number(2)?);
            [a, b, 0.0, -b / a, 0.0, 0.0]
        }
        2 => {
            let (a, b, c) = (number(1)?, number(2)?, number(3)?);
            [a, b, 0.0, -b / a, c, c]
        }
        3 => [number(1)?, number(2)?, number(3)?, number(4)?, 0.0, 0.0],
        4 => [
            number(1)?,
            number(2)?,
            number(3)?,
            number(4)?,
            number(5)?,
            number(6)?,
        ],
        _ => return None,
    };
    Some(Curve::Parametric([g, a, b, c, d, e, f]))
}

fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn read_s15_fixed16(bytes: &[u8], at: usize) -> Option<f64> {
    Some(f64::from(be32(bytes, at)?.cast_signed()) / 65536.0)
}

/// Limit each reader to the data declared for its tag. Different channels
/// can share one curve, but a signature must identify a single entry.
fn tag<'a>(profile: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let count = usize::try_from(be32(profile, 128)?).ok()?;
    if count > 256 {
        return None;
    }
    let end = 132 + 12 * count;
    let entries = profile.get(132..end)?.as_chunks::<12>().0;
    let range = |entry: &[u8; 12]| {
        let start = usize::try_from(be32(entry, 4)?).ok()?;
        let size = usize::try_from(be32(entry, 8)?).ok()?;
        let stop = start.checked_add(size)?;
        (start >= end && stop <= profile.len()).then_some(start..stop)
    };
    let mut matching = entries.iter().filter(|e| e[..4] == *name);
    let data = range(matching.next()?)?;
    if matching.next().is_some() {
        return None;
    }
    for entry in entries {
        let other = range(entry)?;
        if data != other && data.start < other.end && other.start < data.end {
            return None;
        }
    }
    profile.get(data)
}

/// An ICC `XYZType` tag's first value.
fn colorant(profile: &[u8], name: &[u8; 4]) -> Option<[f64; 3]> {
    let data = tag(profile, name)?;
    if data.get(..4) != Some(b"XYZ ") {
        return None;
    }
    let fixed = |i: usize| read_s15_fixed16(data, 8 + i * 4);
    Some([fixed(0)?, fixed(1)?, fixed(2)?])
}

pub(crate) fn multiply_vector(m: Matrix, v: [f64; 3]) -> [f64; 3] {
    m.map(|row| (0..3).map(|c| row[c] * v[c]).sum())
}

pub(crate) fn transpose(m: Matrix) -> Matrix {
    [
        [m[0][0], m[1][0], m[2][0]],
        [m[0][1], m[1][1], m[2][1]],
        [m[0][2], m[1][2], m[2][2]],
    ]
}

pub(crate) fn multiply(a: Matrix, b: Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

pub(crate) fn invert(m: Matrix) -> Option<Matrix> {
    let cofactor = |r: usize, c: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det: f64 = (0..3).map(|c| m[0][c] * cofactor(0, c)).sum();
    (det.abs() > 1e-9)
        .then(|| std::array::from_fn(|r| std::array::from_fn(|c| cofactor(c, r) / det)))
}

pub(crate) fn unless_identity(matrix: Matrix) -> Option<Matrix> {
    let identity =
        (0..3).all(|r| (0..3).all(|c| (matrix[r][c] - f64::from(u8::from(r == c))).abs() < 1e-3));
    (!identity).then_some(matrix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_profile::{self, ADOBE_RGB, DISPLAY_P3, adobe_curve, gamma, para, srgb_curve};

    fn u32_at(p: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(p[at..at + 4].try_into().unwrap())
    }

    fn fixed_at(p: &[u8], at: usize) -> f64 {
        f64::from(i32::from_be_bytes(p[at..at + 4].try_into().unwrap())) / 65536.0
    }

    /// The tag table as (signature, offset, size).
    fn tags(p: &[u8]) -> Vec<([u8; 4], usize, usize)> {
        (0..u32_at(p, 128) as usize)
            .map(|i| {
                let at = 132 + 12 * i;
                (
                    p[at..at + 4].try_into().unwrap(),
                    u32_at(p, at + 4) as usize,
                    u32_at(p, at + 8) as usize,
                )
            })
            .collect()
    }

    fn tag<'a>(p: &'a [u8], name: &[u8; 4]) -> &'a [u8] {
        let (_, at, size) = tags(p).into_iter().find(|t| &t.0 == name).unwrap();
        &p[at..at + size]
    }

    #[test]
    fn the_header_declares_a_v2_rgb_display_profile_of_its_own_size() {
        let p = &*SRGB;
        assert_eq!(u32_at(p, 0) as usize, p.len());
        assert_eq!(p.len() % 4, 0);
        assert_eq!(u32_at(p, 8), 0x0210_0000);
        assert_eq!(&p[12..24], b"mntrRGB XYZ ");
        assert_eq!(&p[36..40], b"acsp");
        let illuminant = [0, 1, 2].map(|i| fixed_at(p, 68 + 4 * i));
        assert_eq!(
            illuminant.map(|v| (v * 65536.0) as i32),
            [0xF6D6, 0x10000, 0xD32D]
        );
        assert!(p[84..128].iter().all(|&b| b == 0), "no profile ID in v2");
    }

    #[test]
    fn every_required_tag_is_present_aligned_and_inside_the_profile() {
        let p = &*SRGB;
        let mut names: Vec<[u8; 4]> = tags(p).iter().map(|t| t.0).collect();
        names.sort();
        let mut required = [
            *b"bTRC", *b"bXYZ", *b"cprt", *b"desc", *b"gTRC", *b"gXYZ", *b"rTRC", *b"rXYZ",
            *b"wtpt",
        ];
        required.sort();
        assert_eq!(names, required);
        for (name, at, size) in tags(p) {
            assert_eq!(at % 4, 0, "{name:?}");
            assert!(at >= 132 + 12 * 9 && at + size <= p.len(), "{name:?}");
        }
        let desc = tag(p, b"desc");
        assert_eq!(&desc[..4], b"desc");
        assert_eq!(u32_at(desc, 8) as usize, DESCRIPTION.len() + 1);
        assert_eq!(&desc[12..12 + DESCRIPTION.len()], DESCRIPTION.as_bytes());
        assert_eq!(desc.len(), 12 + DESCRIPTION.len() + 1 + 78);
        assert_eq!(tag(p, b"cprt"), b"text\0\0\0\0No copyright, use freely\0");
    }

    #[test]
    fn the_primaries_add_up_to_the_white_point() {
        let p = &*SRGB;
        let read = |name| {
            let t = tag(p, name);
            assert_eq!(&t[..4], b"XYZ ");
            [0, 1, 2].map(|i| fixed_at(t, 8 + 4 * i))
        };
        let [r, g, b, w] = [read(b"rXYZ"), read(b"gXYZ"), read(b"bXYZ"), read(b"wtpt")];
        for i in 0..3 {
            assert!((r[i] + g[i] + b[i] - w[i]).abs() < 1e-3, "component {i}");
            assert!((w[i] - D50[i]).abs() < 1e-4);
        }
        assert!(
            (r[1] + g[1] + b[1] - 1.0).abs() < 1e-4,
            "white has luminance 1"
        );
    }

    #[test]
    fn the_curve_is_srgb_decoding_shared_by_all_three_channels() {
        let p = &*SRGB;
        let curve = tag(p, b"rTRC");
        assert_eq!(curve, tag(p, b"gTRC"));
        assert_eq!(curve, tag(p, b"bTRC"));
        assert_eq!(&curve[..4], b"curv");
        let n = u32_at(curve, 8) as usize;
        assert_eq!(n, CURVE_POINTS);
        let point =
            |i: usize| f64::from(u16::from_be_bytes([curve[12 + 2 * i], curve[13 + 2 * i]]));
        assert_eq!((point(0), point(n - 1)), (0.0, 65535.0));
        assert!((1..n).all(|i| point(i) >= point(i - 1)), "monotonic");
        let mid = point(n / 2) / 65535.0;
        let x = (n / 2) as f64 / (n - 1) as f64;
        assert!((mid - srgb_to_linear(x)).abs() < 1e-5);
        assert!((srgb_to_linear(0.5) - 0.214_041).abs() < 1e-6);
        assert!((srgb_to_linear(0.04) - 0.04 / 12.92).abs() < 1e-12);
    }

    fn read_rgb(colorants: [[f64; 3]; 3], curves: [&[u8]; 3]) -> Result<Conversion, &'static str> {
        read(&test_profile::profile(b"RGB ", colorants, curves))
    }

    #[test]
    fn display_p3_white_stays_white_and_its_red_leaves_rec709() {
        let curve = srgb_curve();
        let p3 = read_rgb(DISPLAY_P3, [&curve; 3]).unwrap();
        assert_eq!(p3.to_linear, None, "its curve is sRGB's");
        let m = p3.to_rec709.unwrap();
        for row in m {
            let sum: f64 = row.iter().sum();
            assert!((sum - 1.0).abs() < 2e-3, "white stays white: {row:?}");
        }
        assert!(m[0][0] > 1.2, "P3 red is past Rec.709 red: {m:?}");
        assert!(m[1][0] < -0.03, "and needs negative green: {m:?}");
    }

    #[test]
    fn an_srgb_profile_changes_nothing_however_its_curve_is_written() {
        assert_eq!(read(&SRGB), Ok(Conversion::default()));
        let type_4 = para(
            4,
            &[
                2.4,
                1.0 / 1.055,
                0.055 / 1.055,
                1.0 / 12.92,
                0.040_45,
                0.0,
                0.0,
            ],
        );
        for curve in [srgb_curve(), type_4] {
            let read = read_rgb(SRGB_PRIMARIES, [&curve; 3]);
            assert_eq!(read, Ok(Conversion::default()));
        }
    }

    #[test]
    fn a_profile_cut_short_anywhere_is_no_profile() {
        let curve = adobe_curve();
        let whole = test_profile::profile(b"RGB ", ADOBE_RGB, [&curve; 3]);
        assert!(read(&whole).is_ok());
        for len in 0..whole.len() {
            assert!(read(&whole[..len]).is_err(), "cut to {len} bytes");
        }
    }

    #[test]
    fn channels_can_share_a_whole_curve_but_not_part_of_one() {
        let curve = adobe_curve();
        let mut profile = test_profile::profile(b"RGB ", ADOBE_RGB, [&curve; 3]);
        let separate = read_8(&profile).unwrap();
        let red = u32_at(&profile, 172);
        for offset in [184, 196] {
            profile[offset..offset + 4].copy_from_slice(&red.to_be_bytes());
        }
        assert_eq!(read_8(&profile), Ok(separate));
        profile[200..204].copy_from_slice(&16_u32.to_be_bytes());
        assert!(read_8(&profile).is_err());
    }

    #[test]
    fn a_curve_profile_needs_an_xyz_header_and_unambiguous_tags() {
        let curve = adobe_curve();
        let profile = test_profile::profile(b"RGB ", ADOBE_RGB, [&curve; 3]);
        for (at, replacement) in [(20, b"Lab "), (36, b"    "), (132, b"gXYZ")] {
            let mut invalid = profile.clone();
            invalid[at..at + 4].copy_from_slice(replacement);
            assert!(read_8(&invalid).is_err());
        }
    }

    #[test]
    fn a_curve_cannot_take_samples_from_the_following_tag() {
        let mut curve = adobe_curve();
        curve[8..12].copy_from_slice(&5_u32.to_be_bytes());
        assert!(read_rgb(ADOBE_RGB, [&curve, &adobe_curve(), &adobe_curve()]).is_err());
        let short = para(4, &[2.2, 1.0]);
        assert!(read_rgb(ADOBE_RGB, [&short, &adobe_curve(), &adobe_curve()]).is_err());
    }

    #[test]
    fn a_long_sampled_curve_uses_its_entire_range() {
        let mut curve = b"curv\0\0\0\0".to_vec();
        curve.extend(131_071_u32.to_be_bytes());
        for i in 0..131_071 {
            curve.extend(((i / 2) as u16).to_be_bytes());
        }
        let result = read_rgb(SRGB_PRIMARIES, [&curve; 3]).unwrap();
        for table in result.to_linear.unwrap() {
            assert_eq!(table[65535], 1.0);
            assert_eq!(table[32768], 32768.0 / 65535.0);
        }
    }

    #[test]
    fn a_curve_that_differs_between_srgb_checkpoints_keeps_its_own_shadows() {
        let mut curve = b"curv\0\0\0\0".to_vec();
        curve.extend(129_u32.to_be_bytes());
        for i in 0..129 {
            let code = if i == 31 { 30 } else { i };
            let v = srgb_to_linear(f64::from(code) / 128.0);
            curve.extend(((v * 65535.0).round() as u16).to_be_bytes());
        }
        let profile = test_profile::profile(b"RGB ", SRGB_PRIMARIES, [&curve; 3]);
        for (conversion, index) in [(read_8(&profile), 61), (read(&profile), 61 * 257)] {
            let tables = conversion.unwrap().to_linear.unwrap();
            let expected = srgb_to_linear(30.0 / 128.0);
            assert!((f64::from(tables[0][index]) - expected).abs() < 1e-5);
        }
    }

    #[test]
    fn a_profile_that_is_not_three_curves_and_an_rgb_matrix_says_why() {
        let curve = adobe_curve();
        for space in [b"GRAY", b"CMYK", b"Lab "] {
            let profile = test_profile::profile(space, ADOBE_RGB, [&curve; 3]);
            assert_eq!(read(&profile), Err("its profile is not for RGB pictures"));
        }
        assert_eq!(
            read_rgb([[0.0; 3]; 3], [&curve; 3]),
            Err("its profile's primaries are not three colours")
        );
        for odd in [&para(5, &[1.0; 7])[..], b"mft2\0\0\0\0"] {
            assert_eq!(
                read_rgb(ADOBE_RGB, [&curve, odd, &curve]),
                Err("its profile has a curve Crema does not read")
            );
        }
        let mut past_the_end = test_profile::profile(b"RGB ", ADOBE_RGB, [&curve; 3]);
        past_the_end[136..140].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(read(&past_the_end), Err("its profile has no matrix"));
    }

    /// Each type of ICC.1's table of parametric curves, with its formula written out.
    #[test]
    fn every_parametric_curve_is_its_published_formula() {
        type Formula = fn(f64) -> f64;
        let curves: [(Vec<u8>, Formula); 6] = [
            (gamma(563), |v| v.powf(563.0 / 256.0)),
            (para(0, &[1.8]), |v| v.powf(1.8)),
            (para(1, &[2.0, 1.25, -0.25]), |v| {
                if v >= 0.2 {
                    (1.25 * v - 0.25).powf(2.0)
                } else {
                    0.0
                }
            }),
            (para(2, &[2.0, 1.0, -0.5, 0.125]), |v| {
                if v >= 0.5 {
                    (v - 0.5).powf(2.0) + 0.125
                } else {
                    0.125
                }
            }),
            (para(3, &[2.0, 0.75, 0.25, 0.5, 0.25]), |v| {
                if v >= 0.25 {
                    (0.75 * v + 0.25).powf(2.0)
                } else {
                    0.5 * v
                }
            }),
            (para(4, &[2.0, 0.75, 0.0, 0.5, 0.25, 0.25, 0.125]), |v| {
                if v >= 0.25 {
                    (0.75 * v).powf(2.0) + 0.25
                } else {
                    0.5 * v + 0.125
                }
            }),
        ];
        for (curve, formula) in curves {
            let read = read_rgb(SRGB_PRIMARIES, [&curve; 3]).unwrap();
            let [table, ..] = read.to_linear.unwrap();
            for sample in (0..=65535_u16).step_by(257) {
                let want = formula(f64::from(sample) / 65535.0);
                let got = f64::from(table[usize::from(sample)]);
                assert!(
                    (got - want).abs() < 1e-4,
                    "{curve:?} at {sample}: {got} {want}"
                );
            }
        }
    }

    #[test]
    fn each_channel_keeps_its_own_curve() {
        let (one, two, three) = (gamma(256), gamma(512), gamma(768));
        let read = read_rgb(SRGB_PRIMARIES, [&one, &two, &three]).unwrap();
        let half = read.to_linear.unwrap().map(|table| table[32768]);
        for (got, want) in half.into_iter().zip([0.5, 0.25, 0.125]) {
            assert!((got - want).abs() < 1e-4, "{half:?}");
        }
    }

    #[test]
    fn a_curve_of_nonsense_gives_light_the_pipeline_can_hold() {
        for curve in [
            para(0, &[-2.0]),
            para(1, &[2.0, 0.0, 0.5]),
            para(4, &[0.5, -1.0, 0.0, 9000.0, 0.5, -3.0, 7.0]),
        ] {
            let read = read_rgb(SRGB_PRIMARIES, [&curve; 3]).unwrap();
            for table in read.to_linear.unwrap() {
                assert!(table.iter().all(|v| (0.0..=1.0).contains(v)), "{curve:?}");
            }
        }
    }
}
