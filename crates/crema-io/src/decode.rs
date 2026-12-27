//! Public decode entry points, panic containment and shared image geometry.

mod budget;
mod checks;
mod colour;
mod encoded;
mod preview;
mod raw;

pub use crate::lens::Parts;
pub use budget::{Permit, decode_for_export};
pub use checks::raw_cut_short;
pub(crate) use checks::tiff_damage;
pub use encoded::{cached_jpeg, cached_png, encoded_preview, encoded_reference, image_orientation};
use encoded::{decode_encoded, decode_heic};
pub(crate) use encoded::{encoded_dimensions, heic_error, read_whole};
pub(crate) use preview::HEAD;
#[cfg(test)]
pub(crate) use preview::head_source;
pub use preview::{Preview, embedded_preview};
use raw::decode_raw;
pub(crate) use raw::{open_raw, raw_decoder, raw_error};

use crate::exif::ExifSummary;
use crema_core::{Format, LinearImage, Orientation};
use rayon::prelude::*;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("{}: not an image Crema reads", .0.display())]
    UnknownFormat(PathBuf),
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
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
    #[error("{}: {source}", path.display())]
    Heic {
        path: PathBuf,
        source: heic_rs::Error,
    },
    #[error("{}: the decoder crashed reading it: {message}", path.display())]
    Panicked { path: PathBuf, message: String },
    #[error("{}: {reason}", path.display())]
    Damaged { path: PathBuf, reason: &'static str },
    #[error("{}: the decoder does not read this kind of file yet ({message})", path.display())]
    Unimplemented { path: PathBuf, message: String },
}

/// A decoded image in the working space, plus what the file says about it. The pixels are
/// stored as the sensor or encoder laid them out; `exif.orientation` says how to show them.
/// A RAW's image is scene-referred with the base look, plus the file's own baseline
/// exposure; an encoded file's image is display-referred.
#[derive(Clone, Debug)]
pub struct Decoded {
    pub image: LinearImage,
    pub exif: ExifSummary,
    /// Why part of the picture is missing, when the decoder filled the gap and carried on.
    pub damage: Option<&'static str>,
    /// What the file's own lens data corrects, whether this decode applied it or not.
    pub lens: Parts,
}

impl Decoded {
    /// Require complete pixels before displaying, caching or exporting a picture.
    pub fn complete(self, path: &Path) -> Result<Self, DecodeError> {
        match self.damage {
            Some(reason) => Err(DecodeError::Damaged {
                path: path.to_path_buf(),
                reason,
            }),
            None => Ok(self),
        }
    }
}

/// Whether a decode applies the lens correction a file's own data describes: distortion, dark
/// corners, and color fringing of a RAW, undone in the developed picture. A file with no such
/// data, and every file that is not a RAW, comes back the same either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LensCorrection {
    On,
    Off,
}

impl LensCorrection {
    pub fn when(on: bool) -> LensCorrection {
        if on {
            LensCorrection::On
        } else {
            LensCorrection::Off
        }
    }
}

/// How much of a file's picture a decode develops, after its default crop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extent {
    Full,
    /// Shrunk by the smallest whole factor that brings the long edge to this or below.
    LongEdge(u32),
    /// Whole at up to `whole` pixels; past that, shrunk by the smallest whole factor that
    /// leaves at most `shrunk`.
    Pixels {
        whole: u64,
        shrunk: u64,
    },
    /// This part of the picture as it shows upright, at full resolution, cut to the
    /// picture. The part comes back stored as the file stores it, as every decode does.
    Region(Region),
}

/// A rectangle of a picture, in its pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Region {
    /// The part of this rectangle inside a `width` by `height` picture.
    pub fn within(self, width: u32, height: u32) -> Region {
        let x = self.x.min(width);
        let y = self.y.min(height);
        Region {
            x,
            y,
            width: self.width.min(width - x),
            height: self.height.min(height - y),
        }
    }
}

impl Extent {
    /// The factor a `width` by `height` picture shrinks by; 1 for a region.
    fn factor(self, width: u32, height: u32) -> u32 {
        match self {
            Extent::Full | Extent::Region(_) => 1,
            Extent::LongEdge(edge) => width.max(height).div_ceil(edge.max(1)).max(1),
            Extent::Pixels { whole, shrunk } => {
                if u64::from(width) * u64::from(height) <= whole {
                    return 1;
                }
                let fits = |f: u32| {
                    u64::from(width.div_ceil(f)) * u64::from(height.div_ceil(f)) <= shrunk.max(1)
                };
                // Keep the common small factors cheap and bound the work on long panoramas.
                let mut high = 1u32;
                while !fits(high) {
                    high = high.saturating_mul(2);
                }
                let mut low = high / 2 + 1;
                while low < high {
                    let mid = low + (high - low) / 2;
                    if fits(mid) {
                        high = mid;
                    } else {
                        low = mid + 1;
                    }
                }
                low
            }
        }
    }
}

/// Decodes a RAW, JPEG, PNG, TIFF, or HEIC to linear Rec.709. RAWs get the camera's as-shot
/// white balance and color matrix and come back scene-referred; everything else has its
/// transfer curve inverted and comes back display-referred, by its ICC profile when that is a
/// matrix and curves, else as sRGB.
pub fn decode(path: &Path) -> Result<Decoded, DecodeError> {
    decode_extent(path, Extent::Full)
}

/// `decode`, developing only `extent` of the picture, as the file's pixels make it with no
/// lens correction.
pub fn decode_extent(path: &Path, extent: Extent) -> Result<Decoded, DecodeError> {
    decode_lens(path, extent, LensCorrection::Off)
}

/// `decode_extent`, applying the lens correction when asked. `exif.dimensions` stays the full
/// picture's size. A shrunk picture is box-downsampled; a Bayer RAW shrunk by 2 or more is
/// demosaiced at half size, each 2×2 block of the sensor becoming one pixel, and a linear
/// RAW is averaged down before it is developed, so neither is ever held at full size in
/// floats. A region of a RAW is cut from the sensor data before it is developed, with the
/// margin the lens correction reads past it, so it is the same part of the whole picture.
pub fn decode_lens(
    path: &Path,
    extent: Extent,
    lens: LensCorrection,
) -> Result<Decoded, DecodeError> {
    decode_reserved(path, extent, lens).map(|(decoded, _)| decoded)
}

fn decode_reserved(
    path: &Path,
    extent: Extent,
    lens: LensCorrection,
) -> Result<(Decoded, Permit), DecodeError> {
    let (mut decoded, permit) = match classify(path)? {
        Format::Raw(_) => contain(path, || decode_raw(path, extent, lens)),
        Format::Jpeg | Format::Png | Format::Tiff => contain(path, || decode_encoded(path, extent)),
        Format::Heic => contain(path, || decode_heic(path, extent)),
    }?;
    // A half-size develop may have left it past the shrunk limit but under the whole one.
    let (w, h) = decoded
        .exif
        .dimensions
        .unwrap_or((decoded.image.width, decoded.image.height));
    let remaining = match extent {
        Extent::Pixels { shrunk, .. } if extent.factor(w, h) > 1 => Extent::Pixels {
            whole: shrunk,
            shrunk,
        },
        _ => extent,
    };
    let factor = remaining.factor(decoded.image.width, decoded.image.height);
    if factor > 1 {
        decoded.image = box_downsample(&decoded.image, factor);
    }
    Ok((decoded, permit))
}

thread_local! {
    static CONTAINING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Call at startup to silence panic reports that the decoder turns into errors.
/// A truncated ARW can panic once per Rayon task and print thousands of lines.
/// Worker threads run outside the decoder's panic guard, so the hook also recognizes
/// panics by rawler's source path. Other panics still reach the previous hook.
pub fn silence_contained_panics() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let print = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let from_rawler = info
                .location()
                .is_some_and(|at| at.file().contains("/rawler-"));
            if !from_rawler && CONTAINING.get() == 0 {
                print(info);
            }
        }));
    });
}

/// Runs a decoder on `path`, turning a panic into `DecodeError::Panicked`. rawler indexes
/// unchecked (a truncated ARW panics), and the `image` and `tiff` crates have panicked on
/// malformed input before. rawler's `todo!` and `unimplemented!` paths mark files it does not
/// support, such as a monochrome DNG, and become `DecodeError::Unimplemented`.
pub(crate) fn contain<T>(
    path: &Path,
    read: impl FnOnce() -> Result<T, DecodeError>,
) -> Result<T, DecodeError> {
    CONTAINING.set(CONTAINING.get() + 1);
    let ran = panic::catch_unwind(AssertUnwindSafe(read));
    CONTAINING.set(CONTAINING.get() - 1);
    ran.unwrap_or_else(|payload| {
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".to_string());
        let path = path.to_path_buf();
        if message.starts_with("not yet implemented") || message.starts_with("not implemented") {
            Err(DecodeError::Unimplemented { path, message })
        } else {
            Err(DecodeError::Panicked { path, message })
        }
    })
}

pub(crate) fn classify(path: &Path) -> Result<Format, DecodeError> {
    path.extension()
        .and_then(Format::from_extension)
        .ok_or_else(|| DecodeError::UnknownFormat(path.to_path_buf()))
}

/// `extent` with a region of the upright picture turned to the stored picture's pixels, for
/// a picture stored `size` big.
fn stored_extent(extent: Extent, orientation: Orientation, size: (u32, u32)) -> Extent {
    let Extent::Region(region) = extent else {
        return extent;
    };
    let (w, h) = size;
    let upright = if orientation.transposes() {
        (h, w)
    } else {
        (w, h)
    };
    let r = region.within(upright.0, upright.1);
    if r.width == 0 || r.height == 0 {
        return Extent::Region(Region {
            width: 0,
            height: 0,
            ..r
        });
    }
    let (w, h) = (w as usize, h as usize);
    let a = orientation.stored_at(r.x as usize, r.y as usize, w, h);
    let b = orientation.stored_at(
        (r.x + r.width - 1) as usize,
        (r.y + r.height - 1) as usize,
        w,
        h,
    );
    Extent::Region(Region {
        x: dim_u32(a.0.min(b.0)),
        y: dim_u32(a.1.min(b.1)),
        width: dim_u32(a.0.abs_diff(b.0) + 1),
        height: dim_u32(a.1.abs_diff(b.1) + 1),
    })
}

fn dim_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Averages each `factor`×`factor` block. Edge blocks average the pixels they have.
fn box_downsample(src: &LinearImage, factor: u32) -> LinearImage {
    let width = src.width.div_ceil(factor);
    let height = src.height.div_ceil(factor);
    let mut pixels = vec![[0.0f32; 3]; width as usize * height as usize];
    pixels
        .par_chunks_mut((width as usize).max(1))
        .enumerate()
        .for_each(|(by, out)| {
            let by = by as u32;
            let rows = (by * factor)..((by + 1) * factor).min(src.height);
            for (bx, pixel) in (0..width).zip(out) {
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
                *pixel = sum.map(|s| s / n);
            }
        });
    src.with_pixels(width, height, pixels)
        .expect("one pixel per block")
}

#[cfg(test)]
mod tests;
