//! HEIC stills through heic-rs. `heic_rs::decode` guesses BT.709 limited range for a file with
//! no `nclx` colour box, which is every iPhone photo, and those are BT.601 full range. So this
//! walks the same steps with the right colour: decode the coded pictures, join a grid's tiles,
//! convert to RGB, and apply the container's rotation, mirror, and crop.
//!
//! The container's transforms are the picture's orientation. EXIF repeats them, so a HEIC
//! always comes back upright and its EXIF orientation is not applied again.

use heic_rs::context::Context;
use heic_rs::image::{DEFAULT_MAX_PIXELS, PixelLayout, check_pixels};
use heic_rs::props::ItemProps;
use heic_rs::props::colr::{MatrixCoefficients, Nclx, Range};
use heic_rs::{Error, grid, hevc, transform};
use image::{DynamicImage, ImageBuffer};
use rayon::prelude::*;

use crate::icc::SRGB_PRIMARIES;

/// How many times a picture's pixel limit its coded pictures may hold together: a grid's tiles
/// cover its canvas rounded up to whole tiles, so a real grid sits near 1.
const GRID_BUDGET: u64 = 2;

/// Real files carry at most one crop, rotation, and mirror; each applied copies the picture.
const MAX_TRANSFORMS: usize = 12;

/// A primary picture, upright, with its colours still in the file's own primaries.
pub(crate) struct Picture {
    pub image: DynamicImage,
    /// Multiplies a linear pixel of `image` into linear Rec.709, when its primaries differ.
    pub to_rec709: Option<Matrix>,
}

pub(crate) type Matrix = [[f64; 3]; 3];

/// The size the primary picture shows at, after its transforms, without decoding it.
pub(crate) fn upright_size(bytes: &[u8]) -> Result<(u32, u32), Error> {
    let ctx = Context::open(bytes)?;
    let p = ctx.props(ctx.meta.primary)?;
    let (w, h) = ctx.coded_size(ctx.meta.primary, &p)?;
    transform::transformed_size(w, h, &p.transforms)
}

pub(crate) fn decode(bytes: &[u8]) -> Result<Picture, Error> {
    let ctx = Context::open(bytes)?;
    let id = ctx.meta.primary;
    let p = ctx.props(id)?;
    if p.transforms.len() > MAX_TRANSFORMS {
        return Err(Error::Malformed("too many transforms on the picture"));
    }
    let (w, h) = ctx.coded_size(id, &p)?;
    let (tw, th) = transform::transformed_size(w, h, &p.transforms)?;
    check_pixels(w, h, DEFAULT_MAX_PIXELS)?;
    check_pixels(tw, th, DEFAULT_MAX_PIXELS)?;

    let (frame, first) = match ctx.grid(id)? {
        Some((grid, tiles)) => {
            let first = tiles
                .first()
                .ok_or(Error::Malformed("a grid with no tiles"))?;
            let first = ctx.props(*first)?;
            check_tiles(&ctx, &tiles)?;
            let frames = tiles
                .par_iter()
                .map(|&tile| coded_picture(&ctx, tile))
                .collect::<Result<Vec<_>, _>>()?;
            (grid::compose(&grid, &frames, DEFAULT_MAX_PIXELS)?, first)
        }
        None => (coded_picture(&ctx, id)?, p.clone()),
    };
    let rgb = heic_rs::color::convert(
        &frame,
        None,
        colour(&p, &first),
        PixelLayout::Rgb16,
        DEFAULT_MAX_PIXELS,
        None,
    )?;
    drop(frame);
    let rgb = transform::apply_all(rgb, &p.transforms)?;
    let samples = rgb
        .data
        .chunks_exact(2)
        .map(|b| u16::from_ne_bytes([b[0], b[1]]))
        .collect();
    let image = ImageBuffer::from_raw(rgb.width, rgb.height, samples)
        .map(DynamicImage::ImageRgb16)
        .ok_or(Error::Malformed("a picture smaller than its size"))?;
    Ok(Picture {
        image,
        to_rec709: p.icc.or(first.icc).and_then(to_rec709),
    })
}

/// Refuses a grid whose tiles claim more pixels than its picture could use, before any of
/// them is decoded.
fn check_tiles(ctx: &Context<'_>, tiles: &[u32]) -> Result<(), Error> {
    let mut pixels = 0_u64;
    for &tile in tiles {
        let (w, h) = ctx.coded_size(tile, &ctx.props(tile)?)?;
        pixels = pixels.saturating_add(u64::from(w) * u64::from(h));
    }
    check_pixels_total(pixels)
}

fn check_pixels_total(pixels: u64) -> Result<(), Error> {
    let max_pixels = DEFAULT_MAX_PIXELS * GRID_BUDGET;
    if pixels > max_pixels {
        return Err(Error::PixelLimit { pixels, max_pixels });
    }
    Ok(())
}

fn coded_picture(ctx: &Context<'_>, id: u32) -> Result<hevc::Frame, Error> {
    let p = ctx.props(id)?;
    let hvcc = p.hvcc.as_ref().ok_or(Error::MissingBox("hvcC"))?;
    let data = ctx.item_data(id)?;
    let frame = hevc::decode_still(&hvcc.parameter_sets(), &hvcc.split_nals(&data)?)?;
    frame.validate()?;
    Ok(frame)
}

/// The picture's `nclx` box, or the tile's. A file with neither is taken for an iPhone's:
/// BT.601, full range, which its HEVC stream says and heic-rs does not expose. An unspecified
/// matrix means BT.601, as in libheif.
fn colour(p: &ItemProps<'_>, first: &ItemProps<'_>) -> Nclx {
    match p.nclx.or(first.nclx) {
        Some(nclx) if matches!(nclx.matrix, MatrixCoefficients::Unspecified) => Nclx {
            matrix: MatrixCoefficients::Bt601,
            ..nclx
        },
        Some(nclx) => nclx,
        None => Nclx {
            matrix: MatrixCoefficients::Bt601,
            matrix_code: 6,
            range: Range::Full,
            ..Nclx::default()
        },
    }
}

/// The matrix from an RGB profile's primaries to Rec.709, from the colorants it stores. Display
/// P3, on nearly every iPhone photo, shares sRGB's transfer curve, so only the primaries differ.
/// `None` for a profile with no colorants, or with sRGB's.
fn to_rec709(profile: &[u8]) -> Option<Matrix> {
    let colorants = [b"rXYZ", b"gXYZ", b"bXYZ"].map(|tag| colorant(profile, tag));
    let [Some(red), Some(green), Some(blue)] = colorants else {
        return None;
    };
    let source = transpose([red, green, blue]);
    let matrix = multiply(invert(transpose(SRGB_PRIMARIES))?, source);
    let identity =
        (0..3).all(|r| (0..3).all(|c| (matrix[r][c] - f64::from(u8::from(r == c))).abs() < 1e-3));
    (!identity).then_some(matrix)
}

/// An ICC `XYZType` tag's first value.
fn colorant(profile: &[u8], tag: &[u8; 4]) -> Option<[f64; 3]> {
    let be32 = |at: usize| {
        let bytes = profile.get(at..at + 4)?;
        Some(u32::from_be_bytes(bytes.try_into().ok()?))
    };
    const TABLE: usize = 128;
    let count = usize::try_from(be32(TABLE)?).ok()?.min(256);
    let entry = (0..count)
        .map(|i| TABLE + 4 + i * 12)
        .find(|&at| profile.get(at..at + 4) == Some(tag))?;
    let offset = usize::try_from(be32(entry + 4)?).ok()?;
    if profile.get(offset..offset.checked_add(4)?) != Some(b"XYZ ") {
        return None;
    }
    let fixed = |i: usize| Some(f64::from(be32(offset + 8 + i * 4)?.cast_signed()) / 65536.0);
    Some([fixed(0)?, fixed(1)?, fixed(2)?])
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
        let m = to_rec709(&profile(DISPLAY_P3)).unwrap();
        for row in m {
            let sum: f64 = row.iter().sum();
            assert!((sum - 1.0).abs() < 2e-3, "white stays white: {row:?}");
        }
        assert!(m[0][0] > 1.2, "P3 red is past Rec.709 red: {m:?}");
        assert!(m[1][0] < -0.03, "and needs negative green: {m:?}");
    }

    #[test]
    fn srgb_needs_no_matrix() {
        assert_eq!(to_rec709(&profile(SRGB_PRIMARIES)), None);
    }

    #[test]
    fn a_profile_cut_short_or_without_colorants_needs_no_matrix() {
        let whole = profile(DISPLAY_P3);
        for len in 0..whole.len() {
            let cut = to_rec709(&whole[..len]);
            assert_eq!(cut, None, "cut to {len} bytes");
        }
        assert_eq!(to_rec709(&vec![0; 400]), None);
    }

    #[test]
    fn a_colorant_offset_past_the_end_reads_nothing() {
        let mut p = profile(DISPLAY_P3);
        p[136..140].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(to_rec709(&p), None);
    }

    #[test]
    fn the_pixel_limit_counts_a_grids_tiles_together() {
        assert!(check_pixels_total(DEFAULT_MAX_PIXELS).is_ok());
        assert!(matches!(
            check_pixels_total(DEFAULT_MAX_PIXELS * GRID_BUDGET + 1),
            Err(Error::PixelLimit { .. })
        ));
    }
}
