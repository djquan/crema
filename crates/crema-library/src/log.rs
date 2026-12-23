//! An append-only file of records with a checksum each.
//!
//! Some of what is kept this way can be found again from the photos, and [`Log::open`] starts
//! such a file over where it cannot be read. What cannot be found again is read with
//! [`read_all`], which says whether anything was left unread, so that the file can be
//! [`set_aside`] before [`Log::replace`] puts a sound one in its place.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::private_dir;

/// A file of records that only grows: a magic line, then for each record its length, a
/// checksum, and its bytes. A crash can only tear the last one, which is cut off on opening.
pub(crate) struct Log {
    file: File,
    /// Where the whole records end.
    end: u64,
}

/// Every kind of log begins with a name of this length.
const NAME: usize = 16;
/// More than any photo's sightings or any path takes.
const MOST_RECORD: usize = 16 << 20;

impl Log {
    /// Opens the file, handing each whole record to `read` until one is torn or `read`
    /// refuses it. What follows is dropped, as it would be found again. A file that does
    /// not begin with `magic` is started over.
    pub(crate) fn open(
        path: &Path,
        magic: &[u8; NAME],
        mut read: impl FnMut(&[u8]) -> Option<()>,
    ) -> io::Result<Log> {
        if let Some(dir) = path.parent() {
            private_dir::create(dir)?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let mut end = 0;
        if let Some(mut rest) = bytes.strip_prefix(magic) {
            while let Some((record, after)) = next_record(rest)
                && read(record).is_some()
            {
                rest = after;
            }
            end = bytes.len() - rest.len();
        }
        let mut log = Log {
            file,
            end: end as u64,
        };
        log.file.set_len(log.end)?;
        if log.end == 0 {
            log.write(magic)?;
        }
        Ok(log)
    }

    /// Puts a log of `records` alone at `path`, in place of whatever is there.
    pub(crate) fn replace(
        path: &Path,
        magic: &[u8; NAME],
        records: impl IntoIterator<Item = io::Result<Vec<u8>>>,
    ) -> io::Result<Log> {
        let new = path.with_extension("new");
        match fs::remove_file(&new) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut log = Log::open(&new, magic, |_| None)?;
        for record in records {
            log.append(&record?)?;
        }
        log.sync()?;
        fs::rename(&new, path)?;
        if let Some(dir) = path.parent() {
            File::open(dir)?.sync_all()?;
        }
        Ok(log)
    }

    pub(crate) fn append(&mut self, record: &[u8]) -> io::Result<()> {
        self.write(&frame(record)?)
    }

    pub(crate) fn len(&self) -> u64 {
        self.end
    }

    /// Forgets every record.
    pub(crate) fn empty(&mut self) -> io::Result<()> {
        let magic = NAME as u64;
        self.file.set_len(magic)?;
        self.end = magic;
        Ok(())
    }

    pub(crate) fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    /// Writes at the end of the whole records, over whatever a failed write left there.
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(self.end))?;
        self.file.write_all(bytes)?;
        self.end += bytes.len() as u64;
        Ok(())
    }
}

/// A record as it is written: its length, its checksum, and its bytes.
fn frame(record: &[u8]) -> io::Result<Vec<u8>> {
    if record.len() > MOST_RECORD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too much to record",
        ));
    }
    let mut framed = Vec::with_capacity(record.len() + 8);
    framed.extend((record.len() as u32).to_le_bytes());
    framed.extend(checksum(record));
    framed.extend(record);
    Ok(framed)
}

fn checksum(record: &[u8]) -> [u8; 4] {
    let hash = blake3::hash(record);
    let [a, b, c, d, ..] = *hash.as_bytes();
    [a, b, c, d]
}

fn next_record(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut rest = Record(bytes);
    let len = u32::from_le_bytes(rest.take()?) as usize;
    let sum = rest.take()?;
    let record = rest.slice(len)?;
    (checksum(record) == sum).then_some((record, rest.0))
}

/// Bytes read from the front.
pub(crate) struct Record<'a>(pub(crate) &'a [u8]);

impl<'a> Record<'a> {
    pub(crate) fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (taken, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*taken)
    }

    pub(crate) fn slice(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    pub(crate) fn float(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take()?)).filter(|v| v.is_finite())
    }
}

/// Hands each whole record of the file to `read` until one is damaged or `read` refuses it.
/// Returns whether that was all there is.
pub(crate) fn read_all(
    path: &Path,
    magic: &[u8; NAME],
    mut read: impl FnMut(&[u8]) -> Option<()>,
) -> io::Result<bool> {
    let bytes = match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        read => read?,
    };
    let Some(mut rest) = bytes.strip_prefix(magic) else {
        return Ok(bytes.is_empty());
    };
    while let Some((record, after)) = next_record(rest)
        && read(record).is_some()
    {
        rest = after;
    }
    Ok(rest.is_empty())
}

/// Gives the file a second name, one that nothing has yet.
pub(crate) fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let mut n = 1;
    loop {
        let mut name = OsString::from(path.file_stem().unwrap_or_default());
        name.push(format!("-unread-{n}.log"));
        let aside = path.with_file_name(name);
        match fs::hard_link(path, &aside) {
            Ok(()) => return Ok(aside),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}
