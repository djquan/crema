//! Staging shared by single-file and batch exports.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::export::publish_synced;
use crate::open_regular;

const PREFIX: &str = ".crema-export.";
const STALE: Duration = Duration::from_secs(10 * 60);

/// A staged export stays locked while waiting for its final name, even across sleep.
pub struct ExportTemp {
    path: PathBuf,
    file: File,
}

impl ExportTemp {
    pub fn new(dir: &Path) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = dir.join(format!(
                "{PREFIX}{}.{}.tmp",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            match File::create_new(&path) {
                Ok(file) => {
                    let temp = Self { path, file };
                    // Volumes without locks also skip cleanup.
                    if let Err(e) = temp.file.lock()
                        && e.kind() != io::ErrorKind::Unsupported
                    {
                        return Err(e);
                    }
                    return Ok(temp);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub fn file(&mut self) -> &mut File {
        &mut self.file
    }

    pub fn publish(&self, dest: &Path) -> io::Result<()> {
        self.publish_first([dest.to_owned()]).map(drop)
    }

    /// Sync the bytes once, then try names exclusively until one succeeds.
    pub fn publish_first(&self, names: impl IntoIterator<Item = PathBuf>) -> io::Result<PathBuf> {
        self.file.sync_all()?;
        for dest in names {
            self.check_path()?;
            match publish_synced(&self.path, &self.file, &dest) {
                Ok(()) => return Ok(dest),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    fn check_path(&self) -> io::Result<()> {
        let file = self.file.metadata()?;
        let entry = self.path.symlink_metadata()?;
        if entry.is_file() && (entry.dev(), entry.ino()) == (file.dev(), file.ino()) {
            Ok(())
        } else {
            Err(io::Error::other("the temporary export was replaced"))
        }
    }

    /// Remove old, unlocked regular files with exactly the name this writer generates.
    pub fn cleanup(dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if !entry.file_name().to_str().is_some_and(other_export)
                || !entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                continue;
            }
            let path = entry.path();
            let Ok(file) = open_regular(&path) else {
                continue;
            };
            if file.try_lock().is_ok()
                && file
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|time| time.elapsed().ok())
                    .is_some_and(|age| age > STALE)
            {
                drop(Self { path, file });
            }
        }
    }
}

impl Drop for ExportTemp {
    fn drop(&mut self) {
        if self.check_path().is_ok() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn other_export(name: &str) -> bool {
    let Some((pid, counter)) = name
        .strip_prefix(PREFIX)
        .and_then(|s| s.strip_suffix(".tmp"))
        .and_then(|s| s.split_once('.'))
    else {
        return false;
    };
    pid.parse::<u32>()
        .is_ok_and(|n| n != 0 && n != std::process::id() && n.to_string() == pid)
        && counter
            .parse::<u64>()
            .is_ok_and(|n| n.to_string() == counter)
}
