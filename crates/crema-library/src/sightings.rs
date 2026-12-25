//! What recognition saw in each photo. It can all be found again from the photos, so a file
//! that cannot be read is started over; the names people give are kept in `people.rs`.
//!
//! Photos are known by what is in them, not where they are, so moving or renaming one does
//! not mean looking at it again.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crema_io::{FileStamp, open_regular};
use crema_vision::{Embedding, Kind, Rect, Sighting, Species};
use serde::{Deserialize, Serialize};

use crate::log::{Log, Record, read_since};
use crate::models::PeopleModel;
use crate::private_dir;

const PHOTO_LOG: &str = "photos.log";

/// A photo by its content: the hash of its length, its first block, and its last.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PhotoKey([u8; 16]);

impl PhotoKey {
    const BLOCK: u64 = 64 << 10;

    /// Only these files have no unsampled middle.
    pub(crate) fn covers(size: u64) -> bool {
        size <= 2 * Self::BLOCK
    }

    pub fn of(path: &Path) -> io::Result<PhotoKey> {
        Self::stamped(path).map(|(key, _)| key)
    }

    pub(crate) fn stamped(path: &Path) -> io::Result<(PhotoKey, FileStamp)> {
        let file = open_regular(path)?;
        let stamp = FileStamp::of_file(&file)?;
        Ok((Self::read(path, &file, stamp)?, stamp))
    }

    fn read(path: &Path, file: &fs::File, stamp: FileStamp) -> io::Result<PhotoKey> {
        let len = stamp.size;
        let mut block = vec![0; len.min(Self::BLOCK) as usize];
        file.read_exact_at(&mut block, 0)?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(&len.to_le_bytes());
        hasher.update(&block);
        // Existing keys include both blocks even when they overlap completely.
        if len > Self::BLOCK {
            file.read_exact_at(&mut block, len - Self::BLOCK)?;
        }
        hasher.update(&block);
        if FileStamp::read(path)? != stamp {
            return Err(io::Error::other("photo changed while reading"));
        }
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

/// The rectangles of one subject, read without disturbing a look going on.
pub(crate) struct Places {
    path: PathBuf,
    source: Option<fs::Metadata>,
    end: u64,
    rects: HashMap<PhotoKey, Vec<Rect>>,
}

impl Places {
    pub(crate) fn open(dir: &Path, subject: Subject) -> Places {
        let mut places = Places {
            path: dir.join(subject.file()),
            source: None,
            end: 0,
            rects: HashMap::new(),
        };
        places.refresh();
        places
    }

    pub(crate) fn get(&self, key: PhotoKey) -> &[Rect] {
        self.rects.get(&key).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn refresh(&mut self) {
        if self.read().is_err() {
            self.source = None;
            self.rects.clear();
            self.end = 0;
        }
    }

    fn read(&mut self) -> io::Result<()> {
        let mut file = open_regular(&self.path)?;
        let now = file.metadata()?;
        if let Some(old) = &self.source {
            let same = (old.dev(), old.ino()) == (now.dev(), now.ino());
            if same
                && old.len() == now.len()
                && old.ctime() == now.ctime()
                && old.ctime_nsec() == now.ctime_nsec()
            {
                return Ok(());
            }
            if !same || now.len() <= old.len() || now.len() < self.end {
                self.rects.clear();
                self.end = 0;
            }
        }
        self.end = read_since(&mut file, MAGIC, self.end..now.len(), |record| {
            let (key, rects) = read_look(record, |_, rect, _, _| rect)?;
            self.rects.insert(key, rects);
            Some(())
        })?;
        self.source = Some(now);
        Ok(())
    }
}

/// The sightings of one subject, on disk and in memory.
pub struct Sightings {
    log: Log,
    photos: HashMap<PhotoKey, Vec<Sighting>>,
}

impl Sightings {
    fn logs(dir: &Path) -> impl Iterator<Item = PathBuf> {
        let people = PeopleModel::ALL.into_iter().map(Subject::People);
        people
            .chain([Subject::Pets])
            .map(Subject::file)
            .chain([PHOTO_LOG])
            .map(|name| dir.join(name))
    }

    pub fn has_data(dir: &Path) -> bool {
        private_dir::has_files(dir, Self::logs(dir))
    }

    /// Remove every subject's sightings and the shared photo keys. Names live separately.
    pub fn delete_all(dir: &Path) -> io::Result<()> {
        private_dir::remove_files(dir, Self::logs(dir))
    }

    pub fn open(dir: &Path, subject: Subject) -> io::Result<Sightings> {
        private_dir::check_folder(dir)?;
        let mut photos = HashMap::new();
        let log = Log::open(&dir.join(subject.file()), MAGIC, |record| {
            let (key, seen) = read_look(record, |kind, rect, score, vector| Sighting {
                kind,
                rect,
                score,
                embedding: Embedding::from_bytes(vector),
            })?;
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
        if !seen.iter().all(|s| valid_detection(s.rect, s.score)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid recognition result",
            ));
        }
        self.log.append(&write_look(key, &seen))?;
        self.photos.insert(key, seen);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) len: u64,
    /// Since 1970, in nanoseconds; 0 for a time before that or one the disk does not keep.
    pub(crate) modified: u64,
}

impl Stamp {
    #[cfg(test)]
    pub(crate) fn of(path: &Path) -> io::Result<Stamp> {
        let meta = fs::metadata(path)?;
        if !meta.is_file() {
            return Err(io::Error::other("not a regular photo file"));
        }
        Ok(Stamp::new(meta.len(), meta.modified().ok()))
    }

    pub(crate) fn new(len: u64, modified: Option<SystemTime>) -> Stamp {
        let modified = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Stamp {
            len,
            modified: modified.map_or(0, |d| d.as_nanos() as u64),
        }
    }
}

/// Which photo each path held when it was last looked at, so an unchanged file need not
/// be hashed again.
pub struct PhotoKeys {
    log: Log,
    paths: HashMap<PathBuf, Entry>,
}

struct Entry {
    file: Option<FileStamp>,
    key: PhotoKey,
    checked: bool,
}

impl PhotoKeys {
    pub fn open(dir: &Path) -> io::Result<PhotoKeys> {
        private_dir::check_folder(dir)?;
        let mut paths = HashMap::new();
        let log = Log::open(&dir.join(PHOTO_LOG), PHOTO_MAGIC, |record| {
            let mut record = Record(record);
            let len = u64::from_le_bytes(record.take()?);
            let modified = u64::from_le_bytes(record.take()?);
            let key = PhotoKey(record.take()?);
            // A NUL cannot begin an old path. Earlier records need one fresh hash.
            let file = if record.0.first() == Some(&0) {
                record.take::<1>()?;
                Some(FileStamp {
                    size: len,
                    modified: UNIX_EPOCH.checked_add(std::time::Duration::from_nanos(modified))?,
                    changed: (
                        i64::from_le_bytes(record.take()?),
                        i64::from_le_bytes(record.take()?),
                    ),
                    device: u64::from_le_bytes(record.take()?),
                    inode: u64::from_le_bytes(record.take()?),
                })
            } else {
                None
            };
            let path = OsString::from_vec(record.0.to_vec()).into();
            paths.insert(
                path,
                Entry {
                    file,
                    key,
                    checked: false,
                },
            );
            Some(())
        })?;
        Ok(PhotoKeys { log, paths })
    }

    /// The photo `path` held at its last look, without touching the disk.
    pub fn known(&self, path: &Path) -> Option<PhotoKey> {
        self.paths.get(path).map(|entry| entry.key)
    }

    pub(crate) fn start_pass(&mut self) {
        for entry in self.paths.values_mut() {
            entry.checked = false;
        }
    }

    /// Last seen and verified in this pass, even when the log has older entries.
    pub(crate) fn checked(&self, path: &Path) -> Option<PhotoKey> {
        self.paths
            .get(path)
            .filter(|entry| entry.checked)
            .map(|entry| entry.key)
    }

    pub(crate) fn current(&self, path: &Path, this_pass: bool) -> Option<(PhotoKey, FileStamp)> {
        let entry = self.paths.get(path)?;
        if this_pass && !entry.checked {
            return None;
        }
        let file = FileStamp::read(path).ok()?;
        (entry.file == Some(file)).then_some((entry.key, file))
    }

    pub(crate) fn unchanged(&self, path: &Path) -> Option<PhotoKey> {
        self.current(path, false).map(|(key, _)| key)
    }

    pub(crate) fn invalidate(&mut self, path: &Path) {
        if let Some(entry) = self.paths.get_mut(path) {
            entry.checked = false;
        }
    }

    /// The photo `path` holds now.
    pub fn key(&mut self, path: &Path) -> io::Result<PhotoKey> {
        self.invalidate(path);
        let opened = open_regular(path)?;
        let file = FileStamp::of_file(&opened)?;
        if let Some(entry) = self.paths.get_mut(path)
            && entry.file == Some(file)
        {
            entry.checked = true;
            return Ok(entry.key);
        }
        let key = PhotoKey::read(path, &opened, file)?;
        let stamp = Stamp::new(file.size, Some(file.modified));
        let mut record = Vec::new();
        record.extend(stamp.len.to_le_bytes());
        record.extend(stamp.modified.to_le_bytes());
        record.extend(key.0);
        record.push(0);
        record.extend(file.changed.0.to_le_bytes());
        record.extend(file.changed.1.to_le_bytes());
        record.extend(file.device.to_le_bytes());
        record.extend(file.inode.to_le_bytes());
        record.extend(path.as_os_str().as_bytes());
        self.log.append(&record)?;
        self.paths.insert(
            path.to_path_buf(),
            Entry {
                file: Some(file),
                key,
                checked: true,
            },
        );
        Ok(key)
    }
}

const PHOTO_MAGIC: &[u8; 16] = b"crema sightings1";
/// Earlier detections could describe a companion JPEG under the primary's key.
const MAGIC: &[u8; 16] = b"crema sightings2";

fn valid_detection(rect: Rect, score: f32) -> bool {
    rect.is_fraction() && (0.0..=1.0).contains(&score)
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

fn read_look<T>(
    record: &[u8],
    mut keep: impl FnMut(Kind, Rect, f32, &[u8]) -> T,
) -> Option<(PhotoKey, Vec<T>)> {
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
        if !valid_detection(rect, score) {
            return None;
        }
        let len = u16::from_le_bytes(record.take()?) as usize;
        let vector = record.slice(len)?;
        seen.push(keep(kind, rect, score, vector));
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
    use crate::testing::TempDir as Folder;

    impl Folder {
        pub fn photo(&self, name: &str, content: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, content).unwrap();
            path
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
    fn a_linked_folder_cannot_redirect_log_repair() {
        let folder = Folder::new("foreign-logs");
        let other = folder.0.join("other");
        let dir = folder.0.join("sightings");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&other, &dir).unwrap();
        for name in [PHOTO_LOG, Subject::Pets.file()] {
            fs::write(other.join(name), b"mine").unwrap();
        }
        assert!(PhotoKeys::open(&dir).is_err());
        assert!(Sightings::open(&dir, Subject::Pets).is_err());
        assert!(Sightings::delete_all(&dir).is_err());
        for name in [PHOTO_LOG, Subject::Pets.file()] {
            assert_eq!(fs::read(other.join(name)).unwrap(), b"mine");
        }
    }

    #[test]
    fn a_bad_detection_cannot_replace_a_photo_or_reappear_after_restart() {
        let folder = Folder::new("bad-rectangles");
        let subject = Subject::Pets;
        let open = || Sightings::open(&folder.0, subject).unwrap();
        let mut sightings = open();
        let pet = sighting(Kind::Animal(Species::Dog), 0.5, Some(&[1.0, 0.1]));
        let good = vec![pet.clone()];
        sightings.insert(key(1), good.clone()).unwrap();
        let path = folder.0.join(subject.file());
        let original = fs::read(&path).unwrap();
        for (x, width, score) in [
            (0.9, 0.2, 1.0),
            (-0.2, 0.5, 0.9),
            (0.1, 0.0, 0.9),
            (0.0, 0.2, 1.1),
            (0.1, 0.5, f32::NAN),
        ] {
            let mut bad = pet.clone();
            bad.rect.x = x;
            bad.rect.width = width;
            bad.score = score;
            assert!(sightings.insert(key(1), vec![bad.clone()]).is_err());
            assert_eq!(sightings.get(key(1)), Some(good.as_slice()));
            assert_eq!(fs::read(&path).unwrap(), original);
            sightings.log.append(&write_look(key(2), &[bad])).unwrap();
            drop(sightings);
            sightings = open();
            assert_eq!(sightings.get(key(2)), None);
            assert_eq!(fs::read(&path).unwrap(), original);
        }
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
    fn culling_follows_whole_sightings_and_forgets_a_replaced_or_truncated_log() {
        let folder = Folder::new("follow");
        let path = folder.0.join("pets.log");
        let pet = sighting(Kind::Animal(Species::Cat), 0.3, Some(&[1.0, 0.1]));
        let mut writer = Sightings::open(&folder.0, Subject::Pets).unwrap();
        writer.insert(key(1), vec![pet.clone()]).unwrap();
        let mut places = Places::open(&folder.0, Subject::Pets);
        let first = places.end;
        assert_eq!(places.get(key(1)), &[pet.rect]);
        writer.insert(key(2), vec![pet.clone()]).unwrap();
        let both = fs::read(&path).unwrap();
        fs::write(&path, &both[..both.len() - 1]).unwrap();
        places.refresh();
        assert_eq!(places.end, first);
        assert!(places.get(key(2)).is_empty());
        fs::write(&path, &both).unwrap();
        places.refresh();
        assert_eq!(places.get(key(2)), &[pet.rect]);
        fs::write(&path, &both[..first as usize]).unwrap();
        places.refresh();
        assert!(places.get(key(2)).is_empty());
        assert_eq!(places.get(key(1)), &[pet.rect]);
        fs::rename(&path, path.with_extension("old")).unwrap();
        let mut new = Sightings::open(&folder.0, Subject::Pets).unwrap();
        new.insert(key(3), vec![pet.clone()]).unwrap();
        places.refresh();
        assert!(places.get(key(1)).is_empty());
        assert_eq!(places.get(key(3)), &[pet.rect]);
        fs::remove_file(&path).unwrap();
        places.refresh();
        assert!(places.get(key(3)).is_empty());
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
    fn photo_keys_keep_both_ends_even_when_the_sampled_blocks_overlap() {
        let folder = Folder::new("sample-edges");
        let block = 64 * 1024;
        for len in [
            0,
            1,
            block - 1,
            block,
            block + 1,
            2 * block - 1,
            2 * block,
            3 * block,
        ] {
            let bytes: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let path = folder.photo("edge.jpg", &bytes);
            let mut hash = blake3::Hasher::new();
            hash.update(&(len as u64).to_le_bytes());
            hash.update(&bytes[..len.min(block)]);
            hash.update(&bytes[len.saturating_sub(block)..]);
            assert_eq!(
                PhotoKey::of(&path).unwrap().bytes(),
                hash.finalize().as_bytes()[..16],
                "{len}"
            );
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
    fn a_path_is_hashed_again_only_once_its_file_changes() {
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
    fn lost_read_permission_invalidates_even_an_unchanged_photo() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new("permission");
        let mut keys = PhotoKeys::open(&folder.0.join("data")).unwrap();
        let path = folder.photo("a.jpg", b"one");
        let key = keys.key(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&path).is_err() {
            assert!(keys.key(&path).is_err());
            assert_eq!(keys.known(&path), Some(key));
            assert_eq!(keys.checked(&path), None);
        }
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
