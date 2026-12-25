use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Seek};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crema_core::{BaseLook, Format, LinearImage, Orientation, Referred};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use rawler::RawImage;
use rawler::decoders::{Decoder, FormatHint, RawDecodeParams, WellKnownIFD};
use rawler::formats::tiff::{IFD, Rational, Value};
use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
use rawler::imgop::sensor::bayer::ppg::PPGDemosaic;
use rawler::imgop::sensor::bayer::superpixel::Superpixel3Channel;
use rawler::imgop::sensor::{Demosaic, SensorType};
use rawler::imgop::{Dim2, Point, Rect};
use rawler::pixarray::{Color2D, PixF32};
use rawler::rawimage::{CFAConfig, RawImageData, RawPhotometricInterpretation};
use rawler::rawsource::RawSource;
use rawler::tags::{DngTag, TiffCommonTag};
use rayon::prelude::*;

use crate::embedded;
use crate::exif::{self, ExifSummary};
use crate::heic;
use crate::icc::{self, Conversion};
pub use crate::lens::Parts;
use crate::lens::{Correction, Frame, Grid, Placement, Profile, sony_profile};
use crate::opcode::{Shading, Target, shading, warp};
use crate::tiff::{self, Tiff};
use crate::untrusted::{open_regular, read_all};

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
                (1..=width.max(height).max(1))
                    .find(|&f| fits(f))
                    .unwrap_or(1)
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

/// Decodes hold their working sets under this many bytes between them, so the thumbnail
/// workers and the viewer never each develop a panorama at once. A decode costing more than
/// all of it waits for the others and then runs alone.
const DECODE_BUDGET: u64 = 2 << 30;

#[derive(Default)]
struct Gate {
    queue: std::sync::Mutex<Queue>,
    freed: std::sync::Condvar,
}

/// Bytes held, and the tickets that keep waiters in order, so a large decode that must wait
/// for room is not overtaken by a stream of small ones.
#[derive(Default)]
struct Queue {
    used: u64,
    issued: u64,
    admitted: u64,
}

static GATE: std::sync::LazyLock<Gate> = std::sync::LazyLock::new(Gate::default);

/// Keep the source charged while the export sizes its render.
pub fn decode_for_export<T>(
    path: &Path,
    lens: LensCorrection,
    render_cost: impl FnOnce(&Decoded) -> Result<(u64, T), DecodeError>,
) -> Result<(Decoded, Permit, T), DecodeError> {
    // Only one job can grow its permit. Two upgrades could each wait for the other's bytes.
    static UPGRADING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _upgrade = UPGRADING.lock().unwrap_or_else(|e| e.into_inner());
    let (decoded, mut permit) = decode_reserved(path, Extent::Full, lens)?;
    let decoded = decoded.complete(path)?;
    let (cost, plan) = render_cost(&decoded)?;
    permit.resize(cost, DECODE_BUDGET);
    Ok((decoded, permit, plan))
}

/// Holds `cost` bytes of a gate's budget until dropped.
pub struct Permit {
    gate: &'static Gate,
    cost: u64,
}

impl Gate {
    fn admit(&'static self, cost: u64, budget: u64) -> Permit {
        let cost = cost.clamp(1, budget);
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let ticket = queue.issued;
        queue.issued += 1;
        while queue.admitted != ticket || queue.used + cost > budget {
            queue = self.freed.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
        queue.admitted += 1;
        queue.used += cost;
        self.freed.notify_all();
        Permit { gate: self, cost }
    }
}

impl Permit {
    /// Release render scratch while retaining the pixels and encoder buffers.
    pub fn shrink_to(&mut self, bytes: u64) {
        self.resize(bytes.min(self.cost), DECODE_BUDGET);
    }

    fn resize(&mut self, bytes: u64, budget: u64) {
        let cost = bytes.clamp(1, budget);
        let mut queue = self.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
        // A queued decode may itself need these pixels released before it can start.
        while queue.used - self.cost + cost > budget {
            queue = self
                .gate
                .freed
                .wait(queue)
                .unwrap_or_else(|e| e.into_inner());
        }
        queue.used = queue.used - self.cost + cost;
        self.cost = cost;
        self.gate.freed.notify_all();
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut queue = self.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.used -= self.cost;
        self.gate.freed.notify_all();
    }
}

/// A linear RAW holds three samples a pixel, a four-colour one or a picture with alpha four.
const MOST_SAMPLES_PER_PIXEL: u64 = 4;

/// What a RAW's sensor data unpacks to, read from the file's tables before it is unpacked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sensor {
    pixels: u64,
    samples_per_pixel: u64,
    kind: SensorKind,
    /// The size of the picture it shows, as stored.
    picture: (u32, u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SensorKind {
    Linear,
    Bayer,
    /// A mosaic with no half-size develop, such as X-Trans.
    OtherMosaic,
}

impl Sensor {
    fn read(decoder: &dyn Decoder, source: &RawSource) -> rawler::Result<Sensor> {
        // Only a DNG has this IFD, and only a DNG would unpack its picture for a dummy.
        if let Some(ifd) = decoder.ifd(WellKnownIFD::Raw)? {
            return Ok(Sensor::of_dng(&ifd, exif::dng_dimensions(&ifd)));
        }
        let raw = decoder.raw_image(source, &RawDecodeParams::default(), true)?;
        let picture = picture_rect(&raw).d;
        Ok(Sensor {
            pixels: raw.width as u64 * raw.height as u64,
            samples_per_pixel: raw.cpp as u64,
            kind: match &raw.photometric {
                RawPhotometricInterpretation::Cfa(_) if is_plain_bayer(&raw) => SensorKind::Bayer,
                RawPhotometricInterpretation::Cfa(_) => SensorKind::OtherMosaic,
                _ => SensorKind::Linear,
            },
            picture: (dim_u32(picture.w), dim_u32(picture.h)),
        })
    }

    fn of_dng(ifd: &IFD, picture: (usize, usize)) -> Sensor {
        const CFA: usize = 32803;
        let number = |tag: u16, index| ifd.get_entry(tag).map(|entry| entry.force_usize(index));
        let size = |tag: TiffCommonTag| number(tag as u16, 0).unwrap_or(0) as u64;
        let repeat = |index| number(TiffCommonTag::CFARepeatPatternDim as u16, index);
        Sensor {
            pixels: size(TiffCommonTag::ImageWidth)
                .saturating_mul(size(TiffCommonTag::ImageLength)),
            samples_per_pixel: size(TiffCommonTag::SamplesPerPixel),
            kind: match number(TiffCommonTag::PhotometricInt as u16, 0) {
                Some(CFA) if (repeat(0), repeat(1)) == (Some(2), Some(2)) => SensorKind::Bayer,
                Some(CFA) => SensorKind::OtherMosaic,
                _ => SensorKind::Linear,
            },
            picture: (dim_u32(picture.0), dim_u32(picture.1)),
        }
    }

    /// The bytes a decode of `extent` holds at its peak besides the file. With a lens
    /// correction, a region is developed as wide as the correction reads.
    fn cost(&self, extent: Extent, correction: Option<&Profile>) -> u64 {
        let Some(profile) = correction else {
            return self.develop_cost(extent);
        };
        let develops = match extent {
            Extent::Region(region) => Extent::Region(profile.most_read(region)),
            whole => whole,
        };
        self.develop_cost(develops) + self.correction_cost(extent)
    }

    /// The bytes the lens correction of `extent` adds at its peak: a second picture in floats.
    fn correction_cost(&self, extent: Extent) -> u64 {
        let (width, height) = self.picture;
        let shown = match extent {
            Extent::Region(r) => {
                (u64::from(r.width) * u64::from(r.height)).min(u64::from(width) * u64::from(height))
            }
            _ => {
                let factor = u64::from(extent.factor(width, height));
                u64::from(width) * u64::from(height) / (factor * factor)
            }
        };
        shown * 12
    }

    /// The bytes a develop of `extent` holds at its peak besides the file: the samples in 16
    /// bits and in floats, rawler's own working copies, and the picture in floats. The peak
    /// resident size, less the file and the 20 MB a process starts at, came to these bytes a
    /// sensor pixel:
    ///
    /// ```text
    ///                       full   shrunk to 512   a 512 pixel square
    ///   24 MP ARW             16              10                    6
    ///   16 MP ORF             18              12                    6
    ///   12 MP linear DNG      17               6                    6
    /// ```
    ///
    /// None of those files has a lens shading map, which adds another copy in floats.
    fn develop_cost(&self, extent: Extent) -> u64 {
        let (width, height) = self.picture;
        let pixels = self.pixels;
        let samples = pixels * self.samples_per_pixel;
        let region = match extent {
            Extent::Region(r) => Some((u64::from(r.width) * u64::from(r.height)).min(pixels)),
            _ => None,
        };
        let factor = u64::from(extent.factor(width, height));
        match (self.kind, region) {
            (SensorKind::Linear, None) if factor == 1 => samples * 4 + pixels * 12,
            (SensorKind::Linear, None) => samples * 6 + pixels / (factor * factor) * 16,
            (SensorKind::Linear, Some(shown)) => samples * 6 + shown * 16,
            (SensorKind::Bayer, Some(shown)) => pixels * 8 + shown * 28,
            (SensorKind::Bayer, None) if halves(extent, width, height) => pixels * 14,
            (SensorKind::Bayer, None) => pixels * 20,
            (SensorKind::OtherMosaic, Some(shown)) => pixels * 14 + shown * 28,
            (SensorKind::OtherMosaic, None) => pixels * 34,
        }
    }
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
        let _permit = gate.admit(PREVIEW_BYTES, DECODE_BUDGET);
        contain(path, || Ok(preview_from_head(path, head)))
    };
    if let Ok(Some(preview)) = from_head {
        return Ok(Some(preview));
    }
    let file = fs::metadata(path).map_or(0, |m| m.len());
    let _permit = gate.admit(file.saturating_add(PREVIEW_BYTES), DECODE_BUDGET);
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

/// The JPEG preview in IFD0 that rawler does not look for: it reads a DNG's previews from
/// its SubIFDs, and an iPhone DNG keeps its one preview in IFD0.
fn ifd0_preview(path: &Path) -> Result<Option<Preview>, DecodeError> {
    let io_error = |source| DecodeError::Io {
        path: path.to_path_buf(),
        source,
    };
    let Some((jpeg, orientation)) = embedded::ifd0_jpeg(path).map_err(io_error)? else {
        return Ok(None);
    };
    let reader = ImageReader::with_format(io::Cursor::new(&jpeg), ImageFormat::Jpeg);
    let mut decoder = sized_decoder(path, reader)?;
    let colour = conversion(own_profile(&mut decoder));
    let image = strict_jpeg(path, &jpeg, decoder)?;
    Ok(Some(Preview {
        image: to_srgb8(image, &colour),
        orientation: Orientation::from_exif(orientation),
    }))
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

thread_local! {
    static CONTAINING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Keeps panics that [`contain`] turns into errors off stderr, for a process to call at
/// startup. A truncated ARW panics once per rayon task, thousands of lines per open, and the
/// error already says what happened. rayon's threads run outside the `contain` that started
/// them, so a panic there is known by rawler's source path. Every other panic prints as before.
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

pub(crate) fn classify(path: &Path) -> Result<Format, DecodeError> {
    path.extension()
        .and_then(Format::from_extension)
        .ok_or_else(|| DecodeError::UnknownFormat(path.to_path_buf()))
}

pub(crate) fn open_raw(path: &Path) -> Result<RawSource, DecodeError> {
    // rawler maps the file by its name, so a name swapped after the check is opened as it is.
    open_regular(path)
        .and_then(|_| RawSource::new(path))
        .map_err(|source| DecodeError::Io {
            path: path.to_path_buf(),
            source,
        })
}

/// rawler's decoder for `source`, once its IFDs are known to be safe to parse (see
/// [`tiff_damage`]).
pub(crate) fn raw_decoder(
    path: &Path,
    source: &RawSource,
) -> Result<Box<dyn Decoder>, DecodeError> {
    if let Some(reason) = tiff_damage(source.reader()) {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason,
        });
    }
    rawler::get_decoder(source).map_err(|e| raw_error(path, e))
}

/// The sub-IFD pointer tags rawler follows from each IFD of the chain: SubIFDs, the EXIF
/// IFD, GPS, and the ICC profile.
const SUB_IFD_TAGS: [u16; 4] = [0x014A, 0x8769, 0x8825, 0x8773];
/// Sub-IFDs one LONG pointer may name. Cameras write a handful; DNG previews add a few more.
const MAX_SUB_IFDS: u32 = 64;
/// IFDs one file may have in all. An IFD can lie across others, so a small file has room for
/// any number of large ones.
const MOST_IFDS: usize = 256;

/// The header numbers of the TIFF-shaped RAWs: TIFF, Panasonic, and Olympus's two.
const TIFF_MAGICS: [u16; 4] = [42, 85, 0x4f52, 0x5352];

/// Why rawler must not parse this TIFF-shaped file, as its first parse would read it.
/// rawler follows the IFD chain with no record of where it has been, follows every offset
/// a sub-IFD pointer names, and sizes a buffer for each entry by its count before reading
/// it. So a chain that comes back on itself, a pointer naming thousands of sub-IFDs, or
/// entries that claim more bytes than the file holds would hang it or allocate gigabytes.
/// The walk reads only what lies inside the file. `None` for a file rawler would not read
/// as TIFF.
///
/// ```text
///   IFD0 -> IFD1 -> ... -> 0          the chain: each IFD once
///    |- SubIFDs / Exif / GPS / ICC    at most MAX_SUB_IFDS per LONG pointer, one level deep
///   every entry's count x size, summed over all of them, within twice the file
///   every picture's width x height x samples, in whole tiles, within Crema's ceiling
/// ```
pub(crate) fn tiff_damage(reader: impl Read + Seek) -> Option<&'static str> {
    let mut tiff = Tiff::open_with_magics(reader, &TIFF_MAGICS).ok()??;
    let file = tiff.len();
    let mut budget = file.saturating_mul(2);
    let mut claim = |claimed: u64| {
        budget = budget.checked_sub(claimed)?;
        Some(())
    };
    let mut seen = HashSet::new();
    let mut ifds = 0;
    let mut next = tiff.ifd0();
    while next != 0 {
        if ifds == MOST_IFDS {
            return Some("it has more IFDs than any camera writes");
        }
        if !seen.insert(next) {
            return Some("its IFD chain loops back on itself");
        }
        let (entries, following) = tiff.entries(next).ok()?;
        if entries.is_empty() {
            return None;
        }
        ifds += 1;
        if claim(entries.iter().map(rawler_value_size).sum()).is_none() {
            return Some("its IFDs claim more data than the file holds");
        }
        if let Some(reason) = picture_too_large(&mut tiff, &entries).ok()? {
            return Some(reason);
        }
        let last_read = where_rawler_gives_up(&entries, file).map(|i| &entries[i]);
        if last_read.is_some_and(|entry| entry.value_field() == u64::from(u32::MAX)) {
            return Some("its IFDs hold entries that point nowhere");
        }
        for pointer in entries.iter().filter(|e| SUB_IFD_TAGS.contains(&e.tag)) {
            let offsets = match pointer.kind {
                4 | 13 if pointer.count > MAX_SUB_IFDS => {
                    return Some("its IFDs point to more sub-IFDs than any camera writes");
                }
                4 | 13 => tiff.numbers(pointer).ok()?,
                // A byte length, as an ICC profile's is; rawler takes the value as one IFD.
                7 => pointer.offset().into_iter().collect(),
                _ => Vec::new(),
            };
            for offset in offsets {
                ifds += 1;
                if ifds > MOST_IFDS {
                    return Some("it has more IFDs than any camera writes");
                }
                let (sub, _) = tiff.entries(offset).ok()?;
                let claimed = match pointer.kind {
                    7 => bytes_kept_of_a_blob(&sub, file),
                    _ => sub.iter().map(rawler_value_size).sum(),
                };
                if claim(claimed).is_none() {
                    return Some("its IFDs claim more data than the file holds");
                }
                if pointer.kind != 7
                    && let Some(reason) = picture_too_large(&mut tiff, &sub).ok()?
                {
                    return Some(reason);
                }
            }
        }
        next = following.unwrap_or(0);
    }
    None
}

/// Why rawler must not unpack the picture an IFD describes. It allocates every sample of the
/// size the IFD gives, in whole tiles, before it reads any of them, and an allocation the
/// system refuses ends the process, which [`contain`] cannot stop.
fn picture_too_large(
    tiff: &mut Tiff<impl Read + Seek>,
    entries: &[tiff::Entry],
) -> io::Result<Option<&'static str>> {
    /// ImageWidth, ImageLength, SamplesPerPixel, TileWidth, and TileLength.
    const TAGS: [u16; 5] = [0x0100, 0x0101, 0x0115, 0x0142, 0x0143];

    // rawler keeps the last of repeated entries, and reads a number stored as any type.
    let mut largest = [0_u64; 5];
    for (most, tag) in largest.iter_mut().zip(TAGS) {
        for entry in entries.iter().filter(|e| e.tag == tag) {
            if !matches!(entry.kind, 3 | 4) {
                return Ok(Some(
                    "it does not give its picture's size as a whole number",
                ));
            }
            *most = u64::from(tiff.number(entry)?.unwrap_or(0)).max(*most);
        }
    }
    let [width, height, samples, tile_width, tile_height] = largest;
    let pixels = width
        .next_multiple_of(tile_width.max(1))
        .saturating_mul(height.next_multiple_of(tile_height.max(1)));
    let too_large = pixels > MOST_PIXELS || samples > MOST_SAMPLES_PER_PIXEL;
    Ok(too_large.then_some(TOO_LARGE))
}

/// What rawler keeps of a value it reads as an IFD though it is not one, such as an ICC
/// profile. Its "counts" are table data, so most run past the file: rawler drops each of those
/// entries, and gives up on the IFD after five in a row.
fn bytes_kept_of_a_blob(entries: &[tiff::Entry], file: u64) -> u64 {
    let read = where_rawler_gives_up(entries, file).unwrap_or(entries.len());
    entries[..read]
        .iter()
        .filter(|entry| lies_inside(entry, file))
        .map(rawler_value_size)
        .sum()
}

fn lies_inside(entry: &tiff::Entry, file: u64) -> bool {
    let size = rawler_value_size(entry);
    size <= 4 || entry.value_field() + size <= file
}

/// The entry rawler stops reading an IFD at: the fifth in a row whose value is not in the
/// file. When that one's offset is all ones rawler has not moved to it, and takes the entry
/// after it for the offset of the next IFD, which is then whatever the file says.
fn where_rawler_gives_up(entries: &[tiff::Entry], file: u64) -> Option<usize> {
    entries
        .windows(5)
        .position(|run| run.iter().all(|entry| !lies_inside(entry, file)))
        .map(|start| start + 4)
}

/// Why the picture data of the RAW at `path` is not all in the file, for a scan that shows
/// the embedded preview of a file a bad card copy cut short. `None` for anything else.
pub fn raw_cut_short(path: &Path) -> Option<&'static str> {
    if !classify(path).ok()?.is_raw() {
        return None;
    }
    picture_cut_short(open_regular(path).ok()?)
}

/// The strip and tile tables of the IFD chain and its SubIFDs against the file's length. A
/// file whose tables [`tiff_damage`] refuses for their number or size is left to it.
fn picture_cut_short(reader: impl Read + Seek) -> Option<&'static str> {
    const DATA_TABLES: [(u16, u16); 2] = [(0x0111, 0x0117), (0x0144, 0x0145)];
    let mut tiff = Tiff::open_with_magics(reader, &TIFF_MAGICS).ok()??;
    let file = tiff.len();
    const CUT_SHORT: &str = "the file ends before its picture data does";
    if u64::from(tiff.ifd0()) >= file {
        return Some(CUT_SHORT);
    }
    let mut budget = file.saturating_mul(2);
    let mut pending = vec![tiff.ifd0()];
    let mut seen = HashSet::new();
    while let Some(ifd) = pending.pop() {
        if ifd == 0 || !seen.insert(ifd) {
            continue;
        }
        if seen.len() > MOST_IFDS {
            return None;
        }
        let (entries, next) = tiff.entries(ifd).ok()?;
        pending.extend(next);
        let tables = [0x014A, 0x0111, 0x0117, 0x0144, 0x0145];
        let claimed: u64 = entries
            .iter()
            .filter(|e| tables.contains(&e.tag) && lies_inside(e, file))
            .map(rawler_value_size)
            .sum();
        budget = budget.checked_sub(claimed)?;
        for entry in entries.iter().filter(|e| e.tag == 0x014A) {
            let subs = tiff.numbers(entry).ok()?;
            if subs.iter().any(|&sub| u64::from(sub) >= file) {
                return Some(CUT_SHORT);
            }
            pending.extend(subs.into_iter().take(MAX_SUB_IFDS as usize));
        }
        for (offsets, counts) in DATA_TABLES {
            let table = |tag| entries.iter().find(|e| e.tag == tag);
            let (Some(offsets), Some(counts)) = (table(offsets), table(counts)) else {
                continue;
            };
            let offsets = tiff.numbers(offsets).ok()?;
            let counts = tiff.numbers(counts).ok()?;
            let past = |(at, len): (&u32, &u32)| u64::from(*at) + u64::from(*len) > file;
            if offsets.iter().zip(&counts).any(past) {
                return Some(CUT_SHORT);
            }
        }
    }
    None
}

/// Whether a JPEG stops before its end-of-image marker. The decoder fills what is missing
/// with grey and reports nothing, so the markers are walked here: past each scan's data, every
/// 0xFF is stuffed or a restart until the next marker.
fn jpeg_ends_early(jpeg: &[u8]) -> bool {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return false;
    }
    let mut at = 2;
    while at + 1 < jpeg.len() {
        if jpeg[at] != 0xFF {
            at += 1;
            continue;
        }
        at += match jpeg[at + 1] {
            0xD9 => return false,
            0xFF => 1,
            0x00 | 0x01 | 0xD0..=0xD8 => 2,
            _ => match jpeg.get(at + 2..at + 4) {
                Some(&[high, low]) => 2 + usize::from(u16::from_be_bytes([high, low])),
                _ => return true,
            },
        };
    }
    true
}

/// The bytes rawler allocates for an entry's value: an unknown type counts one byte each.
fn rawler_value_size(entry: &tiff::Entry) -> u64 {
    let shift = match entry.kind {
        3 | 8 => 1,
        4 | 9 | 11 => 2,
        5 | 10 | 12 => 3,
        _ => 0,
    };
    u64::from(entry.count) << shift
}

pub(crate) fn raw_error(path: &Path, source: rawler::RawlerError) -> DecodeError {
    DecodeError::Raw {
        path: path.to_path_buf(),
        source,
    }
}

/// Takes out the part of a DNG's black level that it gives by row and column of the active
/// area, which rawler does not read. Adobe's converter gives many Canon files their whole
/// black level this way. White counts from the highest black, as the DNG specification has
/// it. A list that does not fit the active area is ignored.
fn subtract_black_deltas(raw: &mut RawImage, ifd: &IFD) {
    let area = raw
        .active_area
        .unwrap_or(Rect::new(Point::default(), raw.dim()));
    let (width, cpp) = (raw.width, raw.cpp);
    if area.p.x + area.d.w > width || area.p.y + area.d.h > raw.height {
        return;
    }
    let deltas = |tag: DngTag, len: usize| -> Option<Vec<f32>> {
        let value = &ifd.get_entry(tag)?.value;
        let read = |i| value.get_f32(i).ok().flatten().filter(|v| v.is_finite());
        (value.count() == len).then(|| (0..len).map(read).collect())?
    };
    let rows = deltas(DngTag::BlackLevelDeltaV, area.d.h);
    let columns = deltas(DngTag::BlackLevelDeltaH, area.d.w);
    let RawImageData::Integer(data) = &mut raw.data else {
        return;
    };
    if (rows.is_none() && columns.is_none()) || data.len() != width * raw.height * cpp {
        return;
    }
    let rows = rows.unwrap_or_else(|| vec![0.0; area.d.h]);
    let columns = columns.unwrap_or_else(|| vec![0.0; area.d.w]);
    data.par_chunks_mut(width * cpp)
        .skip(area.p.y)
        .zip(&rows)
        .for_each(|(line, row)| {
            let line = &mut line[area.p.x * cpp..];
            for (pixel, column) in line.chunks_mut(cpp).zip(&columns) {
                for sample in pixel {
                    *sample = (f32::from(*sample) - row - column).round() as u16;
                }
            }
        });
    let highest = |deltas: &[f32]| deltas.iter().copied().fold(f32::MIN, f32::max);
    let highest = highest(&rows) + highest(&columns);
    for white in &mut raw.whitelevel.0 {
        *white = (*white as f32 - highest).round() as u32;
    }
}

/// Scaling a sample to black 0 and white 1 divides by the distance between them, so a RAW
/// without one could only develop to NaN.
fn has_tonal_range(raw: &RawImage) -> bool {
    let highest_black = raw.blacklevel.as_vec().into_iter().fold(0.0, f32::max);
    let lowest_white = raw.whitelevel.as_vec().into_iter().fold(f32::MAX, f32::min);
    highest_black < lowest_white
}

/// rawler's demosaic takes 6 from each side unchecked and reads its neighbors through raw
/// pointers, so on a mosaic smaller than that it reads memory that is not the picture's.
fn mosaic_too_small(raw: &RawImage) -> bool {
    const LEAST: usize = 6;
    let small = |size: Dim2| size.w.min(size.h) < LEAST;
    let mosaic = matches!(raw.photometric, RawPhotometricInterpretation::Cfa(_));
    mosaic && (small(raw.dim()) || raw.active_area.is_some_and(|area| small(area.d)))
}

/// The first half of rawler's default develop, to three colors a pixel as the sensor saw
/// them: rescale to the white level, demosaic, crop.
const SENSOR_COLORS: &[ProcessingStep] = &[
    ProcessingStep::Rescale,
    ProcessingStep::Demosaic,
    ProcessingStep::FujiRotate,
    ProcessingStep::CropActiveArea,
    ProcessingStep::CropDefault,
];

/// The second half, less its sRGB gamma: as-shot white balance and the camera matrix to
/// linear sRGB primaries.
const TRUE_COLORS: &[ProcessingStep] = &[ProcessingStep::WhiteBalance, ProcessingStep::Calibrate];

fn decode_raw(
    path: &Path,
    extent: Extent,
    lens: LensCorrection,
) -> Result<(Decoded, Permit), DecodeError> {
    let source = open_raw(path)?;
    if let Some(reason) = picture_cut_short(source.reader()) {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason,
        });
    }
    let decoder = raw_decoder(path, &source)?;
    let sensor = Sensor::read(decoder.as_ref(), &source).map_err(|e| raw_error(path, e))?;
    if sensor.pixels > MOST_PIXELS || sensor.samples_per_pixel > MOST_SAMPLES_PER_PIXEL {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason: TOO_LARGE,
        });
    }
    let profile = lens_profile(decoder.as_ref(), &source);
    let correcting = profile.as_ref().filter(|_| lens == LensCorrection::On);
    let cost = sensor.cost(extent, correcting) + source.buf().len() as u64;
    let permit = GATE.admit(cost, DECODE_BUDGET);
    let params = RawDecodeParams::default();
    let mut raw = decoder
        .raw_image(&source, &params, false)
        .map_err(|e| raw_error(path, e))?;
    if let Some(ifd) = decoder.ifd(WellKnownIFD::Raw).ok().flatten() {
        subtract_black_deltas(&mut raw, &ifd);
    }
    if !has_tonal_range(&raw) {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason: "its white level is not above its black level",
        });
    }
    if mosaic_too_small(&raw) {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason: "its picture is too small to develop",
        });
    }
    let summary = exif::from_raw(decoder.as_ref(), &source, exif::Frame::of(&raw))
        .map_err(|e| raw_error(path, e))?;
    drop(source);
    correct_shading(&mut raw, &shading_opcodes(decoder.as_ref()))
        .map_err(|e| raw_error(path, e))?;

    let full = picture_rect(&raw);
    let extent = stored_extent(
        extent,
        summary.orientation,
        (dim_u32(full.d.w), dim_u32(full.d.h)),
    );
    let correction = profile.and_then(|profile| placed(profile, &raw, full));
    let lens_parts = correction
        .as_ref()
        .map(Correction::parts)
        .unwrap_or_default();
    let correction = correction.filter(|_| lens == LensCorrection::On);
    let (develops, corrected_region) = match (&correction, extent) {
        (Some(correction), Extent::Region(region)) if region.width > 0 && region.height > 0 => {
            (Extent::Region(correction.needs(region)), Some(region))
        }
        _ => (extent, None),
    };
    let developed = develop(raw, full, develops).map_err(|e| raw_error(path, e))?;
    let make = summary.camera.as_ref().map(|c| c.make.as_str());
    let look = BaseLook::default()
        .plus_exposure(baseline_exposure_ev(decoder.as_ref()) + maker_rendering_ev(make));
    let mut image = match developed {
        Intermediate::ThreeColor(rgb) => {
            LinearImage::new(dim_u32(rgb.width), dim_u32(rgb.height), rgb.into_inner())
        }
        Intermediate::Monochrome(gray) => LinearImage::new(
            dim_u32(gray.width),
            dim_u32(gray.height),
            gray.into_inner().into_iter().map(|v| [v; 3]).collect(),
        ),
        Intermediate::FourColor(_) => unreachable!("Calibrate maps four colors to three"),
    }
    .expect("rawler's develop holds width × height pixels")
    .with_referred(Referred::Scene(look));
    make_finite(image.pixels.as_flattened_mut());
    if let Some(correction) = &correction {
        let picture = (full.d.w as f64, full.d.h as f64);
        image = corrected(correction, image, picture, develops, corrected_region);
    }
    let dimensions = match extent {
        Extent::Full => Some((image.width, image.height)),
        _ => summary.dimensions,
    };
    Ok((
        Decoded {
            exif: ExifSummary {
                dimensions,
                ..summary
            },
            image,
            damage: None,
            lens: lens_parts,
        },
        permit,
    ))
}

/// The profile in a RAW's own data, when its maker's format is one Crema reads.
fn lens_profile(decoder: &dyn Decoder, source: &RawSource) -> Option<Profile> {
    match decoder.format_hint() {
        FormatHint::ARW => sony_profile(source),
        FormatHint::DNG => {
            let ifd = decoder.ifd(WellKnownIFD::Raw).ok().flatten()?;
            let list = opcode_list(&ifd, DngTag::OpcodeList3)?;
            warp(list).map(|warp| Profile::of_warp(&warp))
        }
        _ => None,
    }
}

/// `profile` on the picture `full` that `raw` shows, or `None` when it cannot be placed.
fn placed(profile: Profile, raw: &RawImage, full: Rect) -> Option<Correction> {
    let monochrome =
        raw.cpp == 1 && !matches!(raw.photometric, RawPhotometricInterpretation::Cfa(_));
    let frame = match profile.frame {
        Frame::Picture => full,
        Frame::ActiveArea => raw
            .active_area
            .unwrap_or(Rect::new(Point::default(), raw.dim())),
    };
    let profile = if monochrome {
        profile.monochrome()
    } else {
        profile
    };
    Correction::new(
        profile,
        Placement {
            frame: (frame.d.w as f64, frame.d.h as f64),
            left: full.p.x as f64 - frame.p.x as f64,
            top: full.p.y as f64 - frame.p.y as f64,
            width: full.d.w as f64,
            height: full.d.h as f64,
        },
    )
}

/// `image`, a develop of `developed`, with `correction` applied: all of the picture, or
/// `region` of it, which `developed` is the wider region the correction reads. The image as
/// it came when it is not the size the develop was asked for.
fn corrected(
    correction: &Correction,
    image: LinearImage,
    picture: (f64, f64),
    developed: Extent,
    region: Option<Region>,
) -> LinearImage {
    let (from, to) = match (developed, region) {
        (Extent::Region(wide), Some(region)) => (Grid::of_region(wide), Grid::of_region(region)),
        _ => {
            let whole = Grid::whole(picture, image.width as usize, image.height as usize);
            (whole, whole)
        }
    };
    let Some(pixels) = correction.apply(&image.pixels, from, to) else {
        return image;
    };
    LinearImage::new(dim_u32(to.width), dim_u32(to.height), pixels)
        .expect("the correction returns width * height pixels")
        .with_referred(image.referred)
}

/// The sensor rectangle the developed picture shows: the default crop, else the active
/// area, else the whole sensor. A linear RAW whose rectangle runs off its sensor shows the
/// whole sensor, as rawler develops it.
fn picture_rect(raw: &RawImage) -> Rect {
    let whole = Rect::new(Point::default(), raw.dim());
    let rect = raw.crop_area.or(raw.active_area).unwrap_or(whole);
    let inside = rect.p.x + rect.d.w <= raw.width && rect.p.y + rect.d.h <= raw.height;
    match raw.photometric {
        RawPhotometricInterpretation::Cfa(_) => rect,
        _ if inside => rect,
        _ => whole,
    }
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

/// `region` of the picture `full` shows, as a sensor rectangle at least a pixel big.
fn sensor_rect(full: Rect, region: Region) -> Rect {
    let (w, h) = (dim_u32(full.d.w).max(1), dim_u32(full.d.h).max(1));
    let region = Region {
        x: region.x.min(w - 1),
        y: region.y.min(h - 1),
        width: region.width.max(1),
        height: region.height.max(1),
    }
    .within(w, h);
    Rect::new(
        Point::new(full.p.x + region.x as usize, full.p.y + region.y as usize),
        Dim2::new(region.width as usize, region.height as usize),
    )
}

fn develop(mut raw: RawImage, full: Rect, extent: Extent) -> rawler::Result<Intermediate> {
    let factor = extent.factor(dim_u32(full.d.w), dim_u32(full.d.h));
    if !matches!(raw.photometric, RawPhotometricInterpretation::Cfa(_)) {
        let (rect, factor) = match extent {
            Extent::Region(region) => (sensor_rect(full, region), 1),
            _ => (full, factor),
        };
        return develop_in_strips(cut_linear(raw, rect, factor)?);
    }
    if let Some(half) = HalfSize::of(&raw, extent, full) {
        return half.develop(raw);
    }
    let shown = match extent {
        Extent::Region(region) => sensor_rect(full, region),
        _ => full,
    };
    if is_plain_bayer(&raw) {
        return develop_bayer(raw, shown);
    }
    if matches!(extent, Extent::Region(_)) {
        raw.active_area = Some(shown);
        raw.crop_area = None;
    }
    let sensor = RawDevelop::new_with(SENSOR_COLORS).develop_intermediate(&raw)?;
    true_colors(sensor, raw)
}

/// The rectangle `shown` of a Bayer RAW, as `SENSOR_COLORS` develops it but without the
/// copies of the whole sensor that rawler makes between the steps.
fn develop_bayer(mut raw: RawImage, shown: Rect) -> rawler::Result<Intermediate> {
    /// The demosaic fills the outermost pixels from fewer neighbors, and the next ones from
    /// those, so it is given this many more on each side where the sensor has them.
    const MARGIN: usize = 8;
    let sensor = Rect::new(Point::default(), raw.dim());
    let end = |r: &Rect| (r.p.x + r.d.w, r.p.y + r.d.h);
    let holds = |outer: &Rect, inner: &Rect| {
        let (last, inner_last) = (end(outer), end(inner));
        outer.p.x <= inner.p.x
            && outer.p.y <= inner.p.y
            && inner_last.0 <= last.0
            && inner_last.1 <= last.1
    };
    if !holds(&sensor, &shown) {
        return Err("the picture runs off the sensor".into());
    }
    let bounds = raw
        .active_area
        .filter(|active| holds(&sensor, active) && holds(active, &shown))
        .unwrap_or(sensor);
    let corner = Point::new(
        shown.p.x.saturating_sub(MARGIN).max(bounds.p.x),
        shown.p.y.saturating_sub(MARGIN).max(bounds.p.y),
    );
    let ((right, bottom), limit) = (end(&shown), end(&bounds));
    let seen = Rect::new(
        corner,
        Dim2::new(
            (right + MARGIN).min(limit.0) - corner.x,
            (bottom + MARGIN).min(limit.1) - corner.y,
        ),
    );
    let (mosaic, config) = scaled_mosaic(&mut raw)?;
    let mut rgb = PPGDemosaic::new().demosaic(&mosaic, &config.cfa, &config.colors, seen);
    drop(mosaic);
    let inner = Point::new(shown.p.x - corner.x, shown.p.y - corner.y);
    cut_in_place(&mut rgb, Rect::new(inner, shown.d));
    true_colors(Intermediate::ThreeColor(rgb), raw)
}

/// The samples of a mosaic from black 0 to white 1, taken out of `raw`, and its pattern.
fn scaled_mosaic(raw: &mut RawImage) -> rawler::Result<(PixF32, CFAConfig)> {
    let RawPhotometricInterpretation::Cfa(config) = raw.photometric.clone() else {
        unreachable!("only a mosaic is asked for its samples");
    };
    let scaled = matches!(raw.data, RawImageData::Float(_))
        && raw.blacklevel.as_vec().iter().all(|v| *v == 0.0)
        && raw.whitelevel.as_vec().iter().all(|v| *v == 1.0);
    if !scaled {
        raw.apply_scaling()?;
    }
    let data = std::mem::replace(&mut raw.data, RawImageData::Float(Vec::new()));
    let RawImageData::Float(samples) = data else {
        unreachable!("apply_scaling leaves a mosaic as floats");
    };
    let mosaic = PixF32::new_with(samples, raw.width, raw.height);
    Ok((mosaic, config))
}

/// `rect` of `picture`, without holding both.
fn cut_in_place(picture: &mut Color2D<f32, 3>, rect: Rect) {
    if rect.d == picture.dim() {
        return;
    }
    for y in 0..rect.d.h {
        let from = (rect.p.y + y) * picture.width + rect.p.x;
        picture
            .data
            .copy_within(from..from + rect.d.w, y * rect.d.w);
    }
    picture.data.truncate(rect.d.w * rect.d.h);
    (picture.width, picture.height) = (rect.d.w, rect.d.h);
}

/// White balances `sensor`, developed from `raw`, and turns it to linear sRGB, with blown
/// highlights restored in between. A strip at a time and in place, so that it holds no
/// second copy.
fn true_colors(sensor: Intermediate, mut raw: RawImage) -> rawler::Result<Intermediate> {
    /// Every thread holds a few copies of the strip it develops, so strips that fit its cache
    /// also keep what they hold small on a processor with many cores.
    const STRIP: usize = (128 << 10) / size_of::<[f32; 3]>();
    raw.photometric = RawPhotometricInterpretation::LinearRaw;
    raw.active_area = None;
    raw.crop_area = None;
    raw.data = RawImageData::Float(Vec::new());
    let develop = RawDevelop::new_with(TRUE_COLORS);
    let strip = |samples: Vec<f32>, cpp: usize| {
        let mut strip = raw.clone();
        (strip.width, strip.height, strip.cpp) = (samples.len() / cpp, 1, cpp);
        strip.data = RawImageData::Float(samples);
        develop.develop_intermediate(&strip)
    };
    let mut rgb = match sensor {
        Intermediate::Monochrome(_) => return Ok(sensor),
        Intermediate::FourColor(pixels) => {
            let (width, height) = (pixels.width, pixels.height);
            let mut developed = strip(pixels.data.into_flattened(), 4)?;
            if let Intermediate::ThreeColor(rgb) = &mut developed {
                (rgb.width, rgb.height) = (width, height);
            }
            return Ok(developed);
        }
        Intermediate::ThreeColor(rgb) => rgb,
    };
    let gains = match raw.wb_coeffs {
        [r, g, b, _] if [r, g, b].iter().all(|v| *v > 0.0) => [r, g, b],
        _ => [1.0; 3],
    };
    rgb.data.par_chunks_mut(STRIP).try_for_each(|part| {
        part.iter_mut().for_each(|p| *p = restore_blown(*p, gains));
        let Intermediate::ThreeColor(done) = strip(part.as_flattened().to_vec(), 3)? else {
            unreachable!("three colors stay three");
        };
        part.copy_from_slice(&done.data);
        Ok::<_, rawler::RawlerError>(())
    })?;
    Ok(Intermediate::ThreeColor(rgb))
}

/// Raises the channels of a sensor pixel that hit white, whose true values are unknown but
/// no lower, to what the others suggest. White balance `gains` would otherwise turn a full
/// sensor's 1, 1, 1 into pink. A pixel blown in every channel comes out neutral.
fn restore_blown(pixel: [f32; 3], gains: [f32; 3]) -> [f32; 3] {
    /// Where a sample starts to count as blown, and where it fully does.
    const BLOWN: (f32, f32) = (0.95, 0.99);
    let blown = pixel.map(|v| ((v - BLOWN.0) / (BLOWN.1 - BLOWN.0)).clamp(0.0, 1.0));
    if blown == [0.0; 3] {
        return pixel;
    }
    let seen: [f32; 3] = std::array::from_fn(|i| pixel[i] * gains[i]);
    let brightest = seen[0].max(seen[1]).max(seen[2]);
    let all_blown = blown[0].min(blown[1]).min(blown[2]);
    std::array::from_fn(|i| {
        let (a, b) = ((i + 1) % 3, (i + 2) % 3);
        let (sure_a, sure_b) = (1.0 - blown[a], 1.0 - blown[b]);
        let sure = (seen[a] * sure_a + seen[b] * sure_b) / (sure_a + sure_b).max(1.0);
        let guess = sure.max((seen[a] + seen[b]) / 2.0);
        let raised = seen[i] + blown[i] * (guess - seen[i]).max(0.0);
        (raised + all_blown * (brightest - raised)) / gains[i]
    })
}

/// Bytes of floats a linear RAW develops at a time. macOS's allocator keeps up to 64 freed
/// blocks each, so strips this small leave it holding a hundred megabytes; strips of tens of
/// megabytes left it holding 3 GB of a 202 MP panorama after the decode was done.
const STRIP_BYTES: usize = 2 << 20;

/// The develop of a linear RAW, a strip of rows at a time. Every step it takes on a linear
/// RAW works pixel by pixel, so the strips join into exactly the whole develop,
/// while rawler's three working copies of the image shrink to copies of one strip.
fn develop_in_strips(mut raw: RawImage) -> rawler::Result<Intermediate> {
    let develop = |raw: RawImage| {
        let sensor = RawDevelop::new_with(SENSOR_COLORS).develop_intermediate(&raw)?;
        true_colors(sensor, raw)
    };
    let row = raw.width * raw.cpp;
    let strip_rows = (STRIP_BYTES / (row * size_of::<f32>()).max(1)).max(1);
    if raw.height <= strip_rows {
        return develop(raw);
    }
    let data = std::mem::replace(&mut raw.data, RawImageData::Float(Vec::new()));
    let (width, height) = (raw.width, raw.height);
    let pixels = width * height;
    let mut rgb: Vec<[f32; 3]> = Vec::with_capacity(if raw.cpp == 1 { 0 } else { pixels });
    let mut gray: Vec<f32> = Vec::with_capacity(if raw.cpp == 1 { pixels } else { 0 });
    for top in (0..height).step_by(strip_rows) {
        let rows = strip_rows.min(height - top);
        let span = top * row..(top + rows) * row;
        let mut strip = raw.clone();
        strip.height = rows;
        strip.data = match &data {
            RawImageData::Integer(d) => RawImageData::Integer(d[span].to_vec()),
            RawImageData::Float(d) => RawImageData::Float(d[span].to_vec()),
        };
        match develop(strip)? {
            Intermediate::ThreeColor(part) => rgb.extend(part.into_inner()),
            Intermediate::Monochrome(part) => gray.extend(part.into_inner()),
            Intermediate::FourColor(_) => unreachable!("Calibrate maps four colors to three"),
        }
    }
    Ok(if gray.is_empty() {
        Intermediate::ThreeColor(Color2D::new_with(rgb, width, height))
    } else {
        Intermediate::Monochrome(PixF32::new_with(gray, width, height))
    })
}

/// A linear RAW's `rect`, scaled to black 0 and white 1 and averaged over `factor`×`factor`
/// blocks, edge blocks over the samples they have. rawler would scale and copy the whole
/// sensor in floats, then cut it; this reads each sample once and holds only the result.
/// rawler also never cuts a linear RAW's active area itself, and places the default crop as
/// if it had; cutting here leaves it nothing to cut.
fn cut_linear(mut raw: RawImage, rect: Rect, factor: u32) -> rawler::Result<RawImage> {
    let whole = Rect::new(Point::default(), raw.dim());
    if rect == whole && factor == 1 && raw.crop_area.is_none() && raw.active_area.is_none() {
        return Ok(raw);
    }
    let cpp = raw.cpp;
    let black = raw.blacklevel.as_vec();
    let white = raw.whitelevel.as_vec();
    let level = |c: usize| {
        let at = |levels: &[f32]| levels.get(c).or(levels.first()).copied().unwrap_or(0.0);
        let (b, w) = (at(&black), at(&white));
        (b, 1.0 / (w - b))
    };
    let levels: Vec<(f32, f32)> = (0..cpp).map(level).collect();
    let f = factor.max(1) as usize;
    let (width, height) = (rect.d.w.div_ceil(f), rect.d.h.div_ceil(f));
    let out = match &raw.data {
        RawImageData::Integer(data) => average(data, raw.width, cpp, &levels, rect, f),
        RawImageData::Float(data) => average(data, raw.width, cpp, &levels, rect, f),
    };
    raw.data = RawImageData::Float(out);
    (raw.width, raw.height) = (width, height);
    raw.blacklevel
        .levels
        .iter_mut()
        .for_each(|x| *x = Rational::new(0, 1));
    raw.whitelevel.0.iter_mut().for_each(|x| *x = 1);
    raw.active_area = None;
    raw.crop_area = None;
    Ok(raw)
}

/// `cut_linear`'s averaging over samples of any type, a row of blocks per task.
fn average<T: Copy + Into<f32> + Sync>(
    data: &[T],
    sensor_width: usize,
    cpp: usize,
    levels: &[(f32, f32)],
    rect: Rect,
    f: usize,
) -> Vec<f32> {
    let width = rect.d.w.div_ceil(f);
    let height = rect.d.h.div_ceil(f);
    let mut out = vec![0.0f32; width * height * cpp];
    out.par_chunks_mut((width * cpp).max(1))
        .enumerate()
        .for_each(|(by, row)| {
            let ys = rect.p.y + by * f..rect.p.y + ((by + 1) * f).min(rect.d.h);
            for bx in 0..width {
                let xs = rect.p.x + bx * f..rect.p.x + ((bx + 1) * f).min(rect.d.w);
                let n = (ys.len() * xs.len()) as f32;
                for (c, &(black, scale)) in levels.iter().enumerate() {
                    let mut sum = 0.0;
                    for y in ys.clone() {
                        let line = &data[(y * sensor_width + xs.start) * cpp..];
                        for x in 0..xs.len() {
                            sum += (line[x * cpp + c].into() - black).max(0.0) * scale;
                        }
                    }
                    row[bx * cpp + c] = sum / n;
                }
            }
        });
    out
}

fn is_plain_bayer(raw: &RawImage) -> bool {
    let RawPhotometricInterpretation::Cfa(config) = &raw.photometric else {
        return false;
    };
    let bayer = config.cfa.is_rgb() && config.sensor == SensorType::Bayer;
    bayer && raw.cpp == 1 && raw.fuji_rotation_width.is_none()
}

/// Whether a `width` by `height` picture shrunk to `extent` can come from half of its pixels
/// each way.
fn halves(extent: Extent, width: u32, height: u32) -> bool {
    match extent {
        Extent::Full | Extent::Region(_) => false,
        Extent::LongEdge(edge) => width.max(height) / 2 >= edge,
        Extent::Pixels { .. } => extent.factor(width, height) >= 2,
    }
}

/// A Bayer RAW developed at half size: each 2×2 block of the default crop becomes one pixel
/// (rawler's superpixel demosaic), and the same white balance and camera matrix follow on a
/// quarter of the pixels.
#[derive(Clone, Copy)]
struct HalfSize {
    crop: Rect,
}

impl HalfSize {
    /// `None` when `raw` is not a plain Bayer mosaic or `extent` keeps it whole. A long
    /// edge shrinks at half size only when half the picture still reaches it, so the
    /// result is as sharp as a full develop shrunk the same way.
    fn of(raw: &RawImage, extent: Extent, crop: Rect) -> Option<HalfSize> {
        let (w, h) = (dim_u32(crop.d.w), dim_u32(crop.d.h));
        (is_plain_bayer(raw) && halves(extent, w, h)).then_some(HalfSize { crop })
    }

    fn develop(self, mut raw: RawImage) -> rawler::Result<Intermediate> {
        let (mosaic, config) = scaled_mosaic(&mut raw)?;
        let rgb =
            Superpixel3Channel::new().demosaic(&mosaic, &config.cfa, &config.colors, self.crop);
        drop(mosaic);
        true_colors(Intermediate::ThreeColor(rgb), raw)
    }
}

/// Applies the file's shading opcodes to the scaled sensor data. Scaling leaves black at 0 and
/// white at 1, so the develop's own rescale passes the corrected data through unchanged; a
/// RAW without corrections stays unscaled and is not held twice as floats. OpcodeList3
/// describes the demosaiced image; on a mosaic each site takes the correction of its own
/// color's plane, which matches it wherever the correction is smooth, as lens shading is.
fn correct_shading(raw: &mut RawImage, corrections: &[(Stage, Shading)]) -> rawler::Result<()> {
    if corrections.is_empty() {
        return Ok(());
    }
    raw.apply_scaling()?;
    let area = raw
        .active_area
        .unwrap_or(Rect::new(Point::default(), raw.dim()));
    let cfa = match &raw.photometric {
        RawPhotometricInterpretation::Cfa(config) => Some(config.cfa.clone()),
        _ => None,
    };
    let (width, cpp) = (raw.width, raw.cpp);
    let RawImageData::Float(data) = &mut raw.data else {
        unreachable!("apply_scaling leaves floats");
    };
    let fits = area.p.x + area.d.w <= width
        && area.p.y + area.d.h <= raw.height
        && data.len() == width * raw.height * cpp;
    if !fits {
        return Ok(());
    }
    for (stage, shading) in corrections {
        let target = Target {
            data: &mut *data,
            width,
            cpp,
            origin: (area.p.x, area.p.y),
            size: (area.d.w, area.d.h),
        };
        match (&cfa, stage) {
            (Some(cfa), Stage::Demosaiced) => shading.apply(target, |row, col, _| {
                cfa.color_at(area.p.y + row, area.p.x + col)
            }),
            (Some(_), Stage::Mosaic) => shading.apply(target, |_, _, _| 0),
            (None, _) => shading.apply(target, |_, _, sample| sample),
        }
    }
    Ok(())
}

/// Which image an opcode list describes: OpcodeList2 the mosaic, one plane, before
/// demosaicing; OpcodeList3 the image after it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Mosaic,
    Demosaiced,
}

fn shading_opcodes(decoder: &dyn Decoder) -> Vec<(Stage, Shading)> {
    let Some(ifd) = decoder.ifd(WellKnownIFD::Raw).ok().flatten() else {
        return Vec::new();
    };
    [
        (DngTag::OpcodeList2, Stage::Mosaic),
        (DngTag::OpcodeList3, Stage::Demosaiced),
    ]
    .into_iter()
    .filter_map(|(tag, stage)| {
        let bytes = opcode_list(&ifd, tag)?;
        Some(shading(bytes).into_iter().map(move |s| (stage, s)))
    })
    .flatten()
    .collect()
}

/// The bytes of the opcode list at `tag`.
fn opcode_list(ifd: &IFD, tag: DngTag) -> Option<&[u8]> {
    match &ifd.get_entry(tag)?.value {
        Value::Undefined(bytes) | Value::Byte(bytes) => Some(bytes),
        _ => None,
    }
}

/// How far a maker's own rendering sits from the base look once the file's BaselineExposure
/// is applied. The base look is tuned to Sony's and Leica's previews; Apple renders its DNGs
/// darker by an amount that does not depend on BaselineExposure (`crema lookcheck` over
/// iPhone 15 and 17 Pro Max DNGs from BaselineExposure 0.02 to 2.65 EV, main and telephoto:
/// best fit -0.9 EV, mean luma within 3 code values of Apple's preview).
fn maker_rendering_ev(make: Option<&str>) -> f32 {
    match make {
        Some("Apple") => -0.9,
        _ => 0.0,
    }
}

/// DNG's BaselineExposure: how far the file's own rendering raises exposure, added to the
/// base look's. An iPhone stores up to +2.7 EV here for a dim scene; ignoring it leaves those
/// files that much too dark.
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

fn decode_encoded(path: &Path, extent: Extent) -> Result<(Decoded, Permit), DecodeError> {
    let file = Encoded::open(path)?;
    let damage = file.damage();
    with_encoded(path, &file, damage, |decoded, colour| {
        let dimensions = (decoded.width(), decoded.height());
        let summary = file.exif(path);
        let decoded = match stored_extent(extent, summary.orientation, dimensions) {
            Extent::Region(r) => decoded.crop_imm(r.x, r.y, r.width, r.height),
            _ => decoded,
        };
        let image = to_linear_image(decoded, &colour);
        Ok(Decoded {
            exif: ExifSummary {
                dimensions: Some(dimensions),
                ..summary
            },
            image,
            damage,
            lens: Parts::default(),
        })
    })
}

/// The `image` crate's name for an EXIF orientation.
pub fn image_orientation(orientation: Orientation) -> image::metadata::Orientation {
    match orientation {
        Orientation::Normal => image::metadata::Orientation::NoTransforms,
        Orientation::FlipHorizontal => image::metadata::Orientation::FlipHorizontal,
        Orientation::Rotate180 => image::metadata::Orientation::Rotate180,
        Orientation::FlipVertical => image::metadata::Orientation::FlipVertical,
        Orientation::Transpose => image::metadata::Orientation::Rotate90FlipH,
        Orientation::Rotate90 => image::metadata::Orientation::Rotate90,
        Orientation::Transverse => image::metadata::Orientation::Rotate270FlipH,
        Orientation::Rotate270 => image::metadata::Orientation::Rotate270,
    }
}

/// A bounded, stored-orientation preview of an encoded image. Decoding and resizing share
/// the viewer's memory budget, and incomplete JPEGs are refused rather than cached.
pub fn encoded_preview(path: &Path, edge: u32) -> Result<Preview, DecodeError> {
    read_preview(path, edge, false)
}

/// For measurements, orient before resampling so the first averaging cell starts at
/// the top left of the upright picture, even when the dimensions are not divisible.
pub fn encoded_reference(path: &Path, edge: u32) -> Result<RgbImage, DecodeError> {
    read_preview(path, edge, true).map(|p| p.image)
}

fn read_preview(path: &Path, edge: u32, upright: bool) -> Result<Preview, DecodeError> {
    contain(path, || {
        let file = Encoded::open(path)?;
        if let Some(reason) = file.damage() {
            return Err(DecodeError::Damaged {
                path: path.to_path_buf(),
                reason,
            });
        }
        with_encoded(path, &file, None, |mut decoded, colour| {
            let mut orientation = file.exif(path).orientation;
            if upright {
                decoded.apply_orientation(image_orientation(orientation));
                orientation = Orientation::Normal;
            }
            let edge = edge.max(1);
            let image = if decoded.width().max(decoded.height()) > edge {
                decoded.thumbnail(edge, edge)
            } else {
                decoded
            };
            Ok(Preview {
                image: to_srgb8(image, &colour),
                orientation,
            })
        })
        .map(|(preview, _)| preview)
    })
}

/// The largest picture Crema decodes. The largest that cameras make are the 400 MP composites
/// of medium format multi-shot backs.
const MOST_PIXELS: u64 = 500_000_000;

/// The most bytes an encoded picture may decode to: `MOST_PIXELS` of 16-bit RGB.
const MOST_DECODED_BYTES: u64 = MOST_PIXELS * 6;

const TOO_LARGE: &str = "the picture is larger than Crema opens";

/// What a decoder may allocate for a file's profile, text, and other metadata.
const METADATA_ROOM: u64 = 64 << 20;

/// What a decoder may allocate for a picture of `decoded` bytes: all of it, and a strip that
/// may also hold all of it. A CMYK TIFF's samples are a third larger than the RGB they become.
fn encoded_limits(decoded: u64) -> image::Limits {
    let samples = decoded.div_ceil(3).saturating_mul(4);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(samples.saturating_mul(2).saturating_add(METADATA_ROOM));
    limits
}

/// An open JPEG, PNG, or TIFF, by what its bytes are and not by its extension. The `image`
/// crate carries decoders for formats Crema does not read, and the app's build turns them all
/// on.
struct Encoded {
    format: ImageFormat,
    len: u64,
    contents: Contents,
}

enum Contents {
    /// A JPEG, which its decoder and the check for a missing end both read to the last byte.
    Whole(BufferedInput),
    OnDisk(fs::File),
}

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

impl Encoded {
    fn open(path: &Path) -> Result<Encoded, DecodeError> {
        let io_error = |source| DecodeError::Io {
            path: path.to_path_buf(),
            source,
        };
        let mut file = open_regular(path).map_err(io_error)?;
        let len = file.metadata().map_err(io_error)?.len();
        let mut magic = Vec::new();
        file.by_ref()
            .take(16)
            .read_to_end(&mut magic)
            .map_err(io_error)?;
        file.rewind().map_err(io_error)?;
        const BIG_TIFF: [&[u8]; 2] = [b"II\x2b\0", b"MM\0\x2b"];
        let format = if BIG_TIFF.iter().any(|big| magic.starts_with(big)) {
            Ok(ImageFormat::Tiff)
        } else {
            image::guess_format(&magic)
        };
        let format = format.map_err(|_| DecodeError::Damaged {
            path: path.to_path_buf(),
            reason: "it does not begin as a JPEG, PNG, or TIFF does",
        })?;
        let contents = match format {
            ImageFormat::Jpeg => Contents::Whole(
                BufferedInput::read(file, len, ENCODED_BYTES_PER_FILE_BYTE).map_err(io_error)?,
            ),
            ImageFormat::Png | ImageFormat::Tiff => Contents::OnDisk(file),
            other => {
                return Err(DecodeError::Unimplemented {
                    path: path.to_path_buf(),
                    message: format!("{other:?}"),
                });
            }
        };
        Ok(Encoded {
            format,
            len,
            contents,
        })
    }

    /// The file from its start. Readers of one file share its position, so one is done with
    /// before the next is made.
    fn reader(&self) -> io::Result<BufReader<Box<dyn ReadSeek + '_>>> {
        Ok(BufReader::new(match &self.contents {
            Contents::Whole(input) => Box::new(io::Cursor::new(&input.bytes)),
            Contents::OnDisk(file) => {
                let mut file = file;
                file.rewind()?;
                Box::new(file)
            }
        }))
    }

    fn decoder(&self, path: &Path) -> Result<impl ImageDecoder + '_, DecodeError> {
        let reader = self.reader().map_err(|source| DecodeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        sized_decoder(path, ImageReader::with_format(reader, self.format))
    }

    fn profile(&self) -> io::Result<Option<Vec<u8>>> {
        match self.format {
            ImageFormat::Tiff => tiff_profile(&mut self.reader()?),
            _ => Ok(None),
        }
    }

    fn exif(&self, path: &Path) -> ExifSummary {
        self.reader()
            .ok()
            .and_then(|reader| exif::from_container(path, reader).ok())
            .unwrap_or_default()
    }

    /// Why the picture is not all there, for a JPEG, whose decoder fills what is missing with
    /// gray.
    fn damage(&self) -> Option<&'static str> {
        let cut_short =
            matches!(&self.contents, Contents::Whole(jpeg) if jpeg_ends_early(&jpeg.bytes));
        cut_short.then_some("the file ends before its picture data does")
    }
}

/// The size of the picture at `path`, from its header.
pub(crate) fn encoded_dimensions(path: &Path) -> Result<(u32, u32), DecodeError> {
    Ok(Encoded::open(path)?.decoder(path)?.dimensions())
}

/// What an encoded picture holds a pixel beyond its decoded samples: at first a strip as large
/// again, then those samples in 16 bits and the floats they become.
const ENCODED_BYTES_PER_PIXEL: u64 = 18;

/// What it holds for each byte of a JPEG's file: the file, and the decoder's own copy of it.
const ENCODED_BYTES_PER_FILE_BYTE: u64 = 2;

fn with_encoded<T>(
    path: &Path,
    file: &Encoded,
    damage: Option<&'static str>,
    use_image: impl FnOnce(DynamicImage, Conversion) -> Result<T, DecodeError>,
) -> Result<(T, Permit), DecodeError> {
    let profile = file.profile().map_err(|source| DecodeError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut decoder = file.decoder(path)?;
    let (width, height) = decoder.dimensions();
    let cost = decoder.total_bytes()
        + u64::from(width) * u64::from(height) * ENCODED_BYTES_PER_PIXEL
        + file.len * ENCODED_BYTES_PER_FILE_BYTE;
    let permit = GATE.admit(cost, DECODE_BUDGET);
    let colour = conversion(profile.or_else(|| own_profile(&mut decoder)));
    let mut image = match &file.contents {
        // A missing end marker already carries a damage report for partial recovery.
        Contents::Whole(input) if damage.is_none() => strict_jpeg(path, &input.bytes, decoder)?,
        _ => DynamicImage::from_decoder(decoder).map_err(|e| image_error(path, e))?,
    };
    match &mut image {
        DynamicImage::ImageRgb32F(floats) => make_finite(floats),
        DynamicImage::ImageRgba32F(floats) => make_finite(floats),
        _ => {}
    }
    use_image(image, colour).map(|result| (result, permit))
}

/// Cache hits have their own bounded lane so a large RAW cannot stall the grid.
pub fn cached_jpeg(path: &Path, bytes: &[u8], edge: u32) -> Option<RgbImage> {
    static CACHE: std::sync::LazyLock<Gate> = std::sync::LazyLock::new(Gate::default);
    if !bytes.ends_with(&[0xff, 0xd9]) {
        return None;
    }
    let cost = (bytes.len() as u64)
        .saturating_mul(ENCODED_BYTES_PER_FILE_BYTE)
        .saturating_add(
            u64::from(edge)
                .pow(2)
                .saturating_mul(ENCODED_BYTES_PER_PIXEL + 4),
        );
    let _permit = CACHE.admit(cost, 64 << 20);
    cached_image(path, bytes, edge, ImageFormat::Jpeg)
}

/// Unscaled RGB samples from a bounded, lossless lookcheck reference.
pub fn cached_png(path: &Path, bytes: &[u8], edge: u32) -> Option<RgbImage> {
    let cost = u64::from(edge)
        .pow(2)
        .saturating_mul(ENCODED_BYTES_PER_PIXEL + 8)
        .saturating_add(bytes.len() as u64)
        .saturating_add(METADATA_ROOM);
    let _permit = GATE.admit(cost, DECODE_BUDGET);
    cached_image(path, bytes, edge, ImageFormat::Png)
}

fn cached_image(path: &Path, bytes: &[u8], edge: u32, format: ImageFormat) -> Option<RgbImage> {
    contain(path, || {
        let reader = ImageReader::with_format(io::Cursor::new(bytes), format);
        let decoder = sized_decoder(path, reader)?;
        let (width, height) = decoder.dimensions();
        if width.max(height) > edge {
            return Err(DecodeError::Damaged {
                path: path.to_owned(),
                reason: TOO_LARGE,
            });
        }
        match format {
            ImageFormat::Jpeg => Ok(strict_jpeg(path, bytes, decoder)?.into_rgb8()),
            ImageFormat::Png if decoder.color_type() == image::ColorType::Rgb8 => {
                DynamicImage::from_decoder(decoder)
                    .map_err(|e| image_error(path, e))
                    .map(DynamicImage::into_rgb8)
            }
            _ => Err(DecodeError::Damaged {
                path: path.to_owned(),
                reason: "unexpected cache format",
            }),
        }
    })
    .ok()
}

/// The image wrapper permits missing scan data and fills it with gray, even before an
/// intact end marker. Keep its size checks and colour handling, but require a full scan.
fn strict_jpeg(
    path: &Path,
    bytes: &[u8],
    checked: impl ImageDecoder,
) -> Result<DynamicImage, DecodeError> {
    use zune_jpeg::zune_core::{
        bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions,
    };

    let (width, height) = checked.dimensions();
    let space = match checked.color_type() {
        image::ColorType::L8 => ColorSpace::Luma,
        image::ColorType::La8 => ColorSpace::LumaA,
        image::ColorType::Rgba8 => ColorSpace::RGBA,
        _ => ColorSpace::RGB,
    };
    drop(checked);
    let options = DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(width as usize)
        .set_max_height(height as usize)
        .jpeg_set_out_colorspace(space);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    let damaged = || DecodeError::Damaged {
        path: path.to_path_buf(),
        reason: "the JPEG scan is incomplete or invalid",
    };
    let pixels = decoder.decode().map_err(|_| damaged())?;
    match space {
        ColorSpace::Luma => {
            image::GrayImage::from_raw(width, height, pixels).map(DynamicImage::ImageLuma8)
        }
        ColorSpace::LumaA => {
            image::GrayAlphaImage::from_raw(width, height, pixels).map(DynamicImage::ImageLumaA8)
        }
        ColorSpace::RGBA => {
            image::RgbaImage::from_raw(width, height, pixels).map(DynamicImage::ImageRgba8)
        }
        _ => RgbImage::from_raw(width, height, pixels).map(DynamicImage::ImageRgb8),
    }
    .ok_or_else(damaged)
}

/// `reader`'s decoder with room for its picture, unless that is larger than Crema opens.
fn sized_decoder<'a>(
    path: &Path,
    mut reader: ImageReader<impl BufRead + Seek + 'a>,
) -> Result<impl ImageDecoder + 'a, DecodeError> {
    reader.limits(encoded_limits(0));
    let mut decoder = reader.into_decoder().map_err(|e| image_error(path, e))?;
    let (width, height) = decoder.dimensions();
    let decoded = decoder.total_bytes();
    if u64::from(width) * u64::from(height) > MOST_PIXELS || decoded > MOST_DECODED_BYTES {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason: TOO_LARGE,
        });
    }
    decoder
        .set_limits(encoded_limits(decoded))
        .map_err(|e| image_error(path, e))?;
    Ok(decoder)
}

/// Floating-point files can hold samples that no light has, and one that is not a number, or
/// whose square is infinite, takes every pixel a blur mixes it with along.
fn make_finite(samples: &mut [f32]) {
    const BRIGHTEST: f32 = 65_536.0;
    samples.par_iter_mut().for_each(|v| {
        *v = if v.is_nan() {
            0.0
        } else {
            v.clamp(-BRIGHTEST, BRIGHTEST)
        };
    });
}

fn image_error(path: &Path, source: image::ImageError) -> DecodeError {
    DecodeError::Image {
        path: path.to_path_buf(),
        source,
    }
}

/// The ICC profile in IFD0 of a TIFF. The `image` crate drops one that is large beside the
/// picture, as a small picture's is.
fn tiff_profile(file: &mut (impl Read + Seek)) -> io::Result<Option<Vec<u8>>> {
    const ICC_TAG: u16 = 34675;
    let Some(mut tiff) = Tiff::open(file)? else {
        return Ok(None);
    };
    let ifd0 = tiff.ifd0();
    let (entries, _) = tiff.entries(ifd0)?;
    let profile = entries.iter().find(|entry| {
        entry.tag == ICC_TAG
            && matches!(entry.kind, 1 | 7)
            && u64::from(entry.count) <= METADATA_ROOM
    });
    profile.map_or(Ok(None), |entry| tiff.value(entry))
}

fn own_profile(decoder: &mut impl ImageDecoder) -> Option<Vec<u8>> {
    decoder.icc_profile().ok().flatten()
}

/// What a picture's profile says of its colour. A picture without one, or with one Crema
/// cannot use, is taken for sRGB.
fn conversion(profile: Option<Vec<u8>>) -> Conversion {
    profile
        .and_then(|profile| icc::read(&profile).ok())
        .unwrap_or_default()
}

/// What a decoding HEIC holds a pixel at its peak: coded planes, 16-bit RGB, and floats,
/// with a copy of the cut when it reads a region.
const HEIC_BYTES_PER_PIXEL: u64 = 36;

/// What it holds for each byte of file: the file, its unescaped stream, and a marker for
/// every escape, which at worst is one in three bytes.
const HEIC_BYTES_PER_FILE_BYTE: u64 = 4;

/// No camera writes a JPEG or a HEIC this large; the whole file is read before its decode can
/// be priced.
const MOST_WHOLE_BYTES: u64 = 1 << 30;

// A worker must finish reading the header to price the decode. Always take this
// separate reservation first, so no worker has to upgrade a partial decode permit.
const INPUT_BUDGET: u64 = 256 << 20;
static INPUTS: std::sync::LazyLock<Gate> = std::sync::LazyLock::new(Gate::default);

pub(crate) struct BufferedInput {
    pub(crate) bytes: Vec<u8>,
    _permit: Permit,
}

impl BufferedInput {
    fn read(file: fs::File, len: u64, copies: u64) -> io::Result<Self> {
        let limit = len.min(MOST_WHOLE_BYTES);
        let permit = INPUTS.admit(limit * copies, INPUT_BUDGET);
        let bytes = read_all(file, limit)?;
        Ok(Self {
            bytes,
            _permit: permit,
        })
    }
}

/// The bytes of a HEIC, unless it is far too large to be one.
pub(crate) fn read_whole(path: &Path) -> Result<BufferedInput, DecodeError> {
    let read = || {
        let file = open_regular(path)?;
        let len = file.metadata()?.len();
        BufferedInput::read(file, len, HEIC_BYTES_PER_FILE_BYTE)
    };
    read().map_err(|source| DecodeError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// A heic-rs failure, naming what Crema does not read apart from what is damaged.
pub(crate) fn heic_error(path: &Path, source: heic_rs::Error) -> DecodeError {
    let unread = match source {
        heic_rs::Error::MissingBox("hvcC") => "a HEIF that is not HEVC-coded",
        heic_rs::Error::MissingBox("meta") => "an image sequence",
        heic_rs::Error::Unsupported(what) => what,
        source => {
            return DecodeError::Heic {
                path: path.to_path_buf(),
                source,
            };
        }
    };
    DecodeError::Unimplemented {
        path: path.to_path_buf(),
        message: unread.to_owned(),
    }
}

fn decode_heic(path: &Path, extent: Extent) -> Result<(Decoded, Permit), DecodeError> {
    let input = read_whole(path)?;
    let bytes = input.bytes.as_slice();
    let plan = heic::plan(bytes).map_err(|e| heic_error(path, e))?;
    let cost = plan
        .coded_pixels
        .saturating_mul(HEIC_BYTES_PER_PIXEL)
        .saturating_add(bytes.len() as u64 * HEIC_BYTES_PER_FILE_BYTE);
    let permit = GATE.admit(cost, DECODE_BUDGET);
    let picture = heic::decode(bytes, &plan).map_err(|e| heic_error(path, e))?;
    let dimensions = (picture.image.width(), picture.image.height());
    let summary = exif::from_container(path, io::Cursor::new(bytes)).unwrap_or_default();
    let cropped = match stored_extent(extent, summary.orientation, dimensions) {
        Extent::Region(r) => picture.image.crop_imm(r.x, r.y, r.width, r.height),
        _ => picture.image,
    };
    let image = to_linear_image(cropped, &picture.colour);
    Ok((
        Decoded {
            exif: ExifSummary {
                dimensions: Some(dimensions),
                ..summary
            },
            image,
            damage: None,
            lens: Parts::default(),
        },
        permit,
    ))
}

/// `image` in linear Rec.709, from the space its file says it is in.
fn to_linear_image(image: DynamicImage, colour: &Conversion) -> LinearImage {
    let mut linear = match &colour.to_linear {
        Some(tables) => through_tables(image, tables),
        None => srgb_to_linear_image(image),
    };
    if let Some(m) = colour.to_rec709 {
        let m = m.map(|row| row.map(|v| v as f32));
        linear.pixels.par_iter_mut().for_each(|p| {
            *p = m.map(|row| (row[0] * p[0] + row[1] * p[1] + row[2] * p[2]).max(0.0));
        });
    }
    linear
}

/// `image` as 8-bit sRGB, from the space its file says it is in.
fn to_srgb8(image: DynamicImage, colour: &Conversion) -> RgbImage {
    if *colour == Conversion::default() {
        return image.into_rgb8();
    }
    let linear = to_linear_image(image, colour);
    let bytes = linear
        .pixels
        .iter()
        .flatten()
        .map(|&v| (srgb_oetf(v) * 255.0).round() as u8)
        .collect();
    RgbImage::from_raw(linear.width, linear.height, bytes).expect("three bytes a pixel")
}

fn through_tables(image: DynamicImage, tables: &[Vec<f32>; 3]) -> LinearImage {
    let (width, height) = (image.width(), image.height());
    let pixels = image
        .into_rgb16()
        .par_chunks_exact(3)
        .map(|p| [0, 1, 2].map(|c| tables[c][usize::from(p[c])]))
        .collect();
    LinearImage::new(width, height, pixels).expect("one pixel for each of the image's")
}

fn srgb_to_linear_image(decoded: DynamicImage) -> LinearImage {
    let (width, height) = (decoded.width(), decoded.height());
    let pixels: Vec<[f32; 3]> = match decoded {
        DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_) => decoded
            .into_rgb32f()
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
                .into_rgb16()
                .par_chunks_exact(3)
                .map(|p| [0, 1, 2].map(|c| lut[usize::from(p[c])]))
                .collect()
        }
        _ => {
            let lut: Vec<f32> = (0..=u8::MAX)
                .map(|v| srgb_eotf(f32::from(v) / 255.0))
                .collect();
            decoded
                .into_rgb8()
                .par_chunks_exact(3)
                .map(|p| [0, 1, 2].map(|c| lut[usize::from(p[c])]))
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

/// The other way, for light in 0..=1; what lies outside is brought to its nearest end.
fn srgb_oetf(linear: f32) -> f32 {
    let linear = linear.clamp(0.0, 1.0);
    if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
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
mod tests {
    use super::*;
    use crate::opcode::WarpRectilinear;
    use crate::{dng, fixture};
    use std::io::Cursor;

    #[test]
    fn whole_inputs_reserve_their_copies_until_the_last_read() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/synthetic/sane.HEIC");
        let input = read_whole(&path).unwrap();
        assert_eq!(
            input._permit.cost,
            input.bytes.len() as u64 * HEIC_BYTES_PER_FILE_BYTE
        );
        drop(input);

        let path = std::env::temp_dir().join(format!("crema-buffer-{}.jpg", std::process::id()));
        RgbImage::from_pixel(8, 6, image::Rgb([30, 80, 140]))
            .save(&path)
            .unwrap();
        let jpeg = Encoded::open(&path).unwrap();
        let Contents::Whole(input) = jpeg.contents else {
            panic!("the JPEG was not buffered")
        };
        assert_eq!(input._permit.cost, jpeg.len * ENCODED_BYTES_PER_FILE_BYTE);
        let grown = BufferedInput::read(open_regular(&path).unwrap(), jpeg.len - 1, 2);
        assert!(matches!(grown, Err(e) if e.kind() == io::ErrorKind::FileTooLarge));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn an_encoded_preview_waits_for_the_shared_memory_budget() {
        use std::sync::mpsc;
        use std::time::Duration;

        let path =
            std::env::temp_dir().join(format!("crema-preview-budget-{}.jpg", std::process::id()));
        RgbImage::from_pixel(8, 6, image::Rgb([30, 80, 140]))
            .save(&path)
            .unwrap();
        let held = GATE.admit(DECODE_BUDGET, DECODE_BUDGET);
        let (tx, rx) = mpsc::channel();
        let (started, waiting) = mpsc::channel();
        let worker_path = path.clone();
        let worker = std::thread::spawn(move || {
            started.send(()).unwrap();
            tx.send(encoded_preview(&worker_path, 4)).unwrap();
        });
        waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(100)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        drop(held);
        let preview = rx.recv_timeout(Duration::from_secs(60)).unwrap().unwrap();
        assert_eq!(preview.image.dimensions(), (4, 3));
        assert_eq!(preview.orientation, Orientation::Normal);
        worker.join().unwrap();
        fs::remove_file(path).unwrap();
    }

    /// A gigabyte of DNG whose first bytes hold a preview of 32 by 24 pixels.
    #[test]
    fn a_huge_raws_preview_does_not_wait_for_room_for_the_whole_file() {
        use std::sync::mpsc;
        use std::time::Duration;

        let file = dng::with_preview(dng::Photometric::Bayer, 1);
        let path =
            std::env::temp_dir().join(format!("crema-huge-preview-{}.dng", std::process::id()));
        fs::write(&path, file).unwrap();
        let sparse = fs::OpenOptions::new().write(true).open(&path).unwrap();
        sparse.set_len(1 << 30).unwrap();

        let gate: &'static Gate = Box::leak(Box::default());
        let held = gate.admit(DECODE_BUDGET - (256 << 20), DECODE_BUDGET);
        let (tx, rx) = mpsc::channel();
        let worker_path = path.clone();
        let worker =
            std::thread::spawn(move || tx.send(embedded_preview_with(gate, &worker_path, HEAD)));
        let preview = rx.recv_timeout(Duration::from_secs(20));
        drop(held);
        worker.join().unwrap().unwrap();
        fs::remove_file(path).unwrap();
        let preview = preview.expect("no wait").unwrap().expect("a preview");
        assert_eq!(preview.image.dimensions(), (32, 24));
        assert_eq!(preview.image.get_pixel(5, 5).0, [128; 3]);
    }

    fn pixels(most: u64) -> Extent {
        Extent::Pixels {
            whole: most,
            shrunk: most,
        }
    }

    /// A TIFF with `magic` whose IFDs, one entry each, sit at 8, 26, 44, ... and name the
    /// next IFDs in `next`.
    fn chained(big: bool, magic: u16, next: &[u32]) -> Vec<u8> {
        let u16b = |v: u16| {
            if big {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let u32b = |v: u32| {
            if big {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let mut out = if big { b"MM".to_vec() } else { b"II".to_vec() };
        out.extend(u16b(magic));
        out.extend(u32b(8));
        for n in next {
            out.extend(u16b(1));
            out.extend(u16b(0x0100));
            out.extend(u16b(4));
            out.extend(u32b(1));
            out.extend(u32b(64));
            out.extend(u32b(*n));
        }
        out
    }

    /// A `w`×`h` linear (three samples per pixel) RAW whose sensor pixel (x, y) holds red
    /// 1000 x, green 1000 y, blue 30000, for sensor pixels from `origin` on.
    fn linear_raw(origin: (usize, usize), (w, h): (usize, usize)) -> RawImage {
        let data = (origin.1..origin.1 + h)
            .flat_map(|y| {
                (origin.0..origin.0 + w)
                    .flat_map(move |x| [1000 * x as u16, 1000 * y as u16, 30000])
            })
            .collect();
        RawImage::new(
            rawler::decoders::Camera::new(),
            rawler::pixarray::PixU16::new_with(data, w * 3, h),
            3,
            [0.8, 1.0, 1.4, f32::NAN],
            RawPhotometricInterpretation::LinearRaw,
            Some(rawler::rawimage::BlackLevel::new(&[0u16; 3], 1, 1, 3)),
            Some(rawler::rawimage::WhiteLevel::new(vec![65535; 3])),
            false,
        )
    }

    #[test]
    fn a_raw_whose_white_level_is_not_above_its_black_level_has_no_range() {
        let mut raw = linear_raw((0, 0), (4, 4));
        assert!(has_tonal_range(&raw));
        raw.blacklevel = rawler::rawimage::BlackLevel::new(&[100u16, 100, 100], 1, 1, 3);
        raw.whitelevel = rawler::rawimage::WhiteLevel::new(vec![101, 101, 101]);
        assert!(has_tonal_range(&raw));
        raw.whitelevel = rawler::rawimage::WhiteLevel::new(vec![100, 101, 101]);
        assert!(!has_tonal_range(&raw));
        raw.whitelevel = rawler::rawimage::WhiteLevel::new(vec![50, 50, 50]);
        assert!(!has_tonal_range(&raw));
    }

    #[test]
    fn a_linear_raw_is_cut_to_its_active_area_and_default_crop_where_they_lie() {
        let rect = |x, y, w, h| Rect::new(Point::new(x, y), Dim2::new(w, h));
        let active = rect(4, 6, 30, 20);
        for (crop, cut) in [
            (None, active),
            (Some(rect(7, 9, 20, 10)), rect(7, 9, 20, 10)),
        ] {
            let mut raw = linear_raw((0, 0), (40, 30));
            raw.active_area = Some(active);
            raw.crop_area = crop;
            assert!(
                HalfSize::of(&raw, pixels(1), picture_rect(&raw)).is_none(),
                "only a mosaic develops at half size"
            );
            let reference = linear_raw((cut.p.x, cut.p.y), (cut.d.w, cut.d.h));
            let got = developed(raw, Extent::Full);
            let want = developed(reference, Extent::Full);
            assert_eq!(
                (got.width as usize, got.height as usize),
                (cut.d.w, cut.d.h),
                "{crop:?}"
            );
            let worst = largest_difference(&got, &want);
            assert!(
                worst < 1e-6,
                "{crop:?}: the develop is off the sensor by {worst}"
            );
        }
    }

    fn developed(raw: RawImage, extent: Extent) -> LinearImage {
        let full = picture_rect(&raw);
        let Intermediate::ThreeColor(rgb) = develop(raw, full, extent).unwrap() else {
            panic!("three colors");
        };
        LinearImage::new(dim_u32(rgb.width), dim_u32(rgb.height), rgb.into_inner()).unwrap()
    }

    fn largest_difference(a: &LinearImage, b: &LinearImage) -> f32 {
        assert_eq!((a.width, a.height), (b.width, b.height));
        a.pixels
            .iter()
            .zip(&b.pixels)
            .flat_map(|(g, w)| (0..3).map(move |c| (g[c] - w[c]).abs()))
            .fold(0.0, f32::max)
    }

    fn cut(image: &LinearImage, r: Region) -> LinearImage {
        let pixels = (r.y..r.y + r.height)
            .flat_map(|y| {
                let row = (y * image.width) as usize;
                image.pixels[row + r.x as usize..row + (r.x + r.width) as usize].to_vec()
            })
            .collect();
        image.with_pixels(r.width, r.height, pixels).unwrap()
    }

    /// A linear RAW's scaled samples as an image.
    fn samples(raw: &RawImage) -> LinearImage {
        let RawImageData::Float(data) = &raw.data else {
            panic!("cut to floats");
        };
        let pixels = data.as_chunks::<3>().0.to_vec();
        LinearImage::new(dim_u32(raw.width), dim_u32(raw.height), pixels).unwrap()
    }

    #[test]
    fn a_linear_raw_is_averaged_down_before_it_develops() {
        let active = Rect::new(Point::new(3, 2), Dim2::new(31, 23));
        let mut raw = linear_raw((0, 0), (40, 30));
        raw.active_area = Some(active);
        let whole = samples(&cut_linear(raw.clone(), active, 1).unwrap());
        assert_eq!((whole.width, whole.height), (31, 23));
        assert_eq!(
            whole.pixels[0],
            [3000.0 / 65535.0, 2000.0 / 65535.0, 30000.0 / 65535.0],
            "black 0 and white 65535 scale to 0 and 1"
        );
        for factor in [2, 3, 4, 31] {
            let shrunk = cut_linear(raw.clone(), active, factor).unwrap();
            assert_eq!((shrunk.active_area, shrunk.crop_area), (None, None));
            let worst = largest_difference(&samples(&shrunk), &box_downsample(&whole, factor));
            assert!(worst < 1e-6, "{factor}: off by {worst}");
        }
        for (extent, factor) in [
            (pixels(31 * 23), 1),
            (pixels(16 * 12), 2),
            (pixels(16 * 12 - 1), 3),
            (Extent::LongEdge(8), 4),
        ] {
            let shrunk = developed(raw.clone(), extent);
            assert_eq!(
                (shrunk.width, shrunk.height),
                (31u32.div_ceil(factor), 23u32.div_ceil(factor)),
                "{extent:?}"
            );
        }
    }

    #[test]
    fn a_linear_raw_developed_in_strips_is_the_whole_develop() {
        let w = 7;
        let h = 2 * STRIP_BYTES / (w * 3 * size_of::<f32>()) + 3;
        let mut raw = linear_raw((0, 0), (w, 1));
        let data = (0..w * h * 3).map(|i| (i * 7919 % 60_000) as u16).collect();
        raw.data = RawImageData::Integer(data);
        raw.height = h;
        let sensor = RawDevelop::new_with(SENSOR_COLORS)
            .develop_intermediate(&raw)
            .unwrap();
        let whole = true_colors(sensor, raw.clone()).unwrap();
        let strips = develop_in_strips(raw).unwrap();
        let (Intermediate::ThreeColor(whole), Intermediate::ThreeColor(strips)) = (whole, strips)
        else {
            panic!("three colors");
        };
        assert_eq!((strips.width, strips.height), (whole.width, whole.height));
        assert!(
            strips.data == whole.data,
            "strip by strip is pixel for pixel"
        );
    }

    #[test]
    fn a_region_of_a_linear_raw_is_that_part_of_its_full_develop() {
        let mut raw = linear_raw((0, 0), (40, 30));
        raw.crop_area = Some(Rect::new(Point::new(5, 4), Dim2::new(30, 20)));
        let full = developed(raw.clone(), Extent::Full);
        for region in [
            Region {
                x: 0,
                y: 0,
                width: 30,
                height: 20,
            },
            Region {
                x: 7,
                y: 3,
                width: 9,
                height: 11,
            },
            Region {
                x: 29,
                y: 19,
                width: 1,
                height: 1,
            },
        ] {
            let part = developed(raw.clone(), Extent::Region(region));
            assert_eq!(
                largest_difference(&part, &cut(&full, region)),
                0.0,
                "{region:?}"
            );
        }
        let past = developed(
            raw,
            Extent::Region(Region {
                x: 25,
                y: 15,
                width: 50,
                height: 50,
            }),
        );
        assert_eq!(
            (past.width, past.height),
            (5, 5),
            "a region past the picture is cut to it"
        );
    }

    #[test]
    fn the_shrink_factor_is_the_smallest_that_fits() {
        assert_eq!(Extent::Full.factor(30291, 6667), 1);
        assert_eq!(
            pixels(64_000_000).factor(9504, 6336),
            1,
            "61 MP stays whole"
        );
        assert_eq!(pixels(64_000_000).factor(30291, 6667), 2);
        assert_eq!(pixels(1).factor(3, 2), 3);
        assert_eq!(pixels(0).factor(3, 2), 3);
        assert_eq!(Extent::LongEdge(1024).factor(5184, 3888), 6);
        assert_eq!(Extent::LongEdge(0).factor(4, 4), 4);
        let region = Region {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        assert_eq!(Extent::Region(region).factor(30291, 6667), 1);
    }

    #[test]
    fn an_upright_region_is_the_stored_rectangle_that_shows_there() {
        let size = (6, 4);
        let region = Region {
            x: 1,
            y: 1,
            width: 2,
            height: 3,
        };
        for value in 1..=8 {
            let orientation = Orientation::from_exif(value);
            let Extent::Region(stored) = stored_extent(Extent::Region(region), orientation, size)
            else {
                panic!("a region stays a region");
            };
            let expected: std::collections::BTreeSet<(usize, usize)> = (region.y..region.y + 3)
                .flat_map(|y| (region.x..region.x + 2).map(move |x| (x as usize, y as usize)))
                .map(|(x, y)| orientation.stored_at(x, y, 6, 4))
                .collect();
            let got: std::collections::BTreeSet<(usize, usize)> = (stored.y
                ..stored.y + stored.height)
                .flat_map(|y| {
                    (stored.x..stored.x + stored.width).map(move |x| (x as usize, y as usize))
                })
                .collect();
            assert_eq!(got, expected, "{orientation:?}");
        }
        assert_eq!(
            stored_extent(Extent::Full, Orientation::Rotate90, size),
            Extent::Full
        );
    }

    #[test]
    fn a_picture_past_the_whole_limit_shrinks_to_the_shrunk_one() {
        let held = Extent::Pixels {
            whole: 64_000_000,
            shrunk: 24_000_000,
        };
        assert_eq!(held.factor(9504, 6336), 1, "61 MP stays whole");
        assert_eq!(held.factor(30291, 6667), 3, "202 MP drops to 22 MP");
        assert_eq!(held.factor(12000, 8000), 2, "96 MP drops to 24 MP");
    }

    #[test]
    fn regions_cut_to_the_picture() {
        let r = Region {
            x: 10,
            y: 20,
            width: 30,
            height: 40,
        };
        assert_eq!(
            r.within(25, 100),
            Region {
                x: 10,
                y: 20,
                width: 15,
                height: 40
            }
        );
        assert_eq!(
            r.within(5, 5),
            Region {
                x: 5,
                y: 5,
                width: 0,
                height: 0
            }
        );
    }

    #[test]
    fn a_dngs_sensor_is_known_before_it_is_unpacked() {
        use dng::{Photometric, long, short};
        let dir = std::env::temp_dir().join(format!("crema-io-sensor-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.dng");
        for (photometric, samples, pattern, kind) in [
            (Photometric::Bayer, 1, [2, 2], SensorKind::Bayer),
            (Photometric::Bayer, 1, [6, 6], SensorKind::OtherMosaic),
            (Photometric::Linear, 3, [2, 2], SensorKind::Linear),
        ] {
            let mut tags = dng::tags(64, 48, photometric);
            tags.retain(|t| t.0 != 33421);
            tags.extend([
                short(33421, &pattern),
                long(50719, &[2, 4]),
                long(50720, &[60, 40]),
            ]);
            fs::write(&path, dng::file(tags, &[0; 16])).unwrap();
            let source = open_raw(&path).unwrap();
            let decoder = raw_decoder(&path, &source).unwrap();
            assert_eq!(
                Sensor::read(decoder.as_ref(), &source).unwrap(),
                Sensor {
                    pixels: 64 * 48,
                    samples_per_pixel: samples,
                    kind,
                    picture: (60, 40),
                }
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The peaks measured over camera files, in bytes a sensor pixel.
    #[test]
    fn a_develop_is_priced_over_its_measured_peak_and_under_four_times_it() {
        let sensor = |pixels, samples_per_pixel, kind, picture| Sensor {
            pixels,
            samples_per_pixel,
            kind,
            picture,
        };
        let square = Extent::Region(Region {
            x: 1000,
            y: 1000,
            width: 512,
            height: 512,
        });
        for (sensor, peaks) in [
            (
                sensor(24_337_152, 1, SensorKind::Bayer, (6000, 4000)),
                [16, 10, 6],
            ),
            (
                sensor(16_110_080, 1, SensorKind::Bayer, (4608, 3456)),
                [18, 12, 6],
            ),
            (
                sensor(12_192_768, 3, SensorKind::Linear, (4032, 3024)),
                [17, 6, 6],
            ),
        ] {
            for (extent, peak) in [Extent::Full, Extent::LongEdge(512), square]
                .into_iter()
                .zip(peaks)
            {
                let cost = sensor.develop_cost(extent);
                let measured = sensor.pixels * peak;
                assert!(
                    (measured..measured * 4).contains(&cost),
                    "{sensor:?} {extent:?}: {cost} against {measured}"
                );
            }
        }
    }

    #[test]
    fn a_corrected_part_is_priced_for_all_the_correction_reads_to_make_it() {
        let sensor = Sensor {
            pixels: 6000 * 4000,
            samples_per_pixel: 1,
            kind: SensorKind::Bayer,
            picture: (6000, 4000),
        };
        let place = Placement {
            frame: (6000.0, 4000.0),
            left: 0.0,
            top: 0.0,
            width: 6000.0,
            height: 4000.0,
        };
        for radial in [
            [1.0, 0.02, 0.0, 0.0],
            [1.0, -0.1, 0.0, 0.0],
            [1.0, 0.4, 0.2, 0.0],
            [0.6, 0.9, 0.0, 0.0],
        ] {
            let profile = Profile::of_warp(&WarpRectilinear {
                radial: vec![radial],
                centre: (0.5, 0.5),
            });
            let correction = Correction::new(profile.clone(), place).unwrap();
            for (x, y) in [(0, 0), (2500, 1500), (4800, 3000), (5000, 0)] {
                let region = Region {
                    x,
                    y,
                    width: 1000,
                    height: 1000,
                };
                let priced = sensor.cost(Extent::Region(region), Some(&profile));
                let read = sensor.develop_cost(Extent::Region(correction.needs(region)));
                assert!(priced >= read, "{radial:?} {region:?}: {priced} for {read}");
            }
            for extent in [Extent::Full, Extent::LongEdge(1500)] {
                assert!(sensor.cost(extent, Some(&profile)) > sensor.cost(extent, None));
            }
        }
    }

    #[test]
    fn a_mosaic_that_cannot_be_halved_is_priced_as_a_full_develop() {
        let sensor = |kind| Sensor {
            pixels: 6000 * 4000,
            samples_per_pixel: 1,
            kind,
            picture: (6000, 4000),
        };
        let edge = Extent::LongEdge(512);
        let other = sensor(SensorKind::OtherMosaic);
        assert_eq!(other.develop_cost(edge), other.develop_cost(Extent::Full));
        let full = sensor(SensorKind::Bayer).develop_cost(Extent::Full);
        let nearly_whole = Extent::LongEdge(4000);
        assert_eq!(sensor(SensorKind::Bayer).develop_cost(nearly_whole), full);
        assert!(sensor(SensorKind::Bayer).develop_cost(edge) < full);
    }

    #[test]
    fn the_gate_holds_decodes_to_its_budget() {
        static LOCAL: std::sync::LazyLock<Gate> = std::sync::LazyLock::new(Gate::default);
        let first = LOCAL.admit(6, 10);
        let second = LOCAL.admit(4, 10);
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let _third = LOCAL.admit(1, 10);
            tx.send(()).unwrap();
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(200))
                .is_err(),
            "a full budget makes the next decode wait"
        );
        drop(second);
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("freeing room lets it in");
        waiter.join().unwrap();
        drop(first);
        let alone = LOCAL.admit(1000, 10);
        assert_eq!(alone.cost, 10, "one decode over the budget runs alone");
        drop(alone);
        assert_eq!(LOCAL.queue.lock().unwrap().used, 0);
    }

    #[test]
    fn render_scratch_is_returned_while_the_encoder_keeps_its_pixels() {
        static LOCAL: std::sync::LazyLock<Gate> = std::sync::LazyLock::new(Gate::default);
        let mut permit = LOCAL.admit(4, 10);
        permit.resize(9, 10);
        assert_eq!(LOCAL.queue.lock().unwrap().used, 9);
        permit.shrink_to(3);
        let next = LOCAL.admit(7, 10);
        assert_eq!(LOCAL.queue.lock().unwrap().used, 10);
        drop(permit);
        assert_eq!(LOCAL.queue.lock().unwrap().used, 7);
        drop(next);
    }

    #[test]
    fn the_gate_admits_in_arrival_order() {
        static LOCAL: std::sync::LazyLock<Gate> = std::sync::LazyLock::new(Gate::default);
        let holder = LOCAL.admit(1, 10);
        let (tx, rx) = std::sync::mpsc::channel();
        let wait_until_queued = |waiting: u64| {
            while LOCAL.queue.lock().unwrap().issued < waiting {
                std::thread::yield_now();
            }
        };
        let big_tx = tx.clone();
        let big = std::thread::spawn(move || {
            let permit = LOCAL.admit(10, 10);
            big_tx.send("big").unwrap();
            drop(permit);
        });
        wait_until_queued(2);
        let small = std::thread::spawn(move || {
            let permit = LOCAL.admit(1, 10);
            tx.send("small").unwrap();
            drop(permit);
        });
        wait_until_queued(3);
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(200))
                .is_err(),
            "the small decode fits, and still waits behind the big one"
        );
        drop(holder);
        assert_eq!(rx.recv().unwrap(), "big");
        assert_eq!(rx.recv().unwrap(), "small");
        big.join().unwrap();
        small.join().unwrap();
    }

    /// `image` as it shows upright.
    fn upright(image: &LinearImage, orientation: Orientation) -> LinearImage {
        let (w, h) = (image.width as usize, image.height as usize);
        let (dw, dh) = if orientation.transposes() {
            (h, w)
        } else {
            (w, h)
        };
        let pixels = (0..dh)
            .flat_map(|y| (0..dw).map(move |x| (x, y)))
            .map(|(x, y)| {
                let (sx, sy) = orientation.stored_at(x, y, w, h);
                image.pixels[sy * w + sx]
            })
            .collect();
        image.with_pixels(dim_u32(dw), dim_u32(dh), pixels).unwrap()
    }

    #[test]
    fn a_region_of_a_bayer_raw_matches_its_full_develop_inside() {
        for name in ["DSC00294.ARW", "IMG_4103.DNG"] {
            let path = fixture(name);
            let full = decode(&path).unwrap();
            let shown = upright(&full.image, full.exif.orientation);
            let regions = [
                (1001, 777, 640, 480),
                (0, 0, 300, 200),
                (2000, 3000, 100, 40),
            ];
            for (x, y, width, height) in regions {
                let region = Region {
                    x,
                    y,
                    width,
                    height,
                };
                let part = decode_extent(&path, Extent::Region(region)).unwrap();
                assert_eq!(
                    part.exif, full.exif,
                    "{name}: the full size is still reported"
                );
                assert_eq!(part.image.referred, full.image.referred);
                let part = upright(&part.image, full.exif.orientation);
                assert_eq!((part.width, part.height), (width, height), "{name}");
                let inner = Region {
                    x: 4,
                    y: 4,
                    width: width - 8,
                    height: height - 8,
                };
                let want = cut(&cut(&shown, region), inner);
                let worst = largest_difference(&cut(&part, inner), &want);
                assert!(worst < 1e-4, "{name} {region:?}: off by {worst}");
            }
        }
    }

    #[test]
    fn a_region_of_a_jpeg_is_that_part_of_it() {
        let path = fixture("IMG_4002.JPG");
        let full = decode(&path).unwrap();
        let orientation = full.exif.orientation;
        let region = Region {
            x: 100,
            y: 50,
            width: 64,
            height: 32,
        };
        let part = decode_extent(&path, Extent::Region(region)).unwrap();
        assert_eq!(
            upright(&part.image, orientation).pixels,
            cut(&upright(&full.image, orientation), region).pixels
        );
        assert_eq!(part.exif, full.exif);
    }

    #[test]
    fn a_todo_in_the_decoder_is_unimplemented_and_other_panics_are_crashes() {
        let path = Path::new("/photos/mono.DNG");
        // The payloads of `todo!()`, `unimplemented!()`, and `unimplemented!("..")`.
        let unimplemented: [fn() -> Result<(), DecodeError>; 3] = [
            || panic!("not yet implemented"),
            || panic!("not implemented"),
            || {
                panic!(
                    "not implemented: JPEG-XL bit-depth {} not supported yet",
                    12
                )
            },
        ];
        for read in unimplemented {
            match contain(path, read) {
                Err(e @ DecodeError::Unimplemented { .. }) => assert!(
                    e.to_string()
                        .starts_with("/photos/mono.DNG: the decoder does not read this kind"),
                    "{e}"
                ),
                other => panic!("{other:?}"),
            }
        }
        let crashed = contain(path, || -> Result<(), DecodeError> {
            let v: Vec<u8> = Vec::new();
            let _ = v[3];
            Ok(())
        });
        assert!(
            matches!(crashed, Err(DecodeError::Panicked { .. })),
            "{crashed:?}"
        );
    }

    const LOOPS: Option<&str> = Some("its IFD chain loops back on itself");

    fn ifd_chain_loops(reader: impl Read + Seek) -> bool {
        tiff_damage(reader) == LOOPS
    }

    #[test]
    fn a_chain_that_comes_back_on_itself_loops() {
        for big in [false, true] {
            for magic in [42, 85, 0x4f52, 0x5352] {
                let loops = |next: &[u32]| ifd_chain_loops(Cursor::new(chained(big, magic, next)));
                assert!(loops(&[8]), "an IFD naming itself, big {big} magic {magic}");
                assert!(loops(&[26, 44, 26]), "a later IFD naming an earlier one");
                assert!(!loops(&[26, 44, 0]), "a chain that ends");
                assert!(!loops(&[0]), "one IFD");
                assert!(!loops(&[26, 4000]), "a chain that runs off the file");
            }
        }
        assert!(!ifd_chain_loops(Cursor::new(chained(false, 43, &[8]))));
        assert!(!ifd_chain_loops(Cursor::new(b"GIF89a".to_vec())));
        for name in RAWS {
            let source = open_raw(&fixture(name)).unwrap();
            assert_eq!(tiff_damage(source.reader()), None, "{name}");
        }
    }

    /// A little-endian TIFF whose IFD0 holds one LONG entry `tag` of `count` values, each
    /// naming one small IFD after them.
    fn pointing(tag: u16, count: u32) -> Vec<u8> {
        let small = 26 + 4 * count;
        let mut out = b"II".to_vec();
        out.extend(42u16.to_le_bytes());
        out.extend(8u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(tag.to_le_bytes());
        out.extend(4u16.to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend(26u32.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        for _ in 0..count {
            out.extend(small.to_le_bytes());
        }
        out.extend(1u16.to_le_bytes());
        out.extend([0, 1, 3, 0, 1, 0, 0, 0, 64, 0, 0, 0]);
        out.extend(0u32.to_le_bytes());
        out
    }

    /// rawler would take the last entry, tag 8 of type 0, for the offset of the next IFD: 8,
    /// which is this one, for ever.
    #[test]
    fn a_chain_that_loops_through_an_entry_is_damage() {
        let entry = |tag: u16, kind: u16, count: u32, value: u32| {
            let mut out = [tag.to_le_bytes(), kind.to_le_bytes()].concat();
            out.extend([count.to_le_bytes(), value.to_le_bytes()].concat());
            out
        };
        let nowhere = entry(0x9000, 4, 2, u32::MAX);
        let past_the_end = entry(0x9000, 4, 2, 1 << 20);
        for unreadable in [
            [&nowhere; 5],
            [
                &past_the_end,
                &past_the_end,
                &nowhere,
                &past_the_end,
                &nowhere,
            ],
        ] {
            let mut file = b"II*\0\x08\0\0\0\x07\0".to_vec();
            file.extend(entry(0x0100, 4, 1, 64));
            unreadable.into_iter().for_each(|entry| file.extend(entry));
            file.extend(entry(8, 0, 0, 0));
            file.resize(4096, 0);
            assert_eq!(
                tiff_damage(Cursor::new(file)),
                Some("its IFDs hold entries that point nowhere")
            );
        }
    }

    #[test]
    fn a_small_file_cannot_ask_for_endless_ifds() {
        let chain = |ifds: u32| {
            let next: Vec<u32> = (1..ifds).map(|i| 8 + 18 * i).chain([0]).collect();
            chained(false, 42, &next)
        };
        let most = MOST_IFDS as u32;
        assert_eq!(tiff_damage(Cursor::new(chain(most))), None);
        assert_eq!(
            tiff_damage(Cursor::new(chain(most + 1))),
            Some("it has more IFDs than any camera writes")
        );
        // Four IFDs in the chain that each name 64 more, all of them the same one.
        let mut crowded = b"II*\0\x08\0\0\0".to_vec();
        let (chain_end, small) = (80_u32, 80_u32 + 256);
        for i in 1..=4_u32 {
            crowded.extend([1, 0, 0x4A, 0x01, 4, 0, 64, 0, 0, 0]);
            crowded.extend(chain_end.to_le_bytes());
            crowded.extend(if i < 4 { 8 + 18 * i } else { 0 }.to_le_bytes());
        }
        (0..64).for_each(|_| crowded.extend(small.to_le_bytes()));
        crowded.resize(4096, 0);
        assert_eq!(
            tiff_damage(Cursor::new(crowded)),
            Some("it has more IFDs than any camera writes")
        );
    }

    #[test]
    fn a_pointer_to_thousands_of_sub_ifds_is_damage() {
        for tag in SUB_IFD_TAGS.into_iter().filter(|&t| t != 0x8773) {
            assert_eq!(
                tiff_damage(Cursor::new(pointing(tag, MAX_SUB_IFDS))),
                None,
                "{tag:#x}"
            );
            assert_eq!(
                tiff_damage(Cursor::new(pointing(tag, MAX_SUB_IFDS + 1))),
                Some("its IFDs point to more sub-IFDs than any camera writes"),
                "{tag:#x}"
            );
        }
        assert_eq!(
            tiff_damage(Cursor::new(pointing(0x0100, 40_000))),
            None,
            "a long array under another tag names no IFDs"
        );
    }

    /// A profile as an ICC writer lays one out: size, then the signature at 36, then tables.
    fn icc_profile(len: u32) -> Vec<u8> {
        let mut state = len | 1;
        let mut profile: Vec<u8> = (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        profile[..4].copy_from_slice(&len.to_be_bytes());
        profile[36..40].copy_from_slice(b"acsp");
        profile
    }

    /// `tiff` with an InterColorProfile entry added to IFD0, as exiftool leaves one: the IFD
    /// moves to the end of the file, the profile after it, and the header names the new IFD.
    fn with_icc(mut tiff: Vec<u8>, profile: &[u8]) -> Vec<u8> {
        let big = &tiff[..2] == b"MM";
        let u16_at = |t: &[u8], at: usize| {
            let b = [t[at], t[at + 1]];
            if big {
                u16::from_be_bytes(b)
            } else {
                u16::from_le_bytes(b)
            }
        };
        let u32_at = |t: &[u8], at: usize| {
            let b = [t[at], t[at + 1], t[at + 2], t[at + 3]];
            if big {
                u32::from_be_bytes(b)
            } else {
                u32::from_le_bytes(b)
            }
        };
        let bytes16 = |v: u16| {
            if big {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let bytes32 = |v: u32| {
            if big {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };

        let ifd0 = u32_at(&tiff, 4) as usize;
        let count = usize::from(u16_at(&tiff, ifd0));
        let table = &tiff[ifd0 + 2..ifd0 + 2 + 12 * count];
        let mut entries: Vec<[u8; 12]> = table.as_chunks::<12>().0.to_vec();
        let next = u32_at(&tiff, ifd0 + 2 + 12 * count);
        tiff.resize(tiff.len().next_multiple_of(2), 0);
        let moved = tiff.len();
        let value_at = moved + 2 + 12 * (count + 1) + 4;
        let mut entry = [0; 12];
        entry[..2].copy_from_slice(&bytes16(0x8773));
        entry[2..4].copy_from_slice(&bytes16(7));
        entry[4..8].copy_from_slice(&bytes32(profile.len() as u32));
        entry[8..12].copy_from_slice(&bytes32(value_at as u32));
        let place = entries.partition_point(|e| {
            let tag = [e[0], e[1]];
            (if big {
                u16::from_be_bytes(tag)
            } else {
                u16::from_le_bytes(tag)
            }) < 0x8773
        });
        entries.insert(place, entry);
        tiff.extend(bytes16(count as u16 + 1));
        tiff.extend(entries.as_flattened());
        tiff.extend(bytes32(next));
        tiff.extend(profile);
        tiff[4..8].copy_from_slice(&bytes32(moved as u32));
        tiff
    }

    #[test]
    fn a_raw_with_an_embedded_icc_profile_reads() {
        let dir = std::env::temp_dir().join(format!("crema-io-icc-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in RAWS {
            for len in [3144, 0x1_0000, 557_168, 3 << 20] {
                let path = dir.join(name);
                let tiff = fs::read(fixture(name)).unwrap();
                fs::write(&path, with_icc(tiff, &icc_profile(len))).unwrap();

                let source = open_raw(&path).unwrap();
                assert_eq!(tiff_damage(source.reader()), None, "{name} {len}");
                assert!(raw_decoder(&path, &source).is_ok(), "{name} {len}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_pointer_of_bytes_counts_bytes_not_sub_ifds() {
        for tag in SUB_IFD_TAGS {
            let mut tiff = pointing(tag, 1);
            tiff[12] = 7;
            tiff.resize(40_000, 0);
            tiff[14..18].copy_from_slice(&(MAX_SUB_IFDS * 500).to_le_bytes());
            tiff[18..22].copy_from_slice(&30u32.to_le_bytes());
            assert_eq!(tiff_damage(Cursor::new(tiff)), None, "{tag:#x}");
        }
    }

    #[test]
    fn a_blob_rawler_reads_as_an_ifd_is_charged_for_what_rawler_keeps() {
        let blob = |misses: u32| {
            let mut out = b"II".to_vec();
            out.extend(42u16.to_le_bytes());
            out.extend(8u32.to_le_bytes());
            out.extend(1u16.to_le_bytes());
            out.extend(0x8773u16.to_le_bytes());
            out.extend(7u16.to_le_bytes());
            out.extend(900u32.to_le_bytes());
            out.extend(26u32.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend((misses as u16 + 3).to_le_bytes());
            let entry = |count: u32, at: u32| {
                let mut e = vec![0x0F, 0x01, 1, 0];
                e.extend(count.to_le_bytes());
                e.extend(at.to_le_bytes());
                e
            };
            for _ in 0..misses {
                out.extend(entry(u32::MAX, 50));
            }
            for _ in 0..3 {
                out.extend(entry(900, 50));
            }
            out.resize(1000, 0);
            out
        };
        let too_much = Some("its IFDs claim more data than the file holds");
        assert_eq!(tiff_damage(Cursor::new(blob(0))), too_much);
        assert_eq!(tiff_damage(Cursor::new(blob(4))), too_much);
        assert_eq!(
            tiff_damage(Cursor::new(blob(5))),
            None,
            "rawler stops at five misses in a row and never reaches the rest"
        );
    }

    #[test]
    fn a_jpeg_ends_at_its_end_of_image_marker() {
        let whole = fs::read(fixture("IMG_4002.JPG")).unwrap();
        assert!(!jpeg_ends_early(&whole));
        for keep in [whole.len() - 1, whole.len() / 2, 1000, 3, 2] {
            assert!(jpeg_ends_early(&whole[..keep]), "first {keep} bytes");
        }
        assert!(!jpeg_ends_early(b"not a jpeg"));

        let mut trailed = whole.clone();
        trailed.extend([0; 4096]);
        assert!(!jpeg_ends_early(&trailed), "padding past the end is fine");

        let scan = [
            0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0xFF, 0xD9, 0xFF, 0xDA, 0, 2, 7, 0xFF, 0, 8, 0xFF, 0xD3,
            9,
        ];
        assert!(
            jpeg_ends_early(&scan),
            "a marker inside a segment, stuffing, and a restart are not the end"
        );
        assert!(!jpeg_ends_early(&[&scan[..], &[0xFF, 0xFF, 0xD9]].concat()));
    }

    /// The fixture cut through its picture data.
    fn cut_short(name: &str, keep: f64, dir: &Path) -> PathBuf {
        let whole = fs::read(fixture(name)).unwrap();
        let path = dir.join(name);
        fs::write(&path, &whole[..(whole.len() as f64 * keep) as usize]).unwrap();
        path
    }

    #[test]
    fn a_raw_cut_short_says_so_without_decoding() {
        let dir = std::env::temp_dir().join(format!("crema-io-cut-short-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for name in RAWS {
            assert_eq!(raw_cut_short(&fixture(name)), None, "{name}");
        }
        for name in RAWS {
            let path = cut_short(name, 0.5, &dir);
            assert_eq!(
                raw_cut_short(&path),
                Some("the file ends before its picture data does"),
                "{name}"
            );
            assert!(
                matches!(decode(&path), Err(DecodeError::Damaged { .. })),
                "{name}"
            );
        }
        assert_eq!(raw_cut_short(&fixture("IMG_4002.JPG")), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn entries_claiming_more_than_twice_the_file_are_damage() {
        let claiming = |count: u32| {
            let mut out = b"II".to_vec();
            out.extend(42u16.to_le_bytes());
            out.extend(8u32.to_le_bytes());
            out.extend(1u16.to_le_bytes());
            out.extend([0x0F, 0x01, 1, 0]);
            out.extend(count.to_le_bytes());
            out.extend(26u32.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.resize(1000, 0);
            out
        };
        assert_eq!(tiff_damage(Cursor::new(claiming(2000))), None);
        assert_eq!(
            tiff_damage(Cursor::new(claiming(2001))),
            Some("its IFDs claim more data than the file holds")
        );
        assert_eq!(
            tiff_damage(Cursor::new(claiming(u32::MAX))),
            Some("its IFDs claim more data than the file holds"),
            "a count no file could hold"
        );
    }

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

    #[test]
    fn an_arw_preview_comes_from_the_head_alone() {
        let arw = fixture("DSC00294.ARW");
        let whole = embedded_preview_with(&GATE, &arw, 0).unwrap().unwrap();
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
        let whole = embedded_preview_with(&GATE, &arw, 0).unwrap().unwrap();
        for len in [64 << 10, 1 << 20] {
            assert_eq!(
                embedded_preview_with(&GATE, &arw, len).unwrap().as_ref(),
                Some(&whole),
                "{len}"
            );
        }
    }

    #[test]
    fn a_rotated_raw_without_a_preview_still_reports_none() {
        let orf = fixture("P8020007.ORF");
        assert_eq!(embedded_preview(&orf).unwrap(), None);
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
            let whole = embedded_preview_with(&GATE, &path, 0);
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

    const RAWS: [&str; 5] = [
        "DSC00294.ARW",
        "P8020007.ORF",
        "P8050110.ORF",
        "IMG_4095.DNG",
        "IMG_4103.DNG",
    ];

    /// The mean absolute difference of `full` and `half`, relative to `full`'s mean, after
    /// averaging the same blocks of the sensor: `2k`×`2k` of `full`, `k`×`k` of `half`.
    fn block_difference(full: &LinearImage, half: &LinearImage) -> f32 {
        let k = half.width.max(half.height).div_ceil(128);
        let (full, half) = (box_downsample(full, 2 * k), box_downsample(half, k));
        assert_eq!((full.width, full.height), (half.width, half.height));
        let (mut diff, mut total) = (0.0, 0.0);
        for (f, h) in full.pixels.iter().zip(&half.pixels) {
            for c in 0..3 {
                diff += (f[c] - h[c]).abs();
                total += f[c];
            }
        }
        diff / total
    }

    #[test]
    fn a_half_size_develop_matches_the_full_develop_block_for_block() {
        for name in RAWS {
            let path = fixture(name);
            let full = decode(&path).unwrap();
            let (w, h) = (full.image.width, full.image.height);
            let quarter = u64::from(w.div_ceil(2)) * u64::from(h.div_ceil(2));
            let half = decode_extent(&path, pixels(quarter)).unwrap();
            assert_eq!(
                (half.image.width, half.image.height),
                (full.image.width / 2, full.image.height / 2),
                "{name}"
            );
            assert_eq!(half.image.referred, full.image.referred, "{name}");
            assert_eq!(
                half.exif, full.exif,
                "{name}: the full size is still reported"
            );
            let difference = block_difference(&full.image, &half.image);
            assert!(difference < 0.01, "{name}: {difference}");
        }
    }

    #[test]
    fn a_raw_whose_half_size_falls_short_is_developed_in_full() {
        let path = fixture("IMG_4095.DNG");
        let full = decode(&path).unwrap();
        let whole = decode_extent(&path, Extent::LongEdge(10_000)).unwrap();
        assert_eq!(whole.image.pixels, full.image.pixels);
        let scaled = decode_extent(&path, Extent::LongEdge(2017)).unwrap();
        assert_eq!((scaled.image.width, scaled.image.height), (2016, 1512));
        assert_eq!(
            scaled.image.pixels,
            box_downsample(&full.image, 2).pixels,
            "developed in full, then shrunk"
        );
    }

    #[test]
    fn an_iphone_dng_carries_its_lens_shading_as_a_gain_map() {
        for name in ["IMG_4095.DNG", "IMG_4103.DNG"] {
            let path = fixture(name);
            let source = open_raw(&path).unwrap();
            let decoder = rawler::get_decoder(&source).unwrap();
            let found = shading_opcodes(decoder.as_ref());
            assert!(
                matches!(found[..], [(Stage::Demosaiced, Shading::Gain(_))]),
                "{name}: {found:?}"
            );
        }
        let source = open_raw(&fixture("DSC00294.ARW")).unwrap();
        let decoder = rawler::get_decoder(&source).unwrap();
        assert!(
            shading_opcodes(decoder.as_ref()).is_empty(),
            "an ARW has none"
        );
    }

    #[test]
    fn only_apple_renders_away_from_the_base_look() {
        assert_eq!(maker_rendering_ev(Some("Apple")), -0.9);
        for make in [
            None,
            Some("SONY"),
            Some("LEICA CAMERA AG"),
            Some("OM Digital Solutions"),
        ] {
            assert_eq!(maker_rendering_ev(make), 0.0, "{make:?}");
        }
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

    #[test]
    fn box_downsample_keeps_rows_in_order_across_threads() {
        let (width, height) = (5_u32, 1_000_u32);
        let pixels = (0..width * height)
            .map(|i| [(i / width) as f32; 3])
            .collect();
        let src = LinearImage::new(width, height, pixels).unwrap();
        let half = box_downsample(&src, 2);
        assert_eq!((half.width, half.height), (3, 500));
        for (row, line) in half.pixels.chunks(3).enumerate() {
            assert_eq!(line, [[row as f32 * 2.0 + 0.5; 3]; 3]);
        }
    }

    #[test]
    fn box_downsample_of_an_image_with_no_columns_is_empty() {
        let src = LinearImage::new(0, 4, Vec::new()).unwrap();
        let half = box_downsample(&src, 2);
        assert_eq!((half.width, half.height), (0, 2));
        assert!(half.pixels.is_empty());
    }

    #[test]
    fn linear_tables_read_every_pixel_in_place_and_in_order() {
        let tables =
            [1.0, 2.0, 3.0].map(|scale| (0..=u16::MAX).map(|v| f32::from(v) * scale).collect());
        let pixels: Vec<u16> = (0..3_000).collect();
        let image = image::ImageBuffer::from_raw(10, 100, pixels.clone()).unwrap();
        let image = DynamicImage::ImageRgb16(image);
        let linear = through_tables(image, &tables);
        assert_eq!((linear.width, linear.height), (10, 100));
        for (seen, wanted) in linear.pixels.iter().zip(pixels.chunks(3)) {
            let scaled = [0, 1, 2].map(|c| f32::from(wanted[c]) * (c + 1) as f32);
            assert_eq!(*seen, scaled);
        }
    }
}
