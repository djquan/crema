//! Write beside the destination, verify the staged bytes and publish by rename.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::{FileStamp, untrusted::open_regular_with};

pub(super) fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// Writes to a temporary file beside `path`, flushes it to the drive, renames it into place,
/// and flushes the directory, so a crash leaves either the old file or the new one. An
/// existing file keeps its permissions, a new one is private, and a read-only file returns an
/// error. A final symlink is replaced at `path`; its target is never replaced. Sidecar
/// writes resolve their intentional links before reaching this boundary.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_checked(path, bytes, || Ok(()))
}

/// Recheck a previously inspected output after staging, just before renaming it into place.
pub fn write_if_unchanged(
    path: &Path,
    bytes: &[u8],
    previous: Option<FileStamp>,
) -> io::Result<()> {
    write_checked(path, bytes, || {
        if FileStamp::for_replacement(path)? != previous {
            return Err(io::Error::other("the output changed while saving"));
        }
        Ok(())
    })
}

fn write_checked(
    path: &Path,
    bytes: &[u8],
    check: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let dir = parent_dir(path);
    sweep_stale_temps(dir);
    let mut temp = Temporary::write(path, bytes, 0o600, Flush::OnWrite)?;
    flush_drive(dir)?;
    if !temp.matches(bytes)? {
        return Err(io::Error::other("the temporary contents changed"));
    }
    check()?;
    temp.publish(path)?;
    flush_drive(dir)
}

/// Asks the drive to put everything written so far on stable storage: `F_FULLFSYNC` on Apple
/// systems, where a plain fsync leaves data in the drive's cache.
fn flush_drive(dir: &Path) -> io::Result<()> {
    fs::File::open(dir)?.sync_all()
}

/// The longest file name most filesystems take, in bytes.
const NAME_MAX: usize = 255;

/// The marker in a temporary file's name, `.NAME.crema-PID-N.tmp`, that lets a later writer
/// tell Crema's leftovers from other hidden files.
const TEMP_MARKER: &str = ".crema-";

/// With this flag each write waits for storage. On Linux a large batch instead calls
/// sync_all on each staged file in parallel before flushing the directory.
/// On Apple systems `sync_all` also flushes the drive cache. O_SYNC lets a batch share
/// that cost while each individual write still reaches the drive.
/// Apple's open(2) does not document O_SYNC, but XNU passes it to the filesystem as IO_SYNC, and
/// on APFS a write with it costs a write plus fsync (48 against 31 microseconds for 4 KiB,
/// against 5.6 for a cached write), so it does what it says.
#[cfg(target_os = "linux")]
const O_SYNC: i32 = 0o4010000;
#[cfg(not(target_os = "linux"))]
const O_SYNC: i32 = 0x80;

#[derive(Clone, Copy)]
pub(super) enum Flush {
    OnWrite,
    BeforeRename,
}

/// Keep the lock until publication or cleanup, including on early returns and panics.
pub(super) struct Temporary {
    path: PathBuf,
    lock: fs::File,
    pending: bool,
    needs_sync: bool,
}

impl Temporary {
    pub(super) fn write(path: &Path, bytes: &[u8], mode: u32, flush: Flush) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = parent_dir(path);
        let existing = match open_regular_with(path, fs::File::options().write(true)) {
            Ok(file) => Some(file.metadata()?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let (tmp, file) = loop {
            let suffix = format!(
                "{TEMP_MARKER}{}-{}.tmp",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            );
            let room = NAME_MAX - 1 - suffix.len();
            let mut keep = name.len().min(room);
            while !name.is_char_boundary(keep) {
                keep -= 1;
            }
            let tmp = dir.join(format!(".{}{suffix}", &name[..keep]));
            match fs::OpenOptions::new()
                .write(true)
                .read(true)
                .create_new(true)
                .mode(mode)
                .custom_flags(match flush {
                    Flush::OnWrite => O_SYNC,
                    Flush::BeforeRename => 0,
                })
                .open(&tmp)
            {
                Ok(file) => break (tmp, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        let mut temp = Self {
            path: tmp,
            lock: file,
            pending: true,
            needs_sync: matches!(flush, Flush::BeforeRename),
        };
        temp.lock.try_lock().map_err(io::Error::from)?;
        if let Some(meta) = existing {
            temp.lock.set_permissions(meta.permissions())?;
        }
        temp.lock.write_all(bytes)?;
        Ok(temp)
    }

    pub(super) fn sync(&mut self) -> io::Result<()> {
        if self.needs_sync {
            self.lock.sync_all()?;
            self.needs_sync = false;
        }
        Ok(())
    }

    pub(super) fn matches(&self, bytes: &[u8]) -> io::Result<bool> {
        contents_match(&self.lock, bytes)
    }

    pub(super) fn publish(&mut self, path: &Path) -> io::Result<()> {
        if self.needs_sync {
            return Err(io::Error::other("the temporary file is not synced"));
        }
        verify_temp(&self.path, &self.lock)?;
        fs::rename(&self.path, path)?;
        self.pending = false;
        Ok(())
    }

    pub(super) fn discard(&mut self) -> io::Result<()> {
        remove_temp(&self.path, &self.lock)?;
        self.pending = false;
        Ok(())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if self.pending {
            let _ = self.discard();
        }
    }
}

// Advisory locks do not stop another program writing through the same inode.
fn contents_match(file: &fs::File, bytes: &[u8]) -> io::Result<bool> {
    if file.metadata()?.len() != bytes.len() as u64 {
        return Ok(false);
    }
    const CHUNK: usize = 16 << 10;
    let mut buffer = [0; CHUNK];
    for (i, chunk) in bytes.chunks(buffer.len()).enumerate() {
        let part = &mut buffer[..chunk.len()];
        file.read_exact_at(part, (i * CHUNK) as u64)?;
        if part != chunk {
            return Ok(false);
        }
    }
    Ok(file.metadata()?.len() == bytes.len() as u64)
}

/// A file manager can replace even a locked temporary by renaming over it.
fn verify_temp(path: &Path, lock: &fs::File) -> io::Result<()> {
    let held = lock.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if held.nlink() != 1 {
        Err(io::Error::other(
            "the temporary file no longer has exactly one name",
        ))
    } else if held.dev() == named.dev() && held.ino() == named.ino() {
        Ok(())
    } else {
        Err(io::Error::other("another file replaced the temporary"))
    }
}

fn remove_temp(path: &Path, lock: &fs::File) -> io::Result<()> {
    verify_temp(path, lock)?;
    fs::remove_file(path)
}

/// How old a temporary file must be before a later writer takes it for a leftover of a
/// writer that was killed mid-write.
const STALE_TEMP: Duration = Duration::from_secs(60);

fn is_temp(name: &str) -> bool {
    let Some((base, id)) = name
        .strip_prefix('.')
        .and_then(|name| name.strip_suffix(".tmp"))
        .and_then(|name| name.rsplit_once(TEMP_MARKER))
    else {
        return false;
    };
    let Some((pid, counter)) = id.split_once('-') else {
        return false;
    };
    !base.is_empty()
        && pid
            .parse::<u32>()
            .is_ok_and(|n| n != 0 && n.to_string() == pid)
        && counter
            .parse::<u64>()
            .is_ok_and(|n| n.to_string() == counter)
}

/// Removes temporary files left in `dir` by a writer killed mid-write, once per directory
/// per process, so sync tools do not carry them around forever. Only Crema's own names are
/// touched (see [`TEMP_MARKER`]), and only once they are [`STALE_TEMP`] old.
pub(super) fn sweep_stale_temps(dir: &Path) {
    static SWEPT: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    if !SWEPT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(dir.to_path_buf())
    {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_temp(name) {
            continue;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_file())
            && let Ok(file) = crate::open_regular(&entry.path())
            && file.try_lock().is_ok()
            && file
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age >= STALE_TEMP)
        {
            let _ = remove_temp(&entry.path(), &file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn a_temporary_cannot_replace_a_file_until_its_contents_are_synced() {
        let dir = TempDir::new("staged-sync");
        let path = dir.path().join("config");
        fs::write(&path, b"previous").unwrap();
        let mut temp = Temporary::write(&path, b"updated", 0o600, Flush::BeforeRename).unwrap();
        assert!(temp.publish(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"previous");
        temp.sync().unwrap();
        temp.publish(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"updated");
    }
}
