//! HEIC stills through heic-rs. `heic_rs::decode` guesses BT.709 limited range for a file with
//! no `nclx` colour box, which is every iPhone photo, and those are BT.601 full range. So this
//! walks the same steps with the file's real colour: decode the coded pictures, join a grid's
//! tiles, convert to RGB, and apply the container's rotation, mirror, and crop.
//!
//! The container's transforms are the picture's orientation. EXIF repeats them, so a HEIC
//! always comes back upright and its EXIF orientation is not applied again.
//!
//! A file's sizes are untrusted. What a decode allocates comes from the HEVC streams, so
//! [`Plan`] reads them there, and refuses a grid whose tiles could not all be seen.

use heic_rs::context::Context;
use heic_rs::image::{DEFAULT_MAX_PIXELS, PixelLayout, check_pixels};
use heic_rs::props::colr::{MatrixCoefficients, Nclx, Range};
use heic_rs::props::{ItemProps, Transform};
use heic_rs::{Error, grid, hevc, transform};
use image::{DynamicImage, ImageBuffer};
use rayon::prelude::*;

use crate::icc::SRGB_PRIMARIES;
use crate::sps::{self, Signal, Sps};

/// The most pixels a file's coded pictures may hold together, however many tiles it has.
const MAX_CODED_PIXELS: u64 = DEFAULT_MAX_PIXELS * 2;

/// H.265 allows sixteen SPS ids.
const MOST_PARAMETER_SETS: usize = 16;

/// Real files carry at most one crop, rotation, and mirror; each applied copies the picture.
const MAX_TRANSFORMS: usize = 12;

/// The H.273 transfer codes for HDR: PQ and HLG.
const HDR_TRANSFERS: [u16; 2] = [16, 18];

/// A primary picture, upright, with its colours still in the file's own space.
pub(crate) struct Picture {
    pub image: DynamicImage,
    /// Linear light for each 16-bit sample, when the file's curve is not sRGB's.
    pub to_linear: Option<Vec<f32>>,
    /// Multiplies a linear pixel of `image` into linear Rec.709, when its primaries differ.
    pub to_rec709: Option<Matrix>,
}

pub(crate) type Matrix = [[f64; 3]; 3];

/// What a primary picture will cost, read without decoding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    /// The size the picture shows at.
    pub upright: (u32, u32),
    /// The pixels its coded pictures allocate together.
    pub coded_pixels: u64,
    first: Sps,
}

pub(crate) fn plan(bytes: &[u8]) -> Result<Plan, Error> {
    let ctx = Context::open(bytes)?;
    plan_item(
        &ctx,
        ctx.meta.primary,
        &ctx.props(ctx.meta.primary)?,
        bytes.len(),
    )
}

fn plan_item(
    ctx: &Context<'_>,
    id: u32,
    p: &ItemProps<'_>,
    file_len: usize,
) -> Result<Plan, Error> {
    if p.transforms.len() > MAX_TRANSFORMS {
        return Err(Error::Malformed("too many transforms on the picture"));
    }
    let (w, h) = ctx.coded_size(id, p)?;
    check_pixels(w, h, DEFAULT_MAX_PIXELS)?;
    let upright = transform::transformed_size(w, h, &p.transforms)?;
    check_pixels(upright.0, upright.1, DEFAULT_MAX_PIXELS)?;
    let grid = ctx.grid(id)?;
    let items = grid
        .as_ref()
        .map_or_else(|| vec![id], |(_, tiles)| tiles.clone());
    let (mut coded_pixels, mut stream_bytes, mut largest, mut first) = (0_u64, 0, (0, 0), None);
    for item in items {
        // Each tile unpacks its stream apart, so tiles sharing one would multiply the file.
        stream_bytes += ctx.item_data(item)?.len();
        if stream_bytes > file_len {
            return Err(Error::Malformed("tiles sharing their picture data"));
        }
        let sets = coded_sets(ctx, item)?;
        let widest = sets.iter().map(|s| s.width).max();
        let tallest = sets.iter().map(|s| s.height).max();
        let (Some(width), Some(height)) = (widest, tallest) else {
            return Err(Error::Malformed("a coded picture with no parameter sets"));
        };
        coded_pixels = coded_pixels.saturating_add(u64::from(width) * u64::from(height));
        if coded_pixels > MAX_CODED_PIXELS {
            return Err(Error::PixelLimit {
                pixels: coded_pixels,
                max_pixels: MAX_CODED_PIXELS,
            });
        }
        largest = (largest.0.max(width), largest.1.max(height));
        // Of two sets with one id the later stands, and a picture has only the one.
        first = first.or(sets.last().copied());
    }
    let first = first.ok_or(Error::Malformed("a grid with no tiles"))?;
    if let Some((grid, _)) = grid {
        // Whole tiles cover the canvas with less than one tile left over each way.
        let reach = |canvas: u32, tile: u32| u64::from(canvas) + u64::from(tile);
        let room = reach(grid.output_width, largest.0) * reach(grid.output_height, largest.1);
        if coded_pixels > room {
            return Err(Error::Malformed("a grid with more tiles than its picture"));
        }
    }
    Ok(Plan {
        upright,
        coded_pixels,
        first,
    })
}

/// The sequence parameter sets of a coded item, refusing what the decoder cannot read.
fn coded_sets(ctx: &Context<'_>, id: u32) -> Result<Vec<Sps>, Error> {
    let p = ctx.props(id)?;
    let hvcc = p.hvcc.as_ref().ok_or(Error::MissingBox("hvcC"))?;
    let sets = sps::all(&hvcc.parameter_sets())
        .ok_or(Error::Malformed("an unreadable sequence parameter set"))?;
    if sets.len() > MOST_PARAMETER_SETS {
        return Err(Error::Malformed("more parameter sets than ids"));
    }
    if sets.iter().any(|s| s.chroma == 2 || s.chroma == 3) {
        return Err(Error::Unsupported("4:2:2 and 4:4:4 pictures"));
    }
    Ok(sets)
}

pub(crate) fn decode(bytes: &[u8], plan: &Plan) -> Result<Picture, Error> {
    let ctx = Context::open(bytes)?;
    let id = ctx.meta.primary;
    let p = ctx.props(id)?;
    let grid = ctx.grid(id)?;
    let first = match &grid {
        Some((_, tiles)) => ctx.props(
            *tiles
                .first()
                .ok_or(Error::Malformed("a grid with no tiles"))?,
        )?,
        None => p.clone(),
    };
    let nclx = colour(p.nclx.or(first.nclx), plan.first.signal);
    if HDR_TRANSFERS.contains(&nclx.transfer) {
        return Err(Error::Unsupported("HDR pictures in PQ or HLG"));
    }
    if matches!(nclx.matrix, MatrixCoefficients::Other(_)) {
        return Err(Error::Unsupported("an unknown colour matrix"));
    }
    let frame = match grid {
        Some((grid, tiles)) => {
            let frames = tiles
                .par_iter()
                .map(|&tile| coded_picture(&ctx, tile))
                .collect::<Result<Vec<_>, _>>()?;
            grid::compose(&grid, &frames, DEFAULT_MAX_PIXELS)?
        }
        None => coded_picture(&ctx, id)?,
    };
    let rgb = heic_rs::color::convert(
        &frame,
        None,
        nclx,
        PixelLayout::Rgb16,
        DEFAULT_MAX_PIXELS,
        None,
    )?;
    drop(frame);
    let rgb = transform::apply_all(rgb, &libheif_mirrors(&p.transforms))?;
    let samples = rgb
        .data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_ne_bytes(*b))
        .collect();
    let image = ImageBuffer::from_raw(rgb.width, rgb.height, samples)
        .map(DynamicImage::ImageRgb16)
        .ok_or(Error::Malformed("a picture smaller than its size"))?;
    let (to_linear, to_rec709) = match p.icc.or(first.icc) {
        Some(profile) => (linear_table(profile), icc_to_rec709(profile)),
        None => (None, nclx_to_rec709(nclx.primaries)),
    };
    Ok(Picture {
        image,
        to_linear,
        to_rec709,
    })
}

/// heic-rs reads `imir` axis 0 as left and right; Apple and libheif flip top and bottom.
fn libheif_mirrors(transforms: &[Transform]) -> Vec<Transform> {
    use heic_rs::props::simple::Mirror;
    transforms
        .iter()
        .map(|t| match t {
            Transform::Mirror(Mirror::LeftRight) => Transform::Mirror(Mirror::TopBottom),
            Transform::Mirror(Mirror::TopBottom) => Transform::Mirror(Mirror::LeftRight),
            other => *other,
        })
        .collect()
}

fn coded_picture(ctx: &Context<'_>, id: u32) -> Result<hevc::Frame, Error> {
    let p = ctx.props(id)?;
    let hvcc = p.hvcc.as_ref().ok_or(Error::MissingBox("hvcC"))?;
    let data = ctx.item_data(id)?;
    let frame = hevc::decode_still(&hvcc.parameter_sets(), &hvcc.split_nals(&data)?)?;
    frame.validate()?;
    Ok(frame)
}

/// The picture's `nclx` box, else what its HEVC stream signals, else H.265's defaults: limited
/// range. An unspecified matrix means BT.601, as in libheif.
fn colour(nclx: Option<Nclx>, signal: Option<Signal>) -> Nclx {
    let nclx = nclx.unwrap_or_else(|| {
        let Signal {
            full_range,
            primaries,
            transfer,
            matrix,
        } = signal.unwrap_or(Signal {
            full_range: false,
            primaries: 2,
            transfer: 2,
            matrix: 2,
        });
        Nclx {
            primaries: primaries.into(),
            transfer: transfer.into(),
            matrix: MatrixCoefficients::from_code(matrix.into()),
            matrix_code: matrix.into(),
            range: if full_range {
                Range::Full
            } else {
                Range::Limited
            },
        }
    });
    if matches!(nclx.matrix, MatrixCoefficients::Unspecified) {
        Nclx {
            matrix: MatrixCoefficients::Bt601,
            ..nclx
        }
    } else {
        nclx
    }
}

/// The matrix from a profile's primaries to Rec.709, from the colorants it stores. `None` for
/// a profile with no usable colorants, or with sRGB's.
fn icc_to_rec709(profile: &[u8]) -> Option<Matrix> {
    let colorants = [b"rXYZ", b"gXYZ", b"bXYZ"].map(|tag| colorant(profile, tag));
    let [Some(red), Some(green), Some(blue)] = colorants else {
        return None;
    };
    let source = transpose([red, green, blue]);
    invert(source)?;
    unless_identity(multiply(invert(transpose(SRGB_PRIMARIES))?, source))
}

const D65: [f64; 2] = [0.3127, 0.3290];
const REC709_XY: [[f64; 2]; 3] = [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]];
const REC2020_XY: [[f64; 2]; 3] = [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]];
const P3_XY: [[f64; 2]; 3] = [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]];

/// The matrix from an H.273 primaries code to Rec.709, for a file with no profile.
fn nclx_to_rec709(primaries: u16) -> Option<Matrix> {
    let source = match primaries {
        9 => REC2020_XY,
        12 => P3_XY,
        _ => return None,
    };
    let to_xyz = |xy: [[f64; 2]; 3]| {
        let xyz = |[x, y]: [f64; 2]| [x / y, 1.0, (1.0 - x - y) / y];
        let columns = transpose(xy.map(xyz));
        let scale = multiply_vector(invert(columns)?, xyz(D65));
        Some(columns.map(|row| std::array::from_fn(|c| row[c] * scale[c])))
    };
    unless_identity(multiply(invert(to_xyz(REC709_XY)?)?, to_xyz(source)?))
}

fn unless_identity(matrix: Matrix) -> Option<Matrix> {
    let identity =
        (0..3).all(|r| (0..3).all(|c| (matrix[r][c] - f64::from(u8::from(r == c))).abs() < 1e-3));
    (!identity).then_some(matrix)
}

/// A table of linear light for 16-bit samples from a profile's red curve, the one all three
/// share in any display profile. `None` when the curve is sRGB's or cannot be read.
fn linear_table(profile: &[u8]) -> Option<Vec<f32>> {
    let curve = curve(profile)?;
    let close = (0..=64).all(|i| {
        let v = f64::from(i) / 64.0;
        (curve(v) - srgb_to_linear(v)).abs() < 2e-3
    });
    (!close).then(|| {
        (0..=u16::MAX)
            .map(|v| finite(curve(f64::from(v) / 65535.0)))
            .collect()
    })
}

/// A profile's curve, which may be nonsense, as a light level the pipeline can hold.
fn finite(light: f64) -> f32 {
    if light.is_finite() {
        light.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

fn srgb_to_linear(v: f64) -> f64 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// The ICC `rTRC` tag, as `curveType` or the two `parametricCurveType` forms profiles use.
fn curve(profile: &[u8]) -> Option<Box<dyn Fn(f64) -> f64>> {
    let at = tag(profile, b"rTRC")?;
    let kind = profile.get(at..at.checked_add(4)?)?;
    if kind == b"curv" {
        let count = usize::try_from(be32(profile, at + 8)?).ok()?;
        return match count {
            0 => Some(Box::new(|v| v)),
            1 => {
                let gamma = f64::from(be16(profile, at + 12)?) / 256.0;
                Some(Box::new(move |v| v.powf(gamma)))
            }
            _ => {
                let table = (0..count.min(1 << 16))
                    .map(|i| be16(profile, at + 12 + i * 2).map(|p| f64::from(p) / 65535.0))
                    .collect::<Option<Vec<f64>>>()?;
                Some(Box::new(move |v| {
                    let place = v * (table.len() - 1) as f64;
                    let low = place.floor() as usize;
                    let high = (low + 1).min(table.len() - 1);
                    table[low] + (table[high] - table[low]) * (place - low as f64)
                }))
            }
        };
    }
    if kind != b"para" {
        return None;
    }
    let number = |i: usize| s15_fixed16(profile, at + 12 + i * 4);
    match be16(profile, at + 8)? {
        0 => {
            let gamma = number(0)?;
            Some(Box::new(move |v| v.powf(gamma)))
        }
        3 => {
            let [g, a, b, c, d] = [number(0)?, number(1)?, number(2)?, number(3)?, number(4)?];
            Some(Box::new(
                move |v| {
                    if v >= d { (a * v + b).powf(g) } else { c * v }
                },
            ))
        }
        _ => None,
    }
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

fn s15_fixed16(bytes: &[u8], at: usize) -> Option<f64> {
    Some(f64::from(be32(bytes, at)?.cast_signed()) / 65536.0)
}

/// Where an ICC tag's data begins.
fn tag(profile: &[u8], name: &[u8; 4]) -> Option<usize> {
    const TABLE: usize = 128;
    let count = usize::try_from(be32(profile, TABLE)?).ok()?.min(256);
    let entry = (0..count)
        .map(|i| TABLE + 4 + i * 12)
        .find(|&at| profile.get(at..at + 4) == Some(name))?;
    usize::try_from(be32(profile, entry + 4)?).ok()
}

/// An ICC `XYZType` tag's first value.
fn colorant(profile: &[u8], name: &[u8; 4]) -> Option<[f64; 3]> {
    let at = tag(profile, name)?;
    if profile.get(at..at.checked_add(4)?) != Some(b"XYZ ") {
        return None;
    }
    let fixed = |i: usize| s15_fixed16(profile, at + 8 + i * 4);
    Some([fixed(0)?, fixed(1)?, fixed(2)?])
}

fn multiply_vector(m: Matrix, v: [f64; 3]) -> [f64; 3] {
    m.map(|row| (0..3).map(|c| row[c] * v[c]).sum())
}

fn transpose(m: Matrix) -> Matrix {
    [
        [m[0][0], m[1][0], m[2][0]],
        [m[0][1], m[1][1], m[2][1]],
        [m[0][2], m[1][2], m[2][2]],
    ]
}

fn multiply(a: Matrix, b: Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

fn invert(m: Matrix) -> Option<Matrix> {
    let cofactor = |r: usize, c: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det: f64 = (0..3).map(|c| m[0][c] * cofactor(0, c)).sum();
    (det.abs() > 1e-9)
        .then(|| std::array::from_fn(|r| std::array::from_fn(|c| cofactor(c, r) / det)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(colorants: [[f64; 3]; 3]) -> Vec<u8> {
        let mut p = vec![0; 128];
        p.extend(3_u32.to_be_bytes());
        for (i, tag) in [b"rXYZ", b"gXYZ", b"bXYZ"].iter().enumerate() {
            let offset = u32::try_from(128 + 4 + 36 + i * 20).unwrap();
            p.extend(*tag);
            p.extend(offset.to_be_bytes());
            p.extend(20_u32.to_be_bytes());
        }
        for colorant in colorants {
            p.extend(b"XYZ \0\0\0\0");
            for v in colorant {
                p.extend(((v * 65536.0).round() as i32).to_be_bytes());
            }
        }
        p
    }

    /// Display P3's primaries under D50, as Apple's profile stores them.
    const DISPLAY_P3: [[f64; 3]; 3] = [
        [0.515_1, 0.241_2, -0.001_1],
        [0.292_0, 0.692_2, 0.041_9],
        [0.157_1, 0.066_6, 0.784_1],
    ];

    #[test]
    fn display_p3_white_stays_white_and_its_red_leaves_rec709() {
        let m = icc_to_rec709(&profile(DISPLAY_P3)).unwrap();
        for row in m {
            let sum: f64 = row.iter().sum();
            assert!((sum - 1.0).abs() < 2e-3, "white stays white: {row:?}");
        }
        assert!(m[0][0] > 1.2, "P3 red is past Rec.709 red: {m:?}");
        assert!(m[1][0] < -0.03, "and needs negative green: {m:?}");
    }

    #[test]
    fn srgb_needs_no_matrix() {
        assert_eq!(icc_to_rec709(&profile(SRGB_PRIMARIES)), None);
    }

    #[test]
    fn a_profile_cut_short_or_without_colorants_needs_no_matrix() {
        let whole = profile(DISPLAY_P3);
        for len in 0..whole.len() {
            let cut = icc_to_rec709(&whole[..len]);
            assert_eq!(cut, None, "cut to {len} bytes");
        }
        assert_eq!(icc_to_rec709(&vec![0; 400]), None);
    }

    #[test]
    fn a_colorant_offset_past_the_end_reads_nothing() {
        let mut p = profile(DISPLAY_P3);
        p[136..140].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(icc_to_rec709(&p), None);
    }

    fn synthetic(name: &str) -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/synthetic")
                .join(name),
        )
        .unwrap()
    }

    /// `ispe` says 1 by 1; the stream allocates 16384 by 8704.
    #[test]
    fn a_plan_prices_what_the_stream_allocates_and_not_what_the_box_claims() {
        let plan = plan(&synthetic("lie_142mp.HEIC")).unwrap();
        assert_eq!(plan.upright, (1, 1));
        assert_eq!(plan.coded_pixels, 16384 * 8704);
    }

    /// One 146 KB file repeats a 512 by 512 tile 65,280 times behind a 64 by 64 canvas, and
    /// the tiles call themselves 1 by 1. It reached 8 GB before this check.
    #[test]
    fn a_grid_of_more_tiles_than_its_picture_is_refused_before_any_decode() {
        for name in ["bomb_4096.HEIC", "bomb_65280.HEIC", "budget_1900.HEIC"] {
            assert!(plan(&synthetic(name)).is_err(), "{name}");
        }
        assert!(plan(&std::fs::read(crate::fixture("IMG_3324.HEIC")).unwrap()).is_ok());
    }

    #[test]
    fn four_two_two_and_four_four_four_are_named_and_not_called_damaged() {
        for name in ["t422.HEIC", "t444.HEIC"] {
            assert!(matches!(plan(&synthetic(name)), Err(Error::Unsupported(_))));
        }
    }

    #[test]
    fn the_stream_says_full_range_for_an_iphone_and_nothing_for_a_bare_file() {
        let iphone = std::fs::read(crate::fixture("IMG_3324.HEIC")).unwrap();
        let signal = plan(&iphone).unwrap().first.signal.unwrap();
        assert!(signal.full_range);
        let nclx = colour(None, Some(signal));
        assert_eq!(nclx.range, Range::Full);
        assert!(matches!(nclx.matrix, MatrixCoefficients::Bt601));
        assert_eq!(colour(None, None).range, Range::Limited);
    }

    #[test]
    fn a_box_outranks_the_stream_and_an_unspecified_matrix_means_bt601() {
        let boxed = Nclx {
            primaries: 1,
            transfer: 1,
            matrix: MatrixCoefficients::Unspecified,
            matrix_code: 2,
            range: Range::Limited,
        };
        let signal = Signal {
            full_range: true,
            ..Signal::default()
        };
        let nclx = colour(Some(boxed), Some(signal));
        assert_eq!(nclx.range, Range::Limited);
        assert!(matches!(nclx.matrix, MatrixCoefficients::Bt601));
    }

    #[test]
    fn rec2020_and_p3_reach_rec709_and_keep_white() {
        for code in [9, 12] {
            let m = nclx_to_rec709(code).unwrap();
            assert!(m[0][0] > 1.2, "{code}: {m:?}");
            for row in m {
                assert!((row.iter().sum::<f64>() - 1.0).abs() < 1e-9, "{code}");
            }
        }
        assert_eq!(nclx_to_rec709(1), None);
        assert_eq!(nclx_to_rec709(2), None);
    }

    #[test]
    fn colorants_that_cannot_be_inverted_are_no_profile() {
        assert_eq!(icc_to_rec709(&profile([[0.0; 3]; 3])), None);
    }

    fn with_curve(curve: &[u8]) -> Vec<u8> {
        let mut p = vec![0; 128];
        p.extend(1_u32.to_be_bytes());
        p.extend(b"rTRC");
        p.extend(144_u32.to_be_bytes());
        p.extend(u32::try_from(curve.len()).unwrap().to_be_bytes());
        p.extend(curve);
        p
    }

    #[test]
    fn a_gamma_curve_gets_a_table_and_srgb_does_not() {
        let mut gamma = b"curv\0\0\0\0".to_vec();
        gamma.extend(1_u32.to_be_bytes());
        gamma.extend(563_u16.to_be_bytes());
        let table = linear_table(&with_curve(&gamma)).unwrap();
        let mid = table[32768];
        assert!(
            (mid - 0.2178).abs() < 1e-3,
            "half of Adobe RGB's range: {mid}"
        );

        let mut para = b"para\0\0\0\0\0\x03\0\0".to_vec();
        for v in [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.040_45] {
            para.extend(((v * 65536.0_f64).round() as i32).to_be_bytes());
        }
        assert!(linear_table(&with_curve(&para)).is_none());

        let mut sampled = b"curv\0\0\0\0".to_vec();
        sampled.extend(1024_u32.to_be_bytes());
        for i in 0..1024 {
            let v = srgb_to_linear(f64::from(i) / 1023.0);
            sampled.extend(((v * 65535.0).round() as u16).to_be_bytes());
        }
        assert!(linear_table(&with_curve(&sampled)).is_none());
    }

    #[test]
    fn a_curve_of_nonsense_gives_light_the_pipeline_can_hold() {
        let mut para = b"para\0\0\0\0\0\x00\0\0".to_vec();
        para.extend((-2 * 65536_i32).to_be_bytes());
        let table = linear_table(&with_curve(&para)).unwrap();
        assert!(
            table.iter().all(|v| (0.0..=1.0).contains(v)),
            "{}",
            table[0]
        );
    }

    /// 25 tiles name one item, so the file would be unpacked 25 times.
    #[test]
    fn tiles_sharing_their_data_are_refused() {
        assert!(matches!(
            plan(&synthetic("shared_item.HEIC")),
            Err(Error::Malformed("tiles sharing their picture data"))
        ));
    }

    #[test]
    fn hdr_is_refused_before_anything_is_decoded() {
        let bytes = synthetic("red_pq2020.HEIC");
        let plan = plan(&bytes).unwrap();
        assert!(matches!(decode(&bytes, &plan), Err(Error::Unsupported(_))));
        assert!(HDR_TRANSFERS.contains(&16) && HDR_TRANSFERS.contains(&18));
    }

    #[test]
    fn a_curve_cut_short_is_no_curve() {
        let mut gamma = b"curv\0\0\0\0".to_vec();
        gamma.extend(4096_u32.to_be_bytes());
        assert!(linear_table(&with_curve(&gamma)).is_none());
    }

    #[test]
    fn mirrors_are_exchanged_and_nothing_else_is() {
        use heic_rs::props::simple::{Mirror, Rotation};
        let swapped = libheif_mirrors(&[
            Transform::Mirror(Mirror::LeftRight),
            Transform::Rotate(Rotation::Ccw90),
        ]);
        assert!(matches!(swapped[0], Transform::Mirror(Mirror::TopBottom)));
        assert!(matches!(swapped[1], Transform::Rotate(Rotation::Ccw90)));
    }
}
