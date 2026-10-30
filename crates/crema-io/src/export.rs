use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::tiff::TiffEncoder;
use image::{ExtendedColorType, ImageEncoder};

use crate::xmp::write_atomically;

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
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Encodes `img` and writes it atomically to `dest`. Pixels are written as given: resizing and
/// the output transfer curve are the pipeline's job.
pub fn export(img: &Rgb16Image, format: ExportFormat, dest: &Path) -> Result<(), ExportError> {
    let mut encoded = Vec::new();
    match format {
        ExportFormat::Jpeg(quality) => JpegEncoder::new_with_quality(&mut encoded, quality.get())
            .write_image(
            &img.to_rgb8(),
            img.width,
            img.height,
            ExtendedColorType::Rgb8,
        )?,
        ExportFormat::Png => PngEncoder::new(&mut encoded).write_image(
            &img.to_rgb8(),
            img.width,
            img.height,
            ExtendedColorType::Rgb8,
        )?,
        ExportFormat::Tiff16 => {
            let bytes: Vec<u8> = img.samples.iter().flat_map(|v| v.to_ne_bytes()).collect();
            TiffEncoder::new(Cursor::new(&mut encoded)).write_image(
                &bytes,
                img.width,
                img.height,
                ExtendedColorType::Rgb16,
            )?
        }
    }
    write_atomically(dest, &encoded).map_err(|source| ExportError::Io {
        path: dest.to_path_buf(),
        source,
    })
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
