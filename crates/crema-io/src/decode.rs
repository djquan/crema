use std::fs;
use std::io::Read;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crema_core::{BaseLook, Format, LinearImage, Orientation, Referred};
use image::{DynamicImage, ImageReader, RgbImage};
use rawler::decoders::{Decoder, RawDecodeParams, WellKnownIFD};
use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
use rawler::rawsource::RawSource;
use rawler::tags::DngTag;

use crate::exif::{self, ExifSummary};

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("{}: not an image Crema reads", .0.display())]
    UnknownFormat(PathBuf),
    #[error("{}: {format:?} files are listed but not decoded", path.display())]
    Unsupported { path: PathBuf, format: Format },
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{}: {source}", path.display())]
    Raw {
        path: PathBuf,
        source: rawler::RawlerError,
    },
    #[error("{}: {source}", path.display())]
    Image {
        path: PathBuf,
        source: image::ImageError,
    },
    #[error("{}: rawler developed an image with no RGB channels", .0.display())]
    NotRgb(PathBuf),
    #[error("{}: rawler crashed reading it: {message}", path.display())]
    Panicked { path: PathBuf, message: String },
}

/// A decoded image in the working space, plus what the file says about it. The pixels are
/// stored as the sensor or encoder laid them out; `exif.orientation` says how to show them.
/// A RAW's image is scene-referred with the base look, plus the file's own baseline
/// exposure; an encoded file's image is display-referred.
#[derive(Clone, Debug)]
pub struct Decoded {
    pub image: LinearImage,
    pub exif: ExifSummary,
}

/// Decodes a RAW, JPEG, PNG, or TIFF to linear Rec.709. RAWs get the camera's as-shot white
/// balance and color matrix and come back scene-referred; everything else is assumed sRGB,
/// has its transfer curve inverted, and comes back display-referred. HEIC returns
/// `DecodeError::Unsupported`.
pub fn decode(path: &Path) -> Result<Decoded, DecodeError> {
    match classify(path)? {
        Format::Raw(_) => contain(path, || decode_raw(path)),
        Format::Jpeg | Format::Png | Format::Tiff => decode_encoded(path),
        format @ Format::Heic => Err(DecodeError::Unsupported {
            path: path.to_path_buf(),
            format,
        }),
    }
}

/// `decode`, then box-downsampled by the smallest integer factor that brings the long edge to
/// `max_edge` or below. rawler has no reduced-size develop, so this costs a full decode.
pub fn decode_scaled(path: &Path, max_edge: u32) -> Result<Decoded, DecodeError> {
    let mut decoded = decode(path)?;
    let long_edge = decoded.image.width.max(decoded.image.height);
    let factor = long_edge.div_ceil(max_edge.max(1));
    if factor > 1 {
        decoded.image = box_downsample(&decoded.image, factor);
    }
    Ok(decoded)
}

/// The camera-made JPEG inside a RAW. It is stored as the sensor saw it, so it carries the
/// RAW's orientation.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub image: RgbImage,
    pub orientation: Orientation,
}

/// rawler maps and prefetches the whole file to open it, ten times the cost of the preview
/// for a 60 to 135 MB ARW. Most RAWs keep the preview and EXIF in their first megabytes, so
/// those bytes are tried alone first; anything they cannot answer falls back to the file.
pub(crate) const HEAD: u64 = 4 << 20;

/// The RAW's embedded preview, when rawler can find one. ORF has none. Non-RAW formats
/// return `None`: decoding them is already cheap, or (HEIC) not possible.
pub fn embedded_preview(path: &Path) -> Result<Option<Preview>, DecodeError> {
    embedded_preview_with_head(path, HEAD)
}

fn embedded_preview_with_head(path: &Path, head: u64) -> Result<Option<Preview>, DecodeError> {
    if !classify(path)?.is_raw() {
        return Ok(None);
    }
    if let Ok(Some(preview)) = contain(path, || Ok(preview_from_head(path, head))) {
        return Ok(Some(preview));
    }
    contain(path, || {
        let source = open_raw(path)?;
        let decoder = rawler::get_decoder(&source).map_err(|e| raw_error(path, e))?;
        let Some(image) = decoder
            .preview_image(&source, &RawDecodeParams::default())
            .map_err(|e| raw_error(path, e))?
        else {
            return Ok(None);
        };
        let orientation = exif::read_raw(path, decoder.as_ref(), &source)
            .map_err(|e| raw_error(path, e))?
            .orientation;
        Ok(Some(Preview {
            image: image.to_rgb8(),
            orientation,
        }))
    })
}

/// `None` unless the first `len` bytes hold both the preview and an EXIF orientation.
fn preview_from_head(path: &Path, len: u64) -> Option<Preview> {
    let source = head_source(path, len)?;
    let decoder = rawler::get_decoder(&source).ok()?;
    let params = RawDecodeParams::default();
    let image = decoder.preview_image(&source, &params).ok()??;
    let orientation = decoder
        .raw_metadata(&source, &params)
        .ok()?
        .exif
        .orientation?;
    Some(Preview {
        image: image.to_rgb8(),
        orientation: Orientation::from_exif(u32::from(orientation)),
    })
}

/// Runs rawler on `path`, turning a panic into `DecodeError::Panicked`. rawler indexes
/// unchecked and has `todo!` paths that a damaged file reaches: a truncated ARW panics.
pub(crate) fn contain<T>(
    path: &Path,
    read: impl FnOnce() -> Result<T, DecodeError>,
) -> Result<T, DecodeError> {
    panic::catch_unwind(AssertUnwindSafe(read)).unwrap_or_else(|payload| {
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".to_string());
        Err(DecodeError::Panicked {
            path: path.to_path_buf(),
            message,
        })
    })
}

/// The first `len` bytes of `path` as a rawler source.
pub(crate) fn head_source(path: &Path, len: u64) -> Option<RawSource> {
    let mut head = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(len)
        .read_to_end(&mut head)
        .ok()?;
    Some(RawSource::new_from_shared_vec(Arc::new(head)).with_path(path))
}

pub(crate) fn classify(path: &Path) -> Result<Format, DecodeError> {
    path.extension()
        .and_then(Format::from_extension)
        .ok_or_else(|| DecodeError::UnknownFormat(path.to_path_buf()))
}

pub(crate) fn open_raw(path: &Path) -> Result<RawSource, DecodeError> {
    RawSource::new(path).map_err(|source| DecodeError::Io {
        path: path.to_path_buf(),
        source,
    })
}

pub(crate) fn raw_error(path: &Path, source: rawler::RawlerError) -> DecodeError {
    DecodeError::Raw {
        path: path.to_path_buf(),
        source,
    }
}

/// rawler's default develop minus its final sRGB gamma: rescale to the white level, demosaic,
/// crop, as-shot white balance, camera matrix to linear sRGB primaries, default crop.
const LINEAR_DEVELOP: &[ProcessingStep] = &[
    ProcessingStep::Rescale,
    ProcessingStep::Demosaic,
    ProcessingStep::FujiRotate,
    ProcessingStep::CropActiveArea,
    ProcessingStep::WhiteBalance,
    ProcessingStep::Calibrate,
    ProcessingStep::CropDefault,
];

fn decode_raw(path: &Path) -> Result<Decoded, DecodeError> {
    let source = open_raw(path)?;
    let decoder = rawler::get_decoder(&source).map_err(|e| raw_error(path, e))?;
    let params = RawDecodeParams::default();
    let raw = decoder
        .raw_image(&source, &params, false)
        .map_err(|e| raw_error(path, e))?;
    let summary = exif::from_raw(decoder.as_ref(), &source, exif::Frame::of(&raw))
        .map_err(|e| raw_error(path, e))?;

    let developed = RawDevelop::new_with(LINEAR_DEVELOP)
        .develop_intermediate(&raw)
        .map_err(|e| raw_error(path, e))?;
    let look = BaseLook::default().plus_exposure(baseline_exposure_ev(decoder.as_ref()));
    let image = match developed {
        Intermediate::ThreeColor(rgb) => {
            LinearImage::new(dim_u32(rgb.width), dim_u32(rgb.height), rgb.into_inner())
        }
        Intermediate::Monochrome(gray) => LinearImage::new(
            dim_u32(gray.width),
            dim_u32(gray.height),
            gray.into_inner().into_iter().map(|v| [v; 3]).collect(),
        ),
        Intermediate::FourColor(_) => None,
    }
    .ok_or_else(|| DecodeError::NotRgb(path.to_path_buf()))?
    .with_referred(Referred::Scene(look));
    Ok(Decoded {
        exif: ExifSummary {
            dimensions: Some((image.width, image.height)),
            ..summary
        },
        image,
    })
}

/// DNG's BaselineExposure: how far the file's own rendering raises exposure, added to the
/// base look's. iPhone ProRAW stores about +2.6 EV here; ignoring it leaves those files that
/// much too dark.
fn baseline_exposure_ev(decoder: &dyn Decoder) -> f32 {
    decoder
        .ifd(WellKnownIFD::Root)
        .ok()
        .flatten()
        .and_then(|root| {
            root.get_entry(DngTag::BaselineExposure)
                .and_then(|entry| entry.value.get_f32(0).ok().flatten())
        })
        .filter(|ev| ev.is_finite())
        .unwrap_or(0.0)
}

fn dim_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn decode_encoded(path: &Path) -> Result<Decoded, DecodeError> {
    let image_error = |source| DecodeError::Image {
        path: path.to_path_buf(),
        source,
    };
    let decoded = ImageReader::open(path)
        .map_err(|source| DecodeError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .with_guessed_format()
        .map_err(|source| DecodeError::Io {
            path: path.to_path_buf(),
            source,
        })?
        .decode()
        .map_err(image_error)?;
    let image = srgb_to_linear_image(decoded);
    let summary = exif::read_exif(path).unwrap_or_default();
    Ok(Decoded {
        exif: ExifSummary {
            dimensions: Some((image.width, image.height)),
            ..summary
        },
        image,
    })
}

fn srgb_to_linear_image(decoded: DynamicImage) -> LinearImage {
    let (width, height) = (decoded.width(), decoded.height());
    let pixels: Vec<[f32; 3]> = match decoded {
        DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_) => decoded
            .to_rgb32f()
            .pixels()
            .map(|p| p.0.map(srgb_eotf))
            .collect(),
        DynamicImage::ImageLuma16(_)
        | DynamicImage::ImageLumaA16(_)
        | DynamicImage::ImageRgb16(_)
        | DynamicImage::ImageRgba16(_) => {
            let lut: Vec<f32> = (0..=u16::MAX)
                .map(|v| srgb_eotf(f32::from(v) / 65535.0))
                .collect();
            decoded
                .to_rgb16()
                .pixels()
                .map(|p| p.0.map(|v| lut[usize::from(v)]))
                .collect()
        }
        _ => {
            let lut: Vec<f32> = (0..=u8::MAX)
                .map(|v| srgb_eotf(f32::from(v) / 255.0))
                .collect();
            decoded
                .to_rgb8()
                .pixels()
                .map(|p| p.0.map(|v| lut[usize::from(v)]))
                .collect()
        }
    };
    LinearImage::new(width, height, pixels).expect("one pixel per decoded pixel")
}

/// The sRGB transfer curve, encoded value to linear light (IEC 61966-2-1).
fn srgb_eotf(encoded: f32) -> f32 {
    if encoded <= 0.040_45 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

/// Averages each `factor`×`factor` block. Edge blocks average the pixels they have.
fn box_downsample(src: &LinearImage, factor: u32) -> LinearImage {
    let width = src.width.div_ceil(factor);
    let height = src.height.div_ceil(factor);
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for by in 0..height {
        let rows = (by * factor)..((by + 1) * factor).min(src.height);
        for bx in 0..width {
            let cols = (bx * factor)..((bx + 1) * factor).min(src.width);
            let mut sum = [0.0f32; 3];
            for y in rows.clone() {
                let row = y as usize * src.width as usize;
                for x in cols.clone() {
                    let p = src.pixels[row + x as usize];
                    sum = [sum[0] + p[0], sum[1] + p[1], sum[2] + p[2]];
                }
            }
            let n = (rows.len() * cols.len()) as f32;
            pixels.push(sum.map(|s| s / n));
        }
    }
    src.with_pixels(width, height, pixels)
        .expect("one pixel per block")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_eotf_matches_reference_points() {
        assert_eq!(srgb_eotf(0.0), 0.0);
        assert!((srgb_eotf(1.0) - 1.0).abs() < 1e-6);
        assert!((srgb_eotf(0.5) - 0.214_041_14).abs() < 1e-6);
        assert!((srgb_eotf(0.04045) - 0.04045 / 12.92).abs() < 1e-9);
        let mut previous = -1.0;
        for v in 0..=255 {
            let linear = srgb_eotf(v as f32 / 255.0);
            assert!(linear > previous, "monotone at {v}");
            previous = linear;
        }
    }

    #[test]
    fn eight_bit_white_and_black_become_one_and_zero() {
        let img = DynamicImage::ImageRgb8(
            RgbImage::from_raw(2, 1, vec![0, 0, 0, 255, 255, 255]).unwrap(),
        );
        let linear = srgb_to_linear_image(img);
        assert_eq!(linear.pixels, vec![[0.0; 3], [1.0; 3]]);
    }

    #[test]
    fn sixteen_bit_keeps_precision() {
        let img = DynamicImage::ImageRgb16(
            image::ImageBuffer::from_raw(1, 1, vec![32768u16, 1, 65535]).unwrap(),
        );
        let [r, g, b] = srgb_to_linear_image(img).pixels[0];
        assert!((r - srgb_eotf(32768.0 / 65535.0)).abs() < 1e-7);
        assert_eq!(g, (1.0 / 65535.0) / 12.92, "one code value survives");
        assert_eq!(b, 1.0);
    }

    fn fixture(name: &str) -> PathBuf {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/raw")
            .join(name);
        assert!(
            path.is_file(),
            "missing {}: run scripts/fetch-fixtures.sh",
            path.display()
        );
        path
    }

    #[test]
    fn an_arw_preview_comes_from_the_head_alone() {
        let arw = fixture("DSC00294.ARW");
        let whole = embedded_preview_with_head(&arw, 0).unwrap().unwrap();
        let head = preview_from_head(&arw, HEAD).expect("found in the first 4 MB");
        assert_eq!(head, whole);
        assert_eq!(embedded_preview(&arw).unwrap(), Some(whole));
    }

    #[test]
    fn a_head_too_short_falls_back_to_the_whole_file() {
        let arw = fixture("DSC00294.ARW");
        assert_eq!(
            preview_from_head(&arw, 64 << 10),
            None,
            "the preview starts past 64 KB"
        );
        let whole = embedded_preview_with_head(&arw, 0).unwrap().unwrap();
        for len in [64 << 10, 1 << 20] {
            assert_eq!(
                embedded_preview_with_head(&arw, len).unwrap().as_ref(),
                Some(&whole),
                "{len}"
            );
        }
    }

    #[test]
    fn rotated_raws_without_a_head_preview_still_report_none() {
        for name in ["P8020007.ORF", "IMG_4103.DNG"] {
            assert_eq!(embedded_preview(&fixture(name)).unwrap(), None, "{name}");
        }
    }

    /// Read-only. Run with `CREMA_LIBRARY=~/Pictures/Photos cargo test --release -p crema-io
    /// -- --ignored head_previews` to check every RAW in a folder.
    #[test]
    #[ignore]
    fn head_previews_match_whole_file_previews_across_a_library() {
        let dir = std::env::var_os("CREMA_LIBRARY").expect("set CREMA_LIBRARY");
        let mut checked = 0;
        let mut from_head = 0;
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if !classify(&path).is_ok_and(Format::is_raw) {
                continue;
            }
            let whole = embedded_preview_with_head(&path, 0);
            let head = preview_from_head(&path, HEAD);
            if let Some(head) = head {
                from_head += 1;
                let whole = whole.unwrap().unwrap();
                assert_eq!(head.orientation, whole.orientation, "{}", path.display());
                assert!(head.image == whole.image, "{}", path.display());
            }
            checked += 1;
        }
        println!("{checked} RAWs, {from_head} previews found in the first {HEAD} bytes");
    }

    #[test]
    fn box_downsample_averages_blocks_and_partial_edges() {
        let src = LinearImage::new(
            3,
            2,
            vec![[0.0; 3], [2.0; 3], [9.0; 3], [4.0; 3], [6.0; 3], [3.0; 3]],
        )
        .unwrap();
        let half = box_downsample(&src, 2);
        assert_eq!((half.width, half.height), (2, 1));
        assert_eq!(half.pixels, vec![[3.0; 3], [6.0; 3]]);
    }
}
