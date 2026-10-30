use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::tiff::TiffEncoder;
use image::{ExtendedColorType, ImageEncoder};

use crema_core::{CameraInfo, CaptureTime, ExposureInfo, Rating};
use exif::{Field, In, Rational, SRational, Tag, Value};

use crate::embedded::JPEG_XMP_SIGNATURE;
use crate::xmp::{MINIMAL_DOCUMENT, SidecarChange, patch, write_atomically};

/// The `iTXt` keyword, compression flag and method, and empty language and translated
/// keyword that mark a PNG's XMP packet.
const PNG_XMP_KEYWORD: &[u8] = b"XML:com.adobe.xmp\0";

/// A rendered image, sRGB-encoded, 16 bits per channel, interleaved RGB.
#[derive(Clone, Debug, PartialEq)]
pub struct Rgb16Image {
    width: u32,
    height: u32,
    samples: Vec<u16>,
}

impl Rgb16Image {
    /// `None` unless `samples.len() == width * height * 3`.
    pub fn new(width: u32, height: u32, samples: Vec<u16>) -> Option<Rgb16Image> {
        let expected = usize::try_from(u64::from(width) * u64::from(height) * 3).ok()?;
        (samples.len() == expected).then_some(Rgb16Image {
            width,
            height,
            samples,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn samples(&self) -> &[u16] {
        &self.samples
    }

    fn to_rgb8(&self) -> Vec<u8> {
        self.samples
            .iter()
            .map(|&v| ((u32::from(v) * 255 + 32_767) / 65_535) as u8)
            .collect()
    }
}

/// JPEG quality from 1 to 100.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct JpegQuality(u8);

impl JpegQuality {
    pub fn new(quality: u8) -> Option<JpegQuality> {
        (1..=100).contains(&quality).then_some(JpegQuality(quality))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for JpegQuality {
    type Error = String;

    fn try_from(quality: u8) -> Result<JpegQuality, String> {
        JpegQuality::new(quality).ok_or_else(|| format!("JPEG quality is 1 to 100, not {quality}"))
    }
}

impl From<JpegQuality> for u8 {
    fn from(quality: JpegQuality) -> u8 {
        quality.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Jpeg(JpegQuality),
    /// 8-bit PNG.
    Png,
    /// 16-bit TIFF.
    Tiff16,
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("encoding failed: {0}")]
    Encode(#[from] image::ImageError),
    #[error("could not write EXIF: {0}")]
    Exif(#[from] exif::Error),
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// What an export keeps of its source's metadata: the camera, exposure, and capture time as
/// EXIF, and the rating as an XMP packet. Orientation is not kept, because the pixels are
/// already upright.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeptMetadata {
    pub camera: Option<CameraInfo>,
    pub exposure: Option<ExposureInfo>,
    pub captured: Option<CaptureTime>,
    pub rating: Rating,
}

/// Encodes `img`, writing `metadata` into it when given. JPEG carries both EXIF and XMP and
/// PNG carries both; the `image` crate's TIFF encoder takes neither, so a TIFF is always
/// stripped. Pixels are written as given: resizing and the transfer curve are the pipeline's
/// job.
pub fn encode(
    img: &Rgb16Image,
    format: ExportFormat,
    metadata: Option<&KeptMetadata>,
) -> Result<Vec<u8>, ExportError> {
    let exif = metadata
        .map(|m| exif_blob(m, img.width, img.height))
        .transpose()?;
    let mut encoded = Vec::new();
    match format {
        ExportFormat::Jpeg(quality) => {
            let mut encoder = JpegEncoder::new_with_quality(&mut encoded, quality.get());
            if let Some(exif) = exif {
                encoder
                    .set_exif_metadata(exif)
                    .expect("the JPEG encoder takes EXIF");
            }
            encoder.write_image(
                &img.to_rgb8(),
                img.width,
                img.height,
                ExtendedColorType::Rgb8,
            )?;
        }
        ExportFormat::Png => {
            let mut encoder = PngEncoder::new(&mut encoded);
            if let Some(exif) = exif {
                encoder
                    .set_exif_metadata(exif)
                    .expect("the PNG encoder takes EXIF");
            }
            encoder.write_image(
                &img.to_rgb8(),
                img.width,
                img.height,
                ExtendedColorType::Rgb8,
            )?;
        }
        ExportFormat::Tiff16 => {
            let bytes: Vec<u8> = img.samples.iter().flat_map(|v| v.to_ne_bytes()).collect();
            TiffEncoder::new(Cursor::new(&mut encoded)).write_image(
                &bytes,
                img.width,
                img.height,
                ExtendedColorType::Rgb16,
            )?;
        }
    }
    if let Some(metadata) = metadata {
        let packet = rating_packet(metadata.rating);
        match format {
            ExportFormat::Jpeg(_) => encoded = insert_jpeg_xmp(encoded, &packet),
            ExportFormat::Png => encoded = insert_png_xmp(encoded, &packet),
            ExportFormat::Tiff16 => {}
        }
    }
    Ok(encoded)
}

/// Encodes `img` with no metadata and writes it atomically to `dest`, replacing any file
/// there.
pub fn export(img: &Rgb16Image, format: ExportFormat, dest: &Path) -> Result<(), ExportError> {
    let encoded = encode(img, format, None)?;
    write_atomically(dest, &encoded).map_err(|source| ExportError::Io {
        path: dest.to_path_buf(),
        source,
    })
}

fn exif_blob(metadata: &KeptMetadata, width: u32, height: u32) -> Result<Vec<u8>, ExportError> {
    let field = |tag, value| Field {
        tag,
        ifd_num: In::PRIMARY,
        value,
    };
    let ascii = |text: &str| Value::Ascii(vec![text.as_bytes().to_vec()]);
    let rational = |v: f64, denom: u32| {
        Value::Rational(vec![Rational::from((
            (v * f64::from(denom)).round() as u32,
            denom,
        ))])
    };
    let mut fields = vec![
        field(Tag::ExifVersion, Value::Undefined(b"0230".to_vec(), 0)),
        field(Tag::Orientation, Value::Short(vec![1])),
        field(Tag::Software, ascii("Crema")),
        field(Tag::ColorSpace, Value::Short(vec![1])),
        field(Tag::PixelXDimension, Value::Long(vec![width])),
        field(Tag::PixelYDimension, Value::Long(vec![height])),
    ];
    if let Some(camera) = &metadata.camera {
        fields.push(field(Tag::Make, ascii(&camera.make)));
        fields.push(field(Tag::Model, ascii(&camera.model)));
        if let Some(lens) = &camera.lens {
            fields.push(field(Tag::LensModel, ascii(lens)));
        }
    }
    if let Some(exposure) = &metadata.exposure {
        if let Some(seconds) = exposure.exposure_time_s.filter(|s| *s > 0.0) {
            let value = if seconds < 1.0 {
                Value::Rational(vec![Rational::from((1, (1.0 / seconds).round() as u32))])
            } else {
                rational(seconds, 10)
            };
            fields.push(field(Tag::ExposureTime, value));
        }
        if let Some(f) = exposure.f_number {
            fields.push(field(Tag::FNumber, rational(f64::from(f), 10)));
        }
        if let Some(iso) = exposure.iso {
            match u16::try_from(iso) {
                Ok(short) => {
                    fields.push(field(
                        Tag::PhotographicSensitivity,
                        Value::Short(vec![short]),
                    ));
                }
                // EXIF 2.3: the SHORT tag holds 65535 and ISOSpeed, which SensitivityType 3
                // names, holds the real value.
                Err(_) => fields.extend([
                    field(Tag::PhotographicSensitivity, Value::Short(vec![u16::MAX])),
                    field(Tag::SensitivityType, Value::Short(vec![3])),
                    field(Tag::ISOSpeed, Value::Long(vec![iso])),
                ]),
            }
        }
        if let Some(ev) = exposure.exposure_bias_ev {
            let bias = SRational::from(((f64::from(ev) * 100.0).round() as i32, 100));
            fields.push(field(Tag::ExposureBiasValue, Value::SRational(vec![bias])));
        }
        if let Some(mm) = exposure.focal_length_mm {
            fields.push(field(Tag::FocalLength, rational(f64::from(mm), 10)));
        }
    }
    if let Some(captured) = metadata.captured {
        let (y, mo, d, h, mi, s) = captured.civil();
        let text = format!("{y:04}:{mo:02}:{d:02} {h:02}:{mi:02}:{s:02}");
        fields.push(field(Tag::DateTimeOriginal, ascii(&text)));
    }
    let mut writer = exif::experimental::Writer::new();
    for f in &fields {
        writer.push_field(f);
    }
    let mut blob = Cursor::new(Vec::new());
    writer.write(&mut blob, false)?;
    Ok(blob.into_inner())
}

fn rating_packet(rating: Rating) -> String {
    let change = SidecarChange {
        rating: Some(rating),
        ..SidecarChange::default()
    };
    let doc = patch(MINIMAL_DOCUMENT, &change).expect("the minimal document parses");
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n{doc}<?xpacket end=\"w\"?>"
    )
}

/// Adds an XMP APP1 segment after the APPn segments that open `jpeg`.
fn insert_jpeg_xmp(jpeg: Vec<u8>, packet: &str) -> Vec<u8> {
    let mut at = 2;
    while jpeg.len() >= at + 4 && jpeg[at] == 0xFF && (0xE0..=0xEF).contains(&jpeg[at + 1]) {
        at += 2 + usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
    }
    let payload = [JPEG_XMP_SIGNATURE, packet.as_bytes()].concat();
    let length = u16::try_from(payload.len() + 2).expect("a rating packet fits one segment");
    let mut out = Vec::with_capacity(jpeg.len() + payload.len() + 4);
    out.extend_from_slice(&jpeg[..at]);
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(&jpeg[at..]);
    out
}

/// Adds an `iTXt` chunk holding the packet right after the PNG's `IHDR`.
fn insert_png_xmp(png: Vec<u8>, packet: &str) -> Vec<u8> {
    const AFTER_IHDR: usize = 8 + 4 + 4 + 13 + 4;
    let mut chunk = b"iTXt".to_vec();
    chunk.extend_from_slice(PNG_XMP_KEYWORD);
    chunk.extend_from_slice(&[0, 0, 0, 0]);
    chunk.extend_from_slice(packet.as_bytes());
    let length = u32::try_from(chunk.len() - 4).expect("a rating packet is small");
    let mut out = Vec::with_capacity(png.len() + chunk.len() + 8);
    out.extend_from_slice(&png[..AFTER_IHDR]);
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&crc32(&chunk).to_be_bytes());
    out.extend_from_slice(&png[AFTER_IHDR..]);
    out
}

/// The CRC-32 PNG chunks carry (ISO 3309, reflected, polynomial 0xEDB88320).
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_sample_count_mismatch() {
        assert!(Rgb16Image::new(2, 2, vec![0; 12]).is_some());
        assert!(Rgb16Image::new(2, 2, vec![0; 11]).is_none());
        assert!(Rgb16Image::new(2, 2, vec![0; 4]).is_none());
    }

    #[test]
    fn quality_is_one_to_one_hundred() {
        assert_eq!(JpegQuality::new(0), None);
        assert_eq!(JpegQuality::new(1).map(JpegQuality::get), Some(1));
        assert_eq!(JpegQuality::new(100).map(JpegQuality::get), Some(100));
        assert_eq!(JpegQuality::new(101), None);
    }

    #[test]
    fn quality_deserializes_only_in_range() {
        #[derive(Debug, serde::Deserialize, serde::Serialize)]
        struct Doc {
            quality: JpegQuality,
        }
        let doc: Doc = toml::from_str("quality = 90").unwrap();
        assert_eq!(doc.quality.get(), 90);
        assert_eq!(toml::to_string(&doc).unwrap(), "quality = 90\n");
        for bad in ["quality = 0", "quality = 101"] {
            let err = toml::from_str::<Doc>(bad).unwrap_err();
            assert!(err.to_string().contains("1 to 100"), "{err}");
        }
    }

    #[test]
    fn eight_bit_conversion_rounds_to_nearest() {
        let img = Rgb16Image::new(1, 2, vec![0, 65535, 257, 128, 129, 32896]).unwrap();
        assert_eq!(img.to_rgb8(), vec![0, 255, 1, 0, 1, 128]);
    }
}
