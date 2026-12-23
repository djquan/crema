//! The changes no sidecar is known to hold yet, kept on disk so that a crash cannot lose
//! them. The app notes each one when it is made and again when its sidecar has it. What is
//! left the next time the journal is opened never reached its sidecar.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crema_core::{Asset, EditParams, Flag, KeywordPath, Rating};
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

const KEEP: u8 = b'K';
const DONE: u8 = b'D';
/// A record that was struck out where it stood.
const VOID: u8 = b'V';

/// By what a photo's file is known again after a restart. Another photo may take its name, as
/// on a memory card used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    /// When it was last written.
    pub modified: SystemTime,
    pub size: u64,
}

impl FileStamp {
    pub fn read(photo: &Path) -> io::Result<FileStamp> {
        let file = fs::metadata(photo)?;
        Ok(FileStamp {
            modified: file.modified()?,
            size: file.len(),
        })
    }
}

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
    /// When the change was last noted, in microseconds.
    noted: u64,
    /// The photo's edits were changed again after the session that made this one, so these
    /// are only offered.
    pub overtaken: bool,
    pub past: Past,
    pub change: SidecarChange,
}

/// What the properties of a change held before it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Past {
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
    fn of(change: &SidecarChange) -> io::Result<Values> {
        Ok(Values {
            rating: change.rating,
            flag: change.flag,
            edits: change.edits.as_ref().map(hash).transpose()?,
        })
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
    pub fn file(&self) -> FileStamp {
        FileStamp {
            modified: UNIX_EPOCH + Duration::from_micros(self.modified),
            size: self.size,
        }
    }

    /// Takes out what `newer`, made since to the same photo, decides anew. Returns whether
    /// that changed anything. Edits stay, as nobody has seen these, but are marked.
    pub fn overtake(&mut self, newer: &SidecarChange) -> bool {
        let before = (self.change.clone(), self.overtaken);
        if newer.rating.is_some() {
            self.change.rating = None;
        }
        if newer.flag.is_some() {
            self.change.flag = None;
        }
        let decided =
            |k: &KeywordPath| newer.keywords.add.contains(k) || newer.keywords.remove.contains(k);
        self.change.keywords.add.retain(|k| !decided(k));
        self.change.keywords.remove.retain(|k| !decided(k));
        self.overtaken |= newer.edits.is_some() && self.change.edits.is_some();
        before != (self.change.clone(), self.overtaken)
    }

    /// Whether every property `change` sets still holds a value from before it, in a sidecar
    /// written at `written`.
    fn untouched(&self, now: &Sidecar, written: Option<SystemTime>) -> io::Result<bool> {
        let passing = written.is_none_or(|at| micros(at) <= self.noted.saturating_add(LANDING));
        let edits = match &now.edits {
            Ok(edits) if self.change.edits.is_some() => Some(hash(edits)?),
            _ => None,
        };
        let rating = Some(now.rating);
        let flag = Some(now.flag);
        Ok((self.change.rating.is_none()
            || self.change.rating == rating
            || self.past.holds(&rating, passing, |v| &v.rating))
            && (self.change.flag.is_none()
                || self.change.flag == flag
                || self.past.holds(&flag, passing, |v| &v.flag))
            && (self.change.edits.is_none()
                || self.change.edits.as_ref() == now.edits.as_ref().ok()
                || self.past.holds(&edits, passing, |v| &v.edits)))
    }
}

fn micros(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_micros() as u64)
}

/// Unsaved work, as the app knows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Unsaved {
    pub photo: PathBuf,
    pub file: FileStamp,
    /// What was known of its past already, for a change taken over from an earlier session.
    pub past: Past,
    /// What the properties just changed held before.
    pub was: SidecarChange,
    /// Everything about the photo that is not saved.
    pub change: SidecarChange,
}

/// What the app tells the journal.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    /// A photo has this unsaved. A later note about the photo takes its place.
    Keep(Box<Unsaved>),
    /// Nothing noted for this photo since the journal was opened is unsaved any more.
    Saved(PathBuf),
    /// What was noted for this photo cannot go to the file that has its name now. It is like
    /// one found on opening from here on.
    Stranded(PathBuf),
    /// The same for its edits alone, which its sidecar must not be given.
    StrandedEdits(PathBuf),
    /// A change found on opening is now this.
    Amend(Box<Kept>),
    /// A change found on opening is settled.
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
    /// The entry of each photo changed since the journal was opened.
    ours: HashMap<PathBuf, u64>,
    next_id: u64,
    aside: Option<PathBuf>,
    stranded: Vec<Kept>,
    /// Photos whose newest change is larger than a record can be.
    refused: BTreeSet<PathBuf>,
    /// Something was added since the file was last synced.
    unsynced: bool,
    /// The size at which the file is next looked at for waste.
    roomy: u64,
    /// Held while the journal is open: two instances would each cut off what the other noted.
    _lock: File,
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
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("recovery.lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "another Crema is open",
                ));
            }
            Err(TryLockError::Error(e)) => return Err(e),
        }
        let path = dir.join("recovery.log");
        let (live, places, log) = read(&path)?;
        let mut journal = Journal {
            path,
            log,
            next_id: live.last_key_value().map_or(1, |(id, _)| id + 1),
            live,
            places,
            behind: BTreeSet::new(),
            distrusted: false,
            ours: HashMap::new(),
            aside: None,
            stranded: Vec::new(),
            refused: BTreeSet::new(),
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

    /// What was [`Note::Stranded`] or [`Note::StrandedEdits`], once.
    pub fn take_stranded(&mut self) -> Vec<Kept> {
        std::mem::take(&mut self.stranded)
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
        if let Some(photo) = self.refused.first() {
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
            Note::Keep(unsaved) => {
                let photo = unsaved.photo.clone();
                let kept = self.keep(*unsaved)?;
                let record = keep_record(&kept)?;
                if record.len() > MOST_RECORD {
                    self.refused.insert(photo);
                    return Ok(None);
                }
                self.refused.remove(&photo);
                let id = kept.id;
                self.live.insert(id, kept);
                Some((id, record))
            }
            Note::Saved(photo) => {
                self.refused.remove(&photo);
                self.ours.remove(&photo).map(|id| {
                    self.live.remove(&id);
                    (id, done_record(id))
                })
            }
            Note::Stranded(photo) => {
                let id = self.ours.remove(&photo);
                let kept = id.and_then(|id| self.live.get(&id));
                self.stranded.extend(kept.cloned());
                None
            }
            Note::StrandedEdits(photo) => {
                let noted = self.ours.get(&photo).and_then(|id| self.live.get(id));
                let Some(mut kept) = noted.cloned() else {
                    return Ok(None);
                };
                kept.change = SidecarChange {
                    edits: kept.change.edits,
                    ..SidecarChange::default()
                };
                kept.id = self.next_id;
                self.next_id += 1;
                let record = keep_record(&kept)?;
                self.stranded.push(kept.clone());
                self.live.insert(kept.id, kept.clone());
                Some((kept.id, record))
            }
            Note::Amend(kept) => match self.live.get_mut(&kept.id) {
                Some(live) => {
                    let record = keep_record(&kept)?;
                    *live = *kept;
                    Some((live.id, record))
                }
                None => None,
            },
            Note::Settled(id) => self.live.remove(&id).map(|_| (id, done_record(id))),
        })
    }

    fn keep(&mut self, unsaved: Unsaved) -> io::Result<Kept> {
        let was = Values::of(&unsaved.was)?;
        let id = *self.ours.entry(unsaved.photo.clone()).or_insert_with(|| {
            self.next_id += 1;
            self.next_id - 1
        });
        let mut past = self
            .live
            .get(&id)
            .map(|kept| kept.past.clone())
            .unwrap_or_default();
        past.join(unsaved.past);
        past.take(was);
        Ok(Kept {
            id,
            photo: unsaved.photo,
            modified: micros(unsaved.file.modified),
            size: unsaved.file.size,
            noted: micros(SystemTime::now()),
            overtaken: false,
            past,
            change: unsaved.change,
        })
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

/// Marks the change at `place` as one to be offered only, unless `newer` still has all of it.
fn outdate(log: &mut Log, place: Place, newer: &Kept) -> io::Result<()> {
    let mut old = kept_at(log, place)?;
    if newer.change.clone().then(old.change.clone()) == newer.change {
        return Ok(());
    }
    old.overtaken = true;
    put(log, place, keep_record(&old)?)
}

/// What the journal at `path` holds and where, and the file to go on with unless part of it
/// could not be read.
fn read(path: &Path) -> io::Result<(BTreeMap<u64, Kept>, Places, Option<Log>)> {
    let (mut live, mut places) = (BTreeMap::new(), Places::new());
    if fs::metadata(path).is_ok_and(|meta| meta.len() > MOST_BYTES) {
        return Ok((live, places, None));
    }
    let whole = salvage(path, MAGIC, Entry::of, |piece| match piece {
        Piece::Record(Entry::Keep(kept), at, len) => {
            places.entry(kept.id).or_default().push(Place { at, len });
            live.insert(kept.id, *kept);
        }
        Piece::Record(Entry::Done(id), ..) => {
            live.remove(&id);
        }
        Piece::Record(Entry::Void, ..) | Piece::Lost { torn: true } => {}
        // It may have settled any of them.
        Piece::Lost { torn: false } => {
            live.values_mut().for_each(|kept| kept.overtaken = true);
        }
    })?;
    let log = if whole {
        Some(Log::open(path, MAGIC, |_| Some(()))?)
    } else {
        None
    };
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
    /// The sidecar has it.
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
    let mut folders: HashMap<&Path, Result<Vec<Asset>, String>> = HashMap::new();
    kept.iter()
        .map(|kept| {
            let folder = kept.photo.parent().unwrap_or(Path::new("/"));
            let assets = folders.entry(folder).or_insert_with(|| {
                assets_in(folder).map_err(|e| match e.kind() {
                    io::ErrorKind::NotFound => "its folder is not there".to_owned(),
                    _ => format!("its folder cannot be read: {e}"),
                })
            });
            let verdict = match assets {
                // A panic over one file must not leave the others without an answer.
                Ok(assets) => caught(|| look(kept, assets)).flatten(),
                Err(reason) => Err(reason.clone()),
            };
            (kept.id, verdict.unwrap_or_else(Verdict::Waiting))
        })
        .collect()
}

fn look(kept: &Kept, assets: &[Asset]) -> Result<Verdict, String> {
    let asset = assets
        .iter()
        .find(|asset| asset.files().any(|file| file.path() == kept.photo))
        .ok_or("it is not in its folder")?;
    let joined = asset.primary().path() != kept.photo;
    if joined && kept.change.edits.is_some() {
        return Err(
            "a RAW with its name joined it, and edits of the one do not fit the other".into(),
        );
    }
    let one_file = FileStamp::read(&kept.photo)
        .is_ok_and(|now| micros(now.modified) == kept.modified && now.size == kept.size);
    let file = FileStamp::read(asset.primary().path()).map_err(|e| e.to_string())?;
    // Taken before the sidecar is read, so a write in between makes the next reread see it.
    let sidecar_mtime = fs::metadata(asset.sidecar_path())
        .and_then(|meta| meta.modified())
        .ok();
    let sidecar = xmp::read(asset).map_err(|e| format!("its sidecar cannot be read: {e}"))?;
    if kept.change.edits.is_some()
        && let Some(lock) = sidecar.edits_lock()
    {
        return Err(lock.to_string());
    }
    if sidecar.clone().with(&kept.change) == sidecar {
        return Ok(Verdict::Saved);
    }
    let untouched = kept
        .untouched(&sidecar, sidecar_mtime)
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
    use crate::sightings::tests::Folder;

    fn tagged(n: usize) -> Note {
        let mut change = SidecarChange::default();
        let long = format!("{n}{}", "a".repeat(5000));
        change.keywords.add.extend(KeywordPath::parse(&long));
        Note::Keep(Box::new(Unsaved {
            photo: format!("/p/{n}.jpg").into(),
            file: FileStamp {
                modified: UNIX_EPOCH,
                size: 0,
            },
            past: Past::default(),
            was: SidecarChange::default(),
            change,
        }))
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
        let saved = |n: usize| Note::Saved(format!("/p/{n}.jpg").into());
        journal.note(vec![saved(1), saved(2)]).unwrap();
        drop(journal);
        let opened = Journal::open(&folder.0).unwrap();
        let ids: Vec<&Path> = opened.found.iter().map(|k| k.photo.as_path()).collect();
        assert_eq!(ids.len(), refused - 1);
        assert!(ids.contains(&Path::new(&format!("/p/{refused}.jpg"))));
    }
}
