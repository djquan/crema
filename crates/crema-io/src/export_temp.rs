//! Staging shared by single-file and batch exports.

use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::{FileStamp, open_regular};

const PREFIX: &str = ".crema-export.";
const STALE: Duration = Duration::from_secs(10 * 60);

/// A handle to the destination chosen before rendering the first photo.
pub struct ExportDirectory {
    held: File,
    work: PathBuf,
}

impl ExportDirectory {
    pub fn open(path: &Path) -> io::Result<Self> {
        let held = crate::open_directory(path)?;
        let real = fs::canonicalize(path)?;
        // A descriptor path lets Drop remove a staged file even after a rename.
        #[cfg(target_os = "linux")]
        let work = {
            use std::os::fd::AsRawFd;
            let fd = PathBuf::from(format!("/proc/self/fd/{}", held.as_raw_fd()));
            if fd.is_dir() { fd } else { real }
        };
        #[cfg(not(target_os = "linux"))]
        let work = real;
        let directory = Self { held, work };
        directory.work_path(path)?;
        Ok(directory)
    }

    /// Stage and publish through the held folder while the requested path still names it.
    pub fn work_path(&self, path: &Path) -> io::Result<&Path> {
        self.check(path)?;
        self.check(&self.work)?;
        Ok(&self.work)
    }

    pub fn check(&self, path: &Path) -> io::Result<()> {
        let held = self.held.metadata()?;
        if fs::metadata(path)
            .is_ok_and(|named| (named.dev(), named.ino()) == (held.dev(), held.ino()))
        {
            Ok(())
        } else {
            Err(io::Error::other(
                "the destination folder changed during export",
            ))
        }
    }
}

/// A staged export stays locked while waiting for its final name, even across sleep.
pub struct ExportTemp {
    path: PathBuf,
    file: File,
    encoded: blake3::Hasher,
}

impl Write for ExportTemp {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.file.write(bytes)?;
        self.encoded.update(&bytes[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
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
                    let temp = Self {
                        path,
                        file,
                        encoded: blake3::Hasher::new(),
                    };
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

    pub fn publish(&self, dest: &Path) -> io::Result<()> {
        self.publish_first([dest.to_owned()]).map(drop)
    }

    /// Check the encoded bytes once. A long collision search only needs to recheck the stamp.
    pub fn publish_first(&self, names: impl IntoIterator<Item = PathBuf>) -> io::Result<PathBuf> {
        self.publish_checked(names, || Ok(()))
    }

    pub(crate) fn publish_checked(
        &self,
        names: impl IntoIterator<Item = PathBuf>,
        check: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<PathBuf> {
        self.file.sync_all()?;
        let stamp = FileStamp::from_metadata(self.file.metadata()?)?;
        let changed = || io::Error::other("the temporary export changed after encoding");
        if stamp.size != self.encoded.count() {
            return Err(changed());
        }
        let encoded = self.encoded.finalize();
        if digest(&self.file, stamp.size)? != encoded {
            return Err(changed());
        }
        check()?;
        for dest in names {
            match publish_synced(&self.path, &self.file, stamp, Some(encoded), &dest) {
                Ok(()) => return Ok(dest),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    fn remove_if_same(path: &Path, file: &File) {
        if let (Ok(entry), Ok(held)) = (path.symlink_metadata(), file.metadata())
            && entry.is_file()
            && (entry.dev(), entry.ino()) == (held.dev(), held.ino())
        {
            let _ = fs::remove_file(path);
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
                && let Ok(meta) = file.metadata()
                && meta.nlink() == 1
                && meta
                    .modified()
                    .ok()
                    .and_then(|time| time.elapsed().ok())
                    .is_some_and(|age| age > STALE)
            {
                Self::remove_if_same(&path, &file);
            }
        }
    }
}

impl Drop for ExportTemp {
    fn drop(&mut self) {
        Self::remove_if_same(&self.path, &self.file);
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

/// Publishes a completed temporary file without replacing a destination. On filesystems
/// without hard links a failed copy or crash can leave a partial new file.
pub fn publish_new(temp: &Path, dest: &Path) -> io::Result<()> {
    let source = open_regular(temp)?;
    source.sync_all()?;
    publish_synced(temp, &source, FileStamp::of_file(&source)?, None, dest)
}

fn digest(mut file: &File, size: u64) -> io::Result<blake3::Hash> {
    file.rewind()?;
    let mut hash = blake3::Hasher::new();
    if io::copy(&mut file.take(size), &mut hash)? != size {
        return Err(io::Error::other("the export was cut short"));
    }
    Ok(hash.finalize())
}

fn publish_synced(
    temp: &Path,
    source: &File,
    stamp: FileStamp,
    encoded: Option<blake3::Hash>,
    dest: &Path,
) -> io::Result<()> {
    let dir = dest
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let directory = crate::open_directory(dir)?;
    let entry = temp.symlink_metadata()?;
    if entry.nlink() != 1 || FileStamp::from_metadata(entry)? != stamp {
        return Err(io::Error::other(
            "the temporary export changed after encoding",
        ));
    }
    let published = |error| {
        io::Error::other(format!(
            "{} was published but could not be synced: {error}",
            dest.display()
        ))
    };
    match fs::hard_link(temp, dest) {
        Ok(()) => {
            // A new link changes ctime. The other fields must still identify the staged file.
            if !dest
                .symlink_metadata()
                .and_then(FileStamp::from_metadata)
                .is_ok_and(|now| stamp.same_file(now))
            {
                return Err(io::Error::other(format!(
                    "{} changed during export",
                    dest.display()
                )));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
        Err(_) => {
            let expected = match encoded {
                Some(hash) => hash,
                None => digest(source, stamp.size)?,
            };
            let output = File::create_new(dest)?;
            copy_and_verify(source, stamp, expected, &output, dest).map_err(|error| {
                io::Error::other(format!(
                    "{} may contain a partial export: {error}",
                    dest.display()
                ))
            })?;
        }
    }
    directory.sync_all().map_err(published)
}

fn copy_and_verify(
    mut source: &File,
    stamp: FileStamp,
    expected: blake3::Hash,
    mut output: &File,
    dest: &Path,
) -> io::Result<()> {
    source.rewind()?;
    let count = io::copy(&mut source.take(stamp.size), &mut output)?;
    output.sync_all()?;
    if count != stamp.size || FileStamp::of_file(source)? != stamp {
        return Err(io::Error::other(
            "the temporary export changed during the copy",
        ));
    }
    let saved = FileStamp::of_file(output)?;
    if saved.size != count
        || digest(output, count)? != expected
        || FileStamp::from_metadata(dest.symlink_metadata()?)? != saved
    {
        return Err(io::Error::other("the copy changed during export"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn a_streamed_export_must_contain_every_encoded_byte_and_no_more() {
        let dir = TempDir::new("export-stream");
        let tmp = dir.path().join("stage");
        let dest = dir.path().join("album.tif");
        let bytes = b"rendered";
        let expected = blake3::hash(bytes);
        for data in [b"short".as_slice(), b"rendered more", b"replaced", bytes] {
            fs::write(&tmp, data).unwrap();
            let source = File::open(&tmp).unwrap();
            let stamp = FileStamp::of_file(&source).unwrap();
            let output = File::create_new(&dest).unwrap();
            let result = copy_and_verify(&source, stamp, expected, &output, &dest);
            assert_eq!(result.is_ok(), data == bytes);
            assert_eq!(fs::read(&dest).unwrap(), data);
            fs::remove_file(&dest).unwrap();
        }
    }

    #[test]
    fn a_shortened_or_extended_stage_cannot_change_the_size_of_a_successful_copy() {
        let dir = TempDir::new("export-size");
        let tmp = dir.path().join("stage");
        let dest = dir.path().join("album.tif");
        let bytes = b"rendered";
        for data in [b"short".as_slice(), b"rendered more"] {
            fs::write(&tmp, bytes).unwrap();
            let source = File::open(&tmp).unwrap();
            let stamp = FileStamp::of_file(&source).unwrap();
            fs::write(&tmp, data).unwrap();
            let output = File::create_new(&dest).unwrap();
            assert!(copy_and_verify(&source, stamp, blake3::hash(bytes), &output, &dest).is_err());
            assert_eq!(
                fs::read(&dest).unwrap(),
                &data[..data.len().min(bytes.len())]
            );
            fs::remove_file(&dest).unwrap();
        }
    }

    #[test]
    fn moving_a_streamed_export_away_does_not_pass_a_replacement_off_as_the_result() {
        let dir = TempDir::new("export-renamed");
        let tmp = dir.path().join("stage");
        let dest = dir.path().join("album.tif");
        let moved = dir.path().join("moved.tif");
        fs::write(&tmp, b"rendered").unwrap();
        let source = File::open(&tmp).unwrap();
        let stamp = FileStamp::of_file(&source).unwrap();
        let output = File::create_new(&dest).unwrap();
        fs::rename(&dest, &moved).unwrap();
        fs::write(&dest, b"original").unwrap();
        assert!(
            copy_and_verify(&source, stamp, blake3::hash(b"rendered"), &output, &dest).is_err()
        );
        assert_eq!(fs::read(moved).unwrap(), b"rendered");
        assert_eq!(fs::read(dest).unwrap(), b"original");
    }
}
