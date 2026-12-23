//! Sony's correction tables, in the SubIFD of an ARW that holds the picture.
//!
//! Each is signed 16-bit numbers led by their count. Distortion (0x7037) and shading (0x7032)
//! carry 16 samples, evenly spaced from the center to the corner of the picture the camera
//! crops to; fringing (0x7035) carries 32, the red curve then the blue one. The camera
//! records them whether or not its own setting for them is on.

use rawler::formats::tiff::reader::TiffReader;
use rawler::formats::tiff::{GenericTiffReader, IFD, Value};
use rawler::rawsource::RawSource;

use super::{Curve, Frame, Profile};

const SHADING: u16 = 0x7032;
const FRINGING: u16 = 0x7035;
const DISTORTION: u16 = 0x7037;

/// The distance a pixel's light landed from the center over where it belongs is
/// `1 + distortion / 2^14`.
const DISTORTION_UNIT: f64 = 1.0 / 16384.0;
/// Red and blue land at that, times `1 + fringing / 2^21`.
const FRINGING_UNIT: f64 = 1.0 / 2_097_152.0;
/// A shading sample is the stops of light to put back, over 2^16.
const SHADING_UNIT: f64 = 1.0 / 65536.0;
const KNOTS: usize = 16;

/// The profile in an ARW's tables, or `None` when it has none, one of them is not as
/// described, or together they change nothing.
pub(crate) fn sony_profile(source: &RawSource) -> Option<Profile> {
    let mut reader = source.reader();
    let tiff = GenericTiffReader::new(&mut reader, 0, 0, None, &[]).ok()?;
    profile_of(tiff.root_ifd())
}

fn profile_of(root: &IFD) -> Option<Profile> {
    let distortion = table(root, DISTORTION, KNOTS)?;
    let fringing = table(root, FRINGING, 2 * KNOTS)?;
    let shading = table(root, SHADING, KNOTS)?;
    if distortion.is_none() && fringing.is_none() && shading.is_none() {
        return None;
    }
    let knots = |values: Option<&[i16]>, unit: f64| -> Vec<f64> {
        values.map_or(vec![0.0; KNOTS], |v| {
            v.iter().map(|&v| f64::from(v) * unit).collect()
        })
    };
    let green = knots(distortion.as_deref(), DISTORTION_UNIT);
    let (red, blue) = match &fringing {
        Some(both) => both.split_at(KNOTS),
        None => (&[][..], &[][..]),
    };
    let channel = |fringe: &[i16]| {
        let fringe = knots((!fringe.is_empty()).then_some(fringe), FRINGING_UNIT);
        Curve::Knots(
            green
                .iter()
                .zip(&fringe)
                .map(|(d, f)| (1.0 + d) * (1.0 + f))
                .collect(),
        )
    };
    Some(Profile {
        scale: [
            channel(red),
            Curve::Knots(green.iter().map(|d| 1.0 + d).collect()),
            channel(blue),
        ],
        gain: shading.map(|values| {
            Curve::Knots(
                values
                    .iter()
                    .map(|&v| (f64::from(v) * SHADING_UNIT).exp2())
                    .collect(),
            )
        }),
        centre: (0.5, 0.5),
        frame: Frame::Picture,
    })
}

/// The `count` samples of the table at `tag`: `Some(None)` when there is none, `None` when
/// there is one that does not hold `count` after its own count.
fn table(root: &IFD, tag: u16, count: usize) -> Option<Option<Vec<i16>>> {
    let Some(entry) = root
        .find_first_ifd_with_tag(tag)
        .and_then(|ifd| ifd.get_entry(tag))
    else {
        return Some(None);
    };
    let values: Vec<i16> = match &entry.value {
        Value::SShort(values) => values.clone(),
        Value::Short(values) => values.iter().map(|&v| v as i16).collect(),
        _ => return None,
    };
    let (&first, rest) = values.split_first()?;
    (usize::try_from(first).ok()? == count && rest.len() >= count)
        .then(|| Some(rest[..count].to_vec()))
}
