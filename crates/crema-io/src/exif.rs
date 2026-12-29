use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crema_core::{CameraInfo, CaptureTime, ExposureInfo, Format, Orientation, RawKind};
use exif::{In, Tag, Value};
use rawler::RawImage;
use rawler::decoders::dng::DngDecoder;
use rawler::decoders::{Decoder, RawDecodeParams, RawMetadata, WellKnownIFD};
use rawler::formats::tiff::reader::TiffReader;
use rawler::formats::tiff::{GenericTiffReader, IFD, Rational, SRational};
use rawler::rawsource::RawSource;
use rawler::tags::{DngTag, TiffCommonTag};

use crate::decode::{
    DecodeError, HEAD, classify, contain, encoded_dimensions, heic_error, open_raw, raw_decoder,
    raw_error, read_whole, tiff_damage,
};
use crate::heic;
use crate::png::{self, find_chunk};
use crate::tiff::Tiff;
use crate::untrusted::open_regular;

/// The info-panel facts about a file. Every field is optional because cameras and editors
/// omit them freely.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExifSummary {
    pub camera: Option<CameraInfo>,
    pub exposure: Option<ExposureInfo>,
    pub captured: Option<CaptureTime>,
    /// The thousandths of a second the camera recorded after `captured`, which burst frames
    /// share the whole second of.
    pub millis: Option<u16>,
    /// Width and height of the image as decoded, before orientation is applied.
    pub dimensions: Option<(u32, u32)>,
    pub orientation: Orientation,
    pub gps: Option<Box<Gps>>,
}

/// A numerator and denominator as the file stores them, never with a zero denominator.
pub type Fraction = (u32, u32);

/// Degrees, minutes, and seconds.
pub type Sexagesimal = [Fraction; 3];

/// Where a picture was taken. Values stay the file's own fractions, so an export writes the
/// numbers it read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gps {
    pub latitude: Coordinate,
    pub longitude: Coordinate,
    pub altitude: Option<Altitude>,
    pub time: Option<GpsTime>,
}

/// `hemisphere` is N or S for a latitude, E or W for a longitude.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coordinate {
    pub hemisphere: char,
    pub angle: Sexagesimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Altitude {
    pub below_sea_level: bool,
    pub meters: Fraction,
}

/// UTC, as the receiver reported it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpsTime {
    pub date: Option<String>,
    pub time: Sexagesimal,
}

fn coordinate(
    reference: Option<&str>,
    angle: Option<Sexagesimal>,
    hemispheres: [char; 2],
) -> Option<Coordinate> {
    let hemisphere = reference?.trim().chars().next()?;
    let angle = angle.filter(|parts| parts.iter().all(|&(_, d)| d != 0))?;
    hemispheres
        .contains(&hemisphere)
        .then_some(Coordinate { hemisphere, angle })
}

fn altitude(reference: Option<u8>, meters: Option<Fraction>) -> Option<Altitude> {
    Some(Altitude {
        below_sea_level: reference == Some(1),
        meters: meters.filter(|&(_, d)| d != 0)?,
    })
}

fn gps_time(date: Option<String>, time: Option<Sexagesimal>) -> Option<GpsTime> {
    Some(GpsTime {
        date,
        time: time.filter(|parts| parts.iter().all(|&(_, d)| d != 0))?,
    })
}

/// What the library lists an asset by: an `ExifSummary` without the dimensions, which for a
/// RAW need its frame and so the whole file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShotInfo {
    pub camera: Option<CameraInfo>,
    pub exposure: Option<ExposureInfo>,
    pub captured: Option<CaptureTime>,
    pub millis: Option<u16>,
    pub orientation: Orientation,
}

impl From<ExifSummary> for ShotInfo {
    fn from(summary: ExifSummary) -> ShotInfo {
        ShotInfo {
            camera: summary.camera,
            exposure: summary.exposure,
            captured: summary.captured,
            millis: summary.millis,
            orientation: summary.orientation,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExifError {
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error("{}: {source}", path.display())]
    Exif { path: PathBuf, source: exif::Error },
}

/// Reads the summary without decoding pixels: rawler's metadata for RAWs, kamadak-exif for
/// JPEG, PNG, TIFF, and HEIC. A file that carries no EXIF at all gets an empty summary.
pub fn read_exif(path: &Path) -> Result<ExifSummary, ExifError> {
    if classify(path)?.is_raw() {
        return Ok(contain(path, || {
            let source = open_raw(path)?;
            let decoder = raw_decoder(path, &source)?;
            read_raw(path, decoder.as_ref(), &source).map_err(|e| raw_error(path, e))
        })?);
    }
    if classify(path)? == Format::Heic {
        let input = read_whole(path)?;
        let bytes = input.bytes.as_slice();
        let summary = from_container(path, Cursor::new(bytes));
        return match contain(path, || heic::plan(bytes).map_err(|e| heic_error(path, e))) {
            Ok(plan) => Ok(ExifSummary {
                dimensions: Some(plan.upright),
                ..summary.unwrap_or_default()
            }),
            Err(_) => summary,
        };
    }
    let summary = read_container(path)?;
    Ok(ExifSummary {
        dimensions: summary.dimensions.or_else(|| encoded_dimensions(path).ok()),
        ..summary
    })
}

/// `read_exif` minus the dimensions, for listing a library. A RAW is read from the part of
/// the file known to hold all its metadata where there is one, else opened whole, which costs
/// as much as reading it.
pub fn read_shot_info(path: &Path) -> Result<ShotInfo, ExifError> {
    match classify(path)? {
        Format::Raw(kind) => match contain(path, || Ok(partial_shot_info(path, kind))) {
            Ok(Some(info)) => Ok(info),
            _ => Ok(contain(path, || whole_shot_info(path))?),
        },
        _ => Ok(read_container(path)?.into()),
    }
}

/// A RAW's shot info from part of the file. rawler reads a truncated file without complaint
/// and drops what lies past its end, so a format is listed here only when a whole library
/// agreed with the full read (the ignored test below): ARW and ORF keep their metadata in the
/// first `HEAD` bytes, and a DNG's lies in its TIFF IFDs, at the tail on an iPhone and past
/// 4 MB on a Leica.
fn partial_shot_info(path: &Path, kind: RawKind) -> Option<ShotInfo> {
    match kind {
        RawKind::Arw | RawKind::Orf => head_shot_info(path),
        RawKind::Dng => dng_shot_info(path, Blocks::new(open_regular(path).ok()?).ok()?),
        _ => None,
    }
}

/// The first head tried for an ARW's or ORF's metadata. Every ARW in the library holds it in
/// its first 256 KB; ORFs need up to 2 MB.
const FIRST_HEAD: u64 = 256 << 10;

/// The shot info of an ARW or ORF from its first `FIRST_HEAD` bytes, doubled up to `HEAD`
/// until rawler can read it. Across a whole library, a head too short made rawler fail rather
/// than leave fields out, and the first head that succeeded matched the full read.
fn head_shot_info(path: &Path) -> Option<ShotInfo> {
    let mut file = open_regular(path).ok()?;
    let mut head = Vec::new();
    let mut len = FIRST_HEAD;
    loop {
        let wanted = len - head.len() as u64;
        let read = (&mut file).take(wanted).read_to_end(&mut head).ok()? as u64;
        let shared = Arc::new(head);
        let source = RawSource::new_from_shared_vec(Arc::clone(&shared)).with_path(path);
        if let Some(info) = shot_from_source(path, &source) {
            return Some(info);
        }
        if len >= HEAD || read < wanted {
            return None;
        }
        drop(source);
        head = Arc::into_inner(shared)?;
        len *= 2;
    }
}

fn shot_from_source(path: &Path, source: &RawSource) -> Option<ShotInfo> {
    let decoder = raw_decoder(path, source).ok()?;
    shot_from_raw(path, decoder.as_ref(), source).ok()?
}

/// rawler's DNG decoder takes its metadata from the IFDs it parsed and never from the file's
/// bytes, so the IFDs are parsed through `file`, reading only them, and the decoder is handed
/// an empty source. `None` when `file` is not a DNG.
fn dng_shot_info(path: &Path, mut file: impl Read + Seek) -> Option<ShotInfo> {
    if tiff_damage(&mut file).is_some() {
        return None;
    }
    file.seek(SeekFrom::Start(0)).ok()?;
    let tiff = GenericTiffReader::new(&mut file, 0, 0, None, &[]).ok()?;
    if !tiff.has_entry(DngTag::DNGVersion) {
        return None;
    }
    let empty = RawSource::new_from_slice(&[]);
    let decoder = DngDecoder::new(&empty, tiff, rawler::global_loader()).ok()?;
    shot_from_raw(path, &decoder, &empty).ok()?
}

fn whole_shot_info(path: &Path) -> Result<ShotInfo, DecodeError> {
    let source = open_raw(path)?;
    let decoder = raw_decoder(path, &source)?;
    let decoder = decoder.as_ref();
    match shot_from_raw(path, decoder, &source).map_err(|e| raw_error(path, e))? {
        Some(info) => Ok(info),
        None => Ok(read_raw(path, decoder, &source)
            .map_err(|e| raw_error(path, e))?
            .into()),
    }
}

/// `None` when only the developed frame knows the orientation: a RAW other than DNG whose
/// EXIF leaves it out.
fn shot_from_raw(
    path: &Path,
    decoder: &dyn Decoder,
    source: &RawSource,
) -> rawler::Result<Option<ShotInfo>> {
    let metadata = decoder.raw_metadata(source, &RawDecodeParams::default())?;
    let orientation = match metadata.exif.orientation {
        Some(o) => Orientation::from_exif(u32::from(o)),
        None if is_dng(path) => dng_orientation(decoder)?,
        None => return Ok(None),
    };
    Ok(Some(shot(&metadata, orientation)))
}

/// A `Read + Seek` that reads `inner` in aligned blocks and keeps every block it read. rawler
/// parses an IFD a few bytes at a time, seeking between entries and their values, which costs
/// a system call each through a `BufReader`, whose seeks drop its buffer.
struct Blocks<R> {
    inner: R,
    len: u64,
    pos: u64,
    blocks: HashMap<u64, Vec<u8>>,
}

impl<R: Read + Seek> Blocks<R> {
    const SIZE: u64 = 64 << 10;

    fn new(mut inner: R) -> io::Result<Blocks<R>> {
        let len = inner.seek(SeekFrom::End(0))?;
        Ok(Blocks {
            inner,
            len,
            pos: 0,
            blocks: HashMap::new(),
        })
    }
}

impl<R: Read + Seek> Read for Blocks<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len {
            return Ok(0);
        }
        let index = self.pos / Self::SIZE;
        let block = match self.blocks.entry(index) {
            Entry::Occupied(block) => block.into_mut(),
            Entry::Vacant(slot) => {
                let start = index * Self::SIZE;
                let mut block = vec![0; Self::SIZE.min(self.len - start) as usize];
                self.inner.seek(SeekFrom::Start(start))?;
                self.inner.read_exact(&mut block)?;
                slot.insert(block)
            }
        };
        let at = (self.pos % Self::SIZE) as usize;
        let n = buf.len().min(block.len() - at);
        buf[..n].copy_from_slice(&block[at..at + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl<R> Seek for Blocks<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        };
        self.pos = pos
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.pos)
    }
}

/// The most bytes of EXIF read from a PNG, whose chunks can be of any size.
const MOST_EXIF_BYTES: u32 = 16 << 20;

/// kamadak-exif's reading of a file that is not a RAW. It loads a TIFF whole, and reads all of
/// a PNG in search of its metadata, so theirs is found for it.
fn parse_container(mut file: impl Read + Seek) -> Result<exif::Exif, exif::Error> {
    let mut magic = Vec::new();
    file.by_ref().take(8).read_to_end(&mut magic)?;
    if magic.starts_with(b"II*\0") || magic.starts_with(b"MM\0*") {
        let mut tiff = Tiff::open(Blocks::new(file)?)?
            .ok_or(exif::Error::InvalidFormat("Truncated TIFF header"))?;
        return exif::Reader::new().read_raw(tiff.metadata()?);
    }
    file.rewind()?;
    let mut reader = BufReader::new(file);
    if magic == png::SIGNATURE {
        let fields = find_chunk(&mut reader, b"eXIf", MOST_EXIF_BYTES, |chunk| {
            Some(chunk.to_vec())
        })?;
        return exif::Reader::new().read_raw(fields.ok_or(exif::Error::NotFound("PNG"))?);
    }
    exif::Reader::new().read_from_container(&mut reader)
}

fn read_container(path: &Path) -> Result<ExifSummary, ExifError> {
    let file = open_regular(path).map_err(|e| ExifError::Exif {
        path: path.to_path_buf(),
        source: exif::Error::Io(e),
    })?;
    from_container(path, file)
}

/// The summary of the JPEG, PNG, TIFF, or HEIC at `path`, already open as `file`. No EXIF at
/// all is an empty summary.
pub(crate) fn from_container(
    path: &Path,
    file: impl Read + Seek,
) -> Result<ExifSummary, ExifError> {
    let mut summary = encoded_exif(path, file)?.summary;
    // The HEIC decoder already applies the container orientation.
    if path.extension().and_then(Format::from_extension) == Some(Format::Heic) {
        summary.orientation = Orientation::Normal;
    }
    Ok(summary)
}

#[derive(Default)]
pub(crate) struct EncodedExif {
    pub summary: ExifSummary,
    pub adobe_rgb: bool,
}

pub(crate) fn encoded_exif(path: &Path, file: impl Read + Seek) -> Result<EncodedExif, ExifError> {
    match contain(path, || Ok(parse_container(file)))? {
        Ok(exif) => Ok(EncodedExif {
            summary: from_kamadak(&exif),
            adobe_rgb: adobe_rgb(&exif),
        }),
        Err(exif::Error::NotFound(_)) => Ok(EncodedExif::default()),
        Err(source) => Err(ExifError::Exif {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// DCF identifies Adobe RGB with R03 and Uncalibrated. Some writers use 2 directly.
fn adobe_rgb(exif: &exif::Exif) -> bool {
    let field = |tag| exif.get_field(tag, In::PRIMARY).map(|field| &field.value);
    let Some(Value::Short(space)) = field(Tag::ColorSpace) else {
        return false;
    };
    match field(Tag::InteroperabilityIndex) {
        Some(Value::Ascii(index)) if index.len() == 1 && index[0] == b"R03" => {
            matches!(space.as_slice(), [0xffff] | [2])
        }
        None => space.as_slice() == [2],
        _ => false,
    }
}

fn is_dng(path: &Path) -> bool {
    path.extension().and_then(Format::from_extension) == Some(Format::Raw(RawKind::Dng))
}

/// The summary of an opened RAW without developing it.
pub(crate) fn read_raw(
    path: &Path,
    decoder: &dyn Decoder,
    source: &RawSource,
) -> rawler::Result<ExifSummary> {
    let frame = if is_dng(path) {
        dng_frame(decoder)?
    } else {
        Frame::of(&decoder.raw_image(source, &RawDecodeParams::default(), true)?)
    };
    from_raw(decoder, source, frame)
}

/// The developed size and orientation of a RAW, which rawler keeps on its `RawImage`. rawler
/// only fills in the orientation for DNG, so the EXIF tag takes precedence over it.
pub(crate) struct Frame {
    dimensions: (usize, usize),
    orientation: Orientation,
}

impl Frame {
    pub(crate) fn of(raw: &RawImage) -> Frame {
        let area = raw.crop_area.or(raw.active_area);
        Frame {
            dimensions: area.map_or((raw.width, raw.height), |a| (a.d.w, a.d.h)),
            orientation: Orientation::from_exif(u32::from(raw.orientation.to_u16())),
        }
    }
}

/// rawler's DNG decoder decompresses the whole image even when asked for a dummy, which
/// costs 400 ms on a 60 MP Leica file, so DNG frames come from the tags.
fn dng_frame(decoder: &dyn Decoder) -> rawler::Result<Frame> {
    let raw = decoder.ifd(WellKnownIFD::Raw)?;
    Ok(Frame {
        dimensions: raw
            .as_deref()
            .map(dng_dimensions)
            .transpose()
            .map_err(|why| rawler::RawlerError::DecoderFailed(why.into()))?
            .unwrap_or_default(),
        orientation: dng_orientation(decoder)?,
    })
}

/// Crop origins are relative to the active area. Check both rectangles before
/// rawler subtracts their edges from the sensor dimensions.
pub(crate) fn dng_dimensions(raw: &IFD) -> Result<(usize, usize), &'static str> {
    let number = |tag: u16, index| {
        raw.get_entry(tag)
            .and_then(|entry| entry.value.get_usize(index).ok().flatten())
            .ok_or("its sensor dimensions are incomplete")
    };
    let width = number(TiffCommonTag::ImageWidth as u16, 0)?;
    let height = number(TiffCommonTag::ImageLength as u16, 0)?;
    let active = DngTag::ActiveArea as u16;
    let (w, h) = if raw.get_entry(active).is_some() {
        let top = number(active, 0)?;
        let left = number(active, 1)?;
        let bottom = number(active, 2)?;
        let right = number(active, 3)?;
        if left >= right || top >= bottom || right > width || bottom > height {
            return Err("its active area does not fit its sensor");
        }
        (right - left, bottom - top)
    } else {
        (width, height)
    };
    let origin = DngTag::DefaultCropOrigin as u16;
    let size = DngTag::DefaultCropSize as u16;
    if raw.get_entry(origin).is_none() || raw.get_entry(size).is_none() {
        return Ok((w, h));
    }
    let (x, y) = (number(origin, 0)?, number(origin, 1)?);
    let (cw, ch) = (number(size, 0)?, number(size, 1)?);
    if cw == 0 || ch == 0 || cw > w.saturating_sub(x) || ch > h.saturating_sub(y) {
        return Err("its crop does not fit its active area");
    }
    Ok((cw, ch))
}

fn dng_orientation(decoder: &dyn Decoder) -> rawler::Result<Orientation> {
    let root = decoder.ifd(WellKnownIFD::Root)?;
    Ok(root
        .and_then(|ifd| ifd.get_entry(TiffCommonTag::Orientation as u16).cloned())
        .map_or(Orientation::Normal, |o| {
            Orientation::from_exif(u32::from(o.force_u16(0)))
        }))
}

pub(crate) fn from_raw(
    decoder: &dyn Decoder,
    source: &RawSource,
    frame: Frame,
) -> rawler::Result<ExifSummary> {
    let metadata = decoder.raw_metadata(source, &RawDecodeParams::default())?;
    let orientation = metadata
        .exif
        .orientation
        .map_or(frame.orientation, |o| Orientation::from_exif(u32::from(o)));
    let shot = shot(&metadata, orientation);
    let (width, height) = frame.dimensions;
    Ok(ExifSummary {
        camera: shot.camera,
        exposure: shot.exposure,
        captured: shot.captured,
        millis: shot.millis,
        dimensions: Some((
            u32::try_from(width).unwrap_or(u32::MAX),
            u32::try_from(height).unwrap_or(u32::MAX),
        )),
        orientation: shot.orientation,
        gps: metadata
            .exif
            .gps
            .as_ref()
            .and_then(gps_of_raw)
            .map(Box::new),
    })
}

fn gps_of_raw(gps: &rawler::exif::ExifGPS) -> Option<Gps> {
    let fraction = |r: &Rational| (r.n, r.d);
    let angle = |parts: &Option<[Rational; 3]>| parts.as_ref().map(|p| p.each_ref().map(fraction));
    Some(Gps {
        latitude: coordinate(
            gps.gps_latitude_ref.as_deref(),
            angle(&gps.gps_latitude),
            ['N', 'S'],
        )?,
        longitude: coordinate(
            gps.gps_longitude_ref.as_deref(),
            angle(&gps.gps_longitude),
            ['E', 'W'],
        )?,
        altitude: altitude(
            gps.gps_altitude_ref,
            gps.gps_altitude.as_ref().map(fraction),
        ),
        time: gps_time(gps.gps_date_stamp.clone(), angle(&gps.gps_timestamp)),
    })
}

fn shot(metadata: &RawMetadata, orientation: Orientation) -> ShotInfo {
    let exif = &metadata.exif;
    let lens = exif
        .lens_model
        .clone()
        .filter(|l| !l.trim().is_empty())
        .or_else(|| metadata.lens.as_ref().map(|l| l.lens_model.clone()));
    ShotInfo {
        camera: camera(metadata.make.clone(), metadata.model.clone(), lens),
        exposure: exposure(ExposureInfo {
            exposure_time_s: exif.exposure_time.and_then(ratio),
            f_number: exif.fnumber.and_then(ratio).map(|v| v as f32),
            iso: iso(
                exif.iso_speed_ratings.map(u32::from),
                exif.iso_speed,
                exif.recommended_exposure_index,
            ),
            exposure_bias_ev: exif.exposure_bias.and_then(signed_ratio).map(|v| v as f32),
            focal_length_mm: exif.focal_length.and_then(ratio).map(|v| v as f32),
        }),
        captured: match &exif.date_time_original {
            Some(date) => captured(date, exif.offset_time_original.as_deref()),
            None => exif
                .create_date
                .as_deref()
                .and_then(|date| captured(date, exif.offset_time_digitized.as_deref())),
        },
        millis: match &exif.date_time_original {
            Some(_) => exif.sub_sec_time_original.as_deref(),
            None => exif.sub_sec_time_digitized.as_deref(),
        }
        .and_then(millis_of),
        orientation,
    }
}

/// EXIF's ISO tag is a SHORT that holds 65535 for every higher sensitivity, which EXIF 2.3
/// records in ISOSpeed or RecommendedExposureIndex instead.
fn iso(short: Option<u32>, iso_speed: Option<u32>, exposure_index: Option<u32>) -> Option<u32> {
    match short {
        Some(iso) if iso < u32::from(u16::MAX) => Some(iso),
        short => iso_speed.or(exposure_index).or(short),
    }
}

fn from_kamadak(exif: &exif::Exif) -> ExifSummary {
    let field = |tag| exif.get_field(tag, In::PRIMARY).map(|f| &f.value);
    let text = |tag| field(tag).and_then(ascii);
    let uint = |tag| field(tag).and_then(|v| v.get_uint(0));
    let rational = |tag| match field(tag) {
        Some(Value::Rational(r)) => r.first().and_then(|r| (r.denom != 0).then(|| r.to_f64())),
        _ => None,
    };
    let srational = |tag| match field(tag) {
        Some(Value::SRational(r)) => r.first().and_then(|r| (r.denom != 0).then(|| r.to_f64())),
        _ => None,
    };

    let camera = match (text(Tag::Make), text(Tag::Model)) {
        (Some(make), Some(model)) => camera(make, model, text(Tag::LensModel)),
        _ => None,
    };
    let exposure = exposure(ExposureInfo {
        exposure_time_s: rational(Tag::ExposureTime),
        f_number: rational(Tag::FNumber).map(|v| v as f32),
        iso: iso(
            uint(Tag::PhotographicSensitivity),
            uint(Tag::ISOSpeed),
            uint(Tag::RecommendedExposureIndex),
        ),
        exposure_bias_ev: srational(Tag::ExposureBiasValue).map(|v| v as f32),
        focal_length_mm: rational(Tag::FocalLength).map(|v| v as f32),
    });
    let dimensions = uint(Tag::PixelXDimension)
        .zip(uint(Tag::PixelYDimension))
        .or_else(|| uint(Tag::ImageWidth).zip(uint(Tag::ImageLength)));
    ExifSummary {
        camera,
        exposure,
        captured: match text(Tag::DateTimeOriginal) {
            Some(date) => captured(&date, text(Tag::OffsetTimeOriginal).as_deref()),
            None => text(Tag::DateTime)
                .and_then(|date| captured(&date, text(Tag::OffsetTime).as_deref())),
        },
        millis: match text(Tag::DateTimeOriginal) {
            Some(_) => text(Tag::SubSecTimeOriginal),
            None => text(Tag::SubSecTime),
        }
        .as_deref()
        .and_then(millis_of),
        dimensions,
        orientation: uint(Tag::Orientation)
            .map_or_else(Orientation::default, Orientation::from_exif),
        gps: gps_of_kamadak(exif).map(Box::new),
    }
}

fn gps_of_kamadak(exif: &exif::Exif) -> Option<Gps> {
    let field = |tag| exif.get_field(tag, In::PRIMARY).map(|f| &f.value);
    let text = |tag| field(tag).and_then(ascii);
    let fractions = |tag| match field(tag) {
        Some(Value::Rational(r)) => Some(r.iter().map(|r| (r.num, r.denom)).collect::<Vec<_>>()),
        _ => None,
    };
    let angle = |tag| fractions(tag).and_then(|parts| Sexagesimal::try_from(parts).ok());
    let altitude_ref = match field(Tag::GPSAltitudeRef) {
        Some(Value::Byte(b)) => b.first().copied(),
        _ => None,
    };
    Some(Gps {
        latitude: coordinate(
            text(Tag::GPSLatitudeRef).as_deref(),
            angle(Tag::GPSLatitude),
            ['N', 'S'],
        )?,
        longitude: coordinate(
            text(Tag::GPSLongitudeRef).as_deref(),
            angle(Tag::GPSLongitude),
            ['E', 'W'],
        )?,
        altitude: altitude(
            altitude_ref,
            fractions(Tag::GPSAltitude).and_then(|parts| parts.first().copied()),
        ),
        time: gps_time(text(Tag::GPSDateStamp), angle(Tag::GPSTimeStamp)),
    })
}

/// The thousandths in a SubSecTime field, which holds the digits after the decimal point: "7"
/// is 700 and "07" is 70. Digits past the third are finer than a frame can be told apart by.
fn millis_of(digits: &str) -> Option<u16> {
    let digits = digits.trim();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut padded = digits.bytes().chain(std::iter::repeat(b'0'));
    Some(
        padded
            .by_ref()
            .take(3)
            .fold(0, |n, b| n * 10 + u16::from(b - b'0')),
    )
}

fn ascii(value: &Value) -> Option<String> {
    match value {
        Value::Ascii(parts) => parts
            .first()
            .map(|bytes| String::from_utf8_lossy(bytes).trim().to_string())
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

fn camera(make: String, model: String, lens: Option<String>) -> Option<CameraInfo> {
    let (make, model) = (make.trim().to_string(), model.trim().to_string());
    (!make.is_empty() || !model.is_empty()).then_some(CameraInfo { make, model, lens })
}

fn exposure(info: ExposureInfo) -> Option<ExposureInfo> {
    let any = info.exposure_time_s.is_some()
        || info.f_number.is_some()
        || info.iso.is_some()
        || info.exposure_bias_ev.is_some()
        || info.focal_length_mm.is_some();
    any.then_some(info)
}

fn ratio(r: Rational) -> Option<f64> {
    (r.d != 0).then(|| f64::from(r.n) / f64::from(r.d))
}

fn signed_ratio(r: SRational) -> Option<f64> {
    (r.d != 0).then(|| f64::from(r.n) / f64::from(r.d))
}

/// An EXIF date and the offset tag that goes with it. An offset that does not parse leaves
/// the time unzoned.
fn captured(date: &str, offset: Option<&str>) -> Option<CaptureTime> {
    let time = parse_exif_datetime(date)?;
    Some(
        offset
            .and_then(parse_exif_offset)
            .and_then(|minutes| time.at_offset(minutes))
            .unwrap_or(time),
    )
}

/// `+HH:MM` or `-HH:MM`, EXIF's OffsetTime layout, in minutes east of UTC.
fn parse_exif_offset(text: &str) -> Option<i16> {
    let bytes = text.trim().as_bytes();
    let [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] = *bytes else {
        return None;
    };
    let digits = [h1, h2, m1, m2];
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let [h1, h2, m1, m2] = digits.map(|d| i16::from(d - b'0'));
    let (hours, minutes) = (h1 * 10 + h2, m1 * 10 + m2);
    if minutes >= 60 {
        return None;
    }
    let total = hours * 60 + minutes;
    Some(if sign == b'-' { -total } else { total })
}

/// `YYYY:MM:DD HH:MM:SS`, the EXIF DateTime layout. Dashes are accepted in the date too.
pub(crate) fn parse_exif_datetime(text: &str) -> Option<CaptureTime> {
    let bytes = text.trim().as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let num = |range: std::ops::Range<usize>| -> Option<u32> {
        std::str::from_utf8(&bytes[range]).ok()?.parse().ok()
    };
    let separators_ok = matches!(bytes[4], b':' | b'-')
        && bytes[7] == bytes[4]
        && matches!(bytes[10], b' ' | b'T')
        && bytes[13] == b':'
        && bytes[16] == b':';
    if !separators_ok {
        return None;
    }
    CaptureTime::from_civil(
        i32::try_from(num(0..4)?).ok()?,
        u8::try_from(num(5..7)?).ok()?,
        u8::try_from(num(8..10)?).ok()?,
        u8::try_from(num(11..13)?).ok()?,
        u8::try_from(num(14..16)?).ok()?,
        u8::try_from(num(17..19)?).ok()?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::head_source;
    use crate::fixture;
    use std::fs;
    use std::io::Cursor;

    /// Where the Exif IFD of `path` starts and where the last of its values ends.
    fn exif_ifd_span(path: &Path) -> (u64, u64) {
        let mut tiff = Tiff::open(fs::File::open(path).unwrap()).unwrap().unwrap();
        let (ifd0, _) = tiff.entries(tiff.ifd0()).unwrap();
        let pointer = ifd0.iter().find(|e| e.tag == 0x8769).unwrap();
        let at = u32::from_le_bytes(tiff.value(pointer).unwrap().unwrap().try_into().unwrap());
        let (entries, _) = tiff.entries(at).unwrap();
        let table_end = u64::from(at) + 2 + 12 * entries.len() as u64 + 4;
        let end = entries
            .iter()
            .map(|e| e.end())
            .max()
            .unwrap()
            .max(table_end);
        (u64::from(at), end)
    }

    /// rawler reads a truncated head without complaint, so a head is trusted only because
    /// every cut that leaves out part of the metadata makes rawler fail outright. Every byte
    /// through the Exif IFD's values, then every 64 bytes past the first head that parses.
    #[test]
    fn a_head_rawler_accepts_agrees_with_the_full_read() {
        let path = fixture("DSC00294.ARW");
        let full = ShotInfo::from(read_exif(&path).unwrap());
        let (start, end) = exif_ifd_span(&path);
        let parsed = |len: u64| shot_from_source(&path, &head_source(&path, len).unwrap());
        for len in start..=end {
            assert_eq!(parsed(len), None, "cut at {len}, inside {start}..{end}");
        }
        let first = (end..FIRST_HEAD)
            .step_by(64)
            .find(|&len| parsed(len).is_some())
            .expect("the metadata lies in the first head");
        for len in (end..first + (16 << 10)).step_by(64) {
            if let Some(info) = parsed(len) {
                assert_eq!(info, full, "cut at {len}");
            }
        }
    }

    #[test]
    fn iso_reads_the_long_tags_only_when_the_short_one_is_saturated() {
        assert_eq!(iso(Some(400), Some(102_400), None), Some(400));
        assert_eq!(iso(Some(65_534), None, None), Some(65_534));
        assert_eq!(
            iso(Some(65_535), Some(102_400), Some(80_000)),
            Some(102_400)
        );
        assert_eq!(iso(Some(65_535), None, Some(80_000)), Some(80_000));
        assert_eq!(iso(Some(65_535), None, None), Some(65_535));
        assert_eq!(iso(None, Some(102_400), Some(80_000)), Some(102_400));
        assert_eq!(iso(None, None, Some(80_000)), Some(80_000));
        assert_eq!(iso(None, None, None), None);
    }

    const RAWS: [&str; 5] = [
        "DSC00294.ARW",
        "IMG_4095.DNG",
        "IMG_4103.DNG",
        "P8020007.ORF",
        "P8050110.ORF",
    ];

    fn kind(path: &Path) -> RawKind {
        match classify(path).unwrap() {
            Format::Raw(kind) => kind,
            format => panic!("{format:?}"),
        }
    }

    #[test]
    fn every_fixture_raw_is_read_from_part_of_the_file_alone() {
        for name in RAWS {
            let path = fixture(name);
            let full = ShotInfo::from(read_exif(&path).unwrap());
            assert!(full.captured.is_some() && full.camera.is_some(), "{name}");
            assert_eq!(partial_shot_info(&path, kind(&path)), Some(full), "{name}");
        }
    }

    #[test]
    fn the_whole_file_read_agrees_with_the_full_read() {
        for name in RAWS {
            let path = fixture(name);
            let full = ShotInfo::from(read_exif(&path).unwrap());
            assert_eq!(whole_shot_info(&path).unwrap(), full, "{name}");
        }
    }

    /// Counts the bytes read through it.
    struct Counting<R> {
        inner: R,
        read: u64,
    }

    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read += n as u64;
            Ok(n)
        }
    }

    impl<R: Seek> Seek for Counting<R> {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    #[test]
    fn blocks_read_what_the_file_holds_wherever_reads_start_and_end() {
        let bytes: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let mut blocks = Blocks::new(Cursor::new(bytes.clone())).unwrap();
        let size = Blocks::<Cursor<Vec<u8>>>::SIZE;
        for (start, len) in [
            (0, 10),
            (size - 3, 9),
            (5, 3 * size as usize),
            (bytes.len() as u64 - 4, 4),
            (2 * size, 1),
            (0, bytes.len()),
        ] {
            blocks.seek(SeekFrom::Start(start)).unwrap();
            let mut out = vec![0; len];
            blocks.read_exact(&mut out).unwrap();
            let start = start as usize;
            assert_eq!(out, bytes[start..start + len], "{start}+{len}");
        }
        assert_eq!(
            blocks.seek(SeekFrom::End(-2)).unwrap(),
            bytes.len() as u64 - 2
        );
        let mut rest = Vec::new();
        blocks.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, bytes[bytes.len() - 2..]);
        assert_eq!(blocks.read(&mut [0; 4]).unwrap(), 0, "nothing past the end");
        assert!(
            blocks
                .seek(SeekFrom::Current(-(bytes.len() as i64) - 1))
                .is_err()
        );
    }

    /// A TIFF of `fields` with 32 MB of picture after them.
    fn tiff_of(fields: &[exif::Field], little: bool) -> Vec<u8> {
        let mut writer = exif::experimental::Writer::new();
        fields.iter().for_each(|f| writer.push_field(f));
        let mut out = Cursor::new(Vec::new());
        writer.write(&mut out, little).unwrap();
        let mut bytes = out.into_inner();
        bytes.resize(32 << 20, 7);
        bytes
    }

    #[test]
    fn a_tiff_reads_as_it_does_whole_from_few_of_its_bytes() {
        let field = |tag, value| exif::Field {
            tag,
            ifd_num: In::PRIMARY,
            value,
        };
        let ascii = |text: &str| Value::Ascii(vec![text.as_bytes().to_vec()]);
        let fractions =
            |parts: &[(u32, u32)]| Value::Rational(parts.iter().map(|&part| part.into()).collect());
        let fields = [
            field(Tag::ImageWidth, Value::Long(vec![6000])),
            field(Tag::ImageLength, Value::Short(vec![4000])),
            field(Tag::Make, ascii("Crema")),
            field(Tag::Model, ascii("X")),
            field(Tag::Orientation, Value::Short(vec![6])),
            field(Tag::ImageDescription, ascii(&"long ".repeat(2000))),
            field(Tag::LensModel, ascii("A lens of more than four bytes")),
            field(Tag::ExposureTime, fractions(&[(1, 250)])),
            field(Tag::FNumber, fractions(&[(28, 10)])),
            field(Tag::PhotographicSensitivity, Value::Short(vec![400])),
            field(Tag::DateTimeOriginal, ascii("2026:08:05 15:36:02")),
            field(Tag::OffsetTimeOriginal, ascii("+05:30")),
            field(Tag::SubSecTimeOriginal, ascii("25")),
            field(Tag::GPSLatitudeRef, ascii("N")),
            field(Tag::GPSLatitude, fractions(&[(37, 1), (46, 1), (30, 1)])),
            field(Tag::GPSLongitudeRef, ascii("W")),
            field(Tag::GPSLongitude, fractions(&[(122, 1), (25, 1), (6, 1)])),
        ];
        for little in [true, false] {
            let bytes = tiff_of(&fields, little);
            let mut file = Counting {
                inner: Cursor::new(&bytes),
                read: 0,
            };
            let summary = from_kamadak(&parse_container(&mut file).unwrap());
            let whole = from_kamadak(&exif::Reader::new().read_raw(bytes.clone()).unwrap());
            assert_eq!(summary, whole, "little endian: {little}");
            assert_eq!(summary.dimensions, Some((6000, 4000)));
            assert_eq!(summary.orientation, Orientation::Rotate90);
            assert_eq!(summary.millis, Some(250));
            assert!(summary.exposure.is_some() && summary.gps.is_some());
            assert!(file.read < 200_000, "read {} bytes", file.read);
        }
    }

    #[test]
    fn a_tiff_whose_entries_share_their_bytes_grows_no_larger_than_itself() {
        let entry = |tag: u16, kind: u16, count: u32, value: u32| {
            [
                &tag.to_le_bytes()[..],
                &kind.to_le_bytes(),
                &count.to_le_bytes(),
                &value.to_le_bytes(),
            ]
            .concat()
        };
        let (pointers, fields) = (512_u16, 4000_u16);
        let child = 8 + 2 + 12 * u32::from(pointers) + 4;
        let shared = child + 2 + 12 * u32::from(fields) + 4;
        let mut bytes = b"II*\0\x08\0\0\0".to_vec();
        bytes.extend(pointers.to_le_bytes());
        (0..pointers).for_each(|_| bytes.extend(entry(0x8769, 4, 1, child)));
        bytes.extend([0; 4]);
        bytes.extend(fields.to_le_bytes());
        (0..fields).for_each(|i| bytes.extend(entry(0x9000 + i, 7, 4096, shared)));
        bytes.extend([0; 4]);
        bytes.resize(shared as usize + 4096, 7);

        let mut tiff = Tiff::open(Cursor::new(&bytes)).unwrap().unwrap();
        let copied = tiff.metadata().unwrap().len();
        assert!(copied <= 2 * bytes.len(), "{} to {copied}", bytes.len());
    }

    #[test]
    fn a_pngs_exif_is_found_past_its_picture_and_only_up_to_a_size() {
        let chunk = |kind: &[u8], data: &[u8]| {
            [&(data.len() as u32).to_be_bytes(), kind, data, &[0; 4]].concat()
        };
        let turned = exif::Field {
            tag: Tag::Orientation,
            ifd_num: In::PRIMARY,
            value: Value::Short(vec![6]),
        };
        let mut writer = exif::experimental::Writer::new();
        writer.push_field(&turned);
        let mut fields = Cursor::new(Vec::new());
        writer.write(&mut fields, false).unwrap();
        let mut fields = fields.into_inner();
        let picture = [&png::SIGNATURE[..], &chunk(b"IDAT", &vec![7; 8 << 20])].concat();
        let read = |png: Vec<u8>| {
            let mut file = Counting {
                inner: Cursor::new(png),
                read: 0,
            };
            let exif = parse_container(&mut file);
            assert!(file.read < 100_000, "read {} bytes", file.read);
            exif.map(|exif| from_kamadak(&exif).orientation)
        };
        let tagged = [&picture[..], &chunk(b"eXIf", &fields)].concat();
        assert_eq!(read(tagged).unwrap(), Orientation::Rotate90);
        assert!(matches!(
            read(picture.clone()),
            Err(exif::Error::NotFound(_))
        ));
        fields.resize(MOST_EXIF_BYTES as usize + 1, 0);
        let huge = [picture, chunk(b"eXIf", &fields)].concat();
        assert!(matches!(read(huge), Err(exif::Error::NotFound(_))));
    }

    #[test]
    fn a_tiff_header_with_no_ifd_is_refused_without_reading_on() {
        for ifd0 in [0_u32, 4, u32::MAX] {
            let mut bytes = b"II*\0".to_vec();
            bytes.extend(ifd0.to_le_bytes());
            bytes.resize(1 << 20, 0);
            let mut file = Counting {
                inner: Cursor::new(&bytes),
                read: 0,
            };
            let fields = parse_container(&mut file).map(|exif| exif.fields().len());
            assert!(!matches!(fields, Ok(1..)), "{ifd0}");
            assert!(file.read < 200_000, "read {} bytes", file.read);
        }
    }

    #[test]
    fn a_dng_is_read_from_its_ifds_and_few_bytes() {
        for name in ["IMG_4095.DNG", "IMG_4103.DNG"] {
            let path = fixture(name);
            let len = fs::metadata(&path).unwrap().len();
            let mut file = Counting {
                inner: fs::File::open(&path).unwrap(),
                read: 0,
            };
            let full = ShotInfo::from(read_exif(&path).unwrap());
            let blocks = Blocks::new(&mut file).unwrap();
            assert_eq!(dng_shot_info(&path, blocks), Some(full), "{name}");
            assert!(
                file.read < len / 20,
                "{name}: read {} of {len} bytes",
                file.read
            );
        }
    }

    #[test]
    fn a_head_grows_until_it_holds_the_metadata() {
        for (name, fits_first) in [
            ("DSC00294.ARW", true),
            ("P8020007.ORF", false),
            ("P8050110.ORF", false),
        ] {
            let path = fixture(name);
            let first = shot_from_source(&path, &head_source(&path, FIRST_HEAD).unwrap());
            assert_eq!(first.is_some(), fits_first, "{name}");
            let full = ShotInfo::from(read_exif(&path).unwrap());
            assert_eq!(head_shot_info(&path), Some(full), "{name}");
        }
    }

    #[test]
    fn a_truncated_head_is_not_enough() {
        for name in RAWS {
            let path = fixture(name);
            let source = head_source(&path, 16).unwrap();
            assert_eq!(shot_from_source(&path, &source), None, "{name}");
        }
    }

    #[test]
    fn formats_without_a_partial_reader_are_read_whole() {
        let path = fixture("P8050110.ORF");
        assert_eq!(partial_shot_info(&path, RawKind::Cr3), None);
        for name in ["P8050110.ORF", "DSC00294.ARW"] {
            let path = fixture(name);
            let file = fs::File::open(&path).unwrap();
            assert_eq!(dng_shot_info(&path, file), None, "{name} is not a DNG");
        }
    }

    /// A damaged photo should be refused by both metadata readers.
    #[test]
    #[ignore = "needs CREMA_LIBRARY with readable photos"]
    fn shot_info_matches_the_full_read_across_a_library() {
        let dir = std::env::var_os("CREMA_LIBRARY").expect("set CREMA_LIBRARY");
        let (mut checked, mut refused, mut raws, mut partial) = (0, 0, 0, 0);
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let Ok(format) = classify(&path) else {
                continue;
            };
            let full = read_exif(&path).map(ShotInfo::from);
            let light = read_shot_info(&path);
            match (&full, &light) {
                (Ok(full), Ok(light)) => assert_eq!(light, full, "{}", path.display()),
                (Err(_), Err(_)) => {
                    refused += 1;
                    continue;
                }
                _ => panic!("{}: {full:?} vs {light:?}", path.display()),
            }
            if let Format::Raw(kind) = format {
                raws += 1;
                let info = contain(&path, || Ok(partial_shot_info(&path, kind))).unwrap();
                partial += usize::from(info.is_some());
            }
            checked += 1;
        }
        assert!(
            checked > 0,
            "no readable photos to compare ({refused} refused)"
        );
        println!(
            "{checked} images agree, {refused} refused by both readers, {partial} of {raws} RAWs read from part of the file"
        );
    }

    #[test]
    fn parses_exif_datetimes() {
        let expected = CaptureTime::from_civil(2026, 8, 5, 15, 36, 2);
        assert_eq!(parse_exif_datetime("2026:08:05 15:36:02"), expected);
        assert_eq!(parse_exif_datetime("2026-08-05T15:36:02"), expected);
        assert_eq!(parse_exif_datetime("2026:08:05 15:36:02.123"), expected);
    }

    #[test]
    fn subsecond_digits_are_read_as_a_fraction_of_a_second() {
        for (digits, millis) in [
            ("700", Some(700)),
            ("7", Some(700)),
            ("07", Some(70)),
            ("007", Some(7)),
            ("0", Some(0)),
            ("12345", Some(123)),
            (" 25 ", Some(250)),
        ] {
            assert_eq!(millis_of(digits), millis, "{digits:?}");
        }
        for digits in ["", "  ", "-1", "1.5", "abc", "7a"] {
            assert_eq!(millis_of(digits), None, "{digits:?}");
        }
    }

    #[test]
    fn a_dng_reports_the_thousandths_its_camera_recorded() {
        let path = fixture("IMG_4095.DNG");
        assert_eq!(read_exif(&path).unwrap().millis, Some(700));
        assert_eq!(read_shot_info(&path).unwrap().millis, Some(700));
    }

    #[test]
    fn pairs_a_datetime_with_its_offset() {
        let wall = CaptureTime::from_civil(2026, 10, 4, 8, 4, 58).unwrap();
        for (offset, minutes) in [
            ("-07:00", Some(-420)),
            ("+05:30", Some(330)),
            ("+00:00", Some(0)),
            ("-00:30", Some(-30)),
            (" +14:00 ", Some(840)),
        ] {
            let time = captured("2026:10:04 08:04:58", Some(offset)).unwrap();
            assert_eq!(time.offset_minutes(), minutes, "{offset:?}");
            assert_eq!(time.civil(), wall.civil(), "{offset:?}");
        }
        for offset in [
            "", "   :  ", "07:00", "+7:00", "+07:60", "+0700", "+15:00", "-99:99", "+0a:00",
        ] {
            assert_eq!(
                captured("2026:10:04 08:04:58", Some(offset)),
                Some(wall),
                "{offset:?} leaves the time unzoned"
            );
        }
        assert_eq!(captured("2026:10:04 08:04:58", None), Some(wall));
        assert_eq!(captured("garbage", Some("-07:00")), None);
    }

    #[test]
    fn rejects_malformed_datetimes() {
        for text in [
            "",
            "0000:00:00 00:00:00",
            "2026:13:05 15:36:02",
            "2026:08:05",
            "2026/08/05 15:36:02",
            "2026:08-05 15:36:02",
            "    :  :     :  :  ",
        ] {
            assert_eq!(parse_exif_datetime(text), None, "{text:?}");
        }
    }
}
