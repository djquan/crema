use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

/// A single writer owns this private file until the lease drops.
#[derive(Debug)]
pub(crate) struct Lease(fs::File);

impl Lease {
    pub fn acquire(path: &Path) -> Result<Self, fs::TryLockError> {
        let file = crema_io::open_private(path).map_err(fs::TryLockError::Error)?;
        file.try_lock()?;
        Ok(Self(file))
    }

    #[cfg(test)]
    pub fn copy_handle(&self) -> io::Result<fs::File> {
        self.0.try_clone()
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // A child starting concurrently can hold a copy until exec. Closing
        // our descriptor alone would leave the next launch locked out.
        let _ = self.0.unlock();
    }
}

/// Creates `dir` and its missing parents for this user alone, as the XDG base directory
/// specification asks. Thumbnails are copies of the photos and settings name their folders,
/// so neither may be easier to read than the photos are. A folder that exists keeps its mode.
pub fn create(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// The single name of the open file, not a link or a replacement.
pub fn owns(path: &Path, file: &fs::File) -> io::Result<bool> {
    let held = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    Ok(held.nlink() == 1 && held.dev() == named.dev() && held.ino() == named.ino())
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// A link in place of a managed subfolder must not redirect updates or cleanup.
pub fn check_folder(dir: &Path) -> io::Result<()> {
    if metadata(dir)?.is_some_and(|meta| !meta.is_dir()) {
        return Err(io::Error::other("expected a folder, not a file or link"));
    }
    Ok(())
}

/// Leave cleanup available for a damaged or inaccessible entry, so it can say why.
pub fn has_files(dir: &Path, mut paths: impl Iterator<Item = PathBuf>) -> bool {
    check_folder(dir).is_err() || paths.any(|path| !matches!(metadata(&path), Ok(None)))
}

fn remove_file(dir: &Path, path: &Path) -> io::Result<()> {
    if path.parent() != Some(dir) {
        return Err(io::Error::other("file outside the managed folder"));
    }
    let Some(meta) = metadata(path)? else {
        return Ok(());
    };
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::Error::other(
            "expected a regular file with no other links",
        ));
    }
    let file = crema_io::open_regular(path)?;
    // A different process may still be writing a download.
    file.try_lock().map_err(io::Error::from)?;
    let held = file.metadata()?;
    check_folder(dir)?;
    if (held.dev(), held.ino()) != (meta.dev(), meta.ino()) || !owns(path, &file)? {
        return Err(io::Error::other("file changed during cleanup"));
    }
    fs::remove_file(path)
}

/// Clean up the remaining known files even if one cannot be removed.
pub fn remove_files(dir: &Path, paths: impl Iterator<Item = PathBuf>) -> io::Result<()> {
    check_folder(dir)?;
    let mut failure = None;
    for path in paths {
        if let Err(e) = remove_file(dir, &path) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            failure.get_or_insert_with(|| io::Error::new(e.kind(), format!("{name}: {e}")));
        }
    }
    if let Some(e) = failure {
        return Err(e);
    }
    if let Err(e) = fs::remove_dir(dir)
        && !matches!(
            e.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
        )
    {
        return Err(e);
    }
    Ok(())
}

/// Room for large manual albums and recognition lists. Never save a file we cannot reload.
const MAX_TEXT_BYTES: u64 = 128 << 20;

pub fn read_text(path: &Path) -> io::Result<String> {
    let bytes = crema_io::read_regular(path, MAX_TEXT_BYTES)?;
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.utf8_error()))
}

pub fn write_text(path: &Path, text: &str) -> io::Result<()> {
    if text.len() as u64 > MAX_TEXT_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    if let Some(dir) = path.parent() {
        create(dir)?;
    }
    crema_io::write_atomically(path, text.as_bytes())
}
