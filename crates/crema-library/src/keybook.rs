//! What each album member held when it was last seen, so that an album can find a member
//! again after it was moved outside Crema.
//!
//! Unlike what recognition saw, this cannot be found again once the photo has moved: it is
//! the only proof of which photo a missing path was.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::log::{Log, Record, read_all};
use crate::organization::AlbumId;
use crate::readings::Readings;
use crate::sightings::{PhotoKey, Stamp};
use crate::volume::Volume;

const MAGIC: &[u8; 16] = b"crema albumkeys1";

/// A photo's content, twice over. The key (length, first and last 64 KB) finds candidates
/// cheaply. The full hash is what proves one: two different photos that agree at both ends
/// and in length, such as a retouched copy of an uncompressed file, have different full
/// hashes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    pub(crate) key: PhotoKey,
    pub(crate) full: [u8; 32],
}

/// A path in a manual album. Two albums may mean two photos by one path, one that moved away
/// and one that took its name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Membership {
    pub album: AlbumId,
    pub path: PathBuf,
}

impl Membership {
    pub fn new(album: AlbumId, path: &Path) -> Membership {
        Membership {
            album,
            path: path.to_path_buf(),
        }
    }
}

/// What was known of one member: the file's size and time when its content was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Known {
    pub(crate) stamp: Stamp,
    pub(crate) fingerprint: Fingerprint,
    /// The drive the file was on, or `None` for the system's own. While that is not mounted,
    /// the file is away, not moved.
    pub(crate) volume: Option<Volume>,
    pub(crate) follow: Follow,
}

/// Whether a photo that is not where it was is looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Follow {
    Yes,
    /// The person undid its repair, or moved it to the Trash. The photo itself, once it is
    /// back, ends that.
    Declined,
    /// Another file has its name, while the content that was recorded is elsewhere. That is
    /// a photo that moved and a new one in its place, or a photo that was edited after a
    /// copy was made, and nothing says which.
    Unsure,
}

const FOLLOWS: [Follow; 3] = [Follow::Yes, Follow::Declined, Follow::Unsure];

/// The first byte of a record that takes back what was known of a member.
const FORGOTTEN: u8 = 255;

fn encode(member: &Membership, known: Option<&Known>) -> Vec<u8> {
    let mut record = vec![known.map_or(FORGOTTEN, |known| known.follow as u8)];
    record.extend(member.album.0.to_le_bytes());
    if let Some(known) = known {
        record.extend(known.stamp.len.to_le_bytes());
        record.extend(known.stamp.modified.to_le_bytes());
        record.extend(known.fingerprint.key.bytes());
        record.extend(known.fingerprint.full);
        let (mount, id) = match &known.volume {
            Some(volume) => (volume.mount.as_os_str().as_bytes(), volume.id),
            None => (&[][..], None),
        };
        record.push(u8::from(id.is_some()));
        record.extend(id.unwrap_or_default());
        record.extend((mount.len() as u16).to_le_bytes());
        record.extend(mount);
    }
    record.extend(member.path.as_os_str().as_bytes());
    record
}

fn decode(record: &[u8]) -> Option<(Membership, Option<Known>)> {
    let mut record = Record(record);
    let [follow] = record.take()?;
    let album = AlbumId(u64::from_le_bytes(record.take()?));
    let known = if follow == FORGOTTEN {
        None
    } else {
        Some(decode_known(
            *FOLLOWS.get(usize::from(follow))?,
            &mut record,
        )?)
    };
    let path = OsString::from_vec(record.0.to_vec()).into();
    Some((Membership { album, path }, known))
}

fn decode_known(follow: Follow, record: &mut Record) -> Option<Known> {
    let stamp = Stamp {
        len: u64::from_le_bytes(record.take()?),
        modified: u64::from_le_bytes(record.take()?),
    };
    let key = PhotoKey::from_bytes(record.take()?);
    let full = record.take()?;
    let has_id = match record.take()? {
        [0] => false,
        [1] => true,
        _ => return None,
    };
    let id = record.take()?;
    let id = has_id.then_some(id);
    let mount_len = u16::from_le_bytes(record.take()?) as usize;
    let mount = record.slice(mount_len)?;
    let volume = (!mount.is_empty()).then(|| Volume {
        mount: OsString::from_vec(mount.to_vec()).into(),
        id,
    });
    Some(Known {
        stamp,
        fingerprint: Fingerprint { key, full },
        volume,
        follow,
    })
}

pub struct KeyBook {
    log: Log,
    known: HashMap<Membership, Known>,
    /// Members of which the file does not say yet what `known` does.
    unwritten: BTreeSet<Membership>,
    pub(crate) readings: Readings,
}

impl KeyBook {
    /// Opens the file at `path`, making it if it is not there. A file that cannot be read
    /// whole is kept under another name, which comes back with the book, and the book holds
    /// what was readable. An error leaves the file as it was.
    pub fn open(path: &Path) -> io::Result<(KeyBook, Option<PathBuf>)> {
        let mut known = HashMap::new();
        let whole = read_all(path, MAGIC, |record| {
            match decode(record)? {
                (member, Some(entry)) => known.insert(member, entry),
                (member, None) => known.remove(&member),
            };
            Some(())
        })?;
        let records = known
            .iter()
            .map(|(member, entry)| Ok(encode(member, Some(entry))));
        let (log, aside) = if whole {
            (Log::replace(path, MAGIC, records)?, None)
        } else {
            let (log, aside) = Log::start_over(path, MAGIC, records)?;
            (log, Some(aside))
        };
        let readings = Readings::default();
        Ok((
            KeyBook {
                log,
                known,
                unwritten: BTreeSet::new(),
                readings,
            },
            aside,
        ))
    }

    pub(crate) fn get(&self, member: &Membership) -> Option<&Known> {
        self.known.get(member)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.known.len()
    }

    /// Remembers `entry` for `member`. The newest entry of a member wins.
    pub(crate) fn insert(&mut self, member: &Membership, entry: Known) -> io::Result<()> {
        self.known.insert(member.clone(), entry);
        self.unwritten.insert(member.clone());
        self.write_down()
    }

    /// Writes down all that a disk without room did not take before.
    pub(crate) fn write_down(&mut self) -> io::Result<()> {
        while let Some(member) = self.unwritten.first() {
            let record = encode(member, self.known.get(member));
            self.log.append(&record)?;
            self.unwritten.pop_first();
        }
        Ok(())
    }

    /// Stops following each of `members` until its photo is where the album says again.
    pub fn decline(&mut self, members: &[Membership]) -> io::Result<()> {
        for member in members {
            if let Some(known) = self.known.get_mut(member)
                && known.follow != Follow::Declined
            {
                known.follow = Follow::Declined;
                self.unwritten.insert(member.clone());
            }
        }
        self.write_down()
    }

    /// The person put the photos that are at the paths of `members` now in the album, so what
    /// was known of other ones by those paths no longer counts.
    pub fn choose(&mut self, members: &[Membership]) -> io::Result<()> {
        for member in members {
            let one = |known: &Known| {
                known.follow == Follow::Yes && Stamp::of(&member.path).ok() == Some(known.stamp)
            };
            if !self.known.get(member).is_none_or(one) {
                self.known.remove(member);
                self.unwritten.insert(member.clone());
            }
        }
        self.write_down()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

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
            volume: n.is_multiple_of(2).then(|| Volume {
                mount: format!("/mnt/drive{n}").into(),
                id: n.is_multiple_of(4).then_some([n; 16]),
            }),
            follow: FOLLOWS[usize::from(n % 3)],
        }
    }

    fn at(folder: &Folder, name: &str) -> Membership {
        Membership::new(AlbumId(3), &folder.0.join(name))
    }

    fn book_with(folder: &Folder, count: u8) -> PathBuf {
        let file = folder.0.join("keys.log");
        let (mut book, aside) = KeyBook::open(&file).unwrap();
        assert!(aside.is_none());
        for n in 1..=count {
            book.insert(&at(folder, &format!("{n}.arw")), known(n))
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
        let file = book_with(&folder, 5);
        let path = at(&folder, "2.arw");
        let (mut book, _) = KeyBook::open(&file).unwrap();
        for n in 1..=5 {
            let path = at(&folder, &format!("{n}.arw"));
            assert_eq!(book.get(&path), Some(&known(n)), "with its drive");
        }
        book.insert(&path, known(9)).unwrap();
        let (book, aside) = KeyBook::open(&file).unwrap();
        assert!(aside.is_none());
        assert_eq!(book.len(), 5);
        assert_eq!(book.get(&path), Some(&known(9)));
        assert_eq!(book.get(&at(&folder, "1.arw")), Some(&known(1)));
    }

    #[test]
    fn a_path_in_two_albums_is_known_apart_and_forgotten_for_one_of_them() {
        let folder = Folder::new("keybook-two-albums");
        let file = folder.0.join("keys.log");
        let path = folder.photo("1.arw", b"another photo by now");
        let of = |album| Membership::new(AlbumId(album), &path);
        let (mut book, _) = KeyBook::open(&file).unwrap();
        book.insert(&of(1), known(3)).unwrap();
        book.insert(&of(2), known(3)).unwrap();
        book.choose(&[of(2)]).unwrap();
        let (mut book, _) = KeyBook::open(&file).unwrap();
        assert_eq!(
            (book.get(&of(1)), book.get(&of(2))),
            (Some(&known(3)), None)
        );
        let same = Known {
            stamp: Stamp::of(&path).unwrap(),
            ..known(3)
        };
        book.insert(&of(2), same.clone()).unwrap();
        book.choose(&[of(2)]).unwrap();
        assert_eq!(book.get(&of(2)), Some(&same), "nothing to read again");
        book.decline(&[of(2)]).unwrap();
        book.choose(&[of(2)]).unwrap();
        assert_eq!(book.get(&of(2)), None, "it is wanted after all");
    }

    #[test]
    fn a_path_that_is_not_text_is_recorded_as_it_is() {
        let folder = Folder::new("keybook-bytes");
        let file = folder.0.join("keys.log");
        let odd = PathBuf::from(OsString::from_vec(b"/p/caf\xe9.arw".to_vec()));
        let odd = Membership::new(AlbumId(1), &odd);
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
        let last = 8 + encode(&at(&folder, "4.arw"), Some(&known(4))).len();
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
        book.insert(&at(&folder, "5.arw"), known(5)).unwrap();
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
        book.insert(&at(&folder, "1.arw"), known(1)).unwrap();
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
            book.insert(&at(&folder, "1.arw"), known(1)).unwrap();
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
        for (spot, kept) in [(16 + first + 12, 1), (original.len() - 3, 3)] {
            let mut damaged = original.clone();
            damaged[spot] ^= 0xff;
            fs::write(&file, &damaged).unwrap();
            let (book, aside) = KeyBook::open(&file).unwrap();
            let aside = aside.expect("the damaged file is set aside");
            assert_eq!(fs::read(&aside).unwrap(), damaged, "nothing was lost");
            assert_eq!(book.len(), kept);
            assert_eq!(book.get(&at(&folder, "1.arw")), Some(&known(1)));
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
            book.insert(&at(&folder, "1.arw"), known(1)).unwrap();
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
    fn a_new_file_that_cannot_be_made_does_not_leave_one_more_copy_at_every_try() {
        let folder = Folder::new("keybook-full");
        let file = folder.0.join("keys.log");
        fs::write(&file, b"damaged").unwrap();
        // Stands where the new file is written, so that every try fails as on a full disk.
        fs::create_dir(folder.0.join("keys.new")).unwrap();
        for _ in 0..3 {
            assert!(KeyBook::open(&file).is_err());
        }
        assert_eq!(files_in(&folder), ["keys.log", "keys.new"]);
        assert_eq!(fs::read(&file).unwrap(), b"damaged");
    }
}
