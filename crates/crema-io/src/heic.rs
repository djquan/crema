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

use crate::icc::{
    self, Conversion, Matrix, invert, multiply, multiply_vector, transpose, unless_identity,
};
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
    pub colour: Conversion,
}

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
    let colour = match p.icc.or(first.icc) {
        Some(profile) => icc::read(profile).unwrap_or_default(),
        None => Conversion {
            to_rec709: nclx_to_rec709(nclx.primaries),
            to_linear: None,
        },
    };
    Ok(Picture { image, colour })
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_full_range_stream_overrides_the_default_for_a_bare_file() {
        let bytes = if crate::photos::staged().is_some() {
            synthetic("white_vt.HEIC")
        } else {
            std::fs::read(crate::photos::camera("IMG_3324.HEIC")).unwrap()
        };
        let signal = plan(&bytes).unwrap().first.signal.unwrap();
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
