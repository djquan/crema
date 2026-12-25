use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;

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
