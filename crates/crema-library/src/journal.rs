//! The changes no sidecar is known to hold yet, kept on disk so that a crash cannot lose
//! them. The app notes each one when it is made and again when its sidecar has it. What is
//! left the next time the journal is opened never reached its sidecar.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crema_core::{Asset, EditParams, Flag, Rating};
use crema_io::FileStamp;
use crema_io::xmp::{self, Sidecar, SidecarChange};
use serde::{Deserialize, Serialize};

use crate::log::{Log, MOST_RECORD, Piece, salvage};
use crate::scan::assets_in;
use crate::{caught, private_dir, stored_path};

const MAGIC: &[u8; 16] = b"crema recovery 1";
/// Far more than unsaved work takes. A larger file is neither read nor written.
const MOST_BYTES: u64 = if cfg!(test) { 1 << 20 } else { 512 << 20 };
/// The journal is not rewritten to save space before it takes this much.
const ROOMY: u64 = 4 << 20;
/// The values one property may have had on the way. Past it, the newest count.
const MOST_PASSED: usize = 32;
/// How long after a change was noted a write of it may still land, in microseconds.
const LANDING: u64 = 10_000_000;

/// Set in the ids of the changes made in this session, which the app numbers from one before
/// it knows what the journal holds.
const FRESH: u64 = 1 << 63;

const KEEP: u8 = b'K';
const DONE: u8 = b'D';
/// A record that was struck out where it stood.
const VOID: u8 = b'V';

/// A change to one photo that its sidecar is not known to hold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    pub id: u64,
    #[serde(with = "stored_path")]
    pub photo: PathBuf,
    /// The [`FileStamp`] of the photo's file, with the time in microseconds.
    modified: u64,
    size: u64,
    /// Older records have only size and mtime and need confirmation before replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<(i64, i64, i64, i64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<crate::PhotoKey>,
    /// When the change was last noted, in microseconds.
    noted: u64,
    /// The photo's edits were changed again after the session that made this one, so these
    /// are only offered.
    pub overtaken: bool,
    past: Past,
    pub change: SidecarChange,
}

/// What the properties of a change held before it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Past {
    /// Each property as it was before Crema changed it.
    first: Values,
    /// What Crema gave them on the way, the newest last. A write of one of these may have been
    /// under way when Crema stopped.
    passed: Vec<Values>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Values {
    rating: Option<Rating>,
    flag: Option<Flag>,
    /// The hash of the edits, which can be large, and are only ever compared.
    edits: Option<String>,
}

impl Values {
    fn of(change: &SidecarChange) -> Values {
        Values {
            rating: change.rating,
            flag: change.flag,
            edits: change.edits.as_ref().and_then(|edits| hash(edits).ok()),
        }
    }
}

fn hash(edits: &EditParams) -> io::Result<String> {
    let text = toml::to_string(edits).map_err(io::Error::other)?;
    Ok(blake3::hash(text.as_bytes()).to_hex().to_string())
}

impl Past {
    fn take(&mut self, values: Values) {
        fn split<T: PartialEq>(first: &mut Option<T>, value: Option<T>) -> Option<T> {
            if first.is_none() {
                *first = value;
                return None;
            }
            value
        }
        let passed = Values {
            rating: split(&mut self.first.rating, values.rating),
            flag: split(&mut self.first.flag, values.flag),
            edits: split(&mut self.first.edits, values.edits),
        };
        if passed != Values::default() && !self.passed.contains(&passed) {
            self.passed.push(passed);
        }
        let over = self.passed.len().saturating_sub(MOST_PASSED);
        self.passed.drain(..over);
    }

    fn join(&mut self, later: Past) {
        self.take(later.first);
        for values in later.passed {
            self.take(values);
        }
    }

    /// Whether a property that is now `now` holds a value from before the change. One it had
    /// on the way counts only while `passing` says that Crema can have written it.
    fn holds<T: PartialEq>(
        &self,
        now: &Option<T>,
        passing: bool,
        of: impl Fn(&Values) -> &Option<T>,
    ) -> bool {
        now.is_some()
            && (of(&self.first) == now || passing && self.passed.iter().any(|v| of(v) == now))
    }
}

impl Kept {
    /// Nothing yet about `photo`, as the `n`th change of this session.
    pub fn new(n: u64, photo: PathBuf) -> Kept {
        Kept {
            id: FRESH | n,
            photo,
            modified: 0,
            size: 0,
            identity: None,
            key: None,
            noted: 0,
            overtaken: false,
            past: Past::default(),
            change: SidecarChange::default(),
        }
    }

    /// Says which file the photo is.
    pub fn set_file(&mut self, file: FileStamp) {
        (self.modified, self.size) = (micros(file.modified), file.size);
        self.identity = Some((
            file.device as i64,
            file.inode as i64,
            file.changed.0,
            file.changed.1,
        ));
    }

    /// A rename may change ctime. Only a key covering every byte can then confirm identity.
    pub fn matches_photo(&self, file: FileStamp, key: Option<crate::PhotoKey>) -> bool {
        (self.modified, self.size) == (micros(file.modified), file.size)
            && self.identity.is_some_and(|(device, inode, sec, ns)| {
                (file.device == 0 || device == file.device as i64)
                    && inode == file.inode as i64
                    && ((sec, ns) == file.changed
                        || (crate::PhotoKey::covers(file.size) && key.is_some() && self.key == key))
            })
    }

    fn verified(&self, file: FileStamp) -> bool {
        self.matches_photo(file, None)
            || (self.key.is_some()
                && crate::PhotoKey::covers(file.size)
                && self.matches_photo(file, crate::PhotoKey::of(&self.photo).ok())
                && FileStamp::opened(&self.photo).ok() == Some(file))
    }

    /// Takes in that `change` was made now to properties that held `was`.
    pub fn add(&mut self, was: &SidecarChange, change: SidecarChange) {
        self.past.take(Values::of(was));
        self.change = std::mem::take(&mut self.change).then(change);
        self.noted = micros(SystemTime::now());
        self.overtaken = false;
    }

    /// Takes in another change to the same photo, which wins where both set something.
    pub fn absorb(&mut self, other: Kept) {
        self.past.join(other.past);
        self.change = std::mem::take(&mut self.change).then(other.change);
    }

    /// Takes out `part`, which is in this change, as the `n`th change of this session.
    pub fn split(&mut self, n: u64, part: SidecarChange) -> Kept {
        self.change.drop_what(&part);
        Kept {
            id: FRESH | n,
            change: part,
            ..self.clone()
        }
    }

    /// Takes in that Crema saved the photo's sidecar, which holds this now, and that all of the
    /// change is newer or the same. Another value there from now on is somebody else's.
    pub fn saw(&mut self, rating: Rating, flag: Flag, edits: Option<&EditParams>) {
        let first = &mut self.past.first;
        first.rating = first.rating.and(Some(rating));
        first.flag = first.flag.and(Some(flag));
        if first.edits.is_some()
            && let Some(edits) = edits.and_then(|edits| hash(edits).ok())
        {
            first.edits = Some(edits);
        }
    }

    /// Takes out what `newer`, made since to the same photo, decides anew. Returns whether
    /// that changed anything. Edits stay, as nobody has seen these, but are marked.
    pub fn overtake(&mut self, newer: &SidecarChange) -> bool {
        let before = (self.change.clone(), self.overtaken);
        let edits = self.change.edits.take();
        self.change.drop_what(newer);
        self.change.edits = edits;
        self.overtaken |= newer.edits.is_some() && self.change.edits.is_some();
        before != (self.change.clone(), self.overtaken)
    }

    /// Whether every property `change` sets still holds a value from before it, or the same, in
    /// a sidecar written at `written`, whose edits are `None` if they cannot be read.
    pub fn untouched(
        &self,
        rating: Rating,
        flag: Flag,
        edits: Option<&EditParams>,
        written: Option<SystemTime>,
    ) -> io::Result<bool> {
        let passing = written.is_none_or(|at| micros(at) <= self.noted.saturating_add(LANDING));
        let hashed = match edits {
            Some(edits) if self.change.edits.is_some() => Some(hash(edits)?),
            _ => None,
        };
        let (rating, flag) = (Some(rating), Some(flag));
        Ok((self.change.rating.is_none()
            || self.change.rating == rating
            || self.past.holds(&rating, passing, |v| &v.rating))
            && (self.change.flag.is_none()
                || self.change.flag == flag
                || self.past.holds(&flag, passing, |v| &v.flag))
            && (self.change.edits.is_none()
                || self.change.edits.as_ref() == edits
                || self.past.holds(&hashed, passing, |v| &v.edits)))
    }
}

fn micros(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_micros() as u64)
}

/// What the app tells the journal.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    /// This is not saved. It takes the place of what was noted with its id.
    Keep(Box<Kept>),
    /// The change with this id is saved, or not wanted any more.
    Settled(u64),
}

pub struct Journal {
    path: PathBuf,
    /// `None` while the file holds something unreadable that has no other name yet.
    log: Option<Log>,
    live: BTreeMap<u64, Kept>,
    /// Where the file has each change, the newest record last.
    places: Places,
    /// The changes of which the file has an older state, because a write failed. All of it is
    /// written anew once that works.
    behind: BTreeSet<u64>,
    /// The file may lack something else that was written.
    distrusted: bool,
    /// What the ids of this session are counted from, past all that the file has a record of,
    /// also of what was settled since: a record written over an old one stands before those that
    /// settle that.
    base: u64,
    aside: Option<PathBuf>,
    /// The changes that are larger than a record can be, with their photos.
    refused: BTreeMap<u64, PathBuf>,
    /// Something was added since the file was last synced.
    unsynced: bool,
    /// The size at which the file is next looked at for waste.
    roomy: u64,
    /// Held while the journal is open: two instances would each cut off what the other noted.
    _lock: private_dir::Lease,
}

/// An opened journal, and what the last session left in it.
pub struct OpenedJournal {
    pub journal: Journal,
    pub found: Vec<Kept>,
    /// Why nothing can be written yet. What was found is still on disk as it was.
    pub trouble: Option<io::Error>,
}

impl Journal {
    /// Opens the journal in `dir`, starting one if there is none.
    pub fn open(dir: &Path) -> io::Result<OpenedJournal> {
        private_dir::create(dir)?;
        let lock = match private_dir::Lease::acquire(&dir.join("recovery.lock")) {
            Ok(lock) => lock,
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "another Crema is open",
                ));
            }
            Err(TryLockError::Error(e)) => return Err(e),
        };
        let path = dir.join("recovery.log");
        let (live, places, log) = read(&path)?;
        let mut journal = Journal {
            path,
            log,
            base: places.keys().max().copied().unwrap_or(0),
            live,
            places,
            behind: BTreeSet::new(),
            distrusted: false,
            aside: None,
            refused: BTreeMap::new(),
            unsynced: false,
            roomy: ROOMY,
            _lock: lock,
        };
        Ok(OpenedJournal {
            found: journal.live.values().cloned().collect(),
            trouble: journal.write(Vec::new()).err(),
            journal,
        })
    }

    /// Where the file was put because part of it could not be read, once.
    pub fn take_aside(&mut self) -> Option<PathBuf> {
        self.aside.take()
    }

    /// Takes `notes` down. They outlive Crema from here on, and the computer once
    /// [`Journal::unsynced`] is synced. On an error nothing is forgotten, and the next call
    /// that works writes what this one could not, also one without notes.
    pub fn note(&mut self, notes: Vec<Note>) -> io::Result<()> {
        let mut records = Vec::new();
        let mut trouble = None;
        for note in notes {
            match self.take(note) {
                Ok(record) => records.extend(record),
                Err(e) => trouble = Some(e),
            }
        }
        self.write(records)?;
        if let Some(photo) = self.refused.values().next() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} has more edits than fit", photo.display()),
            ));
        }
        trouble.map_or(Ok(()), Err)
    }

    /// Changes what is live by `note`, and returns the record that says so.
    fn take(&mut self, note: Note) -> io::Result<Option<(u64, Vec<u8>)>> {
        Ok(match note {
            Note::Keep(mut kept) => {
                kept.id = self.stored(kept.id);
                let record = keep_record(&kept)?;
                if record.len() > MOST_RECORD {
                    self.refused.insert(kept.id, kept.photo);
                    // The smaller version can still be recovered, but no longer has the last word.
                    if let Some(old) = self.live.get_mut(&kept.id)
                        && !old.overtaken
                    {
                        old.overtaken = true;
                        return Ok(Some((old.id, keep_record(old)?)));
                    }
                    return Ok(None);
                }
                self.refused.remove(&kept.id);
                let id = kept.id;
                self.live.insert(id, *kept);
                Some((id, record))
            }
            Note::Settled(id) => {
                let id = self.stored(id);
                self.refused.remove(&id);
                self.live.remove(&id).map(|_| (id, done_record(id)))
            }
        })
    }

    /// The id in the file for one the app uses.
    fn stored(&self, id: u64) -> u64 {
        if id & FRESH == 0 {
            id
        } else {
            self.base + (id & !FRESH)
        }
    }

    fn write(&mut self, records: Vec<(u64, Vec<u8>)>) -> io::Result<()> {
        if let Some(log) = &mut self.log
            && self.live.is_empty()
        {
            if !self.places.is_empty() {
                log.empty()?;
                self.unsynced = true;
            }
            self.places.clear();
            self.behind.clear();
            self.distrusted = false;
            return Ok(());
        }
        let more: u64 = records.iter().map(|(_, r)| Log::taken(r.len())).sum();
        let full = |log: &Log| log.len() + more > MOST_BYTES;
        if self.log.as_ref().is_none_or(full) || self.distrusted || !self.behind.is_empty() {
            self.behind.extend(records.iter().map(|(id, _)| *id));
            return self.renew().inspect_err(|_| self.strike_out());
        }
        let mut records = records.into_iter();
        while let Some((id, record)) = records.next() {
            if let Err(e) = self.append(id, &record) {
                self.behind.insert(id);
                self.behind.extend(records.map(|(id, _)| id));
                self.strike_out();
                return Err(e);
            }
        }
        let size = self.log.as_ref().map_or(0, Log::len);
        if size >= self.roomy && self.renew().is_err() {
            // Everything is in the old file, which stays.
            self.roomy = size * 2;
        }
        Ok(())
    }

    fn append(&mut self, id: u64, record: &[u8]) -> io::Result<()> {
        let log = self.log.as_mut().ok_or(io::ErrorKind::NotFound)?;
        let at = log.append(record)?;
        let len = record.len();
        self.places.entry(id).or_default().push(Place { at, len });
        self.unsynced = true;
        Ok(())
    }

    /// Writes the file anew with what is live, giving another name to one that could not be
    /// read.
    fn renew(&mut self) -> io::Result<()> {
        let mut takes = Log::START;
        for kept in self.live.values() {
            takes += Log::taken(keep_record(kept)?.len());
            if takes > MOST_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "there is more of them than the recovery file can hold",
                ));
            }
        }
        let mut places = Places::new();
        let mut at = Log::START;
        let records = self.live.iter().map(|(&id, kept)| {
            let record = keep_record(kept)?;
            let len = record.len();
            places.insert(id, vec![Place { at, len }]);
            at += Log::taken(len);
            Ok(record)
        });
        self.log = Some(if self.log.is_some() {
            Log::replace(&self.path, MAGIC, records)?
        } else {
            let (log, aside) = Log::start_over(&self.path, MAGIC, records)?;
            self.aside = Some(aside);
            log
        });
        self.places = places;
        self.behind.clear();
        self.distrusted = false;
        self.unsynced = false;
        self.roomy = ROOMY.max(at * 2);
        Ok(())
    }

    /// Makes the file say nothing untrue while there is no room to write more. What changed
    /// takes the place of its older record if it fits, and else that one is only offered,
    /// unless it still holds. What is settled is struck out where it stands, or the next start
    /// would bring it back over something newer. It stays while the change that took it over
    /// is not in the file.
    fn strike_out(&mut self) {
        let Some(log) = &mut self.log else {
            return;
        };
        let mut unwritten: HashMap<&Path, &Kept> = HashMap::new();
        for id in &self.behind {
            let Some(kept) = self.live.get(id) else {
                continue;
            };
            let place = self.places.get(id).and_then(|places| places.last());
            let written = place.is_some_and(|&place| {
                keep_record(kept).is_ok_and(|record| put(log, place, record).is_ok())
            });
            if !written {
                unwritten.insert(&kept.photo, kept);
                if let Some(&place) = place {
                    let _ = outdate(log, place, kept);
                }
            }
        }
        for id in &self.behind {
            if self.live.contains_key(id) {
                continue;
            }
            let Some(places) = self.places.get_mut(id) else {
                continue;
            };
            if let Some(&newest) = places.last()
                && let Ok(old) = kept_at(log, newest)
                && let Some(heir) = unwritten.get(old.photo.as_path())
            {
                let _ = outdate(log, newest, heir);
                continue;
            }
            places.retain(|&place| put(log, place, vec![VOID]).is_err());
        }
        self.unsynced = true;
    }

    /// The file to sync before what was noted so far outlives the computer, if any of it does
    /// not yet. Syncing can take long and nothing here waits for it.
    pub fn unsynced(&mut self) -> io::Result<Option<File>> {
        match &self.log {
            Some(log) if self.unsynced => {
                let file = log.handle()?;
                self.unsynced = false;
                Ok(Some(file))
            }
            _ => Ok(None),
        }
    }

    /// The last sync failed, so nothing written since the one before it can be trusted. The
    /// next note writes all of it again.
    pub fn distrust(&mut self) {
        self.distrusted = true;
    }
}

/// Where a record starts in the file, and its length.
#[derive(Clone, Copy, Debug)]
struct Place {
    at: u64,
    len: usize,
}

type Places = HashMap<u64, Vec<Place>>;

/// Puts `record` at `place`, if it fits. Spaces at the end of a line mean nothing in TOML.
fn put(log: &mut Log, place: Place, mut record: Vec<u8>) -> io::Result<()> {
    if record.len() > place.len {
        return Err(io::ErrorKind::StorageFull.into());
    }
    record.resize(place.len, b' ');
    log.overwrite(place.at, &record)
}

fn kept_at(log: &mut Log, place: Place) -> io::Result<Kept> {
    let record = log.read(place.at, place.len)?;
    let kept = record.strip_prefix(&[KEEP]).and_then(read_kept);
    kept.ok_or_else(|| io::ErrorKind::InvalidData.into())
}

/// An undone edit keeps its values for review. Only the marker prevents automatic replay.
fn outdate(log: &mut Log, place: Place, newer: &Kept) -> io::Result<()> {
    let mut old = kept_at(log, place)?;
    if old.overtaken
        || (!newer.overtaken && newer.change.clone().then(old.change.clone()) == newer.change)
    {
        return Ok(());
    }
    old.overtaken = true;
    put(log, place, keep_record(&old)?)
}

/// What the journal at `path` holds and where, and the file to go on with unless part of it
/// could not be read.
fn read(path: &Path) -> io::Result<(BTreeMap<u64, Kept>, Places, Option<Log>)> {
    let (mut live, mut places) = (BTreeMap::new(), Places::new());
    let mut last_gap = None;
    let log = salvage(
        path,
        MAGIC,
        MOST_BYTES,
        &[KEEP, DONE, VOID],
        Entry::of,
        |piece| match piece {
            Piece::Record(Entry::Keep(kept), at, len) => {
                places.entry(kept.id).or_default().push(Place { at, len });
                live.insert(kept.id, *kept);
            }
            Piece::Record(Entry::Done(id), ..) => {
                live.remove(&id);
            }
            Piece::Record(Entry::Void, ..) => {}
            Piece::Gap(at) => last_gap = Some(at),
        },
    )?;
    // A gap may have settled any earlier change. Check each latest record just once.
    if let Some(gap) = last_gap {
        for (id, kept) in &mut live {
            if places[id].last().is_some_and(|place| place.at < gap) {
                kept.overtaken = true;
            }
        }
    }
    Ok((live, places, log))
}

/// What a record says.
enum Entry {
    Keep(Box<Kept>),
    Done(u64),
    Void,
}

impl Entry {
    fn of(record: &[u8]) -> Option<Entry> {
        Some(match record.split_first()? {
            (&KEEP, text) => Entry::Keep(Box::new(read_kept(text)?)),
            (&DONE, id) => Entry::Done(u64::from_le_bytes(id.try_into().ok()?)),
            (&VOID, _) => Entry::Void,
            _ => return None,
        })
    }
}

/// Edits that hold something this version does not know are refused: a write would leave it
/// out.
fn read_kept(text: &[u8]) -> Option<Kept> {
    let text = str::from_utf8(text).ok()?;
    let kept: Kept = toml::from_str(text).ok()?;
    let again = toml::Value::try_from(&kept).ok()?;
    holds_all(&again, &toml::from_str(text).ok()?).then_some(kept)
}

/// Whether `ours` has every key of `theirs`.
fn holds_all(ours: &toml::Value, theirs: &toml::Value) -> bool {
    use toml::Value::{Array, Table};
    match (ours, theirs) {
        (Table(ours), Table(theirs)) => theirs
            .iter()
            .all(|(key, value)| ours.get(key).is_some_and(|o| holds_all(o, value))),
        (Array(ours), Array(theirs)) => {
            ours.len() == theirs.len() && ours.iter().zip(theirs).all(|(o, t)| holds_all(o, t))
        }
        _ => true,
    }
}

fn keep_record(kept: &Kept) -> io::Result<Vec<u8>> {
    let text = toml::to_string(kept).map_err(io::Error::other)?;
    let mut record = vec![KEEP];
    record.extend(text.as_bytes());
    Ok(record)
}

fn done_record(id: u64) -> Vec<u8> {
    let mut record = vec![DONE];
    record.extend(id.to_le_bytes());
    record
}

/// A photo as it is on disk now.
#[derive(Clone, Debug, PartialEq)]
pub struct Current {
    pub asset: Asset,
    pub file: FileStamp,
    pub sidecar: Sidecar,
    pub sidecar_mtime: Option<SystemTime>,
}

/// What can be done with a kept change now.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// The photo is the same file, and its sidecar has it.
    Saved,
    /// Nothing else changed these properties since, so it can be saved.
    Ready(Box<Current>),
    /// Something else did, the photo's file was written since, or a RAW joined it.
    Changed(Box<Current>),
    /// The photo is not there, or its sidecar must not be written, for this reason.
    Waiting(String),
}

/// Looks at the photos of `kept`, reading each folder once.
pub fn check_kept(kept: &[Kept]) -> Vec<(u64, Verdict)> {
    let mut folders: HashMap<&Path, Vec<usize>> = HashMap::new();
    for (index, change) in kept.iter().enumerate() {
        let folder = change.photo.parent().unwrap_or(Path::new("/"));
        folders.entry(folder).or_default().push(index);
    }
    let mut checked = Vec::with_capacity(kept.len());
    for (folder, requests) in folders {
        let assets = match assets_in(folder) {
            Ok(assets) => assets,
            Err(error) => {
                let reason = match error.kind() {
                    io::ErrorKind::NotFound => "its folder is not there",
                    _ => "its folder cannot be read",
                };
                checked.extend(
                    requests
                        .into_iter()
                        .map(|i| (i, Verdict::Waiting(reason.into()))),
                );
                continue;
            }
        };
        // Both paths of a pair lead to one asset. Index only the names awaiting recovery.
        let mut wanted: HashMap<&Path, Option<&Asset>> = requests
            .iter()
            .map(|&i| (kept[i].photo.as_path(), None))
            .collect();
        for asset in &assets {
            for file in asset.files() {
                if let Some(found) = wanted.get_mut(file.path()) {
                    *found = Some(asset);
                }
            }
        }
        for i in requests {
            let change = &kept[i];
            let verdict = match wanted[change.photo.as_path()] {
                Some(asset) => caught(|| look(change, asset))
                    .flatten()
                    .unwrap_or_else(Verdict::Waiting),
                None => Verdict::Waiting("it is not in its folder".into()),
            };
            checked.push((i, verdict));
        }
    }
    checked.sort_unstable_by_key(|&(i, _)| i);
    checked
        .into_iter()
        .map(|(i, verdict)| (kept[i].id, verdict))
        .collect()
}

fn look(kept: &Kept, asset: &Asset) -> Result<Verdict, String> {
    let joined = asset.primary().path() != kept.photo;
    if joined && kept.change.edits.is_some() {
        return Err(
            "a RAW with its name joined it, and edits of the one do not fit the other".into(),
        );
    }
    let file = FileStamp::opened(asset.primary().path()).map_err(|e| e.to_string())?;
    let one_file = if joined {
        FileStamp::opened(&kept.photo).is_ok_and(|now| kept.verified(now))
    } else {
        kept.verified(file)
    };
    // Taken before the sidecar is read, so a write in between makes the next reread see it.
    let sidecar_mtime = xmp::sidecar_stamp(asset).and_then(xmp::SidecarStamp::modified);
    let sidecar = xmp::read(asset).map_err(|e| format!("its sidecar cannot be read: {e}"))?;
    if kept.change.edits.is_some()
        && let Some(lock) = sidecar.edits_lock()
    {
        return Err(lock.to_string());
    }
    // Another photo of its name may be rated the same.
    if one_file && sidecar.clone().with(&kept.change) == sidecar {
        return Ok(Verdict::Saved);
    }
    let untouched = kept
        .untouched(
            sidecar.rating,
            sidecar.flag,
            sidecar.edits.as_ref().ok(),
            sidecar_mtime,
        )
        .map_err(|e| e.to_string())?;
    let ready = !joined && !kept.overtaken && untouched && one_file;
    let current = Box::new(Current {
        asset: asset.clone(),
        file,
        sidecar,
        sidecar_mtime,
    });
    Ok(if ready {
        Verdict::Ready(current)
    } else {
        Verdict::Changed(current)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir as Folder;
    use std::fs;

    fn tagged(n: usize) -> Note {
        let mut change = SidecarChange::default();
        let long = format!("{n}{}", "a".repeat(5000));
        change
            .keywords
            .add
            .extend(crema_core::KeywordPath::parse(&long));
        let mut kept = Kept::new(n as u64, format!("/p/{n}.jpg").into());
        kept.add(&SidecarChange::default(), change);
        Note::Keep(Box::new(kept))
    }

    #[test]
    fn reopening_the_journal_does_not_wait_for_a_copy_of_the_old_lock_handle() {
        let folder = Folder::new("journal-duplicate");
        let mut first = Journal::open(&folder.0).unwrap().journal;
        first.note(vec![tagged(1)]).unwrap();
        let copy = first._lock.copy_handle().unwrap();
        assert_eq!(
            Journal::open(&folder.0).err().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(first);
        let next = Journal::open(&folder.0).unwrap();
        assert_eq!(next.found.len(), 1);
        drop(copy);
        assert_eq!(
            Journal::open(&folder.0).err().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(next);
        assert_eq!(Journal::open(&folder.0).unwrap().found.len(), 1);
    }

    #[test]
    fn nothing_is_called_written_that_the_next_start_would_not_read() {
        let folder = Folder::new("journal-limit");
        let mut journal = Journal::open(&folder.0).unwrap().journal;
        let size = || fs::metadata(folder.0.join("recovery.log")).unwrap().len();
        // One change made over and over is written anew rather than past the limit.
        for _ in 0..500 {
            journal.note(vec![tagged(0)]).unwrap();
            assert!(size() <= MOST_BYTES);
        }
        let refused = (1..500)
            .find(|&n| journal.note(vec![tagged(n)]).is_err())
            .expect("there is a limit");
        assert!(size() > MOST_BYTES / 2 && size() <= MOST_BYTES);

        // Once others are saved there is room for it.
        let saved = |n: u64| Note::Settled(FRESH | n);
        journal.note(vec![saved(1), saved(2)]).unwrap();
        drop(journal);
        let opened = Journal::open(&folder.0).unwrap();
        let ids: Vec<&Path> = opened.found.iter().map(|k| k.photo.as_path()).collect();
        assert_eq!(ids.len(), refused - 1);
        assert!(ids.contains(&Path::new(&format!("/p/{refused}.jpg"))));
    }

    #[test]
    fn a_number_that_no_journal_gives_out_is_not_taken_from_a_file() {
        let folder = Folder::new("journal-number");
        let kept = Kept::new(1, "/p/a.jpg".into());
        let records = [keep_record(&kept)];
        Log::replace(&folder.0.join("recovery.log"), MAGIC, records).unwrap();
        let mut opened = Journal::open(&folder.0).unwrap();
        assert_eq!(opened.found, []);
        assert!(opened.journal.take_aside().is_some());
        opened.journal.note(vec![tagged(1), tagged(2)]).unwrap();
        drop(opened);
        assert_eq!(Journal::open(&folder.0).unwrap().found.len(), 2);
    }
}
