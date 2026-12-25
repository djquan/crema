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

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Profile {
        let source = RawSource::new(&crate::fixture("DSC00294.ARW")).unwrap();
        sony_profile(&source).expect("the fixture carries all three tables")
    }

    #[test]
    fn distortion_agrees_with_the_camera_at_the_middle_and_corner() {
        let green = &profile().scale[1];
        if crate::photos::staged().is_some() {
            // ExifTool reports -255 and -327 either side of halfway, -728 at the edge.
            assert_eq!(green.at(0.5), 1.0 - 291.0 / 16384.0);
            assert_eq!(green.at(1.0), 1.0 - 728.0 / 16384.0);
        } else {
            assert!((green.at(1.0) - 1.0254).abs() < 0.001, "{}", green.at(1.0));
            assert!((1.0..1.01).contains(&green.at(0.5)), "{}", green.at(0.5));
        }
    }

    #[test]
    fn the_shading_table_lifts_the_corner_and_leaves_the_center() {
        let profile = profile();
        let gain = profile.gain.as_ref().unwrap();
        assert_eq!(gain.at(0.0), 1.0);
        if crate::photos::staged().is_some() {
            assert!((gain.at(1.0) - (12480.0f64 / 65536.0).exp2()).abs() < 1e-9);
        } else {
            assert!((1.05..1.09).contains(&gain.at(1.0)), "{}", gain.at(1.0));
        }
    }

    #[test]
    fn the_fringing_table_moves_red_out_and_blue_in_at_the_corner() {
        let profile = profile();
        let [red, green, blue] = &profile.scale;
        let far = 3600.0;
        let red_out = (red.at(1.0) / green.at(1.0) - 1.0) * far;
        let blue_in = (blue.at(1.0) / green.at(1.0) - 1.0) * far;
        if crate::photos::staged().is_some() {
            assert!((red_out - 2.63671875).abs() < 1e-9);
            assert!((blue_in + 0.87890625).abs() < 1e-9);
        } else {
            assert!((0.1..2.0).contains(&red_out), "{red_out}");
            assert!((-2.0..-0.1).contains(&blue_in), "{blue_in}");
        }
    }

    #[test]
    fn a_file_with_no_tables_has_no_profile() {
        assert!(sony_profile(&RawSource::new_from_slice(&[])).is_none());
    }
}
