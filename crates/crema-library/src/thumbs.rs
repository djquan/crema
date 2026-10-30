use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crema_core::{Asset, EditParams, File, Format, Orientation};
use crema_io::{DecodeError, decode_scaled, embedded_preview, read_exif, write_atomically};
use crema_pipeline::{OutputSpec, orient, render};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageReader, RgbImage, RgbaImage, metadata};

/// Long edge of a cached thumbnail, in pixels.
pub const THUMB_EDGE: u32 = 512;
const JPEG_QUALITY: u8 = 85;
/// Bumped whenever thumbnail rendering changes, so old cache entries stop matching.
const KEY_VERSION: &str = "crema-thumb-1";

/// Where a thumbnail's pixels came from, cheapest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ThumbSource {
    Cache,
    /// The camera's JPEG inside the RAW.
    EmbeddedPreview,
    /// The JPEG half of a RAW+JPEG pair.
    PairedJpeg,
    /// A JPEG, PNG, or TIFF decoded directly.
    Encoded,
    /// A scaled RAW develop through the pipeline, used for edited assets and for RAWs with
    /// no preview or pair.
    Develop,
}

#[derive(Clone, Debug)]
pub struct Thumbnail {
    /// Upright, sRGB, at most `THUMB_EDGE` on the long side.
    pub image: RgbImage,
    pub source: ThumbSource,
}

#[derive(Debug, thiserror::Error)]
pub enum ThumbError {
    /// HEIC is listed but not decoded in v1; the grid shows a placeholder.
    #[error("{}: {format:?} files have no thumbnail", path.display())]
    Unsupported { path: PathBuf, format: Format },
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error("{}: {source}", path.display())]
    Image {
        path: PathBuf,
        source: image::ImageError,
    },
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
}

/// Thumbnails on disk, one JPEG per (files, sizes, mtimes, edits) under `dir`.
#[derive(Clone, Debug)]
pub struct ThumbCache {
    dir: PathBuf,
}

impl ThumbCache {
    pub fn new(dir: PathBuf) -> ThumbCache {
        ThumbCache { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The cached thumbnail, or a new one made from the cheapest source and stored. An
    /// asset with every edit module off uses the embedded preview, then the paired JPEG,
    /// then a develop; an edited asset always renders its develop through the pipeline.
    pub fn thumbnail(&self, asset: &Asset, edits: &EditParams) -> Result<Thumbnail, ThumbError> {
        let primary = asset.primary();
        if primary.format() == Format::Heic {
            return Err(ThumbError::Unsupported {
                path: primary.path().to_path_buf(),
                format: Format::Heic,
            });
        }
        let path = self.path_for(asset, edits)?;
        if let Ok(image) = image::open(&path) {
            return Ok(Thumbnail {
                image: image.into_rgb8(),
                source: ThumbSource::Cache,
            });
        }
        let thumbnail = make(asset, edits)?;
        self.store(&path, &thumbnail.image)?;
        Ok(thumbnail)
    }

    /// `dir/<blake3 of every file's path, size, and mtime, plus the edits>.jpg`.
    pub fn path_for(&self, asset: &Asset, edits: &EditParams) -> Result<PathBuf, ThumbError> {
        let mut hasher = blake3::Hasher::new();
        hasher.update(KEY_VERSION.as_bytes());
        hasher.update(&THUMB_EDGE.to_le_bytes());
        for file in asset.files() {
            let io_error = |source| ThumbError::Io {
                path: file.path().to_path_buf(),
                source,
            };
            let meta = fs::metadata(file.path()).map_err(io_error)?;
            let mtime = meta
                .modified()
                .map_err(io_error)?
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let path = file.path().as_os_str().as_encoded_bytes();
            hasher.update(&(path.len() as u64).to_le_bytes());
            hasher.update(path);
            hasher.update(&meta.len().to_le_bytes());
            hasher.update(&mtime.as_nanos().to_le_bytes());
        }
        // Debug output is exact for f32 and deterministic within a build, which is all a
        // cache key needs; KEY_VERSION covers changes to the type.
        if edits.any_enabled() {
            hasher.update(format!("{edits:?}").as_bytes());
        }
        Ok(self.dir.join(format!("{}.jpg", hasher.finalize().to_hex())))
    }

    fn store(&self, path: &Path, image: &RgbImage) -> Result<(), ThumbError> {
        let mut encoded = Vec::new();
        JpegEncoder::new_with_quality(&mut encoded, JPEG_QUALITY)
            .encode_image(image)
            .map_err(|source| ThumbError::Image {
                path: path.to_path_buf(),
                source,
            })?;
        let io_error = |source| ThumbError::Io {
            path: path.to_path_buf(),
            source,
        };
        fs::create_dir_all(&self.dir).map_err(io_error)?;
        write_atomically(path, &encoded).map_err(io_error)
    }
}

fn make(asset: &Asset, edits: &EditParams) -> Result<Thumbnail, ThumbError> {
    let primary = asset.primary();
    if edits.any_enabled() {
        return develop(primary, edits);
    }
    if primary.format().is_raw() {
        if let Some(preview) = embedded_preview(primary.path())? {
            let orientation = read_exif(primary.path())
                .map(|exif| exif.orientation)
                .unwrap_or_default();
            let image = upright(shrink(DynamicImage::ImageRgb8(preview)), orientation);
            return Ok(Thumbnail {
                image,
                source: ThumbSource::EmbeddedPreview,
            });
        }
        return match asset {
            Asset::Pair { jpeg, .. } => Ok(Thumbnail {
                image: encoded(jpeg.path())?,
                source: ThumbSource::PairedJpeg,
            }),
            Asset::Single(_) => develop(primary, edits),
        };
    }
    Ok(Thumbnail {
        image: encoded(primary.path())?,
        source: ThumbSource::Encoded,
    })
}

/// A JPEG, PNG, or TIFF decoded with its own EXIF orientation applied.
fn encoded(path: &Path) -> Result<RgbImage, ThumbError> {
    let image_error = |source| ThumbError::Image {
        path: path.to_path_buf(),
        source,
    };
    let io_error = |source| ThumbError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut decoder = ImageReader::open(path)
        .map_err(io_error)?
        .with_guessed_format()
        .map_err(io_error)?
        .into_decoder()
        .map_err(image_error)?;
    let orientation = image::ImageDecoder::orientation(&mut decoder).map_err(image_error)?;
    let mut image = shrink(DynamicImage::from_decoder(decoder).map_err(image_error)?);
    image.apply_orientation(orientation);
    Ok(image.into_rgb8())
}

fn develop(file: &File, edits: &EditParams) -> Result<Thumbnail, ThumbError> {
    let decoded = decode_scaled(file.path(), THUMB_EDGE * 2)?;
    let upright = orient(&decoded.image, decoded.exif.orientation);
    let out = render(&upright, edits, OutputSpec::LongEdge(THUMB_EDGE));
    let rgba = RgbaImage::from_raw(out.width, out.height, out.rgba8)
        .expect("render returns width * height RGBA pixels");
    let image = DynamicImage::ImageRgba8(rgba).into_rgb8();
    Ok(Thumbnail {
        image,
        source: ThumbSource::Develop,
    })
}

fn shrink(image: DynamicImage) -> DynamicImage {
    if image.width().max(image.height()) > THUMB_EDGE {
        image.thumbnail(THUMB_EDGE, THUMB_EDGE)
    } else {
        image
    }
}

fn upright(image: DynamicImage, orientation: Orientation) -> RgbImage {
    let mut image = image;
    image.apply_orientation(image_orientation(orientation));
    image.into_rgb8()
}

pub(crate) fn image_orientation(orientation: Orientation) -> metadata::Orientation {
    match orientation {
        Orientation::Normal => metadata::Orientation::NoTransforms,
        Orientation::FlipHorizontal => metadata::Orientation::FlipHorizontal,
        Orientation::Rotate180 => metadata::Orientation::Rotate180,
        Orientation::FlipVertical => metadata::Orientation::FlipVertical,
        Orientation::Transpose => metadata::Orientation::Rotate90FlipH,
        Orientation::Rotate90 => metadata::Orientation::Rotate90,
        Orientation::Transverse => metadata::Orientation::Rotate270FlipH,
        Orientation::Rotate270 => metadata::Orientation::Rotate270,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crema_core::LinearImage;

    #[test]
    fn image_crate_orientation_matches_pipeline_orient() {
        let (w, h) = (3u32, 2u32);
        let values: Vec<u8> = (0..(w * h) as u8).collect();
        let linear = LinearImage::new(
            w,
            h,
            values.iter().map(|&v| [f32::from(v), 0.0, 0.0]).collect(),
        )
        .unwrap();
        let rgb =
            RgbImage::from_raw(w, h, values.iter().flat_map(|&v| [v, 0, 0]).collect()).unwrap();
        for exif in 1..=8 {
            let orientation = Orientation::from_exif(exif);
            let ours = orient(&linear, orientation);
            let mut theirs = DynamicImage::ImageRgb8(rgb.clone());
            theirs.apply_orientation(image_orientation(orientation));
            let theirs = theirs.into_rgb8();
            assert_eq!(
                (ours.width, ours.height),
                theirs.dimensions(),
                "{orientation:?}"
            );
            let ours: Vec<u8> = ours.pixels.iter().map(|p| p[0] as u8).collect();
            let theirs: Vec<u8> = theirs.pixels().map(|p| p.0[0]).collect();
            assert_eq!(ours, theirs, "EXIF {exif} ({orientation:?})");
        }
    }
}
