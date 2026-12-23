//! What each album member held when it was last seen, so that an album can find a member
//! again after it was moved outside Crema.
//!
//! Unlike what recognition saw, this cannot be found again once the photo has moved: it is
//! the only proof of which photo a missing path was.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::log::{Log, Record, read_all, set_aside};
use crate::sightings::{PhotoKey, Stamp};

const MAGIC: &[u8; 16] = b"crema albumkeys1";
const READ_BLOCK: usize = 1 << 20;

/// A photo's content, twice over. The key (length, first and last 64 KB) finds candidates
/// cheaply. The full hash is what proves one: two different photos that agree at both ends
/// and in length, such as a retouched copy of an uncompressed file, have different full
/// hashes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub key: PhotoKey,
    pub full: [u8; 32],
}

impl Fingerprint {
    /// `None` when `cancel` was set before the whole file was read.
    pub fn of(path: &Path, cancel: &AtomicBool) -> io::Result<Option<Fingerprint>> {
        let key = PhotoKey::of(path)?;
        let full = match full_hash(path, cancel)? {
            Some(full) => full,
            None => return Ok(None),
        };
        Ok(Some(Fingerprint { key, full }))
    }
}

/// The hash of every byte of the file, or `None` when `cancel` was set first.
pub(crate) fn full_hash(path: &Path, cancel: &AtomicBool) -> io::Result<Option<[u8; 32]>> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut block = vec![0; READ_BLOCK];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let read = file.read(&mut block)?;
        if read == 0 {
            return Ok(Some(*hasher.finalize().as_bytes()));
        }
        hasher.update(&block[..read]);
    }
}

/// What was known of one path: the file's size and time when its content was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Known {
    pub(crate) stamp: Stamp,
    pub(crate) fingerprint: Fingerprint,
    /// The mount point the file lived under, or `None` on the system's own volume. Where
    /// that is gone, the file is on a drive that is away, not moved.
    pub(crate) volume: Option<PathBuf>,
    /// The photo is not to be followed from here: the person undid its repair, or moved it
    /// to the Trash. A new record of the file, once it is back, ends that.
    pub(crate) declined: bool,
}

impl Known {
    fn encode(&self, path: &Path) -> Vec<u8> {
        let volume = self
            .volume
            .as_deref()
            .map_or(&[][..], |v| v.as_os_str().as_bytes());
        let mut record = vec![u8::from(self.declined)];
        record.extend(self.stamp.len.to_le_bytes());
        record.extend(self.stamp.modified.to_le_bytes());
        record.extend(self.fingerprint.key.bytes());
        record.extend(self.fingerprint.full);
        record.extend((volume.len() as u16).to_le_bytes());
        record.extend(volume);
        record.extend(path.as_os_str().as_bytes());
        record
    }

    fn decode(record: &[u8]) -> Option<(PathBuf, Known)> {
        let mut record = Record(record);
        let declined = match record.take()? {
            [0] => false,
            [1] => true,
            _ => return None,
        };
        let stamp = Stamp {
            len: u64::from_le_bytes(record.take()?),
            modified: u64::from_le_bytes(record.take()?),
        };
        let key = PhotoKey::from_bytes(record.take()?);
        let full = record.take()?;
        let volume_len = u16::from_le_bytes(record.take()?) as usize;
        let volume = record.slice(volume_len)?;
        let volume = (!volume.is_empty()).then(|| OsString::from_vec(volume.to_vec()).into());
        let path = OsString::from_vec(record.0.to_vec()).into();
        let known = Known {
            stamp,
            fingerprint: Fingerprint { key, full },
            volume,
            declined,
        };
        Some((path, known))
    }
}

pub struct KeyBook {
    log: Log,
    known: HashMap<PathBuf, Known>,
}

impl KeyBook {
    /// Opens the file at `path`, making it if it is not there. A file that cannot be read
    /// whole is kept under another name, which comes back with the book, and the book holds
    /// what was readable. An error leaves the file as it was.
    pub fn open(path: &Path) -> io::Result<(KeyBook, Option<PathBuf>)> {
        let mut known = HashMap::new();
        let whole = read_all(path, MAGIC, |record| {
            let (path, entry) = Known::decode(record)?;
            known.insert(path, entry);
            Some(())
        })?;
        let aside = if whole { None } else { Some(set_aside(path)?) };
        let records = known.iter().map(|(path, entry)| Ok(entry.encode(path)));
        let log = Log::replace(path, MAGIC, records)?;
        Ok((KeyBook { log, known }, aside))
    }

    pub(crate) fn get(&self, path: &Path) -> Option<&Known> {
        self.known.get(path)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.known.len()
    }

    /// Remembers `entry` for `path`. The newest entry for a path wins.
    pub(crate) fn insert(&mut self, path: &Path, entry: Known) -> io::Result<()> {
        let written = self.log.append(&entry.encode(path)).map(drop);
        // Kept for this run even when the disk would not take it.
        self.known.insert(path.to_path_buf(), entry);
        written
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::AtomicBool;

    use super::*;
    use crate::sightings::tests::Folder;

    fn known(n: u8) -> Known {
        Known {
            stamp: Stamp {
                len: 100 + u64::from(n),
                modified: 5,
            },
            fingerprint: Fingerprint {
                key: PhotoKey::from_bytes([n; 16]),
                full: [n; 32],
            },
            volume: n
                .is_multiple_of(2)
                .then(|| PathBuf::from(format!("/mnt/drive{n}"))),
            declined: n.is_multiple_of(3),
        }
    }

    fn book_with(folder: &Folder, count: u8) -> PathBuf {
        let file = folder.0.join("keys.log");
        let (mut book, aside) = KeyBook::open(&file).unwrap();
        assert!(aside.is_none());
        for n in 1..=count {
            book.insert(&folder.0.join(format!("{n}.arw")), known(n))
                .unwrap();
        }
        file
    }

    fn files_in(folder: &Folder) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&folder.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn what_was_recorded_is_there_after_a_restart_with_the_newest_entry_of_a_path() {
        let folder = Folder::new("keybook-restart");
        let file = book_with(&folder, 3);
        let path = folder.0.join("2.arw");
        let (mut book, _) = KeyBook::open(&file).unwrap();
        assert_eq!(book.get(&path), Some(&known(2)), "a volume comes back too");
        book.insert(&path, known(9)).unwrap();
        let (book, aside) = KeyBook::open(&file).unwrap();
        assert!(aside.is_none());
        assert_eq!(book.len(), 3);
        assert_eq!(book.get(&path), Some(&known(9)));
        assert_eq!(book.get(&folder.0.join("1.arw")), Some(&known(1)));
    }

    #[test]
    fn a_path_that_is_not_text_is_recorded_as_it_is() {
        let folder = Folder::new("keybook-bytes");
        let file = folder.0.join("keys.log");
        let odd = PathBuf::from(OsString::from_vec(b"/p/caf\xe9.arw".to_vec()));
        let (mut book, _) = KeyBook::open(&file).unwrap();
        book.insert(&odd, known(2)).unwrap();
        let (book, _) = KeyBook::open(&file).unwrap();
        assert_eq!(book.get(&odd), Some(&known(2)));
    }

    #[test]
    fn a_file_cut_short_keeps_every_whole_record_and_is_set_aside() {
        let folder = Folder::new("keybook-torn");
        let file = book_with(&folder, 4);
        let bytes = fs::read(&file).unwrap();
        let last = 8 + known(4).encode(&folder.0.join("4.arw")).len();
        for cut in 1..last {
            let torn = &bytes[..bytes.len() - cut];
            fs::write(&file, torn).unwrap();
            let (book, aside) = KeyBook::open(&file).unwrap();
            let aside = aside.expect("what is left of a record is kept");
            assert_eq!(fs::read(&aside).unwrap(), torn);
            fs::remove_file(aside).unwrap();
            assert_eq!(book.len(), 3, "cut {cut}");
        }
        let (mut book, _) = KeyBook::open(&file).unwrap();
        book.insert(&folder.0.join("5.arw"), known(5)).unwrap();
        let (book, _) = KeyBook::open(&file).unwrap();
        assert_eq!(book.len(), 4, "a record written after the cut is whole");
    }

    #[test]
    fn a_damaged_length_never_passes_for_the_end_of_the_file() {
        let folder = Folder::new("keybook-length");
        let file = book_with(&folder, 4);
        let original = fs::read(&file).unwrap();
        for byte in 0..4 {
            let mut damaged = original.clone();
            damaged[16 + byte] ^= 0x40;
            fs::write(&file, &damaged).unwrap();
            let (book, aside) = KeyBook::open(&file).unwrap();
            assert_eq!(fs::read(aside.unwrap()).unwrap(), damaged);
            assert_eq!(book.len(), 0);
        }
    }

    #[test]
    fn an_empty_file_starts_again_without_a_fuss_and_a_cut_first_line_is_set_aside() {
        let folder = Folder::new("keybook-first-line");
        let file = folder.0.join("keys.log");
        fs::write(&file, b"").unwrap();
        assert!(KeyBook::open(&file).unwrap().1.is_none());
        fs::write(&file, &MAGIC[..7]).unwrap();
        let (mut book, aside) = KeyBook::open(&file).unwrap();
        assert!(aside.is_some());
        book.insert(&folder.0.join("1.arw"), known(1)).unwrap();
        let (book, _) = KeyBook::open(&file).unwrap();
        assert_eq!(book.len(), 1);
    }

    #[test]
    fn records_a_newer_one_replaced_do_not_pile_up() {
        let folder = Folder::new("keybook-tidy");
        let file = book_with(&folder, 1);
        let once = fs::metadata(&file).unwrap().len();
        let (mut book, _) = KeyBook::open(&file).unwrap();
        for _ in 0..50 {
            book.insert(&folder.0.join("1.arw"), known(1)).unwrap();
        }
        assert!(fs::metadata(&file).unwrap().len() > 10 * once);
        KeyBook::open(&file).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().len(), once);
    }

    #[test]
    fn a_damaged_record_sets_the_whole_file_aside_and_keeps_what_came_before_it() {
        let folder = Folder::new("keybook-damaged");
        let file = book_with(&folder, 4);
        let original = fs::read(&file).unwrap();
        let first = 8 + u32::from_le_bytes(original[16..20].try_into().unwrap()) as usize;
        for (at, kept) in [(16 + first + 12, 1), (original.len() - 3, 3)] {
            let mut damaged = original.clone();
            damaged[at] ^= 0xff;
            fs::write(&file, &damaged).unwrap();
            let (book, aside) = KeyBook::open(&file).unwrap();
            let aside = aside.expect("the damaged file is set aside");
            assert_eq!(fs::read(&aside).unwrap(), damaged, "nothing was lost");
            assert_eq!(book.len(), kept);
            assert_eq!(book.get(&folder.0.join("1.arw")), Some(&known(1)));
            let (again, none) = KeyBook::open(&file).unwrap();
            assert!(none.is_none(), "the new file is sound");
            assert_eq!(again.len(), kept);
        }
    }

    #[test]
    fn a_file_from_a_newer_crema_or_from_nothing_of_ours_is_set_aside_untouched() {
        let folder = Folder::new("keybook-newer");
        let file = folder.0.join("keys.log");
        for (n, content) in [
            b"crema albumkeys2 and what the next version keeps".to_vec(),
            b"this is not a key file at all".to_vec(),
        ]
        .into_iter()
        .enumerate()
        {
            fs::write(&file, &content).unwrap();
            let (mut book, aside) = KeyBook::open(&file).unwrap();
            let aside = aside.unwrap();
            assert_eq!(fs::read(&aside).unwrap(), content, "case {n}");
            assert_eq!(book.len(), 0);
            book.insert(&folder.0.join("1.arw"), known(1)).unwrap();
        }
        assert_eq!(
            files_in(&folder)
                .iter()
                .filter(|name| name.contains("unread"))
                .count(),
            2,
            "the second one does not take the place of the first"
        );
    }

    #[test]
    fn a_file_that_cannot_be_set_aside_is_left_as_it_was_and_is_an_error() {
        let folder = Folder::new("keybook-stuck");
        let sub = folder.0.join("sub");
        fs::create_dir(&sub).unwrap();
        let file = sub.join("keys.log");
        fs::write(&file, b"damaged, and the folder is read-only").unwrap();
        fs::set_permissions(&sub, std::os::unix::fs::PermissionsExt::from_mode(0o500)).unwrap();
        let opened = KeyBook::open(&file);
        fs::set_permissions(&sub, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        assert!(opened.is_err());
        assert_eq!(
            fs::read(&file).unwrap(),
            b"damaged, and the folder is read-only"
        );
    }

    #[test]
    fn a_fingerprint_changes_with_a_byte_in_the_middle_that_the_key_cannot_see() {
        let folder = Folder::new("keybook-middle");
        let mut bytes = vec![7_u8; 400 << 10];
        let a = folder.0.join("a.dng");
        fs::write(&a, &bytes).unwrap();
        bytes[200 << 10] ^= 1;
        let b = folder.0.join("b.dng");
        fs::write(&b, &bytes).unwrap();
        let no = AtomicBool::new(false);
        let (fa, fb) = (
            Fingerprint::of(&a, &no).unwrap().unwrap(),
            Fingerprint::of(&b, &no).unwrap().unwrap(),
        );
        assert_eq!(fa.key, fb.key, "the key reads only the ends");
        assert_ne!(fa.full, fb.full);
    }

    #[test]
    fn reading_a_fingerprint_stops_when_asked() {
        let folder = Folder::new("keybook-cancel");
        let file = folder.photo("a.dng", &vec![1; 3 << 20]);
        let yes = AtomicBool::new(true);
        assert_eq!(Fingerprint::of(&file, &yes).unwrap(), None);
    }
}
