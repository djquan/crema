//! The thumbnail cache's files: small JPEGs in one flat folder that can all be made again.

use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::panic;
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use image::codecs::jpeg::JpegDecoder;
use image::{DynamicImage, ImageDecoder, RgbImage};

use crate::thumbs::THUMB_EDGE;

/// No entry comes near this. A larger file is something else.
const MAX_ENTRY_BYTES: u64 = 2 << 20;

/// The thumbnail stored at `path`, or `None` when it is missing or damaged. A few hundred
/// kilobytes at most, it does not queue for memory with whole photos, so a cached cell stays
/// quick while a RAW develops. Its modification time is when it was last used, to the day,
/// which is what [`sweep`] goes by.
pub fn read(path: &Path) -> Option<RgbImage> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_ENTRY_BYTES {
        return None;
    }
    let mut file = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    // The decoder fills in what a JPEG cut short lacks, so ask for its end marker.
    if !bytes.ends_with(&[0xff, 0xd9]) {
        return None;
    }
    let image = panic::catch_unwind(|| decode(&bytes)).ok().flatten()?;
    let used = meta.modified().ok()?;
    if used
        .elapsed()
        .is_ok_and(|ago| ago >= Duration::from_secs(24 * 60 * 60))
    {
        let _ = file.set_modified(SystemTime::now());
    }
    Some(image)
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

/// What a temporary file's name holds after the entry's own: `.NAME.crema-PID-N.tmp`.
const TEMP_MARKER: &str = ".crema-";

/// Puts `bytes` at `path` whole or not at all. Nothing is flushed to the drive, which would
/// cost several synchronous writes a thumbnail: a power cut can tear an entry, and [`read`]
/// takes a torn one for missing.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (temp, mut file) = loop {
        let temp = path.with_file_name(format!(
            ".{name}{TEMP_MARKER}{}-{}.tmp",
            process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::File::create_new(&temp) {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    };
    let written = file.write_all(bytes).and_then(|()| fs::rename(&temp, path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// How long a temporary file goes untouched before it counts as a killed writer's.
const STALE_TEMP: Duration = Duration::from_secs(60 * 60);

/// Deletes the entries of `dir` used longest ago until the rest fit in `budget` bytes, and
/// the temporary files of writers killed mid-write. A file under any name [`write`] does not
/// make, a link, and a folder all stay.
pub fn sweep(dir: &Path, budget: u64) {
    let Ok(listed) = fs::read_dir(dir) else {
        return;
    };
    let mut entries = Vec::new();
    let mut total = 0;
    for file in listed.flatten() {
        let name = file.file_name();
        let Some(name) = name.to_str().filter(|n| is_entry(n) || is_temp(n)) else {
            continue;
        };
        // Not followed, so a link is no file here.
        let Ok(meta) = file.metadata() else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if is_entry(name) {
            total += meta.len();
            entries.push((modified, meta.len(), file.path()));
        } else if modified.elapsed().is_ok_and(|age| age >= STALE_TEMP) {
            let _ = fs::remove_file(file.path());
        }
    }
    entries.sort_unstable();
    for (_, bytes, path) in entries {
        if total <= budget {
            return;
        }
        if fs::remove_file(path).is_ok() {
            total -= bytes;
        }
    }
}

/// Whether `name` is a blake3 hash and `.jpg`, as every entry's is.
fn is_entry(name: &str) -> bool {
    name.strip_suffix(".jpg").is_some_and(|hash| {
        hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn is_temp(name: &str) -> bool {
    let number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix('.')
        .and_then(|name| name.strip_suffix(".tmp"))
        .and_then(|name| name.split_once(TEMP_MARKER))
        .and_then(|(entry, id)| Some((entry, id.split_once('-')?)))
        .is_some_and(|(entry, (pid, n))| is_entry(entry) && number(pid) && number(n))
}
