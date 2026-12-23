//! What recognition saw in each photo. It can all be found again from the photos, so a file
//! that cannot be read is started over; the names people give are kept in `people.rs`.
//!
//! Photos are known by what is in them, not where they are, so moving or renaming one does
//! not mean looking at it again.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crema_vision::{Embedding, Kind, Rect, Sighting, Species};
use serde::{Deserialize, Serialize};

use crate::models::PeopleModel;
use crate::private_dir;

/// A photo by its content: the hash of its length, its first block, and its last.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PhotoKey([u8; 16]);

impl PhotoKey {
    const BLOCK: u64 = 64 << 10;

    pub fn of(path: &Path) -> io::Result<PhotoKey> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut hasher = blake3::Hasher::new();
        hasher.update(&len.to_le_bytes());
        io::copy(&mut (&mut file).take(Self::BLOCK), &mut hasher)?;
        file.seek(SeekFrom::Start(len.saturating_sub(Self::BLOCK)))?;
        io::copy(&mut file.take(Self::BLOCK), &mut hasher)?;
        let mut key = [0; 16];
        key.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
        Ok(PhotoKey(key))
    }
}

impl PhotoKey {
    pub(crate) fn bytes(self) -> [u8; 16] {
        self.0
    }

    pub(crate) fn from_bytes(bytes: [u8; 16]) -> PhotoKey {
        PhotoKey(bytes)
    }
}

impl fmt::Display for PhotoKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for PhotoKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PhotoKey({self})")
    }
}

impl From<PhotoKey> for String {
    fn from(key: PhotoKey) -> String {
        key.to_string()
    }
}

impl TryFrom<String> for PhotoKey {
    type Error = String;

    fn try_from(text: String) -> Result<PhotoKey, String> {
        u128::from_str_radix(&text, 16)
            .ok()
            .filter(|_| text.len() == 32 && !text.starts_with('+'))
            .map(|value| PhotoKey(value.to_be_bytes()))
            .ok_or_else(|| format!("{text:?} does not name a photo"))
    }
}

/// What was looked for, by the model that did: vectors of two models cannot be compared, so
/// each has its own file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    People(PeopleModel),
    Pets,
}

impl Subject {
    fn file(self) -> &'static str {
        match self {
            Subject::People(PeopleModel::Small) => "people-small.log",
            Subject::People(PeopleModel::Large) => "people-large.log",
            Subject::Pets => "pets.log",
        }
    }
}

/// Where each subject was seen, for readers that must not disturb a look going on: the file
/// is read and never opened for writing, so a torn end is left for the look to cut off.
pub(crate) fn places(dir: &Path, subject: Subject) -> HashMap<PhotoKey, Vec<Rect>> {
    let mut places: HashMap<PhotoKey, Vec<Rect>> = HashMap::new();
    let Ok(bytes) = fs::read(dir.join(subject.file())) else {
        return places;
    };
    let mut rest = bytes.strip_prefix(MAGIC).unwrap_or_default();
    while let Some((record, after)) = next_record(rest)
        && let Some((key, seen)) = read_look(record)
    {
        places.insert(key, seen.iter().map(|s| s.rect).collect());
        rest = after;
    }
    places
}

/// The sightings of one subject, on disk and in memory.
pub struct Sightings {
    log: Log,
    photos: HashMap<PhotoKey, Vec<Sighting>>,
}

impl Sightings {
    pub fn open(dir: &Path, subject: Subject) -> io::Result<Sightings> {
        let mut photos = HashMap::new();
        let log = Log::open(&dir.join(subject.file()), |record| {
            let (key, seen) = read_look(record)?;
            photos.insert(key, seen);
            Some(())
        })?;
        Ok(Sightings { log, photos })
    }

    /// What was seen in the photo, or `None` when it has not been looked at.
    pub fn get(&self, key: PhotoKey) -> Option<&[Sighting]> {
        self.photos.get(&key).map(Vec::as_slice)
    }

    /// Every photo looked at, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = (PhotoKey, &[Sighting])> {
        self.photos
            .iter()
            .map(|(&key, seen)| (key, seen.as_slice()))
    }

    pub fn insert(&mut self, key: PhotoKey, seen: Vec<Sighting>) -> io::Result<()> {
        self.log.append(&write_look(key, &seen))?;
        self.photos.insert(key, seen);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    /// Since 1970, in nanoseconds; 0 for a time before that or one the disk does not keep.
    modified: u64,
}

impl Stamp {
    fn of(path: &Path) -> io::Result<Stamp> {
        let meta = fs::metadata(path)?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Ok(Stamp {
            len: meta.len(),
            modified: modified.map_or(0, |d| d.as_nanos() as u64),
        })
    }
}

/// Which photo each path held when it was last looked at, so that an unchanged file is not
/// opened again.
pub struct PhotoKeys {
    log: Log,
    paths: HashMap<PathBuf, (Stamp, PhotoKey)>,
}

impl PhotoKeys {
    pub fn open(dir: &Path) -> io::Result<PhotoKeys> {
        let mut paths = HashMap::new();
        let log = Log::open(&dir.join("photos.log"), |record| {
            let mut record = Record(record);
            let stamp = Stamp {
                len: u64::from_le_bytes(record.take()?),
                modified: u64::from_le_bytes(record.take()?),
            };
            let key = PhotoKey(record.take()?);
            let path = OsString::from_vec(record.0.to_vec()).into();
            paths.insert(path, (stamp, key));
            Some(())
        })?;
        Ok(PhotoKeys { log, paths })
    }

    /// The photo `path` held at its last look, without touching the disk.
    pub fn known(&self, path: &Path) -> Option<PhotoKey> {
        self.paths.get(path).map(|&(_, key)| key)
    }

    /// The photo `path` holds now.
    pub fn key(&mut self, path: &Path) -> io::Result<PhotoKey> {
        let stamp = Stamp::of(path)?;
        if let Some(&(known, key)) = self.paths.get(path)
            && known == stamp
        {
            return Ok(key);
        }
        let key = PhotoKey::of(path)?;
        let mut record = Vec::new();
        record.extend(stamp.len.to_le_bytes());
        record.extend(stamp.modified.to_le_bytes());
        record.extend(key.0);
        record.extend(path.as_os_str().as_bytes());
        self.log.append(&record)?;
        self.paths.insert(path.to_path_buf(), (stamp, key));
        Ok(key)
    }
}

/// A file of records that only grows: a magic line, then for each record its length, a
/// checksum, and its bytes. A crash can only tear the last one, which is cut off on opening.
pub(crate) struct Log {
    file: File,
    /// Where the whole records end.
    end: u64,
}

const MAGIC: &[u8; 16] = b"crema sightings1";
/// More than any photo's sightings or any path takes.
const MOST_RECORD: usize = 16 << 20;

impl Log {
    fn open(path: &Path, read: impl FnMut(&[u8]) -> Option<()>) -> io::Result<Log> {
        Log::open_as(path, MAGIC, read)
    }

    /// Opens the file, handing each whole record to `read` until one is torn or `read`
    /// refuses it. What follows is dropped, as it would be found again. A file that does
    /// not begin with `magic` is started over.
    pub(crate) fn open_as(
        path: &Path,
        magic: &[u8; 16],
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

    pub(crate) fn append(&mut self, record: &[u8]) -> io::Result<()> {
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
        self.write(&framed)
    }

    pub(crate) fn len(&self) -> u64 {
        self.end
    }

    /// Forgets every record.
    pub(crate) fn empty(&mut self) -> io::Result<()> {
        let magic = MAGIC.len() as u64;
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

fn checksum(record: &[u8]) -> [u8; 4] {
    let hash = blake3::hash(record);
    let [a, b, c, d, ..] = *hash.as_bytes();
    [a, b, c, d]
}

pub(crate) fn next_record(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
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

    fn float(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take()?)).filter(|v| v.is_finite())
    }
}

fn write_look(key: PhotoKey, seen: &[Sighting]) -> Vec<u8> {
    let mut record = key.0.to_vec();
    for s in seen {
        record.push(match s.kind {
            Kind::Person => 0,
            Kind::Animal(species) => species_code(species),
        });
        let Rect {
            x,
            y,
            width,
            height,
        } = s.rect;
        for value in [x, y, width, height, s.score] {
            record.extend(value.to_le_bytes());
        }
        let vector = s.embedding.as_ref().map(Embedding::bytes);
        let vector = vector.unwrap_or_default();
        record.extend((vector.len() as u16).to_le_bytes());
        record.extend(vector);
    }
    record
}

fn read_look(record: &[u8]) -> Option<(PhotoKey, Vec<Sighting>)> {
    let mut record = Record(record);
    let key = PhotoKey(record.take()?);
    let mut seen = Vec::new();
    while !record.0.is_empty() {
        let [code] = record.take()?;
        let kind = match code {
            0 => Kind::Person,
            code => Kind::Animal(
                Species::ALL
                    .into_iter()
                    .find(|&species| species_code(species) == code)?,
            ),
        };
        let rect = Rect {
            x: record.float()?,
            y: record.float()?,
            width: record.float()?,
            height: record.float()?,
        };
        let score = record.float()?;
        let len = u16::from_le_bytes(record.take()?) as usize;
        let vector = record.slice(len)?;
        seen.push(Sighting {
            kind,
            rect,
            score,
            embedding: Embedding::from_bytes(vector),
        });
    }
    Some((key, seen))
}

/// How a species is written. The numbers are in files, so they never change.
fn species_code(species: Species) -> u8 {
    match species {
        Species::Cat => 1,
        Species::Dog => 2,
        Species::Bird => 3,
        Species::Horse => 4,
        Species::Sheep => 5,
        Species::Cow => 6,
        Species::Elephant => 7,
        Species::Bear => 8,
        Species::Zebra => 9,
        Species::Giraffe => 10,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) struct Folder(pub PathBuf);

    impl Folder {
        pub fn new(label: &str) -> Folder {
            let name = format!("crema-seen-{label}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        pub fn photo(&self, name: &str, content: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, content).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn sighting(kind: Kind, x: f32, vector: Option<&[f32]>) -> Sighting {
        Sighting {
            kind,
            rect: Rect {
                x,
                y: 0.2,
                width: 0.1,
                height: 0.15,
            },
            score: 0.9,
            embedding: vector.and_then(Embedding::new),
        }
    }

    fn key(n: u8) -> PhotoKey {
        PhotoKey([n; 16])
    }

    #[test]
    fn what_was_seen_is_there_after_a_restart() {
        let folder = Folder::new("restart");
        let mut seen: Vec<Sighting> = Species::ALL
            .into_iter()
            .map(|species| sighting(Kind::Animal(species), 0.5, None))
            .collect();
        seen.push(sighting(Kind::Person, 0.1, Some(&[0.1, -0.9, 0.4])));
        let mut sightings = Sightings::open(&folder.0, Subject::Pets).unwrap();
        sightings.insert(key(1), seen.clone()).unwrap();
        sightings.insert(key(2), vec![]).unwrap();
        drop(sightings);
        let sightings = Sightings::open(&folder.0, Subject::Pets).unwrap();
        assert_eq!(sightings.get(key(1)), Some(&seen[..]));
        assert_eq!(sightings.get(key(2)), Some(&[][..]), "looked at, nothing");
        assert_eq!(sightings.get(key(3)), None, "never looked at");
        assert_eq!(sightings.iter().count(), 2);
    }

    #[test]
    fn each_model_keeps_its_own_sightings() {
        let folder = Folder::new("models");
        let small = Subject::People(PeopleModel::Small);
        let mut sightings = Sightings::open(&folder.0, small).unwrap();
        sightings.insert(key(1), vec![]).unwrap();
        for other in [Subject::People(PeopleModel::Large), Subject::Pets] {
            let other = Sightings::open(&folder.0, other).unwrap();
            assert_eq!(other.get(key(1)), None);
        }
    }

    #[test]
    fn a_record_torn_anywhere_is_dropped_and_the_file_goes_on() {
        let folder = Folder::new("torn");
        let path = folder.0.join("pets.log");
        let dog = vec![sighting(Kind::Animal(Species::Dog), 0.3, Some(&[1.0, 2.0]))];
        let mut sightings = Sightings::open(&folder.0, Subject::Pets).unwrap();
        sightings.insert(key(1), dog.clone()).unwrap();
        let whole = fs::metadata(&path).unwrap().len() as usize;
        sightings.insert(key(2), dog.clone()).unwrap();
        let bytes = fs::read(&path).unwrap();
        for cut in whole..bytes.len() {
            fs::write(&path, &bytes[..cut]).unwrap();
            let mut sightings = Sightings::open(&folder.0, Subject::Pets).unwrap();
            assert_eq!(sightings.get(key(1)), Some(&dog[..]), "cut at {cut}");
            assert_eq!(sightings.get(key(2)), None, "cut at {cut}");
            sightings.insert(key(3), dog.clone()).unwrap();
            drop(sightings);
            let sightings = Sightings::open(&folder.0, Subject::Pets).unwrap();
            assert_eq!(sightings.get(key(3)), Some(&dog[..]), "cut at {cut}");
        }
    }

    #[test]
    fn a_damaged_or_foreign_file_starts_over_instead_of_failing() {
        let folder = Folder::new("damaged");
        let path = folder.0.join("pets.log");
        let mut sightings = Sightings::open(&folder.0, Subject::Pets).unwrap();
        sightings.insert(key(1), vec![]).unwrap();
        let good = fs::read(&path).unwrap();
        let mut huge = MAGIC.to_vec();
        huge.extend(u32::MAX.to_le_bytes());
        let mut flipped = good.clone();
        *flipped.last_mut().unwrap() ^= 1;
        for bytes in [&b"something else entirely"[..], b"", &huge, &flipped] {
            fs::write(&path, bytes).unwrap();
            let sightings = Sightings::open(&folder.0, Subject::Pets).unwrap();
            assert_eq!(sightings.iter().count(), 0);
            assert_eq!(fs::read(&path).unwrap(), MAGIC);
        }
    }

    #[test]
    fn a_moved_photo_is_known_and_a_changed_one_is_not() {
        let folder = Folder::new("moved");
        let mut keys = PhotoKeys::open(&folder.0.join("data")).unwrap();
        let long = vec![7; 300_000];
        let first = folder.photo("a.jpg", &long);
        let key = keys.key(&first).unwrap();
        let moved = folder.0.join("b.jpg");
        fs::rename(&first, &moved).unwrap();
        assert_eq!(keys.key(&moved).unwrap(), key);
        assert_eq!(keys.known(&first), Some(key), "as last seen");
        for at in [0, long.len() - 1] {
            let mut other = long.clone();
            other[at] = 8;
            let other = folder.photo("c.jpg", &other);
            assert_ne!(PhotoKey::of(&other).unwrap(), key);
        }
        let longer = folder.photo("d.jpg", &vec![7; 300_001]);
        assert_ne!(PhotoKey::of(&longer).unwrap(), key);
        assert_ne!(keys.key(&folder.photo("e.jpg", b"")).unwrap(), key);
    }

    #[test]
    fn a_path_is_read_again_only_once_its_file_changes() {
        let folder = Folder::new("again");
        let data = folder.0.join("data");
        let mut keys = PhotoKeys::open(&data).unwrap();
        let path = folder.photo("a.jpg", b"one");
        let first = keys.key(&path).unwrap();
        let log = || fs::metadata(data.join("photos.log")).unwrap().len();
        let size = log();
        drop(keys);
        let mut keys = PhotoKeys::open(&data).unwrap();
        assert_eq!(keys.key(&path).unwrap(), first);
        assert_eq!(log(), size, "nothing new to record");
        folder.photo("a.jpg", b"another");
        assert_ne!(keys.key(&path).unwrap(), first);
        assert!(keys.key(&folder.0.join("missing.jpg")).is_err());
    }

    #[test]
    fn a_key_survives_its_text() {
        let text = String::from(key(0x0a));
        assert_eq!(text, "0a".repeat(16));
        assert_eq!(PhotoKey::try_from(text), Ok(key(0x0a)));
        for bad in ["", "0a", "zz", &"+0".repeat(16), &"0a".repeat(17)] {
            assert!(PhotoKey::try_from(bad.to_string()).is_err(), "{bad}");
        }
    }
}
