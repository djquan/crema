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
}

impl FileStamp {
    pub fn read(photo: &Path) -> io::Result<FileStamp> {
        let file = fs::metadata(photo)?;
        if !file.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular photo file",
            ));
        }
        Ok(FileStamp {
            modified: file.modified()?,
            size: file.len(),
        })
    }
}
