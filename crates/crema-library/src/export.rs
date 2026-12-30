//! Exporting: the full-size render the CLI and the app share, output file names, and the
//! batch that writes them.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;

use crema_core::{Asset, CaptureTime, EditParams, LinearImage, Orientation, Rating};
use crema_io::{
    Copyright, DecodeError, Dpi, ExifSummary, ExportError, ExportFormat, ExportTemp, FileStamp,
    Gps, KeptMetadata, LensCorrection, Rgb16Image, Tags, decode_for_export, encode_to, xmp,
};
use crema_pipeline::{OutputSpec, clean_bytes, export_pixels16, export_size, orient, wanted_noise};

use crate::border::{Border, add_border};

mod destination;
use crate::config::MetadataPolicy;
use destination::Destination;

/// Decodes `file`, turns it upright, renders it with `edits` at full size or shrunk to
/// `long_edge`, then frames it with `border`, whose width is a share of the rendered size.
pub fn develop(
    file: &Path,
    edits: &EditParams,
    long_edge: Option<NonZeroU32>,
    border: Option<Border>,
) -> Result<Rgb16Image, DecodeError> {
    develop_for_export(file, edits, long_edge, border, ExportFormat::Tiff16).map(|d| d.image)
}

/// The render and encoder share one reservation, released when encoding finishes.
pub struct Developed {
    pub image: Rgb16Image,
    exif: ExifSummary,
    _permit: crema_io::ExportPermit,
}

impl Developed {
    /// Use the EXIF from the file we decoded. XMP may come from a shared sidecar.
    pub fn take_exif_metadata(&mut self, policy: MetadataPolicy) -> Option<KeptMetadata> {
        (policy != MetadataPolicy::Strip).then(|| KeptMetadata {
            camera: self.exif.camera.take(),
            exposure: self.exif.exposure.take(),
            captured: self.exif.captured.take(),
            gps: self.take_gps(policy),
            ..Default::default()
        })
    }

    fn take_gps(&mut self, policy: MetadataPolicy) -> Option<Gps> {
        match policy {
            MetadataPolicy::Keep => self.exif.gps.take().map(|gps| *gps),
            MetadataPolicy::WithoutGps | MetadataPolicy::Strip => None,
        }
    }
}

pub(crate) const MAX_OUTPUT_BYTES: usize = 2 << 30;

/// The largest simultaneous pixel buffers during rendering, framing, or encoding.
fn export_cost(
    frame: (u32, u32),
    border: Option<Border>,
    format: ExportFormat,
) -> Option<(u64, u64)> {
    let area = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
    let (w, h) = match border {
        Some(b) => b.dimensions(frame.0, frame.1)?,
        None => frame,
    };
    let pixels = area((w, h));
    let encoded = match format {
        ExportFormat::Jpeg(_) if w.max(h) > u32::from(u16::MAX) => return None,
        ExportFormat::Jpeg(_) => pixels.checked_mul(9)?,
        // The PNG encoder keeps RGB8, a compressed frame and filter rows.
        ExportFormat::Png => pixels.checked_mul(15)?.checked_add(u64::from(w) * 12)?,
        ExportFormat::Tiff16 => {
            let strip = (u64::from(w) * 6).max(1 << 20);
            pixels.checked_mul(6)?.checked_add(2 * strip)?
        }
    };
    let framed = if border.is_some() {
        pixels
            .checked_add(area(frame))?
            .checked_mul(6)?
            .checked_add(u64::from(w) * 6)?
    } else {
        0
    };
    let output = encoded.max(framed);
    if output > MAX_OUTPUT_BYTES as u64 {
        return None;
    }
    Some((output, encoded))
}

/// Develop for a specific encoder, keeping the output reservation until the caller is done.
pub fn develop_for_export(
    file: &Path,
    edits: &EditParams,
    long_edge: Option<NonZeroU32>,
    border: Option<Border>,
    format: ExportFormat,
) -> Result<Developed, DecodeError> {
    let spec = long_edge.map_or(OutputSpec::Full, |edge| OutputSpec::LongEdge(edge.get()));
    let too_large = || DecodeError::Io {
        path: file.to_owned(),
        source: io::Error::new(
            io::ErrorKind::InvalidInput,
            "the output is too large for this format or the export memory budget. Reduce the long edge or border",
        ),
    };
    let (decoded, mut permit, (frame, encoded)) =
        decode_for_export(file, LensCorrection::when(edits.lens.enabled), |decoded| {
            let mut size = (decoded.image.width, decoded.image.height);
            if decoded.exif.orientation.transposes() {
                size = (size.1, size.0);
            }
            let frame = export_size(size.0, size.1, edits, spec);
            let (output, encoded) = export_cost(frame, border, format).ok_or_else(too_large)?;
            let area = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
            let mut peak = output.max(area(size).max(area(frame)) * 24);
            if wanted_noise(edits).is_some() {
                peak = peak.max(clean_bytes(size));
            }
            Ok((peak, (frame, encoded)))
        })?;
    let upright = upright(decoded.image, decoded.exif.orientation);
    let rendered = export_pixels16(upright, edits, spec);
    let image = Rgb16Image::new(frame.0, frame.1, rendered)
        .expect("export_pixels16 returns three samples per pixel");
    let image = match border {
        Some(border) => add_border(image, border).ok_or_else(too_large)?,
        None => image,
    };
    permit.shrink_to(encoded);
    Ok(Developed {
        image,
        exif: decoded.exif,
        _permit: permit,
    })
}

/// `image` turned upright, in place of the stored pixels so only one copy stays alive.
fn upright(image: LinearImage, orientation: Orientation) -> LinearImage {
    match orientation {
        Orientation::Normal => image,
        orientation => orient(&image, orientation),
    }
}

/// The extension an export in `format` gets.
pub fn extension(format: ExportFormat) -> &'static str {
    match format {
        ExportFormat::Jpeg(_) => "jpg",
        ExportFormat::Png => "png",
        ExportFormat::Tiff16 => "tif",
    }
}

/// An output file name without its extension, with tokens: `{name}` the source's file stem,
/// `{n}` the position in the batch, `{date}` the capture date,
/// `{time}` the camera clock, and `{rating}` the stars.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NamePattern {
    text: String,
    pieces: Vec<Piece>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Name,
    Index,
    Date,
    Time,
    Rating,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    #[error("the file name is empty")]
    Empty,
    #[error("unknown token {{{0}}}; use {{name}}, {{n}}, {{date}}, {{time}}, or {{rating}}")]
    UnknownToken(String),
    #[error("a {{ is not closed")]
    Unclosed,
    #[error("a file name cannot contain {0:?}")]
    Forbidden(char),
    #[error("a file name starting with a dot is hidden")]
    Hidden,
}

/// What a name pattern fills its tokens from.
#[derive(Clone, Copy, Debug)]
pub struct NameFields<'a> {
    pub stem: &'a str,
    /// One-based.
    pub index: usize,
    /// How many files the batch writes; `{n}` is padded to its width.
    pub count: usize,
    pub captured: Option<CaptureTime>,
    pub rating: Rating,
}

impl NamePattern {
    pub fn parse(text: &str) -> Result<NamePattern, PatternError> {
        if text.trim().is_empty() {
            return Err(PatternError::Empty);
        }
        if let Some(c) = text.chars().find(|c| matches!(c, '/' | '\\' | '\0' | ':')) {
            return Err(PatternError::Forbidden(c));
        }
        if text.starts_with('.') {
            return Err(PatternError::Hidden);
        }
        let mut pieces = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            if open > 0 {
                pieces.push(Piece::Text(rest[..open].to_owned()));
            }
            let close = rest[open..].find('}').ok_or(PatternError::Unclosed)? + open;
            pieces.push(match &rest[open + 1..close] {
                "name" => Piece::Name,
                "n" => Piece::Index,
                "date" => Piece::Date,
                "time" => Piece::Time,
                "rating" => Piece::Rating,
                other => return Err(PatternError::UnknownToken(other.to_owned())),
            });
            rest = &rest[close + 1..];
        }
        if !rest.is_empty() {
            pieces.push(Piece::Text(rest.to_owned()));
        }
        Ok(NamePattern {
            text: text.to_owned(),
            pieces,
        })
    }

    /// The visible stem that fits on disk. Every export format uses a three-byte extension.
    pub fn expand(&self, fields: &NameFields<'_>) -> String {
        use std::fmt::Write as _;

        const ROOM: usize = NAME_MAX - ".jpg".len();
        let mut out = String::with_capacity(self.text.len().max(fields.stem.len()).min(ROOM));
        'pieces: for piece in &self.pieces {
            if out.len() >= ROOM {
                break;
            }
            let text: &str = match piece {
                Piece::Text(text) => text,
                Piece::Name => fields.stem,
                Piece::Index => {
                    let width = fields.count.max(1).ilog10() as usize + 1;
                    write!(out, "{:0width$}", fields.index).unwrap();
                    continue;
                }
                Piece::Date => match fields.captured {
                    Some(time) => {
                        let (y, m, d, ..) = time.civil();
                        write!(out, "{y:04}-{m:02}-{d:02}").unwrap();
                        continue;
                    }
                    None => "undated",
                },
                Piece::Time => match fields.captured {
                    Some(time) => {
                        let (_, _, _, h, m, s) = time.civil();
                        write!(out, "{h:02}-{m:02}-{s:02}").unwrap();
                        continue;
                    }
                    None => "unknown-time",
                },
                Piece::Rating => {
                    write!(out, "{}", fields.rating.stars()).unwrap();
                    continue;
                }
            };
            let text = if out.is_empty() {
                visible_start(text)
            } else {
                text
            };
            for c in text.chars() {
                let c = if forbidden(c) { '_' } else { c };
                if out.len() + c.len_utf8() > ROOM {
                    break 'pieces;
                }
                out.push(c);
            }
        }
        out.truncate(out.floor_char_boundary(ROOM));
        if out.is_empty() {
            out.push_str("export");
        }
        out
    }
}

impl Default for NamePattern {
    fn default() -> NamePattern {
        NamePattern::parse("{name}").expect("a valid pattern")
    }
}

impl fmt::Display for NamePattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl TryFrom<String> for NamePattern {
    type Error = PatternError;

    fn try_from(text: String) -> Result<NamePattern, PatternError> {
        NamePattern::parse(&text)
    }
}

impl From<NamePattern> for String {
    fn from(pattern: NamePattern) -> String {
        pattern.text
    }
}

/// Writes `bytes` to `dir/stem.ext`, or to `stem-1.ext`, `stem-2.ext`, and so on when that
/// name is taken. Never replaces a file, even one that appears while this runs: a name is
/// published with a hard link or streamed into an exclusively created file on filesystems
/// without hard links. An interrupted stream can leave a partial new export. Leading dots are dropped from
/// `stem` so the file is never hidden, and a name too long for the filesystem is cut short.
/// Temporary files an export killed mid-write left in `dir` are removed first.
pub fn write_new(dir: &Path, stem: &str, ext: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let stem = output_stem(stem, ext)?;
    ExportTemp::cleanup(dir);
    let mut temp = ExportTemp::new(dir)?;
    temp.write_all(bytes)?;
    place_new(&temp, dir, stem, ext, &mut 0)
}

/// The longest file name, in bytes, that APFS, HFS+, and exFAT all take.
const NAME_MAX: usize = 255;

// Direction overrides can make a file appear to have a different extension.
fn forbidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '/' | '\\' | ':' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn visible_start(stem: &str) -> &str {
    stem.trim_start_matches(|c: char| c == '.' || c.is_whitespace())
}

fn output_stem<'a>(stem: &'a str, ext: &str) -> io::Result<&'a str> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "expected one export file name");
    if stem.contains(forbidden) || ext.is_empty() || ext.contains(forbidden) {
        return Err(invalid());
    }
    let stem = match visible_start(stem) {
        "" => "export",
        stem => stem,
    };
    let end = stem.floor_char_boundary((NAME_MAX - 1).saturating_sub(ext.len()));
    if end == 0 {
        return Err(invalid());
    }
    Ok(&stem[..end])
}

fn place_new(
    temp: &ExportTemp,
    dir: &Path,
    stem: &str,
    ext: &str,
    next: &mut u64,
) -> io::Result<PathBuf> {
    temp.publish_first((*next..=u64::from(u32::MAX)).map(|n| {
        *next = n + 1;
        let suffix = match n {
            0 => format!(".{ext}"),
            n => format!("-{n}.{ext}"),
        };
        let end = stem.floor_char_boundary(NAME_MAX.saturating_sub(suffix.len()));
        dir.join(format!("{}{suffix}", &stem[..end]))
    }))
}

/// One file of a batch: the source to render, its edits, the output name without extension,
/// and the metadata to keep, if any.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportItem {
    pub asset: Asset,
    pub expected: FileStamp,
    pub companion: Option<FileStamp>,
    pub edits: EditParams,
    pub stem: String,
    pub metadata: Option<KeptMetadata>,
}

impl ExportItem {
    pub fn source(&self) -> &Path {
        self.asset.primary().path()
    }

    fn check_source(&self) -> Result<(), String> {
        let check = |path: &Path, expected| match FileStamp::opened(path) {
            Ok(stamp) if Some(stamp) == expected => Ok(()),
            Ok(_) => Err(format!(
                "{}: the photo changed since it was selected",
                path.display()
            )),
            Err(e) => Err(format!("{}: {e}", path.display())),
        };
        check(self.source(), Some(self.expected))?;
        if self.metadata.is_some()
            && let Asset::Pair { jpeg, .. } = &self.asset
        {
            check(jpeg.path(), self.companion)?;
        }
        Ok(())
    }
}

/// How every file of a batch is written.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportSettings {
    /// Applied by the worker even when an item already carries metadata.
    pub metadata: MetadataPolicy,
    pub format: ExportFormat,
    pub long_edge: Option<NonZeroU32>,
    pub border: Option<Border>,
    pub dpi: Dpi,
    /// Written whether or not an item keeps its source's metadata.
    pub copyright: Option<Copyright>,
    pub folder: PathBuf,
}

/// How many images of a batch encode at once. A 61 MP JPEG encodes about three times slower
/// than it renders, on one thread, so this many keep the renderer busy.
const ENCODERS: usize = 3;

/// Exports `items` and calls `done` with each index and outcome in order. One thread
/// renders while three workers encode temporary files. At most four rendered images
/// wait or encode at once. The first item requesting a filename gets it.
///
/// Setting `cancel` stops the batch before placing the next file and discards work in
/// progress. The return value indicates whether any items remain unfinished. A panic
/// within an item fails that item alone. A panic outside an item cancels the batch.
/// The batch first cleans up temporary files left by interrupted exports.
pub fn export_batch(
    items: &[ExportItem],
    settings: &ExportSettings,
    cancel: &AtomicBool,
    mut done: impl FnMut(usize, Result<PathBuf, String>),
) -> bool {
    if items.is_empty() || cancel.load(Ordering::Relaxed) {
        return !items.is_empty();
    }
    let mut finished = 0;
    let ran = panic::catch_unwind(AssertUnwindSafe(|| {
        run_batch(items, settings, cancel, &mut done, &mut finished)
    }));
    ran.is_err() || finished < items.len()
}

fn run_batch(
    items: &[ExportItem],
    settings: &ExportSettings,
    cancel: &AtomicBool,
    done: &mut impl FnMut(usize, Result<PathBuf, String>),
    finished: &mut usize,
) {
    let folder = match Destination::new(&settings.folder) {
        Ok(folder) => folder,
        Err(error) => {
            let reason = format!("{}: {error}", settings.folder.display());
            for index in 0..items.len() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                done(index, Err(reason.clone()));
                *finished += 1;
            }
            return;
        }
    };
    let folder = &folder;
    let verify = move || {
        folder
            .check()
            .map_err(|e| format!("{}: {e}", settings.folder.display()))
    };
    let (rendered, renders) = mpsc::sync_channel(0);
    let renders = std::sync::Arc::new(Mutex::new(renders));
    thread::scope(|scope| {
        let (encoded, outcomes) = mpsc::channel();
        // Each slot covers the entire trip through the ordered results map.
        let (release, slots) = mpsc::channel();
        for _ in 0..=ENCODERS {
            release.send(()).unwrap();
        }
        scope.spawn(move || {
            for (index, item) in items.iter().enumerate() {
                if slots.recv().is_err()
                    || cancel.load(Ordering::Relaxed)
                    || rendered
                        .send((index, verify().and_then(|()| render(item, settings))))
                        .is_err()
                {
                    return;
                }
            }
        });
        for _ in 0..ENCODERS {
            let (renders, encoded) = (renders.clone(), encoded.clone());
            scope.spawn(move || {
                loop {
                    let next = renders.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok((index, image)) = next else {
                        return;
                    };
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let item = &items[index];
                    let outcome: Result<ExportTemp, String> = image.and_then(|image| {
                        contained(item.source(), || {
                            encode_temp(item, settings, folder, &image)
                        })
                    });
                    let _ = encoded.send((index, outcome));
                }
            });
        }
        drop(renders);
        drop(encoded);
        let mut early = BTreeMap::new();
        let mut suffixes = BTreeMap::new();
        for (index, item) in items.iter().enumerate() {
            let outcome = loop {
                if let Some(outcome) = early.remove(&index) {
                    break Some(outcome);
                }
                match outcomes.recv() {
                    Ok((i, outcome)) => early.insert(i, outcome),
                    Err(_) => break None,
                };
            };
            let Some(outcome) = outcome else { break };
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let placed = outcome.and_then(|temp| {
                verify()?;
                contained(item.source(), || {
                    place(item, settings, folder, temp, &mut suffixes)
                })
            });
            done(index, placed);
            *finished += 1;
            let _ = release.send(());
        }
    });
}

fn render(
    item: &ExportItem,
    settings: &ExportSettings,
) -> Result<(Developed, Option<KeptMetadata>), String> {
    contained(item.source(), || {
        item.check_source()?;
        let mut kept = match settings.metadata {
            MetadataPolicy::Strip => None,
            MetadataPolicy::Keep | MetadataPolicy::WithoutGps => item.metadata.clone(),
        };
        if let Some(metadata) = &mut kept {
            metadata.descriptive = xmp::read_descriptive(&item.asset)
                .map_err(|e| format!("{}: {e}", item.source().display()))?;
            item.check_source()?;
        }
        let mut developed = develop_for_export(
            item.source(),
            &item.edits,
            settings.long_edge,
            settings.border,
            settings.format,
        )
        .map_err(|e| e.to_string())?;
        item.check_source()?;
        if let Some(metadata) = &mut kept {
            metadata.gps = developed.take_gps(settings.metadata);
        }
        Ok((developed, kept))
    })
}

fn encode_temp(
    item: &ExportItem,
    settings: &ExportSettings,
    folder: &Destination<'_>,
    (developed, kept): &(Developed, Option<KeptMetadata>),
) -> Result<ExportTemp, String> {
    let in_folder = |e: &dyn fmt::Display| format!("{}: {e}", settings.folder.display());
    let tags = Tags {
        dpi: settings.dpi,
        copyright: settings.copyright.as_ref(),
        kept: kept.as_ref(),
    };
    let mut temp = folder.stage().map_err(|e| in_folder(&e))?;
    encode_to(&mut temp, &developed.image, settings.format, &tags).map_err(|e| match e {
        ExportError::Write(e) => in_folder(&e),
        e => format!("{}: {e}", item.source().display()),
    })?;
    Ok(temp)
}

/// Gives a finished `temp` its final name, returning the path.
fn place<'a>(
    item: &'a ExportItem,
    settings: &ExportSettings,
    folder: &Destination<'_>,
    temp: ExportTemp,
    suffixes: &mut BTreeMap<&'a str, u64>,
) -> Result<PathBuf, String> {
    item.check_source()?;
    let ext = extension(settings.format);
    let in_folder = |e: io::Error| format!("{}: {e}", settings.folder.display());
    let stem = output_stem(&item.stem, ext).map_err(in_folder)?;
    let published = place_new(
        &temp,
        folder.work_path().map_err(in_folder)?,
        stem,
        ext,
        suffixes.entry(stem).or_default(),
    )
    .map_err(in_folder)?;
    Ok(settings
        .folder
        .join(published.file_name().expect("an export has a file name")))
}

/// Runs one picture's develop or write, turning a panic into an error naming `source`, so
/// one bad picture fails alone.
pub fn contained<T>(source: &Path, run: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    panic::catch_unwind(AssertUnwindSafe(run))
        .unwrap_or_else(|_| Err(format!("{}: the export crashed", source.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_limits_apply_after_framing_and_before_allocation() {
        let border = Some(Border {
            width: crate::BorderWidth::MAX,
            color: crate::Srgb8::WHITE,
        });
        let jpeg = ExportFormat::Jpeg(crema_io::JpegQuality::new(90).unwrap());
        for frame in [
            (50_000, 1),
            (1, 50_000),
            (u32::MAX, 1),
            (u32::MAX, u32::MAX),
        ] {
            for format in [jpeg, ExportFormat::Png, ExportFormat::Tiff16] {
                assert_eq!(export_cost(frame, border, format), None);
            }
        }
        let narrow = (65_536, 1);
        assert_eq!(export_cost(narrow, None, jpeg), None);
        assert!(export_cost(narrow, None, ExportFormat::Png).is_some());
        assert!(export_cost((9504, 6336), border, jpeg).is_some());
    }

    fn fields(stem: &str, index: usize, count: usize) -> NameFields<'_> {
        NameFields {
            stem,
            index,
            count,
            captured: CaptureTime::from_civil(2026, 9, 2, 10, 15, 30),
            rating: Rating::new(3).unwrap(),
        }
    }

    /// An upright image passes through without a copy, which is a 61 MP export's 722 MB; a
    /// turned one comes out as `orient` turns it.
    #[test]
    fn upright_moves_an_image_that_is_already_upright() {
        let image = LinearImage::new(2, 1, vec![[0.1, 0.2, 0.3], [0.4, 0.5, 0.6]]).unwrap();
        assert_eq!(
            upright(image.clone(), Orientation::Rotate90),
            orient(&image, Orientation::Rotate90)
        );
        let pixels = image.pixels.as_ptr();
        assert_eq!(upright(image, Orientation::Normal).pixels.as_ptr(), pixels);
    }

    #[test]
    fn a_panic_in_one_pictures_export_is_an_error_naming_it() {
        let source = Path::new("/p/A.ARW");
        let crashed: Result<(), String> = contained(source, || panic!("boom"));
        assert_eq!(crashed, Err("/p/A.ARW: the export crashed".into()));
        assert_eq!(contained(source, || Ok(7)), Ok(7));
        assert_eq!(
            contained::<()>(source, || Err("no".into())),
            Err("no".into())
        );
    }

    #[test]
    fn every_token_expands() {
        let pattern = NamePattern::parse("{date}_{time}_{name}-{n} ({rating}★)").unwrap();
        assert_eq!(
            pattern.expand(&fields("DSC00294", 7, 120)),
            "2026-09-02_10-15-30_DSC00294-007 (3★)"
        );
        assert_eq!(pattern.to_string(), "{date}_{time}_{name}-{n} ({rating}★)");
    }

    #[test]
    fn the_export_clock_follows_the_camera_across_midnight() {
        let pattern = NamePattern::parse("{date}_{time}_{n}").unwrap();
        let mut item = fields("photo", 3, 10);
        item.captured = CaptureTime::from_civil(2026, 1, 1, 0, 5, 7)
            .unwrap()
            .at_offset(540);
        assert_eq!(pattern.expand(&item), "2026-01-01_00-05-07_03");
        item.captured = None;
        assert_eq!(pattern.expand(&item), "undated_unknown-time_03");
    }

    #[test]
    fn a_source_cannot_hide_the_export_extension_or_split_the_file_name_across_lines() {
        let pattern = NamePattern::default();
        for (name, expected) in [
            ("safe\u{202e}gnp.jpg", "safe_gnp.jpg"),
            (" . .\u{2066}旅行\u{2069}", "_旅行_"),
            ("رحلة", "رحلة"),
            ("a\rb\nc\u{2028}d", "a_b_c_d"),
            ("a:b\\c/d", "a_b_c_d"),
            ("   ", "export"),
        ] {
            assert_eq!(pattern.expand(&fields(name, 1, 1)), expected);
        }
        let pattern = NamePattern::parse("Trip\u{202e}{name}").unwrap();
        assert_eq!(pattern.expand(&fields("秋", 1, 1)), "Trip_秋");
    }

    #[test]
    fn the_index_pads_to_the_batch_width() {
        let pattern = NamePattern::parse("{n}").unwrap();
        assert_eq!(pattern.expand(&fields("a", 1, 1)), "1");
        assert_eq!(pattern.expand(&fields("a", 3, 9)), "3");
        assert_eq!(pattern.expand(&fields("a", 3, 10)), "03");
        assert_eq!(pattern.expand(&fields("a", 1000, 1000)), "1000");
    }

    #[test]
    fn the_stem_shown_before_export_is_visible_and_leaves_room_for_the_extension() {
        let plain = NamePattern::default();
        assert_eq!(plain.expand(&fields("..", 1, 1)), "export");
        assert_eq!(plain.expand(&fields(".trip", 1, 1)), "trip");
        let prefix = "秋".repeat(83);
        for (token, end) in [("{n}", "00"), ("{date}", "20"), ("{name}", "")] {
            let pattern = NamePattern::parse(&format!("{prefix}{token}-tail")).unwrap();
            let result = pattern.expand(&fields("旅", 1, 1234));
            assert_eq!(result, format!("{prefix}{end}"));
            for format in [
                ExportFormat::Png,
                ExportFormat::Jpeg(crema_io::JpegQuality::new(90).unwrap()),
                ExportFormat::Tiff16,
            ] {
                assert!(result.len() + 1 + extension(format).len() <= NAME_MAX);
            }
        }
    }

    #[test]
    fn an_undated_asset_says_so() {
        let pattern = NamePattern::parse("{date}").unwrap();
        let undated = NameFields {
            captured: None,
            ..fields("a", 1, 1)
        };
        assert_eq!(pattern.expand(&undated), "undated");
    }

    #[test]
    fn plain_text_and_the_default_pattern() {
        assert_eq!(
            NamePattern::parse("holiday")
                .unwrap()
                .expand(&fields("x", 1, 2)),
            "holiday"
        );
        assert_eq!(
            NamePattern::default().expand(&fields("IMG_4002", 1, 1)),
            "IMG_4002"
        );
    }

    #[test]
    fn bad_patterns_are_rejected_with_a_reason() {
        assert_eq!(NamePattern::parse(""), Err(PatternError::Empty));
        assert_eq!(NamePattern::parse("  "), Err(PatternError::Empty));
        assert_eq!(
            NamePattern::parse("{size}"),
            Err(PatternError::UnknownToken("size".into()))
        );
        assert_eq!(NamePattern::parse("{name"), Err(PatternError::Unclosed));
        assert_eq!(
            NamePattern::parse("a/{name}"),
            Err(PatternError::Forbidden('/'))
        );
        assert_eq!(NamePattern::parse("a:b"), Err(PatternError::Forbidden(':')));
        for hidden in [".", "..", ".{name}", "..x"] {
            assert_eq!(
                NamePattern::parse(hidden),
                Err(PatternError::Hidden),
                "{hidden}"
            );
        }
        assert!(NamePattern::parse("{name}.").is_ok());
        assert!(
            PatternError::UnknownToken("x".into())
                .to_string()
                .contains("{name}")
        );
    }

    #[test]
    fn patterns_round_trip_through_toml_and_reject_bad_text() {
        #[derive(Debug, serde::Deserialize, serde::Serialize)]
        struct Doc {
            pattern: NamePattern,
        }
        let doc: Doc = toml::from_str("pattern = \"{name}-{n}\"").unwrap();
        assert_eq!(doc.pattern, NamePattern::parse("{name}-{n}").unwrap());
        assert_eq!(toml::to_string(&doc).unwrap(), "pattern = \"{name}-{n}\"\n");
        let err = toml::from_str::<Doc>("pattern = \"{nope}\"").unwrap_err();
        assert!(err.to_string().contains("unknown token"), "{err}");
    }

    #[test]
    fn extensions_follow_the_format() {
        let jpeg = ExportFormat::Jpeg(crema_io::JpegQuality::new(80).unwrap());
        assert_eq!(extension(jpeg), "jpg");
        assert_eq!(extension(ExportFormat::Png), "png");
        assert_eq!(extension(ExportFormat::Tiff16), "tif");
    }
}
