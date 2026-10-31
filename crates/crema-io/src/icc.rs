//! The sRGB ICC profile every export embeds, built here rather than copied from a file so its
//! provenance is the code below: an ICC v2.1 display profile with the sRGB primaries adapted
//! to the D50 connection space (Bradford, as ICC's own sRGB profiles do) and the IEC
//! 61966-2.1 transfer curve sampled at 1024 points.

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
