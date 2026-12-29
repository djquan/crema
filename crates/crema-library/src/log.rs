//! An append-only file of records with a checksum each.
//!
//! Some of what is kept this way can be found again from the photos, and [`Log::open`] starts
//! such a file over where it cannot be read. What cannot be found again is read with
//! [`read_all`], which says whether anything was left unread, so that the file can be
//! set aside before a sound one takes its place, as [`Log::start_over`] does.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::private_dir::{self, owns};

/// A file of records that only grows: a magic line, then for each record its length, a
/// checksum, and its bytes. A crash can only tear the last one, which is cut off on opening.
pub(crate) struct Log {
    file: File,
    /// Where the whole records end.
    end: u64,
}

/// Every kind of log begins with a name of this length.
const NAME: usize = 16;
/// What a record takes besides its bytes.
const FRAME: usize = 8;
/// More than any photo's sightings, any path, or any edits take.
pub(crate) const MOST_RECORD: usize = 64 << 20;

impl Log {
    /// Opens the file, handing each whole record to `read` until one is torn or `read`
    /// refuses it. What follows is dropped, as it would be found again. A file that does
    /// not begin with `magic` is started over.
    pub(crate) fn open(
        path: &Path,
        magic: &[u8; NAME],
        read: impl FnMut(&[u8]) -> Option<()>,
    ) -> io::Result<Log> {
        if let Some(dir) = path.parent() {
            private_dir::create(dir)?;
        }
        let mut file = crema_io::open_private(path)?;
        let len = file.metadata()?.len();
        let end = read_since(&mut file, magic, 0..len, read)?;
        if end < len {
            file.set_len(end)?;
        }
        let mut log = Log { file, end };
        if log.end == 0 {
            log.write(magic)?;
        }
        Ok(log)
    }

    /// Puts a log of `records` alone at `path`, in place of whatever is there. On an error that
    /// stays, and nothing else does: half a log could take the last room on a disk.
    pub(crate) fn replace(
        path: &Path,
        magic: &[u8; NAME],
        records: impl IntoIterator<Item = io::Result<Vec<u8>>>,
    ) -> io::Result<Log> {
        if let Some(dir) = path.parent() {
            private_dir::create(dir)?;
        }
        let (new, file) = replacement(path, magic)?;
        let mut log = Log { file, end: 0 };
        let write = || -> io::Result<()> {
            log.write(magic)?;
            log.file.set_len(log.end)?;
            let mut expected = blake3::Hasher::new();
            expected.update(magic);
            {
                let mut writer = BufWriter::with_capacity(64 << 10, &mut log.file);
                for record in records {
                    let bytes = frame(&record?)?;
                    writer.write_all(&bytes)?;
                    expected.update(&bytes);
                }
                writer.flush()?;
            }
            log.end = expected.count();
            log.file.sync_data()?;
            log.verify(&new, expected.finalize())?;
            fs::rename(&new, path)
        };
        write().inspect_err(|_| {
            if owns(&new, &log.file).unwrap_or(false) {
                let _ = fs::remove_file(&new);
            }
        })?;
        // The new log has its name, so this is no reason to go on with the old one. Until the
        // folder is synced a power cut may bring that back, which is whole too, and some
        // drives cannot sync a folder at all.
        if let Some(dir) = path.parent() {
            let _ = File::open(dir).and_then(|dir| dir.sync_all());
        }
        Ok(log)
    }

    /// Puts a log of `records` in place of one that could not be read whole, which keeps
    /// another name. That name goes again when the new log cannot be made, or every try on
    /// a full disk would leave one more.
    pub(crate) fn start_over(
        path: &Path,
        magic: &[u8; NAME],
        records: impl IntoIterator<Item = io::Result<Vec<u8>>>,
    ) -> io::Result<(Log, PathBuf)> {
        let aside = set_aside(path)?;
        match Log::replace(path, magic, records) {
            Ok(log) => Ok((log, aside)),
            Err(e) => {
                if one_file(path, &aside) {
                    let _ = fs::remove_file(&aside);
                } else if !path.exists() {
                    let _ = fs::rename(&aside, path);
                }
                Err(e)
            }
        }
    }

    /// Where the first record starts.
    pub(crate) const START: u64 = NAME as u64;

    /// How many bytes a record of `len` takes.
    pub(crate) fn taken(len: usize) -> u64 {
        (len + FRAME) as u64
    }

    /// Returns where the record starts.
    pub(crate) fn append(&mut self, record: &[u8]) -> io::Result<u64> {
        let at = self.end;
        self.write(&frame(record)?)?;
        Ok(at)
    }

    /// Puts `record` in place of the one of the same length that starts at `at`, which takes
    /// no room.
    pub(crate) fn overwrite(&mut self, at: u64, record: &[u8]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(at))?;
        self.file.write_all(&frame(record)?)
    }

    /// The record of `len` bytes that starts at `at`.
    pub(crate) fn read(&mut self, at: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut framed = vec![0; len + FRAME];
        self.file.seek(SeekFrom::Start(at))?;
        self.file.read_exact(&mut framed)?;
        match frame_parts(&framed) {
            Some((record, sum)) if record.len() == len && checksum(record) == sum => {
                Ok(record.to_vec())
            }
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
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

    /// The file, to sync it elsewhere.
    pub(crate) fn handle(&self) -> io::Result<File> {
        self.file.try_clone()
    }

    /// A lock does not prevent another writer from changing bytes in place.
    fn verify(&mut self, path: &Path, expected: blake3::Hash) -> io::Result<()> {
        let stamp = crema_io::FileStamp::of_file(&self.file)?;
        self.file.rewind()?;
        let mut stored = blake3::Hasher::new();
        if stamp.size != self.end
            || io::copy(&mut (&self.file).take(self.end), &mut stored)? != self.end
            || stored.finalize() != expected
            || crema_io::FileStamp::for_replacement(path)? != Some(stamp)
        {
            return Err(io::Error::other("the temporary log changed while writing"));
        }
        Ok(())
    }

    /// Writes at the end of the whole records.
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(self.end))?;
        if let Err(e) = self.file.write_all(bytes) {
            // Half a record would make the file look damaged.
            let _ = self.file.set_len(self.end);
            return Err(e);
        }
        self.end += bytes.len() as u64;
        Ok(())
    }
}

/// Reuse an interrupted rewrite only if its header identifies it. A crash can also
/// leave an empty file, which is indistinguishable from someone else's file.
fn replacement(path: &Path, magic: &[u8; NAME]) -> io::Result<(PathBuf, File)> {
    let mut n = 0;
    loop {
        let new = if n == 0 {
            path.with_extension("new")
        } else {
            path.with_added_extension(format!("new-{n}"))
        };
        n += 1;
        if new == path {
            continue;
        }
        let (mut file, leftover) = match File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)
        {
            Ok(file) => (file, false),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                (crema_io::open_private(&new)?, true)
            }
            Err(e) => return Err(e),
        };
        file.try_lock().map_err(io::Error::from)?;
        if leftover {
            let mut header = [0; NAME];
            if file.metadata()?.len() < Log::START {
                continue;
            }
            file.read_exact(&mut header)?;
            if &header != magic {
                continue;
            }
            if !owns(&new, &file)? {
                return Err(io::Error::other("the temporary log changed while opening"));
            }
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        return Ok((new, file));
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
    let mut framed = Vec::with_capacity(record.len() + FRAME);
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

fn frame_parts(bytes: &[u8]) -> Option<(&[u8], [u8; 4])> {
    let mut rest = Record(bytes);
    let len = u32::from_le_bytes(rest.take()?) as usize;
    if len > MOST_RECORD {
        return None;
    }
    let sum = rest.take()?;
    let record = rest.slice(len)?;
    Some((record, sum))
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

/// Follows a log without taking the writer's right to repair a torn record. The returned
/// offset only advances over complete records, so the next read retries the torn end.
pub(crate) fn read_since(
    file: &mut File,
    magic: &[u8; NAME],
    range: Range<u64>,
    mut read: impl FnMut(&[u8]) -> Option<()>,
) -> io::Result<u64> {
    let mut at = range.start;
    file.seek(SeekFrom::Start(at))?;
    let mut input = BufReader::with_capacity(64 << 10, file);
    if at == 0 {
        if range.end < Log::START {
            return Ok(0);
        }
        let mut name = [0; NAME];
        input.read_exact(&mut name)?;
        if &name != magic {
            return Ok(0);
        }
        at = Log::START;
    }
    let mut scratch = Vec::new();
    while range.end.saturating_sub(at) >= FRAME as u64 {
        let mut header = [[0; 4]; 2];
        input.read_exact(header.as_flattened_mut())?;
        let [length, sum] = header;
        let len = u32::from_le_bytes(length) as usize;
        if len > MOST_RECORD || Log::taken(len) > range.end - at {
            break;
        }
        let mut accept = |record: &[u8]| checksum(record) == sum && read(record).is_some();
        let accepted = if let Some(record) = input.buffer().get(..len) {
            let accepted = accept(record);
            input.consume(len);
            accepted
        } else {
            scratch.resize(len, 0);
            input.read_exact(&mut scratch)?;
            accept(&scratch)
        };
        if !accepted {
            break;
        }
        at += Log::taken(len);
    }
    Ok(at)
}

/// Hands each whole record of the file to `read` until one is damaged or `read` refuses it.
/// Returns whether that was all there is.
pub(crate) fn read_all(
    path: &Path,
    magic: &[u8; NAME],
    read: impl FnMut(&[u8]) -> Option<()>,
) -> io::Result<bool> {
    let mut file = match crema_io::open_regular(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        read => read?,
    };
    let len = file.metadata()?.len();
    Ok(read_since(&mut file, magic, 0..len, read)? == len)
}

/// What [`salvage`] comes upon.
pub(crate) enum Piece<T> {
    /// A whole record, where it starts, and its length.
    Record(T, u64, usize),
    /// Where unreadable data starts. A torn final record is not a gap.
    Gap(u64),
}

/// Return the open log only if it was read whole. Stream the healthy prefix once,
/// retaining just the damaged tail for the search for later records.
pub(crate) fn salvage<T>(
    path: &Path,
    magic: &[u8; NAME],
    max_bytes: u64,
    tags: &[u8],
    parse: impl Fn(&[u8]) -> Option<T>,
    mut read: impl FnMut(Piece<T>),
) -> io::Result<Option<Log>> {
    let mut file = crema_io::open_private(path)?;
    let stamp = crema_io::FileStamp::of_file(&file)?;
    if stamp.size > max_bytes {
        return Ok(None);
    }
    if stamp.size == 0 {
        let mut log = Log { file, end: 0 };
        log.write(magic)?;
        return Ok(Some(log));
    }
    let mut at = Log::START;
    let end = read_since(&mut file, magic, 0..stamp.size, |record| {
        read(Piece::Record(parse(record)?, at, record.len()));
        at += Log::taken(record.len());
        Some(())
    })?;
    if end != 0 && end < stamp.size {
        let size = usize::try_from(stamp.size - end).map_err(|_| io::ErrorKind::FileTooLarge)?;
        let mut tail = vec![0; size];
        file.seek(SeekFrom::Start(end))?;
        file.read_exact(&mut tail)?;
        salvage_tail(&tail, end, tags, parse, read);
    }
    if crema_io::FileStamp::read(path)? != stamp {
        return Err(io::Error::other("the recovery log changed while reading"));
    }
    Ok((end == stamp.size).then_some(Log { file, end }))
}

/// At least the first record is damaged. A gap could contain a settlement, so it
/// must be reported before any later edits.
fn salvage_tail<T>(
    bytes: &[u8],
    offset: u64,
    tags: &[u8],
    parse: impl Fn(&[u8]) -> Option<T>,
    mut read: impl FnMut(Piece<T>),
) {
    // Many overlapping lengths in damaged data can otherwise make recovery quadratic.
    // If the search runs out of work, the original is still kept in full.
    let mut budget = bytes.len().saturating_mul(8);
    let mut at = 0;
    let mut search = 1;
    while search < bytes.len().saturating_sub(FRAME) {
        let start = search;
        search += 1;
        if !tags.contains(&bytes[start + FRAME]) {
            continue;
        }
        let Some((record, sum)) = frame_parts(&bytes[start..]) else {
            continue;
        };
        if record.len() > budget {
            read(Piece::Gap(offset + at as u64));
            return;
        }
        budget -= record.len();
        if checksum(record) != sum {
            continue;
        }
        let Some(value) = parse(record) else {
            continue;
        };
        if start > at {
            read(Piece::Gap(offset + at as u64));
        }
        read(Piece::Record(value, offset + start as u64, record.len()));
        at = start + FRAME + record.len();
        search = at;
    }
    if at < bytes.len() && holds_a_frame(&bytes[at..]) {
        read(Piece::Gap(offset + at as u64));
    }
}

/// Whether there is as much of `bytes` as its first record says it takes.
fn holds_a_frame(bytes: &[u8]) -> bool {
    let len = bytes.first_chunk().map(|len| u32::from_le_bytes(*len));
    len.is_some_and(|len| bytes.len() >= len as usize + FRAME)
}

fn one_file(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

/// Gives the file a second name, one that nothing has yet, or where a file can have only one,
/// that name in place of its own.
fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let mut n = 1;
    loop {
        let mut name = OsString::from(path.file_stem().unwrap_or_default());
        name.push(format!("-unread-{n}.log"));
        let aside = path.with_file_name(name);
        match fs::hard_link(path, &aside) {
            Ok(()) => return Ok(aside),
            // Without hard links, the error is another one than that the name is taken.
            Err(_) if fs::symlink_metadata(&aside).is_ok() => n += 1,
            Err(e) if !path.exists() => return Err(e),
            Err(_) => return fs::rename(path, &aside).map(|()| aside),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir as Folder;

    #[test]
    fn reopening_a_complete_log_does_not_change_its_timestamp() {
        let folder = Folder::new("log-unchanged");
        let path = folder.0.join("photos.log");
        let magic = b"sixteen of these";
        let records = [vec![1; 3], vec![2; 128 * 1024], vec![3; 5]];
        let log = Log::replace(&path, magic, records.iter().cloned().map(Ok)).unwrap();
        log.file.set_modified(std::time::UNIX_EPOCH).unwrap();
        let before = log.file.metadata().unwrap().modified().unwrap();
        drop(log);

        let mut found = Vec::new();
        let log = Log::open(&path, magic, |record| {
            found.push(record.to_vec());
            Some(())
        })
        .unwrap();
        assert_eq!(found, records);
        assert_eq!(log.file.metadata().unwrap().modified().unwrap(), before);
    }

    #[test]
    fn opening_a_log_never_rewrites_a_linked_file() {
        let folder = Folder::new("log-links");
        let other = folder.0.join("other");
        let path = folder.0.join("photos.log");
        fs::write(&other, b"unrelated data").unwrap();
        for hard in [false, true] {
            if hard {
                fs::hard_link(&other, &path).unwrap();
            } else {
                std::os::unix::fs::symlink(&other, &path).unwrap();
            }
            let result = Log::open(&path, b"sixteen of these", |_| Some(()));
            assert_eq!(fs::read(&other).unwrap(), b"unrelated data");
            assert!(result.is_err());
            fs::remove_file(&path).unwrap();
        }
        fs::remove_file(&other).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(Log::open(&path, b"sixteen of these", |_| Some(())).is_err());
        assert!(!other.exists());
    }

    /// A folder cannot have a second name on any file system, as a file on some.
    #[test]
    fn what_cannot_have_two_names_is_set_aside_under_the_next_free_one() {
        let folder = Folder::new("log-aside");
        let path = folder.0.join("keys.log");
        for n in 1..4 {
            fs::create_dir(&path).unwrap();
            let aside = set_aside(&path).unwrap();
            assert_eq!(aside, folder.0.join(format!("keys-unread-{n}.log")));
            assert!(aside.is_dir() && !path.exists());
        }
        assert!(set_aside(&path).is_err(), "nothing is there");
    }

    #[test]
    fn rebuilding_a_log_leaves_unrelated_or_busy_files_at_the_temporary_name_alone() {
        let folder = Folder::new("log-collision");
        let path = folder.0.join("keys.log");
        let new = folder.0.join("keys.new");
        let magic = b"sixteen of these";
        let rebuild = || Log::replace(&path, magic, [Ok(b"new".to_vec())]);
        Log::replace(&path, magic, [Ok(b"old".to_vec())]).unwrap();
        for bytes in [b"unrelated notes about this album".as_slice(), b""] {
            fs::write(&new, bytes).unwrap();
            let mut rewritten = rebuild().unwrap();
            assert_eq!(rewritten.read(Log::START, 3).unwrap(), b"new");
            assert_eq!(fs::read(&new).unwrap(), bytes);
        }
        let before = fs::read(&path).unwrap();
        fs::write(&new, magic).unwrap();
        let busy = File::open(&new).unwrap();
        busy.try_lock().unwrap();
        assert!(rebuild().is_err());
        assert_eq!(fs::read(&new).unwrap(), magic);
        assert_eq!(fs::read(&path).unwrap(), before);
        drop(busy);
        let mut rewritten = rebuild().unwrap();
        assert_eq!(rewritten.read(Log::START, 3).unwrap(), b"new");
    }

    #[test]
    fn a_change_inside_a_temporary_log_cannot_replace_the_last_good_copy() {
        use std::os::unix::fs::FileExt;

        let folder = Folder::new("log-changed");
        let path = folder.0.join("keys.log");
        let new = folder.0.join("keys.new");
        let magic = b"sixteen of these";
        Log::replace(&path, magic, [Ok(b"old".to_vec())]).unwrap();
        let before = fs::read(&path).unwrap();
        let first = std::iter::once(Ok(vec![3; 128 << 10]));
        let last = std::iter::once_with(|| {
            let temporary = File::options().write(true).open(&new)?;
            let at = Log::START + FRAME as u64;
            assert!(temporary.metadata()?.len() > at);
            temporary.write_all_at(&[4], at)?;
            Ok(b"last".to_vec())
        });
        let result = Log::replace(&path, magic, first.chain(last));
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert!(!new.exists());
    }

    #[test]
    fn swapping_a_temporary_log_neither_publishes_nor_removes_the_replacement() {
        let folder = Folder::new("log-swapped");
        let path = folder.0.join("keys.log");
        let new = folder.0.join("keys.new");
        let magic = b"sixteen of these";
        Log::replace(&path, magic, [Ok(b"old".to_vec())]).unwrap();
        let before = fs::read(&path).unwrap();
        for fail in [false, true] {
            let notes = folder.photo("notes", b"notes");
            let records = std::iter::once_with(|| {
                fs::rename(&notes, &new)?;
                if fail {
                    return fs::read(&notes);
                }
                Ok(b"new".to_vec())
            });
            assert!(Log::replace(&path, magic, records).is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(fs::read(&new).unwrap(), b"notes");
            fs::remove_file(&new).unwrap();
        }
    }

    #[test]
    fn a_log_that_cannot_be_written_anew_leaves_the_old_one_and_no_other() {
        let folder = Folder::new("log-replace");
        let path = folder.0.join("keys.log");
        let magic = b"sixteen of these";
        let mut log = Log::replace(&path, magic, [Ok(b"one".to_vec())]).unwrap();
        let before = fs::read(&path).unwrap();
        let records = [Ok(vec![0; 3000]), Err(io::ErrorKind::StorageFull.into())];
        assert!(Log::replace(&path, magic, records).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1);
        assert_eq!(log.read(Log::START, 3).unwrap(), b"one");
    }

    #[test]
    fn a_new_log_is_the_one_in_use_even_where_the_folder_cannot_be_synced() {
        let folder = Folder::new("log-unsynced");
        let path = folder.0.join("keys.log");
        let magic = b"sixteen of these";
        // Files can be made in it, but it cannot be opened.
        let allow = |mode| fs::set_permissions(&folder.0, fs::Permissions::from_mode(mode));
        allow(0o300).unwrap();
        let log = Log::replace(&path, magic, [Ok(b"one".to_vec())]);
        allow(0o700).unwrap();
        log.unwrap().append(b"two").unwrap();
        let mut held = Vec::new();
        let whole = read_all(&path, magic, |record| {
            held.push(record.to_vec());
            Some(())
        });
        assert!(whole.unwrap());
        assert_eq!(held, [b"one", b"two"]);
    }

    #[test]
    fn only_two_names_of_one_file_are_one_file() {
        let folder = Folder::new("log-names");
        let at = |name: &str| folder.0.join(name);
        fs::write(at("a"), b"same").unwrap();
        fs::write(at("b"), b"same").unwrap();
        assert!(!one_file(&at("a"), &at("b")));
        fs::hard_link(at("a"), at("c")).unwrap();
        assert!(one_file(&at("a"), &at("c")));
    }
}
