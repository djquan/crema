use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::UNIX_EPOCH;

use crema_core::{Asset, EditParams, File, Format, Orientation};
use crema_io::{DecodeError, decode_scaled, embedded_preview, write_atomically};
use crema_pipeline::{OutputSpec, orient, render};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageReader, RgbImage, RgbaImage, metadata};

/// Long edge of a cached thumbnail, in pixels.
pub const THUMB_EDGE: u32 = 512;
const JPEG_QUALITY: u8 = 85;
/// Bumped whenever thumbnail rendering changes, so old cache entries stop matching.
const KEY_VERSION: &str = "crema-thumb-3";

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

/// RAW develops a cache runs at once, across its clones. Each holds 0.5 to 1 GB of a large
/// RAW while it runs.
const DEVELOPS: usize = 2;

/// Thumbnails on disk, one JPEG per (files, sizes, mtimes, edits) under `dir`. Clones share
/// the bound on develops.
#[derive(Clone, Debug)]
pub struct ThumbCache {
    dir: PathBuf,
    develops: Arc<Gate>,
    failing: Arc<AtomicBool>,
}

impl ThumbCache {
    pub fn new(dir: PathBuf) -> ThumbCache {
        ThumbCache {
            dir,
            develops: Arc::new(Gate::new(DEVELOPS)),
            failing: Arc::new(AtomicBool::new(false)),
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
                not_cached: None,
            });
        }
        let mut thumbnail = make(asset, edits, &self.develops)?;
        match self.store(&path, &thumbnail.image) {
            Ok(()) => self.failing.store(false, Ordering::Relaxed),
            Err(e) if !self.failing.swap(true, Ordering::Relaxed) => {
                thumbnail.not_cached = Some(e.to_string());
            }
            Err(_) => {}
        }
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

fn make(asset: &Asset, edits: &EditParams, develops: &Gate) -> Result<Thumbnail, ThumbError> {
    let primary = asset.primary();
    if edits.any_enabled() {
        return develops.pass(|| develop(primary, edits));
    }
    if primary.format().is_raw() {
        if let Some(preview) = embedded_preview(primary.path())? {
            let image = upright(
                shrink(DynamicImage::ImageRgb8(preview.image)),
                preview.orientation,
            );
            return Ok(Thumbnail {
                image,
                source: ThumbSource::EmbeddedPreview,
                not_cached: None,
            });
        }
        return match asset {
            Asset::Pair { jpeg, .. } => Ok(Thumbnail {
                image: encoded(jpeg.path())?,
                source: ThumbSource::PairedJpeg,
                not_cached: None,
            }),
            Asset::Single { .. } => develops.pass(|| develop(primary, edits)),
        };
    }
    Ok(Thumbnail {
        image: encoded(primary.path())?,
        source: ThumbSource::Encoded,
        not_cached: None,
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
        not_cached: None,
    })
}

/// Lets at most `limit` callers run at once; the rest wait their turn.
#[derive(Debug)]
struct Gate {
    inside: Mutex<usize>,
    left: Condvar,
    limit: usize,
}

impl Gate {
    fn new(limit: usize) -> Gate {
        Gate {
            inside: Mutex::new(0),
            left: Condvar::new(),
            limit,
        }
    }

    fn pass<T>(&self, run: impl FnOnce() -> T) -> T {
        let mut inside = self.inside.lock().expect("gate lock");
        while *inside >= self.limit {
            inside = self.left.wait(inside).expect("gate lock");
        }
        *inside += 1;
        drop(inside);
        let _leave = Leave(self);
        run()
    }
}

/// Leaves the gate when dropped, so a caller that panics still makes room.
struct Leave<'a>(&'a Gate);

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        *self.0.inside.lock().expect("gate lock") -= 1;
        self.0.left.notify_one();
    }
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
mod tests {
    use super::*;
    use crema_core::LinearImage;
    use std::panic;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn a_gate_lets_its_limit_in_at_once_and_no_more() {
        let gate = Arc::new(Gate::new(2));
        let inside = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let start = Arc::new(Barrier::new(6));
        let threads: Vec<_> = (0..6)
            .map(|_| {
                let (gate, inside, most, start) = (
                    Arc::clone(&gate),
                    Arc::clone(&inside),
                    Arc::clone(&most),
                    Arc::clone(&start),
                );
                thread::spawn(move || {
                    start.wait();
                    gate.pass(|| {
                        let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                        most.fetch_max(now, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(30));
                        inside.fetch_sub(1, Ordering::SeqCst);
                    })
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(most.load(Ordering::SeqCst), 2);
        assert_eq!(*gate.inside.lock().unwrap(), 0);
    }

    #[test]
    fn a_caller_that_panics_leaves_the_gate() {
        let gate = Gate::new(1);
        let panicked = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            gate.pass(|| panic!("boom"));
        }));
        assert!(panicked.is_err());
        assert_eq!(gate.pass(|| 7), 7, "the gate is open again");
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
