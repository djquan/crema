//! The changes no sidecar is known to hold yet, kept on disk so that a crash cannot lose
//! them. The app notes each one when it is made and again when its sidecar has it. What is
//! left the next time the journal is opened never reached its sidecar.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crema_core::Asset;
use crema_io::xmp::{self, Sidecar, SidecarChange};
use serde::{Deserialize, Serialize};

use crate::scan::assets_in;
use crate::sightings::{Log, next_record};
use crate::{caught, private_dir, stored_path};

const MAGIC: &[u8; 16] = b"crema recovery 1";
/// Far more than unsaved work can take. A larger file is not read.
const MOST_BYTES: u64 = 512 << 20;
/// The journal is not rewritten to save space before it takes this much.
const ROOMY: u64 = 4 << 20;
/// The values one property may have had on the way. Past it, the first and the newest count.
const MOST_WAS: usize = 32;

const KEEP: u8 = b'K';
const DONE: u8 = b'D';

/// A change to one photo that its sidecar is not known to hold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    pub id: u64,
    #[serde(with = "stored_path")]
    pub photo: PathBuf,
    /// When the photo's file was last written, in microseconds. Another photo may take its
    /// name, as on a memory card used again.
    modified: u64,
    /// What the properties held before, and each value Crema gave them on the way to
    /// `change`. Any other value on disk is someone else's.
    pub was: Vec<SidecarChange>,
    pub change: SidecarChange,
}

impl Kept {
    pub fn new(
        photo: PathBuf,
        modified: SystemTime,
        was: Vec<SidecarChange>,
        change: SidecarChange,
    ) -> Kept {
        Kept {
            id: 0,
            photo,
            modified: micros(modified),
            was,
            change,
        }
    }

    pub fn modified(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_micros(self.modified)
    }

    /// Takes a newer note about the same change.
    fn update(&mut self, newer: Kept) {
        for was in newer.was {
            if !self.was.contains(&was) {
                self.was.push(was);
            }
        }
        if self.was.len() > MOST_WAS {
            self.was.drain(1..=self.was.len() - MOST_WAS);
        }
        self.modified = newer.modified;
        self.change = newer.change;
    }

    /// Whether every property `change` sets still holds a value from before it.
    fn untouched(&self, now: &Sidecar) -> bool {
        let was = |holds: &dyn Fn(&SidecarChange) -> bool| self.was.iter().any(holds);
        let edits = now.edits.as_ref().ok();
        (self.change.rating.is_none()
            || self.change.rating == Some(now.rating)
            || was(&|w| w.rating == Some(now.rating)))
            && (self.change.flag.is_none()
                || self.change.flag == Some(now.flag)
                || was(&|w| w.flag == Some(now.flag)))
            && (self.change.edits.is_none()
                || self.change.edits.as_ref() == edits
                || was(&|w| w.edits.is_some() && w.edits.as_ref() == edits))
    }
}

fn micros(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_micros() as u64)
}

/// What the app tells the journal.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    /// A photo has this unsaved. A later note about the photo takes its place.
    Keep(Box<Kept>),
    /// Nothing noted for this photo since the journal was opened is unsaved any more.
    Saved(PathBuf),
    /// A change found on opening is settled.
    Settled(u64),
}

pub struct Journal {
    path: PathBuf,
    log: Log,
    live: BTreeMap<u64, Kept>,
    /// The entry of each photo changed since the journal was opened.
    ours: HashMap<PathBuf, u64>,
    next_id: u64,
    /// The file lacks something a failed write should have added.
    behind: bool,
    /// The size at which the file is next looked at for waste.
    roomy: u64,
    /// Held while the journal is open: two instances would each cut off what the other noted.
    _lock: File,
}

/// An opened journal, and what the last session left in it.
pub struct OpenedJournal {
    pub journal: Journal,
    pub found: Vec<Kept>,
    /// Where the file was put, when part of it could not be read.
    pub aside: Option<PathBuf>,
}

impl Journal {
    /// Opens the journal in `dir`, starting one if there is none. A file this version cannot
    /// read in full is kept under another name.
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
        let (live, whole) = match read(&path) {
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (BTreeMap::new(), true),
            Err(e) => return Err(e),
        };
        let aside = if whole { None } else { Some(set_aside(&path)?) };
        let mut journal = Journal {
            log: start(&path, &live)?,
            next_id: live.last_key_value().map_or(1, |(id, _)| id + 1),
            path,
            live,
            ours: HashMap::new(),
            behind: false,
            roomy: ROOMY,
            _lock: lock,
        };
        journal.tidy()?;
        Ok(OpenedJournal {
            found: journal.live.values().cloned().collect(),
            journal,
            aside,
        })
    }

    /// Takes `notes` down. On an error nothing is forgotten, and the next call that works
    /// writes what this one could not.
    pub fn note(&mut self, notes: Vec<Note>) -> io::Result<()> {
        let mut records = Vec::new();
        let mut keeps = false;
        for note in notes {
            match note {
                Note::Keep(mut kept) => {
                    let id = *self.ours.entry(kept.photo.clone()).or_insert_with(|| {
                        self.next_id += 1;
                        self.next_id - 1
                    });
                    kept.id = id;
                    records.push(keep_record(&kept)?);
                    keeps = true;
                    match self.live.get_mut(&id) {
                        Some(live) => live.update(*kept),
                        None => {
                            self.live.insert(id, *kept);
                        }
                    }
                }
                Note::Saved(photo) => {
                    if let Some(id) = self.ours.remove(&photo) {
                        self.live.remove(&id);
                        records.push(done_record(id));
                    }
                }
                Note::Settled(id) => {
                    if self.live.remove(&id).is_some() {
                        records.push(done_record(id));
                    }
                }
            }
        }
        let done = self.write(&records, keeps);
        self.behind = done.is_err();
        done
    }

    fn write(&mut self, records: &[Vec<u8>], keeps: bool) -> io::Result<()> {
        if self.live.is_empty() {
            return self.log.empty();
        }
        if self.behind {
            self.log = start(&self.path, &self.live)?;
            return Ok(());
        }
        for record in records {
            self.log.append(record)?;
        }
        if keeps {
            self.log.sync()?;
        }
        self.tidy()
    }

    /// Rewrites the file when most of it is about changes that are settled or replaced.
    fn tidy(&mut self) -> io::Result<()> {
        if self.log.len() < self.roomy {
            return Ok(());
        }
        let mut needed = 0;
        for kept in self.live.values() {
            needed += keep_record(kept)?.len() as u64;
        }
        if needed < self.log.len() / 4 {
            self.log = start(&self.path, &self.live)?;
        }
        self.roomy = ROOMY.max(self.log.len() * 2);
        Ok(())
    }
}

/// What the journal at `path` holds, and whether all of it could be read.
fn read(path: &Path) -> io::Result<(BTreeMap<u64, Kept>, bool)> {
    let mut live = BTreeMap::new();
    if fs::metadata(path)?.len() > MOST_BYTES {
        return Ok((live, false));
    }
    let bytes = fs::read(path)?;
    let Some(mut rest) = bytes.strip_prefix(MAGIC) else {
        return Ok((live, bytes.is_empty()));
    };
    while let Some((record, after)) = next_record(rest) {
        match record.split_first() {
            Some((&KEEP, text)) => {
                let Some(kept) = read_kept(text) else {
                    return Ok((live, false));
                };
                match live.get_mut(&kept.id) {
                    None => {
                        live.insert(kept.id, kept);
                    }
                    Some(known) => known.update(kept),
                }
            }
            Some((&DONE, id)) => {
                let Ok(id) = id.try_into() else {
                    return Ok((live, false));
                };
                live.remove(&u64::from_le_bytes(id));
            }
            _ => return Ok((live, false)),
        }
        rest = after;
    }
    Ok((live, rest.is_empty()))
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

/// Puts a journal of `live` alone at `path`, in place of whatever is there.
fn start(path: &Path, live: &BTreeMap<u64, Kept>) -> io::Result<Log> {
    let new = path.with_extension("new");
    match fs::remove_file(&new) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut log = Log::open_as(&new, MAGIC, |_| None)?;
    for kept in live.values() {
        log.append(&keep_record(kept)?)?;
    }
    log.sync()?;
    fs::rename(&new, path)?;
    if let Some(dir) = path.parent() {
        File::open(dir)?.sync_all()?;
    }
    Ok(log)
}

/// Gives the journal a second name, one that nothing has yet.
fn set_aside(path: &Path) -> io::Result<PathBuf> {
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

/// A photo as it is on disk now.
#[derive(Clone, Debug, PartialEq)]
pub struct Current {
    pub asset: Asset,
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
    /// Something else did, or the photo's file was written since.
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
    let modified = fs::metadata(&kept.photo)
        .and_then(|meta| meta.modified())
        .map_err(|e| e.to_string())?;
    // Taken before the sidecar is read, so a write in between makes the next reread see it.
    let sidecar_mtime = fs::metadata(asset.sidecar_path())
        .and_then(|meta| meta.modified())
        .ok();
    let sidecar = xmp::read(asset).map_err(|e| e.to_string())?;
    if kept.change.edits.is_some()
        && let Some(lock) = sidecar.edits_lock()
    {
        return Err(lock.to_string());
    }
    if sidecar.clone().with(&kept.change) == sidecar {
        return Ok(Verdict::Saved);
    }
    let ready = micros(modified) == kept.modified && kept.untouched(&sidecar);
    let current = Box::new(Current {
        asset: asset.clone(),
        sidecar,
        sidecar_mtime,
    });
    Ok(if ready {
        Verdict::Ready(current)
    } else {
        Verdict::Changed(current)
    })
}
