//! Read embedded RAW previews from the file prefix before opening the full source.

use super::{
    DecodeError,
    budget::{GATE, Gate},
    classify, contain,
    encoded::ifd0_preview,
    open_raw, raw_decoder, raw_error,
};
use crate::exif;
use crate::untrusted::open_regular;
use crema_core::Orientation;
use image::RgbImage;
use rawler::decoders::RawDecodeParams;
use rawler::rawsource::RawSource;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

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
/// return `None`: decoding them is already cheap.
pub fn embedded_preview(path: &Path) -> Result<Option<Preview>, DecodeError> {
    embedded_preview_with(&GATE, path, HEAD)
}

/// What reading a preview may hold: a 42 MP one in 8-bit RGB. A quarter of that covers the
/// 1.6 to 2 MP ones most RAWs carry.
const PREVIEW_BYTES: u64 = 128 << 20;

fn embedded_preview_with(
    gate: &'static Gate,
    path: &Path,
    head: u64,
) -> Result<Option<Preview>, DecodeError> {
    if !classify(path)?.is_raw() {
        return Ok(None);
    }
    let from_head = {
        let _permit = gate.admit(PREVIEW_BYTES);
        contain(path, || Ok(preview_from_head(path, head)))
    };
    if let Ok(Some(preview)) = from_head {
        return Ok(Some(preview));
    }
    let file = fs::metadata(path).map_or(0, |m| m.len());
    let _permit = gate.admit(file.saturating_add(PREVIEW_BYTES));
    contain(path, || {
        let source = open_raw(path)?;
        let decoder = raw_decoder(path, &source)?;
        let Some(image) = decoder
            .preview_image(&source, &RawDecodeParams::default())
            .map_err(|e| raw_error(path, e))?
        else {
            return ifd0_preview(path);
        };
        let orientation = exif::read_raw(path, decoder.as_ref(), &source)
            .map_err(|e| raw_error(path, e))?
            .orientation;
        Ok(Some(Preview {
            image: image.into_rgb8(),
            orientation,
        }))
    })
}

/// `None` unless the first `len` bytes hold both the preview and an EXIF orientation.
fn preview_from_head(path: &Path, len: u64) -> Option<Preview> {
    let source = head_source(path, len)?;
    let decoder = raw_decoder(path, &source).ok()?;
    let params = RawDecodeParams::default();
    let image = decoder.preview_image(&source, &params).ok()??;
    let orientation = decoder
        .raw_metadata(&source, &params)
        .ok()?
        .exif
        .orientation?;
    Some(Preview {
        image: image.into_rgb8(),
        orientation: Orientation::from_exif(u32::from(orientation)),
    })
}

/// The first `len` bytes of `path` as a rawler source.
pub(crate) fn head_source(path: &Path, len: u64) -> Option<RawSource> {
    let mut head = Vec::new();
    open_regular(path)
        .ok()?
        .take(len)
        .read_to_end(&mut head)
        .ok()?;
    Some(RawSource::new_from_shared_vec(Arc::new(head)).with_path(path))
}

#[cfg(test)]
mod tests;
