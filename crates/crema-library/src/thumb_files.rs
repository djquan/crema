//! The thumbnail cache's files: small JPEGs in one flat folder that can all be made again.

use std::fs;
use std::io::Cursor;
use std::panic;
use std::path::Path;

use image::codecs::jpeg::JpegDecoder;
use image::{DynamicImage, ImageDecoder, RgbImage};

use crate::thumbs::THUMB_EDGE;

/// No entry comes near this. A larger file is something else.
const MAX_ENTRY_BYTES: u64 = 2 << 20;

/// The thumbnail stored at `path`, or `None` when it is missing or damaged. A few hundred
/// kilobytes at most, it does not queue for memory with whole photos, so a cached cell stays
/// quick while a RAW develops.
pub fn read(path: &Path) -> Option<RgbImage> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_ENTRY_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    // The decoder fills in what a JPEG cut short lacks, so ask for its end marker.
    if !bytes.ends_with(&[0xff, 0xd9]) {
        return None;
    }
    panic::catch_unwind(|| decode(&bytes)).ok().flatten()
}

fn decode(bytes: &[u8]) -> Option<RgbImage> {
    let decoder = JpegDecoder::new(Cursor::new(bytes)).ok()?;
    let (width, height) = decoder.dimensions();
    if width.max(height) > THUMB_EDGE {
        return None;
    }
    let image = DynamicImage::from_decoder(decoder).ok()?;
    Some(image.into_rgb8())
}
