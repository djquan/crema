//! What files were found to hold since Crema started, so that a look that is cut short, or
//! made again, does not read them again.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crema_io::{FileStamp, open_regular};

use crate::keybook::Fingerprint;
use crate::sightings::{PhotoKey, Stamp};

const READ_BLOCK: usize = 1 << 20;

/// A file as it was when it was read. The time of the last change to the file or its name is
/// in it because, unlike the modified time, no tool can put it back after a rewrite. Two frames
/// of a burst can share their size and modified time, and then only this and the inode tell
/// that one took the name of the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct State {
    pub(crate) stamp: Stamp,
    /// Seconds and nanoseconds since 1970.
    pub(crate) changed: (i64, i64),
    pub(crate) inode: u64,
}

impl State {
    pub(crate) fn of(path: &Path) -> io::Result<State> {
        State::of_metadata(&fs::metadata(path)?)
    }

    /// An error for anything but a file, because opening a pipe could wait forever.
    pub(crate) fn of_metadata(meta: &fs::Metadata) -> io::Result<State> {
        if !meta.is_file() {
            return Err(io::Error::other("it is not a file"));
        }
        Ok(State {
            stamp: Stamp::new(meta.len(), meta.modified().ok()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            inode: meta.ino(),
        })
    }
}

impl From<FileStamp> for State {
    fn from(file: FileStamp) -> Self {
        Self {
            stamp: Stamp::new(file.size, Some(file.modified)),
            changed: file.changed,
            inode: file.inode,
        }
    }
}

struct Reading {
    file: FileStamp,
    key: PhotoKey,
    full: Option<[u8; 32]>,
}

/// A file read in part.
struct Underway {
    path: PathBuf,
    file: FileStamp,
    hasher: blake3::Hasher,
    at: u64,
}

#[derive(Default)]
pub(crate) struct Readings {
    done: HashMap<PathBuf, Reading>,
    underway: Option<Underway>,
    /// How many files were read at both ends, and how many whole.
    pub(crate) keyed: usize,
    pub(crate) hashed: usize,
}

impl Readings {
    /// Whether [`Readings::key`] would have to read the file.
    pub(crate) fn unread(&self, path: &Path) -> bool {
        self.known(path).is_none()
    }

    /// The state in which the file was read, unless it changed since.
    pub(crate) fn state(&self, path: &Path) -> Option<State> {
        self.known(path).map(|reading| reading.file.into())
    }

    fn known(&self, path: &Path) -> Option<&Reading> {
        let reading = self.done.get(path)?;
        (FileStamp::read(path).ok()? == reading.file).then_some(reading)
    }

    pub(crate) fn key(&mut self, path: &Path) -> io::Result<PhotoKey> {
        if let Some(reading) = self.known(path) {
            return Ok(reading.key);
        }
        self.keyed += 1;
        let (key, file) = PhotoKey::stamped(path)?;
        self.done.insert(
            path.to_path_buf(),
            Reading {
                file,
                key,
                full: None,
            },
        );
        Ok(key)
    }

    /// The hash of every byte with the key, or `None` when `cancel` was set first. The next
    /// call for the same file goes on where this one stopped.
    pub(crate) fn whole(
        &mut self,
        path: &Path,
        cancel: &AtomicBool,
    ) -> io::Result<Option<Fingerprint>> {
        let key = self.key(path)?;
        let reading = self.done.get_mut(path).expect("key recorded the photo");
        if let Some(full) = reading.full {
            return Ok(Some(Fingerprint { key, full }));
        }
        let stamp = reading.file;
        let mut file = open_regular(path)?;
        if FileStamp::of_file(&file)? != stamp {
            return Err(io::Error::other("photo changed before reading"));
        }
        let mut underway = self
            .underway
            .take()
            .filter(|underway| underway.path == path && underway.file == stamp)
            .unwrap_or_else(|| {
                self.hashed += 1;
                Underway {
                    path: path.to_path_buf(),
                    file: stamp,
                    hasher: blake3::Hasher::new(),
                    at: 0,
                }
            });
        file.seek(SeekFrom::Start(underway.at))?;
        let mut block = vec![0; stamp.size.min(READ_BLOCK as u64) as usize];
        loop {
            if cancel.load(Ordering::Relaxed) {
                self.underway = Some(underway);
                return Ok(None);
            }
            if underway.at == stamp.size {
                break;
            }
            let len = (stamp.size - underway.at).min(READ_BLOCK as u64) as usize;
            file.read_exact(&mut block[..len])?;
            underway.hasher.update(&block[..len]);
            underway.at += len as u64;
        }
        unchanged(path, stamp)?;
        let full = *underway.hasher.finalize().as_bytes();
        reading.full = Some(full);
        Ok(Some(Fingerprint { key, full }))
    }
}

fn unchanged(path: &Path, stamp: FileStamp) -> io::Result<()> {
    if FileStamp::read(path)? == stamp {
        return Ok(());
    }
    Err(io::Error::other("it changed while it was read"))
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::time::SystemTime;

    use super::*;
    use crate::testing::TempDir as Folder;

    static GO: AtomicBool = AtomicBool::new(false);
    static STOP: AtomicBool = AtomicBool::new(true);

    #[test]
    fn a_byte_in_the_middle_changes_the_whole_but_not_the_key() {
        let folder = Folder::new("readings-middle");
        let mut bytes = vec![7_u8; 400 << 10];
        let a = folder.photo("a.dng", &bytes);
        bytes[200 << 10] ^= 1;
        let b = folder.photo("b.dng", &bytes);
        let mut readings = Readings::default();
        let a = readings.whole(&a, &GO).unwrap().unwrap();
        let b = readings.whole(&b, &GO).unwrap().unwrap();
        assert_eq!(a.key, b.key, "the key reads only the ends");
        assert_ne!(a.full, b.full);
        assert_eq!(b.full, *blake3::hash(&bytes).as_bytes());
    }

    #[test]
    fn a_file_is_read_once_until_it_changes_even_when_its_time_is_put_back() {
        let folder = Folder::new("readings-once");
        let path = folder.photo("a.dng", &[1; 9000]);
        let when = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let put_back = || {
            let file = File::options().write(true).open(&path).unwrap();
            file.set_modified(when).unwrap();
        };
        put_back();
        let mut readings = Readings::default();
        let first = readings.whole(&path, &GO).unwrap();
        assert_eq!(readings.whole(&path, &GO).unwrap(), first);
        assert!(!readings.unread(&path));
        assert_eq!((readings.keyed, readings.hashed), (1, 1));
        let stamp = Stamp::of(&path).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&path, [2; 9000]).unwrap();
        put_back();
        assert_eq!(
            Stamp::of(&path).unwrap(),
            stamp,
            "size and time say nothing"
        );
        assert!(readings.unread(&path));
        assert_ne!(readings.whole(&path, &GO).unwrap(), first);
    }

    #[test]
    fn reading_stops_when_asked_and_goes_on_where_it_was() {
        let folder = Folder::new("readings-stop");
        let bytes: Vec<u8> = (0..5_000_000_u32).map(|n| (n % 251) as u8).collect();
        let path = folder.photo("a.dng", &bytes);
        let mut readings = Readings::default();
        assert_eq!(readings.whole(&path, &STOP).unwrap(), None);
        let mut hasher = blake3::Hasher::new();
        hasher.update(&bytes[..3 << 20]);
        let underway = readings.underway.as_mut().unwrap();
        (underway.hasher, underway.at) = (hasher, 3 << 20);
        let read = readings.whole(&path, &GO).unwrap().unwrap();
        assert_eq!(read.full, *blake3::hash(&bytes).as_bytes());
        assert_eq!(readings.hashed, 1, "it was not begun again");
    }

    #[test]
    fn what_was_read_of_a_file_that_changed_since_is_not_used() {
        let folder = Folder::new("readings-half");
        let path = folder.photo("a.dng", &[1; 3 << 20]);
        let mut readings = Readings::default();
        assert_eq!(readings.whole(&path, &STOP).unwrap(), None);
        let underway = readings.underway.as_mut().unwrap();
        underway.hasher.update(&[1; 1 << 20]);
        underway.at = 1 << 20;
        let bytes = vec![2; 2 << 20];
        fs::write(&path, &bytes).unwrap();
        let read = readings.whole(&path, &GO).unwrap().unwrap();
        assert_eq!(read.full, *blake3::hash(&bytes).as_bytes());
    }
    #[test]
    fn a_file_is_not_gone_on_with_in_the_middle_of_another_of_its_size() {
        let folder = Folder::new("readings-other");
        let one = folder.photo("a.dng", &[1; 3 << 20]);
        let two = folder.photo("b.dng", &[2; 3 << 20]);
        let mut readings = Readings::default();
        assert_eq!(readings.whole(&one, &STOP).unwrap(), None);
        let underway = readings.underway.as_mut().unwrap();
        underway.hasher.update(&[1; 1 << 20]);
        underway.at = 1 << 20;
        let read = readings.whole(&two, &GO).unwrap().unwrap();
        assert_eq!(read.full, *blake3::hash(&[2; 3 << 20]).as_bytes());
    }

    #[test]
    fn a_replaced_photo_never_gets_the_other_files_fingerprint() {
        use std::os::unix::fs::symlink;
        let folder = Folder::new("readings-replaced");
        let files =
            [1, 2].map(|value| folder.photo(&format!("{value}.dng"), &vec![value; 192 << 10]));
        let fingerprints = files.each_ref().map(|file| Fingerprint {
            key: PhotoKey::of(file).unwrap(),
            full: *blake3::hash(&fs::read(file).unwrap()).as_bytes(),
        });
        let photo = folder.0.join("selection.dng");
        let replacement = folder.0.join("switch");
        symlink(&files[0], &photo).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for i in 0..500 {
                    symlink(&files[i % 2], &replacement).unwrap();
                    fs::rename(&replacement, &photo).unwrap();
                }
            });
            for _ in 0..200 {
                if let Ok(Some(read)) = Readings::default().whole(&photo, &GO) {
                    assert!(fingerprints.contains(&read), "mixed two photos: {read:?}");
                }
            }
        });
        assert_eq!(
            Readings::default().whole(&photo, &GO).unwrap(),
            Some(fingerprints[1])
        );
    }

    #[test]
    fn a_file_that_changed_while_it_was_read_was_not_read() {
        let folder = Folder::new("readings-during");
        let path = folder.photo("a.dng", &[1; 9000]);
        let state = FileStamp::read(&path).unwrap();
        assert!(unchanged(&path, state).is_ok());
        fs::write(&path, [2; 9001]).unwrap();
        assert!(unchanged(&path, state).is_err());
    }
}
