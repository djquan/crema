#[cfg(test)]
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::UNIX_EPOCH;

use crema_core::{Asset, EditParams, File, Format, Orientation};
use crema_io::{
    DecodeError, Extent, LensCorrection, decode_lens, embedded_preview, encoded_preview,
};
use crema_pipeline::{OutputSpec, orient, render};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, RgbImage, RgbaImage, metadata};

use crate::pool::Work;
use crate::{private_dir, thumb_files};

/// Long edge of a cached thumbnail, in pixels.
pub const THUMB_EDGE: u32 = 512;
const JPEG_QUALITY: u8 = 85;
/// What the cache may take on disk: about 58,000 thumbnails at the 73 KB one of a detailed
/// photo takes.
const BUDGET_BYTES: u64 = 4 << 30;
/// Bumped whenever thumbnail rendering changes, so old cache entries stop matching.
const KEY_VERSION: &str = "crema-thumb-9";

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
    /// Why the thumbnail could not be cached, on the first such failure since the cache last
    /// stored one; later failures carry `None` so a full disk is reported once.
    pub not_cached: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ThumbError {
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

/// Thumbnails on disk, one JPEG per (files, sizes, mtimes, edits) under `dir`. The first one
/// stored starts a sweep on a thread of its own, which deletes those used longest ago when
/// they no longer fit in 4 GiB.
#[derive(Clone, Debug)]
pub struct ThumbCache {
    dir: PathBuf,
    failing: Arc<AtomicBool>,
    swept: Arc<AtomicBool>,
}

/// A thumbnail pool runs a develop as a heavy job, four at most: each holds a RAW's
/// half-size decode while it runs. A cold pass stops getting faster past four, and forty
/// edited 61 MP files peak at 4.5 GB there.
impl Work<(Asset, EditParams)> for ThumbCache {
    type Output = Result<Thumbnail, ThumbError>;
    const HEAVY: usize = 4;

    fn light(&self, (asset, edits): &(Asset, EditParams)) -> Option<Self::Output> {
        self.without_develop(asset, edits).transpose()
    }

    fn heavy(&self, (asset, edits): &(Asset, EditParams)) -> Self::Output {
        self.develop(asset, edits)
    }
}

impl ThumbCache {
    pub fn new(dir: PathBuf) -> ThumbCache {
        ThumbCache {
            dir,
            failing: Arc::new(AtomicBool::new(false)),
            swept: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The cached thumbnail, or a new one made from the cheapest source and stored. An
    /// asset with every edit module off uses the embedded preview, then the paired JPEG,
    /// then a develop; an edited asset always renders its develop through the pipeline. A
    /// thumbnail the cache cannot store is still returned.
    pub fn thumbnail(&self, asset: &Asset, edits: &EditParams) -> Result<Thumbnail, ThumbError> {
        match self.without_develop(asset, edits)? {
            Some(thumbnail) => Ok(thumbnail),
            None => self.develop(asset, edits),
        }
    }

    /// `thumbnail` up to the develop: `None` when only a develop can make it.
    pub fn without_develop(
        &self,
        asset: &Asset,
        edits: &EditParams,
    ) -> Result<Option<Thumbnail>, ThumbError> {
        let path = self.path_for(asset, edits)?;
        if let Some(image) = thumb_files::read(&path) {
            return Ok(Some(Thumbnail {
                image,
                source: ThumbSource::Cache,
                not_cached: None,
            }));
        }
        let Some(thumbnail) = make(asset, edits)? else {
            return Ok(None);
        };
        Ok(Some(self.stored(&path, thumbnail)))
    }

    /// The asset's thumbnail developed through the pipeline under `edits`, and stored.
    pub fn develop(&self, asset: &Asset, edits: &EditParams) -> Result<Thumbnail, ThumbError> {
        let path = self.path_for(asset, edits)?;
        let thumbnail = Thumbnail {
            image: developed(asset.primary(), edits, THUMB_EDGE)?,
            source: ThumbSource::Develop,
            not_cached: None,
        };
        Ok(self.stored(&path, thumbnail))
    }

    /// Stores `thumbnail` at `path`; a failure is noted on it, once until a store works.
    fn stored(&self, path: &Path, mut thumbnail: Thumbnail) -> Thumbnail {
        match self.store(path, &thumbnail.image) {
            Ok(()) => {
                self.failing.store(false, Ordering::Relaxed);
                self.sweep_once();
            }
            Err(e) if !self.failing.swap(true, Ordering::Relaxed) => {
                thumbnail.not_cached = Some(e.to_string());
            }
            Err(_) => {}
        }
        thumbnail
    }

    fn sweep_once(&self) {
        if self.swept.swap(true, Ordering::Relaxed) {
            return;
        }
        let dir = self.dir.clone();
        // Without a thread the cache waits for the next launch.
        let _ = thread::Builder::new()
            .name("thumbnail sweep".into())
            .spawn(move || thumb_files::sweep(&dir, BUDGET_BYTES));
    }

    /// `dir/<blake3 of every file's path and identity, plus the edits>.jpg`.
    pub fn path_for(&self, asset: &Asset, edits: &EditParams) -> Result<PathBuf, ThumbError> {
        let mut hasher = blake3::Hasher::new();
        hasher.update(KEY_VERSION.as_bytes());
        hasher.update(&THUMB_EDGE.to_le_bytes());
        for file in asset.files() {
            let io_error = |source| ThumbError::Io {
                path: file.path().to_path_buf(),
                source,
            };
            let stamp = crema_io::FileStamp::read(file.path()).map_err(io_error)?;
            let mtime = stamp
                .modified
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            hasher.update(&stamp.device.to_le_bytes());
            hasher.update(&stamp.inode.to_le_bytes());
            hasher.update(&stamp.changed.0.to_le_bytes());
            hasher.update(&stamp.changed.1.to_le_bytes());
            let path = file.path().as_os_str().as_encoded_bytes();
            hasher.update(&(path.len() as u64).to_le_bytes());
            hasher.update(path);
            hasher.update(&stamp.size.to_le_bytes());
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
        private_dir::create(&self.dir).map_err(io_error)?;
        thumb_files::write(path, &encoded).map_err(io_error)
    }
}

/// The thumbnail from the cheapest source short of a develop, or `None` when a develop is
/// the only one.
fn make(asset: &Asset, edits: &EditParams) -> Result<Option<Thumbnail>, ThumbError> {
    let primary = asset.primary();
    // A HEIC's own thumbnails are too small for the grid, and its colours want a develop.
    if edits.any_enabled() || primary.format() == Format::Heic {
        return Ok(None);
    }
    if primary.format().is_raw() {
        if let Some(preview) = embedded_preview(primary.path())? {
            let image = upright(
                shrink(DynamicImage::ImageRgb8(preview.image), THUMB_EDGE),
                preview.orientation,
            );
            return Ok(Some(Thumbnail {
                image,
                source: ThumbSource::EmbeddedPreview,
                not_cached: None,
            }));
        }
        return match asset {
            Asset::Pair { jpeg, .. } => Ok(Some(Thumbnail {
                image: encoded(jpeg.path(), THUMB_EDGE)?,
                source: ThumbSource::PairedJpeg,
                not_cached: None,
            })),
            Asset::Single { .. } => Ok(None),
        };
    }
    Ok(Some(Thumbnail {
        image: encoded(primary.path(), THUMB_EDGE)?,
        source: ThumbSource::Encoded,
        not_cached: None,
    }))
}

/// The photo as the camera made it, upright and without its edits, with a long edge of at
/// most `edge`. A RAW whose own preview is much smaller than that is developed.
pub(crate) fn unedited(asset: &Asset, edge: u32) -> Result<RgbImage, ThumbError> {
    let primary = asset.primary();
    if primary.format().is_raw() {
        if let Some(preview) = embedded_preview(primary.path())?
            && preview.image.width().max(preview.image.height()) >= edge / 4 * 3
        {
            let image = shrink(DynamicImage::ImageRgb8(preview.image), edge);
            return Ok(upright(image, preview.orientation));
        }
        if let Asset::Pair { jpeg, .. } = asset {
            return encoded(jpeg.path(), edge);
        }
    } else if primary.format() != Format::Heic {
        return encoded(primary.path(), edge);
    }
    developed(primary, &EditParams::default(), edge)
}

/// The file [`camera_picture`] reads: the JPEG of a pair, else the photo itself.
pub(crate) fn camera_file(asset: &Asset) -> &File {
    match asset {
        Asset::Pair { jpeg, .. } => jpeg,
        Asset::Single { file, .. } => file,
    }
}

/// The picture the camera made, upright, with a long edge of at most `edge` and never
/// developed from the RAW: the paired JPEG, else the RAW's own preview at whatever size it
/// is, which is `None` when it has none.
pub(crate) fn camera_picture(asset: &Asset, edge: u32) -> Result<Option<RgbImage>, ThumbError> {
    if let Asset::Pair { jpeg, .. } = asset {
        return encoded(jpeg.path(), edge).map(Some);
    }
    let primary = asset.primary();
    if !primary.format().is_raw() {
        return unedited(asset, edge).map(Some);
    }
    Ok(embedded_preview(primary.path())?.map(|preview| {
        upright(
            shrink(DynamicImage::ImageRgb8(preview.image), edge),
            preview.orientation,
        )
    }))
}

/// A JPEG, PNG, or TIFF decoded with its own EXIF orientation applied.
fn encoded(path: &Path, edge: u32) -> Result<RgbImage, ThumbError> {
    let preview = encoded_preview(path, edge)?;
    Ok(upright(
        DynamicImage::ImageRgb8(preview.image),
        preview.orientation,
    ))
}

fn developed(file: &File, edits: &EditParams, edge: u32) -> Result<RgbImage, ThumbError> {
    let lens = LensCorrection::when(edits.lens.enabled);
    let decoded =
        decode_lens(file.path(), Extent::LongEdge(edge * 2), lens)?.complete(file.path())?;
    let upright = orient(&decoded.image, decoded.exif.orientation);
    let out = render(&upright, edits, OutputSpec::LongEdge(edge));
    let rgba = RgbaImage::from_raw(out.width, out.height, out.rgba8)
        .expect("render returns width * height RGBA pixels");
    Ok(DynamicImage::ImageRgba8(rgba).into_rgb8())
}

fn shrink(image: DynamicImage, edge: u32) -> DynamicImage {
    if image.width().max(image.height()) > edge {
        image.thumbnail(edge, edge)
    } else {
        image
    }
}

fn upright(image: DynamicImage, orientation: Orientation) -> RgbImage {
    let mut image = image;
    image.apply_orientation(image_orientation(orientation));
    image.into_rgb8()
}

/// The `image` crate's name for an EXIF orientation.
pub fn image_orientation(orientation: Orientation) -> metadata::Orientation {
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
#[path = "../../crema-io/tests/common/dng.rs"]
mod dng;

#[cfg(test)]
mod tests {
    use super::*;
    use crema_core::LinearImage;

    #[test]
    fn the_preview_of_a_raw_held_upright_is_measured_upright() {
        for kind in [dng::Photometric::Bayer, dng::Photometric::Linear] {
            let path =
                std::env::temp_dir().join(format!("crema-upright-{}.dng", std::process::id()));
            fs::write(&path, dng::with_preview(kind, 6)).unwrap();
            let asset = crema_core::group_into_assets(vec![path.clone()]).remove(0);
            let picture = camera_picture(&asset, 400).unwrap().unwrap();
            fs::remove_file(path).unwrap();
            assert_eq!(picture.dimensions(), (24, 32));
        }
    }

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
