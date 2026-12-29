//! Bounded image input, strict JPEG checks and decoding of display-referred formats.

use super::{
    DecodeError, Decoded, Extent, Permit, Preview,
    budget::{GATE, Gate, MOST_PIXELS, TOO_LARGE},
    checks::jpeg_ends_early,
    colour::{make_finite, to_linear_image, to_srgb8},
    contain, stored_extent,
};
use crate::embedded;
use crate::exif::{self, ExifSummary};
use crate::heic;
use crate::icc::{self, Conversion};
use crate::lens::Parts;
use crate::tiff::Tiff;
use crate::untrusted::{open_regular, read_all};
use crema_core::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Seek};
use std::path::Path;

pub(super) fn decode_encoded(
    path: &Path,
    extent: Extent,
) -> Result<(Decoded, Permit), DecodeError> {
    let file = Encoded::open(path)?;
    let damage = file.damage();
    with_encoded(path, &file, damage, |decoded, colour, summary| {
        let dimensions = (decoded.width(), decoded.height());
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
        with_encoded(path, &file, None, |mut decoded, colour, summary| {
            let mut orientation = summary.orientation;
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

/// An iPhone DNG stores its preview in IFD0. The RAW decoder looks only in SubIFDs.
pub(super) fn ifd0_preview(path: &Path) -> Result<Option<Preview>, DecodeError> {
    let io_error = |source| DecodeError::Io {
        path: path.to_path_buf(),
        source,
    };
    let Some((jpeg, orientation)) = embedded::ifd0_jpeg(path).map_err(io_error)? else {
        return Ok(None);
    };
    let reader = ImageReader::with_format(io::Cursor::new(&jpeg), ImageFormat::Jpeg);
    let mut decoder = sized_decoder(path, reader)?;
    let colour = conversion(None, &mut decoder).unwrap_or_default();
    let image = strict_jpeg(path, &jpeg, decoder)?;
    Ok(Some(Preview {
        image: to_srgb8(image, &colour),
        orientation: Orientation::from_exif(orientation),
    }))
}

/// The most bytes an encoded picture may decode to: `MOST_PIXELS` of 16-bit RGB.
const MOST_DECODED_BYTES: u64 = MOST_PIXELS * 6;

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

    fn exif(&self, path: &Path) -> exif::EncodedExif {
        self.reader()
            .ok()
            .and_then(|reader| exif::encoded_exif(path, reader).ok())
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
    contain(path, || {
        let file = Encoded::open(path)?;
        let _header = match file.format {
            ImageFormat::Png => Some(INPUTS.admit(METADATA_ROOM)),
            ImageFormat::Tiff => Some(GATE.admit(TIFF_TABLES)),
            _ => None,
        };
        Ok(file.decoder(path)?.dimensions())
    })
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
    use_image: impl FnOnce(DynamicImage, Conversion, ExifSummary) -> Result<T, DecodeError>,
) -> Result<(T, Permit), DecodeError> {
    let (mut decoder, permit, profile) = if file.format == ImageFormat::Tiff {
        let mut input = file
            .reader()
            .and_then(|reader| tiff_input(reader, file.len))
            .map_err(|source| DecodeError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        let decoder = file.decoder(path)?;
        input.check(path, &decoder, file.len)?;
        (decoder, input.permit, input.profile)
    } else {
        // JPEG is already buffered. PNG inflates its profile on open and
        // keeps it while giving us a copy.
        let png = file.format == ImageFormat::Png;
        let _header = png.then(|| INPUTS.admit(METADATA_ROOM));
        let decoder = file.decoder(path)?;
        let metadata = if png { 2 * METADATA_ROOM } else { 0 };
        let permit = GATE.admit(decode_cost(file.len, &decoder, metadata));
        (decoder, permit, None)
    };
    let samples = decoder.color_type();
    let colour = conversion(profile, &mut decoder);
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
    let exif = file.exif(path);
    let colour = match colour {
        Some(icc) => icc,
        None if exif.adobe_rgb => Conversion::adobe_rgb(eight_bit(samples)),
        None => Conversion::default(),
    };
    use_image(image, colour, exif.summary).map(|result| (result, permit))
}

/// Cache hits have their own bounded lane so a large RAW cannot stall the grid.
pub fn cached_jpeg(path: &Path, bytes: &[u8], edge: u32) -> Option<RgbImage> {
    static CACHE: Gate = Gate::new(64 << 20);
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
    let _permit = CACHE.admit(cost);
    cached_image(path, bytes, edge, ImageFormat::Jpeg)
}

/// Unscaled RGB samples from a bounded, lossless lookcheck reference.
pub fn cached_png(path: &Path, bytes: &[u8], edge: u32) -> Option<RgbImage> {
    let cost = u64::from(edge)
        .pow(2)
        .saturating_mul(ENCODED_BYTES_PER_PIXEL + 8)
        .saturating_add(bytes.len() as u64)
        .saturating_add(METADATA_ROOM);
    let _permit = GATE.admit(cost);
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

fn image_error(path: &Path, source: image::ImageError) -> DecodeError {
    DecodeError::Image {
        path: path.to_path_buf(),
        source,
    }
}

fn decode_cost(len: u64, decoder: &impl ImageDecoder, metadata: u64) -> u64 {
    let (w, h) = decoder.dimensions();
    encoded_cost(
        len,
        u64::from(w) * u64::from(h),
        decoder.total_bytes(),
        metadata,
    )
}

fn encoded_cost(len: u64, pixels: u64, decoded: u64, metadata: u64) -> u64 {
    (decoded + pixels * ENCODED_BYTES_PER_PIXEL + metadata)
        .saturating_add(len.saturating_mul(ENCODED_BYTES_PER_FILE_BYTE))
}

// TIFF builds strip and tile tables before we can change its default limit.
const TIFF_TABLES: u64 = 256 << 20;

struct TiffInput {
    dimensions: Option<(u32, u32)>,
    permit: Permit,
    profile: Option<Vec<u8>>,
}

impl TiffInput {
    fn check(
        &mut self,
        path: &Path,
        decoder: &impl ImageDecoder,
        len: u64,
    ) -> Result<(), DecodeError> {
        if self
            .dimensions
            .is_some_and(|size| size != decoder.dimensions())
        {
            return Err(DecodeError::Damaged {
                path: path.to_owned(),
                reason: "the TIFF dimensions disagree",
            });
        }
        self.permit
            .shrink_to(decode_cost(len, decoder, TIFF_TABLES));
        Ok(())
    }
}

/// Reserve for four float channels before opening the decoder. BigTIFF and
/// unrecognized headers start alone until the decoder can price them.
fn tiff_input(file: impl Read + Seek, len: u64) -> io::Result<TiffInput> {
    const ICC_TAG: u16 = 34675;
    let Some(mut tiff) = Tiff::open(file)? else {
        return Ok(TiffInput {
            dimensions: None,
            permit: GATE.admit(u64::MAX),
            profile: None,
        });
    };
    let (entries, _) = tiff.entries(tiff.ifd0())?;
    let mut dimension = |tag| match entries.iter().find(|e| e.tag == tag && e.count == 1) {
        Some(entry) => tiff.number(entry),
        None => Ok(None),
    };
    let dimensions = dimension(256)?.zip(dimension(257)?);
    let pixels = dimensions
        .map_or(MOST_PIXELS, |(w, h)| u64::from(w) * u64::from(h))
        .min(MOST_PIXELS);
    let permit = GATE.admit(encoded_cost(len, pixels, pixels * 16, TIFF_TABLES));
    // The decoder drops profiles that are large compared with the picture.
    let profile = entries.iter().find(|entry| {
        entry.tag == ICC_TAG
            && matches!(entry.kind, 1 | 7)
            && u64::from(entry.count) <= METADATA_ROOM
    });
    let profile = profile.map_or(Ok(None), |entry| tiff.value(entry))?;
    Ok(TiffInput {
        dimensions,
        permit,
        profile,
    })
}

fn eight_bit(samples: image::ColorType) -> bool {
    use image::ColorType::{L8, La8, Rgb8, Rgba8};
    matches!(samples, L8 | La8 | Rgb8 | Rgba8)
}

/// Only an absent ICC profile leaves the colour space up to EXIF.
fn conversion(profile: Option<Vec<u8>>, decoder: &mut impl ImageDecoder) -> Option<Conversion> {
    let profile = match profile {
        Some(bytes) => bytes,
        None => match decoder.icc_profile() {
            Ok(bytes) => bytes?,
            Err(_) => return Some(Conversion::default()),
        },
    };
    let read = if eight_bit(decoder.color_type()) {
        icc::read_8
    } else {
        icc::read
    };
    Some(read(&profile).unwrap_or_default())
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
static INPUTS: Gate = Gate::new(INPUT_BUDGET);

pub(crate) struct BufferedInput {
    pub(crate) bytes: Vec<u8>,
    _permit: Permit,
}

impl BufferedInput {
    fn read(file: fs::File, len: u64, copies: u64) -> io::Result<Self> {
        let limit = len.min(MOST_WHOLE_BYTES);
        let permit = INPUTS.admit(limit * copies);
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

pub(super) fn decode_heic(path: &Path, extent: Extent) -> Result<(Decoded, Permit), DecodeError> {
    let input = read_whole(path)?;
    let bytes = input.bytes.as_slice();
    let plan = heic::plan(bytes).map_err(|e| heic_error(path, e))?;
    let cost = plan
        .coded_pixels
        .saturating_mul(HEIC_BYTES_PER_PIXEL)
        .saturating_add(bytes.len() as u64 * HEIC_BYTES_PER_FILE_BYTE);
    let permit = GATE.admit(cost);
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

#[cfg(test)]
mod tests;
