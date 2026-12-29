use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, Cursor, Seek, SeekFrom, Write};
use std::num::NonZeroU16;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use image::codecs::jpeg::{JpegEncoder, PixelDensity};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};

use crema_core::{CameraInfo, CaptureTime, ExposureInfo, KeywordPath, Rating, is_invisible};
use exif::{Context, Field, In, Rational, SRational, Tag, Value};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::embedded::{JPEG_XMP_SIGNATURE, PNG_XMP_KEYWORD};
use crate::exif::{Coordinate, Fraction, Gps};
use crate::icc::SRGB;
use crate::xmp::{Descriptive, escape_text, keyword_bags};
use crate::{ExportTemp, FileStamp};

/// TIFF tag 700, which holds an XMP packet as bytes.
const TIFF_XMP: Tag = Tag(Context::Tiff, 700);

/// TIFF tag 34675, InterColorProfile.
const ICC_PROFILE: Tag = Tag(Context::Tiff, 34675);

/// A rendered image, sRGB-encoded, 16 bits per channel, interleaved RGB.
#[derive(Clone, Debug, PartialEq)]
pub struct Rgb16Image {
    width: u32,
    height: u32,
    samples: Vec<u16>,
}

impl Rgb16Image {
    /// `None` unless both sides are at least 1 and `samples.len() == width * height * 3`.
    pub fn new(width: u32, height: u32, samples: Vec<u16>) -> Option<Rgb16Image> {
        let expected =
            usize::try_from((u64::from(width) * u64::from(height)).checked_mul(3)?).ok()?;
        (width > 0 && height > 0 && samples.len() == expected).then_some(Rgb16Image {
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

    pub fn into_samples(self) -> Vec<u16> {
        self.samples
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

/// Print resolution in dots per inch, from 10 to 4800: macOS reads a JPEG's or PNG's density
/// outside that range as 72.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct Dpi(NonZeroU16);

impl Dpi {
    /// The choices the export sheet offers.
    pub const PRESETS: [Dpi; 6] = [
        Dpi::preset(72),
        Dpi::preset(96),
        Dpi::preset(150),
        Dpi::preset(240),
        Dpi::preset(300),
        Dpi::preset(360),
    ];

    const fn preset(dpi: u16) -> Dpi {
        Dpi(NonZeroU16::new(dpi).expect("a preset is positive"))
    }

    pub const MIN: u16 = 10;
    pub const MAX: u16 = 4800;

    pub fn new(dpi: u16) -> Option<Dpi> {
        NonZeroU16::new(dpi)
            .filter(|_| (Dpi::MIN..=Dpi::MAX).contains(&dpi))
            .map(Dpi)
    }

    pub fn get(self) -> u16 {
        self.0.get()
    }

    /// PNG's `pHYs` unit, rounded to the nearest whole pixel per metre.
    pub fn pixels_per_metre(self) -> u32 {
        (f64::from(self.get()) / 0.0254).round() as u32
    }
}

impl Default for Dpi {
    fn default() -> Dpi {
        Dpi::preset(300)
    }
}

impl fmt::Display for Dpi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} dpi", self.get())
    }
}

impl TryFrom<u16> for Dpi {
    type Error = String;

    fn try_from(dpi: u16) -> Result<Dpi, String> {
        Dpi::new(dpi).ok_or_else(|| format!("DPI is {} to {}, not {dpi}", Dpi::MIN, Dpi::MAX))
    }
}

impl From<Dpi> for u16 {
    fn from(dpi: Dpi) -> u16 {
        dpi.get()
    }
}

/// A copyright notice: trimmed, one line, and short enough for any container's metadata.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Copyright(String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CopyrightError {
    #[error("the copyright is empty")]
    Blank,
    #[error("the copyright must be one line")]
    Control,
    #[error("the copyright holds an invisible character, U+{:04X}", u32::from(*.0))]
    Invisible(char),
    #[error("the copyright is longer than {} bytes", Copyright::MAX_BYTES)]
    TooLong,
}

impl Copyright {
    pub const MAX_BYTES: usize = 1024;

    pub fn new(text: &str) -> Result<Copyright, CopyrightError> {
        let text = text.trim();
        if text.is_empty() {
            Err(CopyrightError::Blank)
        } else if text
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            Err(CopyrightError::Control)
        } else if let Some(c) = text.chars().find(|&c| is_invisible(c)) {
            Err(CopyrightError::Invisible(c))
        } else if text.len() > Copyright::MAX_BYTES {
            Err(CopyrightError::TooLong)
        } else {
            Ok(Copyright(text.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Copyright {
    type Error = CopyrightError;

    fn try_from(text: String) -> Result<Copyright, CopyrightError> {
        Copyright::new(&text)
    }
}

impl From<Copyright> for String {
    fn from(copyright: Copyright) -> String {
        copyright.0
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
    #[error("could not write: {0}")]
    Write(#[from] io::Error),
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    /// A JPEG holds XMP in one APP1 segment of at most 64 KB.
    #[error(
        "the keywords make an XMP packet of {bytes} bytes, more than a JPEG holds; export as \
         TIFF or PNG to keep them, or strip metadata"
    )]
    XmpTooLarge { bytes: usize },
}

/// What an export keeps of its source's metadata: the camera, exposure, capture time, and
/// location as EXIF, and the rating and keywords as an XMP packet. Orientation is not kept, because the
/// pixels are already upright.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeptMetadata {
    pub camera: Option<CameraInfo>,
    pub exposure: Option<ExposureInfo>,
    pub captured: Option<CaptureTime>,
    pub gps: Option<Gps>,
    pub rating: Rating,
    pub keywords: BTreeSet<KeywordPath>,
    pub descriptive: Descriptive,
}

/// Everything an export says about itself besides its pixels. The resolution is always
/// written, in the container's own field (JFIF density, PNG `pHYs`, TIFF tags) and in EXIF
/// whenever there is EXIF. A copyright is written to EXIF and XMP whether or not the
/// source's metadata is kept.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tags<'a> {
    pub dpi: Dpi,
    pub copyright: Option<&'a Copyright>,
    pub kept: Option<&'a KeptMetadata>,
}

/// Encodes `img` with `tags`. Pixels are written as given: resizing and the transfer curve
/// are the pipeline's job.
pub fn encode(img: &Rgb16Image, format: ExportFormat, tags: &Tags) -> Result<Vec<u8>, ExportError> {
    let mut encoded = Vec::new();
    encode_to(&mut encoded, img, format, tags)?;
    Ok(encoded)
}

/// Streams encoded bytes into `out`, inserting metadata as the encoder writes its header.
pub fn encode_to(
    out: &mut impl Write,
    img: &Rgb16Image,
    format: ExportFormat,
    tags: &Tags,
) -> Result<(), ExportError> {
    let mut fields = exif_fields(tags, format, img.width, img.height);
    let packet = xmp_packet(tags);
    let quality = match format {
        ExportFormat::Tiff16 => return tiff(out, img, tags.dpi, fields, packet.as_deref()),
        ExportFormat::Jpeg(quality) => Some(quality),
        ExportFormat::Png => None,
    };
    let exif = if fields.is_empty() {
        None
    } else {
        fields.extend(resolution_fields(tags.dpi));
        Some(exif_blob(&fields)?)
    };
    let mut extra = Vec::new();
    if quality.is_some() {
        if let Some(packet) = packet {
            let length =
                u16::try_from(JPEG_XMP_SIGNATURE.len() + packet.len() + 2).map_err(|_| {
                    ExportError::XmpTooLarge {
                        bytes: packet.len(),
                    }
                })?;
            extra.extend_from_slice(&[0xff, 0xe1]);
            extra.extend_from_slice(&length.to_be_bytes());
            extra.extend_from_slice(JPEG_XMP_SIGNATURE);
            extra.extend_from_slice(packet.as_bytes());
        }
    } else {
        if let Some(packet) = packet {
            // Compression flag and method, then an empty language and translated keyword.
            let itxt = [PNG_XMP_KEYWORD, &[0, 0, 0, 0], packet.as_bytes()].concat();
            png_chunk(&mut extra, b"iTXt", &itxt);
        }
        let ppm = tags.dpi.pixels_per_metre().to_be_bytes();
        png_chunk(&mut extra, b"pHYs", &[&ppm[..], &ppm[..], &[1]].concat());
    }
    let mut stream = Header {
        out: io::BufWriter::new(out),
        jpeg: quality.is_some(),
        prefix: Vec::new(),
        extra,
    };
    let pixels = img.to_rgb8();
    if let Some(quality) = quality {
        let mut encoder = JpegEncoder::new_with_quality(&mut stream, quality.get());
        encoder.set_pixel_density(PixelDensity::dpi(tags.dpi.get()));
        encoder
            .set_icc_profile(SRGB.clone())
            .expect("the JPEG encoder takes a profile");
        if let Some(exif) = exif {
            encoder
                .set_exif_metadata(exif)
                .expect("the JPEG encoder takes EXIF");
        }
        encoder.write_image(&pixels, img.width, img.height, ExtendedColorType::Rgb8)?;
    } else {
        let mut encoder = PngEncoder::new(&mut stream);
        encoder
            .set_icc_profile(SRGB.clone())
            .expect("the PNG encoder takes a profile");
        if let Some(exif) = exif {
            encoder
                .set_exif_metadata(exif)
                .expect("the PNG encoder takes EXIF");
        }
        encoder.write_image(&pixels, img.width, img.height, ExtendedColorType::Rgb8)?;
    }
    if !stream.extra.is_empty() {
        return Err(io::Error::other("the encoder did not finish its header").into());
    }
    stream.flush()?;
    Ok(())
}

/// Early rejection only. Publication must still be exclusive.
pub fn ensure_destination_free(dest: &Path) -> Result<(), ExportError> {
    let source = match std::fs::symlink_metadata(dest) {
        Ok(_) => io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the destination already exists",
        ),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => e,
    };
    Err(ExportError::Io {
        path: dest.to_path_buf(),
        source,
    })
}

/// Encodes `img` at `dest`, refusing any existing file or symlink.
pub fn export(
    img: &Rgb16Image,
    format: ExportFormat,
    tags: &Tags,
    dest: &Path,
) -> Result<(), ExportError> {
    ensure_destination_free(dest)?;
    let error = |source| ExportError::Io {
        path: dest.to_path_buf(),
        source,
    };
    let dir = dest.parent().unwrap_or(Path::new("."));
    let mut temp = ExportTemp::new(dir).map_err(error)?;
    encode_to(&mut temp, img, format, tags)?;
    temp.publish(dest).map_err(error)
}

/// Publishes a completed temporary file without replacing a destination. Filesystems
/// without hard links stream into an exclusively created file, which can remain partial
/// if writing fails or the process stops. No failure removes the destination path.
pub fn publish_new(temp: &Path, dest: &Path) -> io::Result<()> {
    let source = crate::open_regular(temp)?;
    source.sync_all()?;
    publish_synced(temp, &source, FileStamp::of_file(&source)?, dest)
}

pub(crate) fn publish_synced(
    temp: &Path,
    mut source: &std::fs::File,
    stamp: FileStamp,
    dest: &Path,
) -> io::Result<()> {
    let dir = dest
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let directory = crate::open_directory(dir)?;
    let published = |error| {
        io::Error::other(format!(
            "{} was published but could not be synced: {error}",
            dest.display()
        ))
    };
    let entry = temp.symlink_metadata()?;
    if entry.nlink() != 1 || FileStamp::from_metadata(entry)? != stamp {
        return Err(io::Error::other(
            "the temporary export changed after encoding",
        ));
    }
    match std::fs::hard_link(temp, dest) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
        Err(_) => {
            source.rewind()?;
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dest)?;
            io::copy(&mut source, &mut output).map_err(|error| {
                io::Error::other(format!(
                    "{} may contain a partial export: {error}",
                    dest.display()
                ))
            })?;
            output.sync_all().map_err(published)?;
        }
    }
    directory.sync_all().map_err(published)
}

fn field(tag: Tag, value: Value) -> Field {
    Field {
        tag,
        ifd_num: In::PRIMARY,
        value,
    }
}

fn ascii(text: &str) -> Value {
    Value::Ascii(vec![text.as_bytes().to_vec()])
}

/// A text field whose EXIF type is ASCII, where readers take bytes past 127 as Latin-1 or
/// worse. Accents are dropped and ©, ®, and compatibility forms such as ™ spelled out; text
/// that is still not ASCII is left out, and the XMP packet carries it in full.
fn ascii_field(tag: Tag, text: &str) -> Option<Field> {
    let spelled: String = text
        .chars()
        .flat_map(|c| match c {
            '©' => "(C)".chars().collect::<Vec<_>>(),
            '®' => "(R)".chars().collect(),
            c => std::iter::once(c)
                .nfkd()
                .filter(|c| !is_combining_mark(*c))
                .collect(),
        })
        .collect();
    spelled.is_ascii().then(|| field(tag, ascii(&spelled)))
}

fn short(value: u16) -> Value {
    Value::Short(vec![value])
}

/// XResolution, YResolution, and ResolutionUnit 2 (inches).
fn resolution_fields(dpi: Dpi) -> [Field; 3] {
    let per_inch = || Value::Rational(vec![Rational::from((u32::from(dpi.get()), 1))]);
    [
        field(Tag::XResolution, per_inch()),
        field(Tag::YResolution, per_inch()),
        field(Tag::ResolutionUnit, short(2)),
    ]
}

/// The EXIF fields for the kept metadata and the copyright, with the tags EXIF requires of
/// `format` (as `exiftool -validate` checks them); empty when there is neither.
fn exif_fields(tags: &Tags, format: ExportFormat, width: u32, height: u32) -> Vec<Field> {
    let mut fields = Vec::new();
    if let Some(copyright) = tags.copyright {
        fields.extend(ascii_field(Tag::Copyright, copyright.as_str()));
    }
    if let Some(metadata) = tags.kept {
        fields.extend(kept_fields(metadata));
        if format != ExportFormat::Tiff16 {
            fields.extend([
                field(Tag::PixelXDimension, Value::Long(vec![width])),
                field(Tag::PixelYDimension, Value::Long(vec![height])),
            ]);
        }
        if matches!(format, ExportFormat::Jpeg(_)) {
            let ycbcr = Value::Undefined(vec![1, 2, 3, 0], 0);
            fields.push(field(Tag::ComponentsConfiguration, ycbcr));
        }
    }
    if matches!(format, ExportFormat::Jpeg(_)) && !fields.is_empty() {
        fields.push(field(Tag::YCbCrPositioning, short(1)));
    }
    fields
}

/// `v` as the simplest fraction that is the same to the seven digits an `f32` holds, found
/// by its continued fraction: 0.4 is 2/5, and 1.78 is 89/50. What no EXIF fraction can hold
/// is 0.
fn fraction(v: f64) -> (u32, u32) {
    const MOST: f64 = u32::MAX as f64;
    if !(v > 0.0 && v <= MOST) {
        return (0, 1);
    }
    let (mut before, mut last) = ((0.0, 1.0), (1.0, 0.0));
    let mut rest = v;
    loop {
        let whole = rest.floor();
        let next = (whole * last.0 + before.0, whole * last.1 + before.1);
        if next.0 > MOST || next.1 > MOST {
            break;
        }
        (before, last) = (last, next);
        if (last.0 / last.1 - v).abs() <= v * 1e-7 {
            break;
        }
        rest = 1.0 / (rest - whole);
    }
    (last.0 as u32, last.1 as u32)
}

fn kept_fields(metadata: &KeptMetadata) -> Vec<Field> {
    let rational = |v: f64| Value::Rational(vec![Rational::from(fraction(v))]);
    let mut fields = vec![
        field(Tag::ExifVersion, Value::Undefined(b"0231".to_vec(), 0)),
        field(Tag::FlashpixVersion, Value::Undefined(b"0100".to_vec(), 0)),
        field(Tag::Orientation, short(1)),
        field(Tag::Software, ascii("Crema")),
        field(Tag::ColorSpace, short(1)),
    ];
    if let Some(camera) = &metadata.camera {
        fields.extend(ascii_field(Tag::Make, &camera.make));
        fields.extend(ascii_field(Tag::Model, &camera.model));
        if let Some(lens) = &camera.lens {
            fields.extend(ascii_field(Tag::LensModel, lens));
        }
    }
    if let Some(exposure) = &metadata.exposure {
        if let Some(seconds) = exposure.exposure_time_s.filter(|s| *s > 0.0) {
            fields.push(field(Tag::ExposureTime, rational(seconds)));
        }
        if let Some(f) = exposure.f_number {
            fields.push(field(Tag::FNumber, rational(f64::from(f))));
        }
        if let Some(iso) = exposure.iso {
            match u16::try_from(iso) {
                Ok(iso) => fields.push(field(Tag::PhotographicSensitivity, short(iso))),
                // EXIF 2.3: the SHORT tag holds 65535 and ISOSpeed, which SensitivityType 3
                // names, holds the real value.
                Err(_) => fields.extend([
                    field(Tag::PhotographicSensitivity, short(u16::MAX)),
                    field(Tag::SensitivityType, short(3)),
                    field(Tag::ISOSpeed, Value::Long(vec![iso])),
                ]),
            }
        }
        if let Some(ev) = exposure.exposure_bias_ev {
            let bias = SRational::from(((f64::from(ev) * 100.0).round() as i32, 100));
            fields.push(field(Tag::ExposureBiasValue, Value::SRational(vec![bias])));
        }
        if let Some(mm) = exposure.focal_length_mm {
            fields.push(field(Tag::FocalLength, rational(f64::from(mm))));
        }
    }
    if let Some(captured) = metadata.captured {
        let (y, mo, d, h, mi, s) = captured.civil();
        let text = format!("{y:04}:{mo:02}:{d:02} {h:02}:{mi:02}:{s:02}");
        fields.push(field(Tag::DateTimeOriginal, ascii(&text)));
        if let Some(minutes) = captured.offset_minutes() {
            let sign = if minutes < 0 { '-' } else { '+' };
            let (h, m) = (minutes.unsigned_abs() / 60, minutes.unsigned_abs() % 60);
            let text = format!("{sign}{h:02}:{m:02}");
            fields.push(field(Tag::OffsetTimeOriginal, ascii(&text)));
        }
    }
    fields.extend(metadata.gps.iter().flat_map(gps_fields));
    fields
}

/// The GPS IFD for `gps`. Speed, heading, and accuracy are not read, so not written.
fn gps_fields(gps: &Gps) -> Vec<Field> {
    let fractions = |parts: &[Fraction]| {
        Value::Rational(parts.iter().map(|&part| Rational::from(part)).collect())
    };
    let hemisphere = |c: &Coordinate| ascii(&c.hemisphere.to_string());
    let mut fields = vec![
        field(Tag::GPSVersionID, Value::Byte(vec![2, 3, 0, 0])),
        field(Tag::GPSLatitudeRef, hemisphere(&gps.latitude)),
        field(Tag::GPSLatitude, fractions(&gps.latitude.angle)),
        field(Tag::GPSLongitudeRef, hemisphere(&gps.longitude)),
        field(Tag::GPSLongitude, fractions(&gps.longitude.angle)),
    ];
    if let Some(altitude) = gps.altitude {
        let below = u8::from(altitude.below_sea_level);
        fields.push(field(Tag::GPSAltitudeRef, Value::Byte(vec![below])));
        fields.push(field(Tag::GPSAltitude, fractions(&[altitude.meters])));
    }
    if let Some(time) = &gps.time {
        fields.push(field(Tag::GPSTimeStamp, fractions(&time.time)));
        fields.extend(
            time.date
                .as_deref()
                .and_then(|date| ascii_field(Tag::GPSDateStamp, date)),
        );
    }
    fields
}

fn exif_blob(fields: &[Field]) -> Result<Vec<u8>, ExportError> {
    let mut writer = exif::experimental::Writer::new();
    for f in fields {
        writer.push_field(f);
    }
    let mut blob = Cursor::new(Vec::new());
    writer.write(&mut blob, false)?;
    Ok(blob.into_inner())
}

/// A 16-bit RGB TIFF, uncompressed in strips of about a megabyte, with the resolution, the
/// EXIF `fields` in IFD0 and its EXIF IFD, and `packet` as the XMP tag. The EXIF writer lays
/// out the header and puts the strips after it, back to back, so the pixels stream into
/// `out` behind the header instead of being copied into memory first.
fn tiff(
    out: &mut impl Write,
    img: &Rgb16Image,
    dpi: Dpi,
    fields: Vec<Field>,
    packet: Option<&str>,
) -> Result<(), ExportError> {
    let layout = TiffLayout::new(img, dpi, fields, packet);
    let empty: Vec<&[u8]> = vec![&[]; layout.strips.len()];
    let mut sized = Cursor::new(Vec::new());
    layout.write_with(&empty, &mut sized)?;
    let mut header = Head {
        bytes: Vec::new(),
        pos: 0,
        end: sized.into_inner().len(),
    };
    let zeros = vec![0; layout.strip_bytes];
    let placeholders: Vec<&[u8]> = layout.strips.iter().map(|&n| &zeros[..n]).collect();
    layout.write_with(&placeholders, &mut header)?;
    out.write_all(&header.bytes)?;
    let mut strip = Vec::with_capacity(layout.strip_bytes);
    for samples in img.samples.chunks(layout.strip_bytes / 2) {
        strip.clear();
        strip.extend(samples.iter().flat_map(|v| v.to_le_bytes()));
        out.write_all(&strip)?;
    }
    Ok(())
}

/// A TIFF's tags and the byte length of each of its strips.
struct TiffLayout {
    tags: Vec<Field>,
    strip_bytes: usize,
    strips: Vec<usize>,
}

impl TiffLayout {
    fn new(img: &Rgb16Image, dpi: Dpi, fields: Vec<Field>, packet: Option<&str>) -> TiffLayout {
        let row = img.width as usize * 6;
        let rows_per_strip = ((1 << 20) / row.max(1)).max(1);
        let strip_bytes = (rows_per_strip * row).max(1);
        let total = img.samples.len() * 2;
        let strips = (0..total.div_ceil(strip_bytes))
            .map(|i| strip_bytes.min(total - i * strip_bytes))
            .collect();
        let mut tags = vec![
            field(Tag::ImageWidth, Value::Long(vec![img.width])),
            field(Tag::ImageLength, Value::Long(vec![img.height])),
            field(Tag::BitsPerSample, Value::Short(vec![16; 3])),
            field(Tag::Compression, short(1)),
            field(Tag::PhotometricInterpretation, short(2)),
            field(Tag::SamplesPerPixel, short(3)),
            field(
                Tag::RowsPerStrip,
                Value::Long(vec![u32::try_from(rows_per_strip).unwrap_or(u32::MAX)]),
            ),
            field(Tag::PlanarConfiguration, short(1)),
        ];
        tags.extend(resolution_fields(dpi));
        tags.push(field(ICC_PROFILE, Value::Undefined(SRGB.clone(), 0)));
        tags.extend(fields);
        if let Some(packet) = packet {
            tags.push(field(TIFF_XMP, Value::Byte(packet.as_bytes().to_vec())));
        }
        TiffLayout {
            tags,
            strip_bytes,
            strips,
        }
    }

    /// The TIFF holding `strips`, as the EXIF writer lays it out.
    fn write_with(&self, strips: &[&[u8]], w: &mut (impl Write + Seek)) -> Result<(), ExportError> {
        let mut writer = exif::experimental::Writer::new();
        for f in &self.tags {
            writer.push_field(f);
        }
        writer.set_strips(strips, In::PRIMARY);
        writer.write(w, true)?;
        Ok(())
    }
}

/// A seekable sink that keeps the bytes before `end` and drops the rest: a TIFF's header,
/// with the placeholder strips the EXIF writer writes after it dropped.
struct Head {
    bytes: Vec<u8>,
    pos: usize,
    end: usize,
}

impl Write for Head {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let kept = buf.len().min(self.end.saturating_sub(self.pos));
        if kept > 0 {
            if self.bytes.len() < self.pos + kept {
                self.bytes.resize(self.pos + kept, 0);
            }
            self.bytes[self.pos..self.pos + kept].copy_from_slice(&buf[..kept]);
        }
        self.pos += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Head {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(d) => (self.pos as u64).checked_add_signed(d),
            SeekFrom::End(_) => None,
        };
        self.pos = pos
            .and_then(|p| usize::try_from(p).ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad seek"))?;
        Ok(self.pos as u64)
    }
}

/// The XMP packet: the kept rating, keywords, and descriptive properties, written as a
/// sidecar holds them, and the copyright as `dc:rights`, marked as rights-managed, in place
/// of any kept rights. `None` when there is neither.
fn xmp_packet(tags: &Tags) -> Option<String> {
    if tags.kept.is_none() && tags.copyright.is_none() {
        return None;
    }
    let mut namespaces = String::new();
    let mut attributes = String::new();
    let mut properties = String::new();
    let bag = |property: &str, items: &[String]| {
        let items: String = items
            .iter()
            .map(|item| format!("\n     <rdf:li>{}</rdf:li>", escape_text(item)))
            .collect();
        format!("\n   <{property}>\n    <rdf:Bag>{items}\n    </rdf:Bag>\n   </{property}>")
    };
    let alt = |property: &str, value: &str| {
        format!(
            "\n   <{property}>\n    <rdf:Alt>\n     <rdf:li xml:lang=\"x-default\">{}</rdf:li>\
             \n    </rdf:Alt>\n   </{property}>",
            escape_text(value)
        )
    };
    let describes = tags
        .kept
        .is_some_and(|kept| !kept.keywords.is_empty() || !kept.descriptive.is_empty());
    if describes || tags.copyright.is_some() {
        namespaces.push_str("\n    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"");
    }
    if let Some(kept) = tags.kept {
        namespaces.push_str("\n    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"");
        attributes.push_str(&format!("\n    xmp:Rating=\"{}\"", kept.rating.stars()));
        let (subject, hierarchical) = keyword_bags(&kept.keywords, false);
        if !subject.is_empty() {
            properties.push_str(&bag("dc:subject", &subject));
        }
        if let Some(paths) = hierarchical {
            namespaces.push_str("\n    xmlns:lr=\"http://ns.adobe.com/lightroom/1.0/\"");
            properties.push_str(&bag("lr:hierarchicalSubject", &paths));
        }
        let described = &kept.descriptive;
        if let Some(title) = &described.title {
            properties.push_str(&alt("dc:title", title));
        }
        if let Some(description) = &described.description {
            properties.push_str(&alt("dc:description", description));
        }
        if !described.creators.is_empty() {
            let items: String = described
                .creators
                .iter()
                .map(|item| format!("\n     <rdf:li>{}</rdf:li>", escape_text(item)))
                .collect();
            properties.push_str(&format!(
                "\n   <dc:creator>\n    <rdf:Seq>{items}\n    </rdf:Seq>\n   </dc:creator>"
            ));
        }
        if let (Some(rights), None) = (&described.rights, tags.copyright) {
            properties.push_str(&alt("dc:rights", rights));
        }
    }
    if let Some(copyright) = tags.copyright {
        namespaces.push_str("\n    xmlns:xmpRights=\"http://ns.adobe.com/xap/1.0/rights/\"");
        attributes.push_str("\n    xmpRights:Marked=\"True\"");
        properties.push_str(&alt("dc:rights", copyright.as_str()));
    }
    Some(format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Crema\">\n \
         <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  \
         <rdf:Description rdf:about=\"\"{namespaces}{attributes}>{properties}\n  \
         </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>"
    ))
}

/// Keeps only the prefix needed to find the end of JPEG's APP segments or PNG's IHDR.
struct Header<W> {
    out: W,
    jpeg: bool,
    prefix: Vec<u8>,
    extra: Vec<u8>,
}

impl<W> Header<W> {
    fn insertion(&self) -> Option<usize> {
        if !self.jpeg {
            const AFTER_IHDR: usize = 8 + 4 + 4 + 13 + 4;
            return (self.prefix.len() >= AFTER_IHDR).then_some(AFTER_IHDR);
        }
        let mut at = 2;
        loop {
            let header = self.prefix.get(at..at + 4)?;
            if header[0] != 0xff || !(0xe0..=0xef).contains(&header[1]) {
                return Some(at);
            }
            at += 2 + usize::from(u16::from_be_bytes([header[2], header[3]]));
        }
    }
}

impl<W: Write> Write for Header<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.extra.is_empty() {
            return self.out.write(bytes);
        }
        let count = bytes.len().min(4096);
        self.prefix.extend_from_slice(&bytes[..count]);
        if let Some(at) = self.insertion() {
            self.out.write_all(&self.prefix[..at])?;
            self.out.write_all(&self.extra)?;
            self.out.write_all(&self.prefix[at..])?;
            self.extra.clear();
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    let length = u32::try_from(data.len()).expect("a metadata chunk is small");
    out.extend_from_slice(&length.to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&out[start..]).to_be_bytes());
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
    fn a_fraction_is_the_one_a_camera_would_write() {
        for (v, wanted) in [
            (0.6, (3, 5)),
            (0.8, (4, 5)),
            (0.4, (2, 5)),
            (1.0 / 3.0, (1, 3)),
            (1.0 / 8000.0, (1, 8000)),
            (2.5, (5, 2)),
            (30.0, (30, 1)),
            (f64::from(1.78_f32), (89, 50)),
            (f64::from(2.8_f32), (14, 5)),
            (f64::from(5.96_f32), (149, 25)),
            (f64::from(u32::MAX), (u32::MAX, 1)),
            (0.0, (0, 1)),
            (-1.0, (0, 1)),
            (1e300, (0, 1)),
            (f64::NAN, (0, 1)),
            (f64::INFINITY, (0, 1)),
        ] {
            assert_eq!(fraction(v), wanted, "{v}");
        }
        for v in [std::f64::consts::PI, 1e-9, 1e-12, 123_456.789, 0.999_999_99] {
            let (n, d) = fraction(v);
            assert!(d > 0, "{v}");
            assert!(
                (f64::from(n) / f64::from(d) - v).abs() < 1e-7 * v.max(1.0),
                "{v}: {n}/{d}"
            );
        }
    }

    #[test]
    fn rejects_sample_count_mismatch() {
        assert!(Rgb16Image::new(2, 2, vec![0; 12]).is_some());
        assert!(Rgb16Image::new(2, 2, vec![0; 11]).is_none());
        assert!(Rgb16Image::new(2, 2, vec![0; 4]).is_none());
        for (w, h) in [(0, 3), (3, 0), (0, 0)] {
            assert!(Rgb16Image::new(w, h, vec![]).is_none(), "{w}x{h}");
        }
    }

    #[test]
    fn a_copyright_is_one_visible_line() {
        assert_eq!(Copyright::new(" © Dan ").unwrap().as_str(), "© Dan");
        for text in ["a\nb", "a\u{85}b", "a\u{2028}b", "a\u{2029}b"] {
            assert_eq!(
                Copyright::new(text),
                Err(CopyrightError::Control),
                "{text:?}"
            );
        }
        for c in ['\u{200b}', '\u{200d}', '\u{feff}', '\u{202e}', '\u{2060}'] {
            assert_eq!(
                Copyright::new(&format!("© {c}Dan")),
                Err(CopyrightError::Invisible(c)),
                "{c:?}"
            );
        }
        assert_eq!(
            CopyrightError::Invisible('\u{feff}').to_string(),
            "the copyright holds an invisible character, U+FEFF"
        );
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
    fn a_copyright_is_one_trimmed_line_of_bounded_length() {
        assert_eq!(Copyright::new(" © Dan \t").unwrap().as_str(), "© Dan");
        assert_eq!(Copyright::new(""), Err(CopyrightError::Blank));
        assert_eq!(Copyright::new(" \t "), Err(CopyrightError::Blank));
        assert_eq!(Copyright::new("a\nb"), Err(CopyrightError::Control));
        assert_eq!(Copyright::new("a\0b"), Err(CopyrightError::Control));
        let longest = "é".repeat(Copyright::MAX_BYTES / 2);
        assert!(Copyright::new(&longest).is_ok());
        assert_eq!(
            Copyright::new(&format!("{longest}x")),
            Err(CopyrightError::TooLong)
        );
    }

    #[test]
    fn dpi_and_copyright_round_trip_through_toml_and_reject_bad_values() {
        #[derive(Debug, serde::Deserialize, serde::Serialize)]
        struct Doc {
            dpi: Dpi,
            copyright: Copyright,
        }
        let doc: Doc = toml::from_str("dpi = 240\ncopyright = \"© Dan\"").unwrap();
        assert_eq!((doc.dpi.get(), doc.copyright.as_str()), (240, "© Dan"));
        assert_eq!(
            toml::to_string(&doc).unwrap(),
            "dpi = 240\ncopyright = \"© Dan\"\n"
        );
        for bad in [
            "dpi = 0\ncopyright = \"x\"",
            "dpi = 9\ncopyright = \"x\"",
            "dpi = 4801\ncopyright = \"x\"",
            "dpi = 70000\ncopyright = \"x\"",
            "dpi = 72\ncopyright = \" \"",
        ] {
            assert!(toml::from_str::<Doc>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn dpi_is_what_macos_reads_back() {
        for dpi in [10, 72, 4800] {
            assert_eq!(Dpi::new(dpi).map(Dpi::get), Some(dpi));
        }
        for dpi in [0, 1, 9, 4801, 9600, u16::MAX] {
            assert_eq!(Dpi::new(dpi), None, "{dpi}");
        }
        assert!(Dpi::PRESETS.iter().all(|d| Dpi::new(d.get()) == Some(*d)));
        assert_eq!(Dpi::try_from(5).unwrap_err(), "DPI is 10 to 4800, not 5");
    }

    #[test]
    fn the_packet_holds_only_what_is_given() {
        let copyright = Copyright::new("A & <B>").unwrap();
        let kept = KeptMetadata {
            rating: Rating::new(2).unwrap(),
            ..KeptMetadata::default()
        };
        assert_eq!(xmp_packet(&Tags::default()), None);
        let rights = xmp_packet(&Tags {
            copyright: Some(&copyright),
            ..Tags::default()
        })
        .unwrap();
        assert!(rights.contains("<rdf:li xml:lang=\"x-default\">A &amp; &lt;B&gt;</rdf:li>"));
        assert!(rights.contains("xmpRights:Marked=\"True\""));
        assert!(!rights.contains("xmp:Rating"));
        let rating = xmp_packet(&Tags {
            kept: Some(&kept),
            ..Tags::default()
        })
        .unwrap();
        assert!(rating.contains("xmp:Rating=\"2\""));
        assert!(!rating.contains("dc:rights") && !rating.contains("xmpRights"));
    }

    #[test]
    fn the_packet_carries_what_describes_the_picture_and_a_new_copyright_wins() {
        let kept = KeptMetadata {
            descriptive: Descriptive {
                title: Some("Lake".into()),
                description: Some("A & B".into()),
                creators: vec!["Dan".into(), "Ann".into()],
                rights: Some("Old".into()),
            },
            ..KeptMetadata::default()
        };
        let packet = xmp_packet(&Tags {
            kept: Some(&kept),
            ..Tags::default()
        })
        .unwrap();
        assert_eq!(
            crate::xmp::descriptive(&packet),
            kept.descriptive,
            "{packet}"
        );
        let copyright = Copyright::new("New").unwrap();
        let packet = xmp_packet(&Tags {
            kept: Some(&kept),
            copyright: Some(&copyright),
            ..Tags::default()
        })
        .unwrap();
        assert_eq!(
            crate::xmp::descriptive(&packet).rights.as_deref(),
            Some("New")
        );
        assert_eq!(packet.matches("dc:rights>").count(), 2, "one dc:rights");
    }

    /// The streamed TIFF is byte for byte what the EXIF writer makes holding every strip in
    /// memory, for one strip, several with a short last one, and rows longer than a strip.
    #[test]
    fn a_streamed_tiff_is_the_one_the_exif_writer_lays_out() {
        let copyright = Copyright::new("© Dan").unwrap();
        let kept = KeptMetadata {
            rating: Rating::new(4).unwrap(),
            captured: CaptureTime::from_civil(2026, 9, 2, 10, 15, 30),
            ..KeptMetadata::default()
        };
        let tags = Tags {
            dpi: Dpi::new(300).unwrap(),
            copyright: Some(&copyright),
            kept: Some(&kept),
        };
        for (w, h, tags) in [
            (1, 1, Tags::default()),
            (7, 5, tags),
            (1000, 700, tags),
            (200_000, 3, Tags::default()),
        ] {
            let samples = (0..u64::from(w * h * 3))
                .map(|i| (i * 7919 % 65536) as u16)
                .collect();
            let img = Rgb16Image::new(w, h, samples).unwrap();
            let fields = exif_fields(&tags, ExportFormat::Tiff16, w, h);
            let packet = xmp_packet(&tags);
            let layout = TiffLayout::new(&img, tags.dpi, fields, packet.as_deref());
            let bytes: Vec<u8> = img.samples.iter().flat_map(|v| v.to_le_bytes()).collect();
            let strips: Vec<&[u8]> = bytes.chunks(layout.strip_bytes).collect();
            assert_eq!(
                strips.iter().map(|s| s.len()).collect::<Vec<_>>(),
                layout.strips
            );
            let mut whole = Cursor::new(Vec::new());
            layout.write_with(&strips, &mut whole).unwrap();
            let streamed = encode(&img, ExportFormat::Tiff16, &tags).unwrap();
            assert!(streamed == whole.into_inner(), "{w}x{h}");
            let mut sink = Vec::new();
            encode_to(&mut sink, &img, ExportFormat::Tiff16, &tags).unwrap();
            assert!(
                sink == streamed,
                "{w}x{h}: encode_to writes what encode returns"
            );
        }
    }

    #[test]
    fn eight_bit_conversion_rounds_to_nearest() {
        let img = Rgb16Image::new(1, 2, vec![0, 65535, 257, 128, 129, 32896]).unwrap();
        assert_eq!(img.to_rgb8(), vec![0, 255, 1, 0, 1, 128]);
    }
}
