use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use crema_core::{CameraInfo, CaptureTime, ExposureInfo, Format, Orientation, RawKind};
use exif::{In, Tag, Value};
use rawler::RawImage;
use rawler::decoders::{Decoder, RawDecodeParams, WellKnownIFD};
use rawler::formats::tiff::{Rational, SRational};
use rawler::rawsource::RawSource;
use rawler::tags::{DngTag, TiffCommonTag};

use crate::decode::{DecodeError, classify, open_raw, raw_error};

/// The info-panel facts about a file. Every field is optional because cameras and editors
/// omit them freely.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExifSummary {
    pub camera: Option<CameraInfo>,
    pub exposure: Option<ExposureInfo>,
    pub captured: Option<CaptureTime>,
    /// Width and height of the image as decoded, before orientation is applied.
    pub dimensions: Option<(u32, u32)>,
    pub orientation: Orientation,
}

#[derive(Debug, thiserror::Error)]
pub enum ExifError {
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error("{}: {source}", path.display())]
    Exif { path: PathBuf, source: exif::Error },
}

/// Reads the summary without decoding pixels: rawler's metadata for RAWs, kamadak-exif for
/// JPEG, PNG, TIFF, and HEIC. A file that carries no EXIF at all gets an empty summary.
pub fn read_exif(path: &Path) -> Result<ExifSummary, ExifError> {
    if classify(path)?.is_raw() {
        let source = open_raw(path)?;
        let decoder = rawler::get_decoder(&source).map_err(|e| raw_error(path, e))?;
        return Ok(read_raw(path, decoder.as_ref(), &source).map_err(|e| raw_error(path, e))?);
    }
    let exif_error = |source| ExifError::Exif {
        path: path.to_path_buf(),
        source,
    };
    let file = fs::File::open(path).map_err(|e| exif_error(exif::Error::Io(e)))?;
    let summary = match exif::Reader::new().read_from_container(&mut BufReader::new(file)) {
        Ok(exif) => from_kamadak(&exif),
        Err(exif::Error::NotFound(_)) => ExifSummary::default(),
        Err(e) => return Err(exif_error(e)),
    };
    Ok(ExifSummary {
        dimensions: summary
            .dimensions
            .or_else(|| image::image_dimensions(path).ok()),
        ..summary
    })
}

/// The summary of an opened RAW without developing it.
pub(crate) fn read_raw(
    path: &Path,
    decoder: &dyn Decoder,
    source: &RawSource,
) -> rawler::Result<ExifSummary> {
    let frame =
        if path.extension().and_then(Format::from_extension) == Some(Format::Raw(RawKind::Dng)) {
            dng_frame(decoder)?
        } else {
            Frame::of(&decoder.raw_image(source, &RawDecodeParams::default(), true)?)
        };
    from_raw(decoder, source, frame)
}

/// The developed size and orientation of a RAW, which rawler keeps on its `RawImage`. rawler
/// only fills in the orientation for DNG, so the EXIF tag takes precedence over it.
pub(crate) struct Frame {
    dimensions: (usize, usize),
    orientation: Orientation,
}

impl Frame {
    pub(crate) fn of(raw: &RawImage) -> Frame {
        let area = raw.crop_area.or(raw.active_area);
        Frame {
            dimensions: area.map_or((raw.width, raw.height), |a| (a.d.w, a.d.h)),
            orientation: Orientation::from_exif(u32::from(raw.orientation.to_u16())),
        }
    }
}

/// rawler's DNG decoder decompresses the whole image even when asked for a dummy, which
/// costs 400 ms on a 60 MP Leica file, so DNG frames come from the tags: DefaultCropSize,
/// else ActiveArea, else the raw IFD's size, and the root IFD's Orientation.
fn dng_frame(decoder: &dyn Decoder) -> rawler::Result<Frame> {
    let raw = decoder.ifd(WellKnownIFD::Raw)?;
    let root = decoder.ifd(WellKnownIFD::Root)?;
    let entry = |ifd: &Option<std::rc::Rc<rawler::formats::tiff::IFD>>, tag: u16| {
        ifd.as_ref().and_then(|ifd| ifd.get_entry(tag).cloned())
    };
    let crop = entry(&raw, DngTag::DefaultCropOrigin as u16)
        .and(entry(&raw, DngTag::DefaultCropSize as u16))
        .map(|size| (size.force_usize(0), size.force_usize(1)));
    let active = entry(&raw, DngTag::ActiveArea as u16).map(|a| {
        let (top, left, bottom, right) = (
            a.force_usize(0),
            a.force_usize(1),
            a.force_usize(2),
            a.force_usize(3),
        );
        (right.saturating_sub(left), bottom.saturating_sub(top))
    });
    let full = entry(&raw, TiffCommonTag::ImageWidth as u16)
        .zip(entry(&raw, TiffCommonTag::ImageLength as u16))
        .map(|(w, h)| (w.force_usize(0), h.force_usize(0)));
    let orientation = entry(&root, TiffCommonTag::Orientation as u16)
        .map_or(Orientation::Normal, |o| {
            Orientation::from_exif(u32::from(o.force_u16(0)))
        });
    Ok(Frame {
        dimensions: crop.or(active).or(full).unwrap_or_default(),
        orientation,
    })
}

pub(crate) fn from_raw(
    decoder: &dyn Decoder,
    source: &RawSource,
    frame: Frame,
) -> rawler::Result<ExifSummary> {
    let metadata = decoder.raw_metadata(source, &RawDecodeParams::default())?;
    let exif = &metadata.exif;
    let lens = exif
        .lens_model
        .clone()
        .filter(|l| !l.trim().is_empty())
        .or_else(|| metadata.lens.as_ref().map(|l| l.lens_model.clone()));
    let camera = camera(metadata.make.clone(), metadata.model.clone(), lens);
    let exposure = exposure(ExposureInfo {
        exposure_time_s: exif.exposure_time.and_then(ratio),
        f_number: exif.fnumber.and_then(ratio).map(|v| v as f32),
        iso: exif
            .iso_speed_ratings
            .map(u32::from)
            .or(exif.iso_speed)
            .or(exif.recommended_exposure_index),
        exposure_bias_ev: exif.exposure_bias.and_then(signed_ratio).map(|v| v as f32),
        focal_length_mm: exif.focal_length.and_then(ratio).map(|v| v as f32),
    });
    let dimensions = frame.dimensions;
    Ok(ExifSummary {
        camera,
        exposure,
        captured: exif
            .date_time_original
            .as_deref()
            .or(exif.create_date.as_deref())
            .and_then(parse_exif_datetime),
        dimensions: Some((
            u32::try_from(dimensions.0).unwrap_or(u32::MAX),
            u32::try_from(dimensions.1).unwrap_or(u32::MAX),
        )),
        orientation: exif
            .orientation
            .map_or(frame.orientation, |o| Orientation::from_exif(u32::from(o))),
    })
}

fn from_kamadak(exif: &exif::Exif) -> ExifSummary {
    let field = |tag| exif.get_field(tag, In::PRIMARY).map(|f| &f.value);
    let text = |tag| field(tag).and_then(ascii);
    let uint = |tag| field(tag).and_then(|v| v.get_uint(0));
    let rational = |tag| match field(tag) {
        Some(Value::Rational(r)) => r.first().and_then(|r| (r.denom != 0).then(|| r.to_f64())),
        _ => None,
    };
    let srational = |tag| match field(tag) {
        Some(Value::SRational(r)) => r.first().and_then(|r| (r.denom != 0).then(|| r.to_f64())),
        _ => None,
    };

    let camera = match (text(Tag::Make), text(Tag::Model)) {
        (Some(make), Some(model)) => camera(make, model, text(Tag::LensModel)),
        _ => None,
    };
    let exposure = exposure(ExposureInfo {
        exposure_time_s: rational(Tag::ExposureTime),
        f_number: rational(Tag::FNumber).map(|v| v as f32),
        iso: uint(Tag::PhotographicSensitivity),
        exposure_bias_ev: srational(Tag::ExposureBiasValue).map(|v| v as f32),
        focal_length_mm: rational(Tag::FocalLength).map(|v| v as f32),
    });
    let dimensions = uint(Tag::PixelXDimension)
        .zip(uint(Tag::PixelYDimension))
        .or_else(|| uint(Tag::ImageWidth).zip(uint(Tag::ImageLength)));
    ExifSummary {
        camera,
        exposure,
        captured: text(Tag::DateTimeOriginal)
            .or_else(|| text(Tag::DateTime))
            .as_deref()
            .and_then(parse_exif_datetime),
        dimensions,
        orientation: uint(Tag::Orientation)
            .map_or_else(Orientation::default, Orientation::from_exif),
    }
}

fn ascii(value: &Value) -> Option<String> {
    match value {
        Value::Ascii(parts) => parts
            .first()
            .map(|bytes| String::from_utf8_lossy(bytes).trim().to_string())
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

fn camera(make: String, model: String, lens: Option<String>) -> Option<CameraInfo> {
    let (make, model) = (make.trim().to_string(), model.trim().to_string());
    (!make.is_empty() || !model.is_empty()).then_some(CameraInfo { make, model, lens })
}

fn exposure(info: ExposureInfo) -> Option<ExposureInfo> {
    let any = info.exposure_time_s.is_some()
        || info.f_number.is_some()
        || info.iso.is_some()
        || info.exposure_bias_ev.is_some()
        || info.focal_length_mm.is_some();
    any.then_some(info)
}

fn ratio(r: Rational) -> Option<f64> {
    (r.d != 0).then(|| f64::from(r.n) / f64::from(r.d))
}

fn signed_ratio(r: SRational) -> Option<f64> {
    (r.d != 0).then(|| f64::from(r.n) / f64::from(r.d))
}

/// `YYYY:MM:DD HH:MM:SS`, the EXIF DateTime layout. Dashes are accepted in the date too.
pub(crate) fn parse_exif_datetime(text: &str) -> Option<CaptureTime> {
    let bytes = text.trim().as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let num = |range: std::ops::Range<usize>| -> Option<u32> {
        std::str::from_utf8(&bytes[range]).ok()?.parse().ok()
    };
    let separators_ok = matches!(bytes[4], b':' | b'-')
        && bytes[7] == bytes[4]
        && matches!(bytes[10], b' ' | b'T')
        && bytes[13] == b':'
        && bytes[16] == b':';
    if !separators_ok {
        return None;
    }
    CaptureTime::from_civil(
        i32::try_from(num(0..4)?).ok()?,
        u8::try_from(num(5..7)?).ok()?,
        u8::try_from(num(8..10)?).ok()?,
        u8::try_from(num(11..13)?).ok()?,
        u8::try_from(num(14..16)?).ok()?,
        u8::try_from(num(17..19)?).ok()?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exif_datetimes() {
        let expected = CaptureTime::from_civil(2026, 8, 5, 15, 36, 2);
        assert_eq!(parse_exif_datetime("2026:08:05 15:36:02"), expected);
        assert_eq!(parse_exif_datetime("2026-08-05T15:36:02"), expected);
        assert_eq!(parse_exif_datetime("2026:08:05 15:36:02.123"), expected);
    }

    #[test]
    fn rejects_malformed_datetimes() {
        for text in [
            "",
            "0000:00:00 00:00:00",
            "2026:13:05 15:36:02",
            "2026:08:05",
            "2026/08/05 15:36:02",
            "2026:08-05 15:36:02",
            "    :  :     :  :  ",
        ] {
            assert_eq!(parse_exif_datetime(text), None, "{text:?}");
        }
    }
}
