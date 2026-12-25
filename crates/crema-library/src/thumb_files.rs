//! The thumbnail cache's files: small JPEGs in one flat folder that can all be made again.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use image::RgbImage;

use crate::private_dir;
use crate::thumbs::THUMB_EDGE;

/// No entry comes near this. A larger file is something else.
const MAX_ENTRY_BYTES: u64 = 2 << 20;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Entry {
    used: SystemTime,
    bytes: u64,
    device: u64,
    inode: u64,
}

impl Entry {
    /// Refreshing a hard link's timestamp would also change the file outside the cache.
    fn of(meta: &fs::Metadata) -> Option<Self> {
        if !meta.is_file() || meta.nlink() != 1 {
            return None;
        }
        Some(Self {
            used: meta.modified().ok()?,
            bytes: meta.len(),
            device: meta.dev(),
            inode: meta.ino(),
        })
    }
}

/// The thumbnail stored at `path`, or `None` when it is missing or damaged. A few hundred
/// kilobytes at most, it does not queue for memory with whole photos, so a cached cell stays
/// quick while a RAW develops. Its modification time is when it was last used, to the day,
/// which is what [`sweep`] goes by.
pub fn read(path: &Path) -> Option<RgbImage> {
    let stamp = Entry::of(&fs::symlink_metadata(path).ok()?)?;
    if stamp.bytes > MAX_ENTRY_BYTES {
        return None;
    }
    let file = crema_io::open_regular(path).ok()?;
    let mut bytes = Vec::with_capacity(stamp.bytes as usize);
    (&file)
        .take(MAX_ENTRY_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != stamp.bytes || Entry::of(&file.metadata().ok()?)? != stamp {
        return None;
    }
    let image = crema_io::cached_jpeg(path, &bytes, THUMB_EDGE)?;
    if stamp
        .used
        .elapsed()
        .is_ok_and(|ago| ago >= Duration::from_secs(24 * 60 * 60))
    {
        let _ = file.set_modified(SystemTime::now());
    }
    Some(image)
}

/// What a temporary file's name holds after the entry's own: `.NAME.crema-PID-N.tmp`.
const TEMP_MARKER: &str = ".crema-";

/// Puts `bytes` at `path` whole or not at all. Nothing is flushed to the drive, which would
/// cost several synchronous writes a thumbnail: a power cut can tear an entry, and [`read`]
/// takes a torn one for missing.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (temp, file) = loop {
        let temp = path.with_file_name(format!(
            ".{name}{TEMP_MARKER}{}-{}.tmp",
            process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    };
    store(path, &temp, file, bytes)
}

fn store(path: &Path, temp: &Path, mut file: fs::File, bytes: &[u8]) -> io::Result<()> {
    let written = (|| {
        file.write_all(bytes)?;
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && meta.nlink() > 1 => {
                return Err(io::Error::other("the cache entry has another hard link"));
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        if file.metadata()?.len() != bytes.len() as u64 || !private_dir::owns(temp, &file)? {
            return Err(io::Error::other("the temporary thumbnail changed"));
        }
        fs::rename(temp, path)
    })();
    if written.is_err() && private_dir::owns(temp, &file).unwrap_or(false) {
        let _ = fs::remove_file(temp);
    }
    written
}

/// How long a temporary file goes untouched before it counts as a killed writer's.
const STALE_TEMP: Duration = Duration::from_secs(60 * 60);

/// Deletes the entries of `dir` used longest ago until the rest fit in `budget` bytes, and
/// the temporary files of writers killed mid-write. A file under any name [`write()`] does not
/// make, a link, and a folder all stay.
pub fn sweep(dir: &Path, budget: u64) {
    let Ok(listed) = fs::read_dir(dir) else {
        return;
    };
    let mut entries = Vec::new();
    let mut total = 0u128;
    for file in listed.flatten() {
        let name = file.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let cached = is_entry(name);
        if !cached && !is_temp(name) {
            continue;
        }
        // Not followed, so a link is no file here.
        let Ok(meta) = file.metadata() else {
            continue;
        };
        let Some(stamp) = Entry::of(&meta) else {
            continue;
        };
        if cached {
            total += u128::from(stamp.bytes);
            entries.push((stamp, file.path()));
        } else if stamp.used.elapsed().is_ok_and(|age| age >= STALE_TEMP) {
            remove_unchanged(&file.path(), stamp);
        }
    }
    let budget = u128::from(budget);
    if total <= budget {
        return;
    }
    entries.sort_unstable();
    for (stamp, path) in entries {
        if total <= budget {
            return;
        }
        if remove_unchanged(&path, stamp) {
            total -= u128::from(stamp.bytes);
        }
    }
}

/// Another worker may have used or replaced this entry during the sweep.
fn remove_unchanged(path: &Path, stamp: Entry) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| Entry::of(&meta) == Some(stamp))
        && fs::remove_file(path).is_ok()
}

/// Whether `name` is a blake3 hash and `.jpg`, as every entry's is.
fn is_entry(name: &str) -> bool {
    name.strip_suffix(".jpg").is_some_and(|hash| {
        hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn is_temp(name: &str) -> bool {
    let Some((entry, id)) = name
        .strip_prefix('.')
        .and_then(|name| name.strip_suffix(".tmp"))
        .and_then(|name| name.split_once(TEMP_MARKER))
    else {
        return false;
    };
    let Some((pid, counter)) = id.split_once('-') else {
        return false;
    };
    is_entry(entry)
        && pid
            .parse::<u32>()
            .is_ok_and(|n| n != 0 && n.to_string() == pid)
        && counter
            .parse::<u64>()
            .is_ok_and(|n| n.to_string() == counter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn a_replacement_at_a_temporary_name_is_neither_published_nor_removed() {
        let dir = TempDir::new("cache-replaced");
        let path = dir.path().join("cached.jpg");
        let temp = dir.path().join("pending.tmp");
        let file = fs::File::create_new(&temp).unwrap();
        fs::write(&path, b"old thumbnail").unwrap();
        fs::rename(&temp, dir.path().join("moved")).unwrap();
        fs::write(&temp, b"someone else's file").unwrap();

        assert!(store(&path, &temp, file, b"new thumbnail").is_err());
        assert_eq!(fs::read(path).unwrap(), b"old thumbnail");
        assert_eq!(fs::read(temp).unwrap(), b"someone else's file");
    }
}
