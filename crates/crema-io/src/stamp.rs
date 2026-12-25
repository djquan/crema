use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::SystemTime;
use std::{fs, io};

/// How a photo's file looked from outside at some moment. Another photo that took its name
/// looks different, and so does the photo once something wrote to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    /// When it was last written.
    pub modified: SystemTime,
    pub size: u64,
    pub device: u64,
    pub inode: u64,
    /// Status change time also catches edits that restore the modification time.
    pub changed: (i64, i64),
}

impl FileStamp {
    /// An output that can be replaced in place, or no entry. Never follow a final link.
    pub fn for_replacement(path: &Path) -> io::Result<Option<FileStamp>> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(io::Error::other(
                "expected a regular file with no other links",
            ));
        }
        Self::from_metadata(meta).map(Some)
    }

    pub fn read(photo: &Path) -> io::Result<FileStamp> {
        Self::from_metadata(fs::metadata(photo)?)
    }

    /// Check the file behind the name before acting on a scanned photo.
    pub fn opened(photo: &Path) -> io::Result<FileStamp> {
        Self::of_file(&crate::open_regular(photo)?)
    }

    /// The file behind an already open handle, even if another file took its name.
    pub fn of_file(file: &fs::File) -> io::Result<FileStamp> {
        Self::from_metadata(file.metadata()?)
    }

    /// A rename can change the status time. Use only with evidence of a move.
    pub fn same_file(self, other: Self) -> bool {
        Self {
            changed: other.changed,
            ..self
        } == other
    }

    /// Album records predate device numbers. Use only for matching a verified move.
    pub fn recorded(self) -> Self {
        Self { device: 0, ..self }
    }

    pub(crate) fn from_metadata(file: fs::Metadata) -> io::Result<FileStamp> {
        if !file.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular photo file",
            ));
        }
        Ok(FileStamp {
            modified: file.modified()?,
            size: file.len(),
            device: file.dev(),
            inode: file.ino(),
            changed: (file.ctime(), file.ctime_nsec()),
        })
    }
}
