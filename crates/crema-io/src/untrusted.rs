//! Opening files by a name alone. A folder can hold anything under a photo's name: a FIFO,
//! which blocks whoever opens it, a link to a device that never ends, or a file far larger than
//! its kind ever is.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

/// Makes opening a FIFO return at once instead of waiting for a writer. It does nothing to a
/// regular file.
#[cfg(target_os = "linux")]
pub(crate) const O_NONBLOCK: i32 = 0o4000;
#[cfg(not(target_os = "linux"))]
pub(crate) const O_NONBLOCK: i32 = 0x4;

/// A directory that changes to a FIFO between the check and the open must not block an export.
pub fn open_directory(path: &Path) -> io::Result<fs::File> {
    if !fs::metadata(path)?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let file = fs::File::options()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(file)
}

/// Opens the regular file at `path`, following symlinks, and refuses anything else without
/// waiting on it. The name is checked first because opening some devices has effects of its
/// own, and the open file again because the name may have changed hands in between.
pub fn open_regular(path: &Path) -> io::Result<fs::File> {
    open_regular_with(path, fs::File::options().read(true))
}

pub(crate) fn open_regular_with(
    path: &Path,
    options: &mut fs::OpenOptions,
) -> io::Result<fs::File> {
    let refuse_special = |metadata: fs::Metadata| {
        if metadata.is_file() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ))
        }
    };
    refuse_special(fs::metadata(path)?)?;
    let file = options.custom_flags(O_NONBLOCK).open(path)?;
    refuse_special(file.metadata()?)?;
    Ok(file)
}

/// Opens or creates a local state file for in-place updates. It must have one name,
/// since truncating a linked log or download would also change the other file.
pub fn open_private(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::File::options();
    options
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(O_NONBLOCK);
    match options.create_new(true).open(path) {
        Ok(file) => return Ok(file),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let refuse = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file with no other links",
        )
    };
    let named = fs::symlink_metadata(path)?;
    if !named.is_file() || named.nlink() != 1 {
        return Err(refuse());
    }
    let file = options.create_new(false).open(path)?;
    let opened = file.metadata()?;
    if opened.nlink() != 1 || (opened.dev(), opened.ino()) != (named.dev(), named.ino()) {
        return Err(refuse());
    }
    Ok(file)
}

/// All of the regular file at `path`, or an error when it holds more than `most` bytes.
pub fn read_regular(path: &Path, most: u64) -> io::Result<Vec<u8>> {
    read_all(open_regular(path)?, most)
}

/// The rest of an open file, or an error when it holds more than `most` bytes.
pub(crate) fn read_all(file: fs::File, most: u64) -> io::Result<Vec<u8>> {
    let len = file.metadata()?.len();
    if len > most {
        return Err(too_large(most));
    }
    let mut bytes = Vec::new();
    let len = usize::try_from(len).map_err(|_| io::ErrorKind::FileTooLarge)?;
    bytes.try_reserve_exact(len).map_err(io::Error::other)?;
    file.take(most.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > most {
        return Err(too_large(most));
    }
    Ok(bytes)
}

pub(crate) fn too_large(most: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        format!("larger than the {} MB Crema reads", most >> 20),
    )
}
