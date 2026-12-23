//! Exporting: the full-size render the CLI and the app share, output file names, and the
//! batch that writes them.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::num::NonZeroU32;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

use crema_core::{CaptureTime, EditParams, LinearImage, Orientation, Rating};
use crema_io::{
    Copyright, DecodeError, Dpi, ExportError, ExportFormat, Extent, KeptMetadata, LensCorrection,
    Rgb16Image, Tags, decode_lens, encode_to, read_exif,
};
use crema_pipeline::{OutputSpec, export16, orient};

use crate::border::{Border, add_border};

/// Decodes `file`, turns it upright, renders it with `edits` at full size or shrunk to
/// `long_edge`, then frames it with `border`, whose width is a share of the rendered size.
pub fn develop(
    file: &Path,
    edits: &EditParams,
    long_edge: Option<NonZeroU32>,
    border: Option<Border>,
) -> Result<Rgb16Image, DecodeError> {
    let decoded = decode_lens(file, Extent::Full, LensCorrection::when(edits.lens.enabled))?;
    if let Some(reason) = decoded.damage {
        return Err(DecodeError::Damaged {
            path: file.to_path_buf(),
            reason,
        });
    }
    let upright = upright(decoded.image, decoded.exif.orientation);
    let spec = long_edge.map_or(OutputSpec::Full, |edge| OutputSpec::LongEdge(edge.get()));
    let rendered = export16(upright, edits, spec);
    let image = Rgb16Image::new(rendered.width, rendered.height, rendered.rgb16)
        .expect("export16 returns three samples per pixel");
    Ok(match border {
        Some(border) => add_border(image, border),
        None => image,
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
/// `{n}` the position in the batch, `{date}` the capture date, `{rating}` the stars.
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
    Rating,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    #[error("the file name is empty")]
    Empty,
    #[error("unknown token {{{0}}}; use {{name}}, {{n}}, {{date}}, or {{rating}}")]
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

    pub fn expand(&self, fields: &NameFields<'_>) -> String {
        let width = fields.count.max(1).to_string().len();
        let mut out = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Text(text) => out.push_str(text),
                Piece::Name => out.push_str(fields.stem),
                Piece::Index => out.push_str(&format!("{:0width$}", fields.index)),
                Piece::Date => out.push_str(&match fields.captured {
                    Some(time) => {
                        let (y, m, d, ..) = time.civil();
                        format!("{y:04}-{m:02}-{d:02}")
                    }
                    None => "undated".to_owned(),
                }),
                Piece::Rating => out.push_str(&fields.rating.stars().to_string()),
            }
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
    remove_stale_temps(dir);
    let (temp, mut file) = Temp::new(dir)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    temp.place(dir, stem, ext)
}

/// An export's bytes in a hidden file in the output folder, removed unless it is placed.
struct Temp {
    path: PathBuf,
}

impl Temp {
    fn new(dir: &Path) -> io::Result<(Temp, fs::File)> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = dir.join(format!(
                "{}{}.tmp",
                own_temps(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => return Ok((Temp { path }, file)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// Moves the file to a name of its own, as [`write_new`] describes.
    fn place(self, dir: &Path, stem: &str, ext: &str) -> io::Result<PathBuf> {
        let stem = match stem.trim_start_matches('.') {
            "" => "export",
            stem => stem,
        };
        place_new(&self.path, dir, stem, ext)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

const TEMP_PREFIX: &str = ".crema-export.";

/// What the names of this process's temporary files start with.
fn own_temps() -> String {
    format!("{TEMP_PREFIX}{}.", std::process::id())
}

/// How long a temporary file goes untouched before it counts as a killed export's: a write
/// in flight touches its file far more often than this.
const STALE_TEMP: Duration = Duration::from_secs(10 * 60);

/// Removes the temporary files a killed export left in `dir`. This process's own are never
/// those, however old: a laptop may have slept in the middle of a batch.
fn remove_stale_temps(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let own = own_temps();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let another_exports = name.to_str().is_some_and(|n| {
            n.starts_with(TEMP_PREFIX) && n.ends_with(".tmp") && !n.starts_with(&own)
        });
        let stale = || {
            let modified = entry.metadata().and_then(|m| m.modified()).ok()?;
            Some(modified.elapsed().ok()? > STALE_TEMP)
        };
        if another_exports && stale() == Some(true) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// The longest file name, in bytes, that APFS, HFS+, and exFAT all take.
const NAME_MAX: usize = 255;

fn place_new(temp: &Path, dir: &Path, stem: &str, ext: &str) -> io::Result<PathBuf> {
    for n in 0u32.. {
        let suffix = match n {
            0 => format!(".{ext}"),
            n => format!("-{n}.{ext}"),
        };
        let mut end = stem.len().min(NAME_MAX.saturating_sub(suffix.len()));
        while !stem.is_char_boundary(end) {
            end -= 1;
        }
        let dest = dir.join(format!("{}{suffix}", &stem[..end]));
        match crema_io::publish_new(temp, &dest) {
            Ok(()) => return Ok(dest),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("u32 names run out only after four billion collisions")
}

/// One file of a batch: the source to render, its edits, the output name without extension,
/// and the metadata to keep, if any.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportItem {
    pub source: PathBuf,
    pub edits: EditParams,
    pub stem: String,
    pub metadata: Option<KeptMetadata>,
}

/// How every file of a batch is written.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportSettings {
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

/// Exports `items`, calling `done` in item order with each one's index and outcome. One thread
/// renders while [`ENCODERS`] encode into temporary files, so at most `ENCODERS + 1` rendered
/// images wait or encode at once. Files take their final names in item order, so a name two
/// items want goes to the earlier. Stops before placing the next item once `cancel` is set,
/// dropping whatever is in flight; returns whether that left any item undone. A panic fails
/// only the item it happened in, and one outside any item ends the batch as a cancel would,
/// so a caller waiting for the batch always hears the end of it. Temporary files an export
/// killed mid-write left in the folder are removed first.
pub fn export_batch(
    items: &[ExportItem],
    settings: &ExportSettings,
    cancel: &AtomicBool,
    mut done: impl FnMut(usize, Result<PathBuf, String>),
) -> bool {
    let mut finished = 0;
    remove_stale_temps(&settings.folder);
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
    let (rendered, renders) = mpsc::sync_channel(0);
    let renders = Mutex::new(renders);
    thread::scope(|scope| {
        let (encoded, outcomes) = mpsc::channel();
        scope.spawn(move || {
            for (index, item) in items.iter().enumerate() {
                if cancel.load(Ordering::Relaxed)
                    || rendered.send((index, render(item, settings))).is_err()
                {
                    return;
                }
            }
        });
        for _ in 0..ENCODERS {
            let (renders, encoded) = (&renders, encoded.clone());
            scope.spawn(move || {
                loop {
                    let next = renders.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok((index, image)) = next else {
                        return;
                    };
                    if cancel.load(Ordering::Relaxed) {
                        continue;
                    }
                    let item = &items[index];
                    let outcome: Result<Temp, String> = image.and_then(|image| {
                        contained(&item.source, || encode_temp(item, settings, &image))
                    });
                    let _ = encoded.send((index, outcome));
                }
            });
        }
        drop(encoded);
        let mut early = BTreeMap::new();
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
            let placed =
                outcome.and_then(|temp| contained(&item.source, || place(item, settings, temp)));
            done(index, placed);
            *finished += 1;
        }
    });
}

fn render(item: &ExportItem, settings: &ExportSettings) -> Result<Rgb16Image, String> {
    contained(&item.source, || {
        develop(
            &item.source,
            &item.edits,
            settings.long_edge,
            settings.border,
        )
        .map_err(|e| e.to_string())
    })
}

/// Encodes `image` into a temporary file in the output folder.
fn encode_temp(
    item: &ExportItem,
    settings: &ExportSettings,
    image: &Rgb16Image,
) -> Result<Temp, String> {
    let in_folder = |e: &dyn fmt::Display| format!("{}: {e}", settings.folder.display());
    let kept = item.metadata.clone().map(|kept| KeptMetadata {
        gps: read_exif(&item.source)
            .ok()
            .and_then(|exif| exif.gps)
            .map(|gps| *gps),
        ..kept
    });
    let tags = Tags {
        dpi: settings.dpi,
        copyright: settings.copyright.as_ref(),
        kept: kept.as_ref(),
    };
    fs::create_dir_all(&settings.folder).map_err(|e| in_folder(&e))?;
    let (temp, mut file) = Temp::new(&settings.folder).map_err(|e| in_folder(&e))?;
    encode_to(&mut file, image, settings.format, &tags).map_err(|e| match e {
        ExportError::Write(e) => in_folder(&e),
        e => format!("{}: {e}", item.source.display()),
    })?;
    file.sync_all().map_err(|e| in_folder(&e))?;
    Ok(temp)
}

/// Gives a finished `temp` its final name, returning the path.
fn place(item: &ExportItem, settings: &ExportSettings, temp: Temp) -> Result<PathBuf, String> {
    temp.place(&settings.folder, &item.stem, extension(settings.format))
        .map_err(|e| format!("{}: {e}", settings.folder.display()))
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
        let pattern = NamePattern::parse("{date}_{name}-{n} ({rating}★)").unwrap();
        assert_eq!(
            pattern.expand(&fields("DSC00294", 7, 120)),
            "2026-09-02_DSC00294-007 (3★)"
        );
        assert_eq!(pattern.to_string(), "{date}_{name}-{n} ({rating}★)");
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
