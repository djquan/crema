//! Sidecar saving as the user sees it: every change the app made and has not seen land,
//! retried until it does, and a quit that waits for them or asks before dropping them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crema_core::{Asset, AssetId, AssetMeta};
use crema_io::FileStamp;
use crema_io::xmp::{EditsLock, Sidecar, SidecarChange, SidecarStamp};
use crema_library::{Kept, Note, Scanned};

use super::recovering::Recorded;
use super::{App, Dialog, Effect, Reread, RootCheck, Severity};
use crate::writer::{Cause, REPLACED, Written};

/// The longest wait between retries of failed writes.
const MAX_RETRY: Duration = Duration::from_secs(60);

/// What the app changed in one asset's sidecar and has not yet seen saved.
#[derive(Clone, Debug)]
struct Unsaved {
    asset: Asset,
    /// Every property changed since the sidecar last saved, newest value of each, as the
    /// journal has it.
    kept: Kept,
    /// The photo's file, which the library showed when the change was made. It is for that one
    /// alone, as another may have its name by the time of the write.
    file: FileStamp,
    /// The newest request sent for it.
    seq: u64,
    /// The part of it that was not made just now, as it was then: a write of it failed, or it
    /// comes from the journal or from another place. The sidecar may have been changed since,
    /// so the write compares it with that first.
    waited: Option<Box<Kept>>,
}

impl Unsaved {
    fn new(asset: Asset, file: FileStamp, mut kept: Kept) -> Unsaved {
        kept.photo = asset.primary().path().to_path_buf();
        kept.set_file(file);
        Unsaved {
            asset,
            kept,
            file,
            seq: 0,
            waited: None,
        }
    }

    /// Takes in a newer `change`, which has the last word on what it sets.
    fn add(&mut self, was: &SidecarChange, change: SidecarChange) {
        if let Some(waited) = &mut self.waited {
            waited.change.drop_what(&change);
        }
        self.kept.add(was, change);
    }

    /// All of it has waited by now.
    fn wait(&mut self) {
        self.waited = Some(Box::new(self.kept.clone()));
    }

    /// The sidecar holds `now`, as an older write of this was saved.
    fn saw(&mut self, now: &Sidecar) {
        let waited = self.waited.as_deref_mut();
        for kept in std::iter::once(&mut self.kept).chain(waited) {
            kept.saw(now.rating, now.flag, now.edits.as_ref().ok());
        }
    }

    fn write(&self, id: AssetId) -> Effect {
        Effect::Write {
            id,
            asset: self.asset.clone(),
            change: Box::new(self.kept.change.clone()),
            file: self.file,
            seq: self.seq,
            waited: self.waited.clone(),
        }
    }
}

/// Whether `change` sets something that `other` sets too.
fn meets(change: &SidecarChange, other: &SidecarChange) -> bool {
    let mut rest = change.clone();
    rest.drop_what(other);
    rest != *change
}

/// What the app last saved of a photo.
#[derive(Debug)]
struct Saved {
    sidecar: Sidecar,
    mtime: Option<SystemTime>,
    /// The photo's file then. Another one under its name has a sidecar of its own.
    file: FileStamp,
}

/// What came of a write.
#[derive(Default)]
struct Landed {
    saved: bool,
    /// The write to send again when the sidecar refused only the edits it carried.
    resend: Option<Effect>,
    /// What the photo's sidecar must not be given.
    stranded: Option<Kept>,
}

/// The quit the user asked for, which waits for every change to save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quit {
    /// An export is running: the sheet asks whether to stop it or keep going.
    Export,
    /// The export is stopping; the quit goes on when its files are let go.
    StoppingExport,
    /// Writing what is left; the window closes when it is saved.
    Saving,
    /// A write failed; the Unsaved dialog asks whether to retry or quit anyway.
    Asking,
    /// Quitting without them: the window closes when the recovery journal has them.
    Recording,
    /// Nothing else is left: the window closes when albums and settings are on disk.
    Settings,
    /// They could not be written; the SettingsUnsaved dialog asks the same.
    AskingSettings,
}

/// The unsaved changes, and when to try the failed ones again.
#[derive(Debug, Default)]
pub struct Saves {
    unsaved: HashMap<AssetId, Box<Unsaved>>,
    /// Only failed writes need retries. A successful batch never scans the pending writes.
    failures: HashMap<AssetId, String>,
    /// How many changes there were in this session, which numbers them for the journal.
    made: u64,
    next_seq: u64,
    /// Retry rounds since the last write that saved; spaces the retries out.
    round: u32,
    /// A retry is scheduled for this round.
    armed: Option<u32>,
    /// The last failure was a folder that no longer exists, as an ejected volume: new
    /// changes wait in memory instead of being written, until a retry finds it again.
    pub missing_folders: BTreeSet<PathBuf>,
    /// Assets whose sidecar edits this version must not replace, with why.
    locked: HashMap<AssetId, String>,
    saved: HashMap<AssetId, Saved>,
    /// What the recovery journal has not been told yet.
    pub(super) notes: Vec<Note>,
}

impl Saves {
    pub fn contains(&self, id: AssetId) -> bool {
        self.unsaved.contains_key(&id)
    }

    pub fn len(&self) -> usize {
        self.unsaved.len()
    }

    pub fn is_empty(&self) -> bool {
        self.unsaved.is_empty()
    }

    /// Whether something else is unsaved of the photo `id`, and not `change`, or that waits.
    /// The write may bring back what another app saved in place of the first, and would ask
    /// about the second.
    fn lacks(&self, id: AssetId, change: &SidecarChange) -> bool {
        self.unsaved.get(&id).is_some_and(|unsaved| {
            let has = &unsaved.kept.change;
            let waits = |waited: &Kept| meets(&waited.change, change);
            has.clone().then(change.clone()) != *has || unsaved.waited.as_deref().is_some_and(waits)
        })
    }

    /// Why this asset's edits cannot be changed, when its sidecar holds edits this version
    /// cannot read or a newer version wrote.
    pub fn edits_locked(&self, id: AssetId) -> Option<&str> {
        self.locked.get(&id).map(String::as_str)
    }

    /// Locks or unlocks `id`'s edits as its sidecar on disk says.
    pub(super) fn set_edits_lock(&mut self, id: AssetId, lock: Option<&EditsLock>) {
        match lock {
            Some(lock) => self.locked.insert(id, lock.to_string()),
            None => self.locked.remove(&id),
        };
    }

    /// Why this asset's last write failed, while it stays unsaved.
    pub fn failure(&self, id: AssetId) -> Option<&str> {
        self.failures.get(&id).map(String::as_str)
    }

    /// Failed photos and their reasons, without walking the writes still on their way.
    pub fn failed(&self) -> impl ExactSizeIterator<Item = (&Path, &str)> {
        self.failures
            .iter()
            .map(|(id, reason)| (self.unsaved[id].asset.primary().path(), reason.as_str()))
    }

    pub fn pending_photos(&self) -> impl Iterator<Item = &Path> {
        self.unsaved
            .iter()
            .filter(|(id, _)| !self.failures.contains_key(id))
            .map(|(_, unsaved)| unsaved.asset.primary().path())
    }

    pub fn pending(&self) -> usize {
        self.len() - self.failures.len()
    }

    /// Each failure reason with how many assets it holds back, most common first.
    pub fn reasons(&self) -> Vec<(String, usize)> {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for reason in self.failures.values() {
            *counts.entry(reason).or_default() += 1;
        }
        let mut reasons: Vec<(String, usize)> =
            counts.into_iter().map(|(r, n)| (r.to_owned(), n)).collect();
        reasons.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        reasons
    }

    fn next_change(&mut self) -> u64 {
        self.made += 1;
        self.made
    }

    /// Records `change` as unsaved and returns the write for it, or `None` while the
    /// folder is missing and the change waits. The write carries every property still
    /// unsaved, so a newer write that lands saves what an older failed one held.
    /// `was` is what the properties it sets held before, and `file` the photo as it is shown.
    /// What is unsaved of it is always for that file, as another file is another photo.
    fn change(
        &mut self,
        id: AssetId,
        asset: Asset,
        file: FileStamp,
        key: Option<crema_library::PhotoKey>,
        was: &SidecarChange,
        change: SidecarChange,
    ) -> Option<Effect> {
        let (kept, waited) = match self.take(id) {
            Some(unsaved) => {
                debug_assert_eq!(unsaved.file, file);
                (unsaved.kept, unsaved.waited)
            }
            None => (Kept::new(self.next_change(), PathBuf::new()), None),
        };
        let mut unsaved = Unsaved::new(asset, file, kept);
        unsaved.kept.key = key;
        unsaved.waited = waited;
        unsaved.add(was, change);
        self.unsaved.insert(id, Box::new(unsaved));
        self.send(id)
    }

    /// Goes on with a change that was made before, for a photo that is `file` now. `was` is
    /// what the photo has instead.
    fn go_on(
        &mut self,
        id: AssetId,
        asset: Asset,
        file: FileStamp,
        was: &SidecarChange,
        kept: Kept,
    ) -> Option<Effect> {
        let mut unsaved = Unsaved::new(asset, file, kept);
        unsaved.add(was, SidecarChange::default());
        unsaved.wait();
        self.unsaved.insert(id, Box::new(unsaved));
        self.send(id)
    }

    /// Notes what is unsaved of `id`, and returns the write of it unless it has to wait.
    fn send(&mut self, id: AssetId) -> Option<Effect> {
        let unsaved = self.unsaved.get_mut(&id)?;
        self.next_seq += 1;
        unsaved.seq = self.next_seq;
        self.notes.push(Note::Keep(Box::new(unsaved.kept.clone())));
        let away = |folder: &PathBuf| unsaved.kept.photo.starts_with(folder);
        if self.missing_folders.iter().any(away) {
            unsaved.wait();
            self.failures.insert(id, folder_missing_reason());
            return None;
        }
        self.failures.remove(&id);
        Some(unsaved.write(id))
    }

    /// The file that what is unsaved of `id` is for.
    pub(super) fn file(&self, id: AssetId) -> Option<FileStamp> {
        self.unsaved.get(&id).map(|unsaved| unsaved.file)
    }

    /// Takes out `part` of what is unsaved of `id`, as its sidecar must not be given that, and
    /// returns the write of the rest.
    fn strand_part(&mut self, id: AssetId, part: SidecarChange) -> (Option<Kept>, Option<Effect>) {
        if part == SidecarChange::default() {
            return (None, self.send(id));
        }
        let n = self.next_change();
        let Some(unsaved) = self.unsaved.get_mut(&id) else {
            return (None, None);
        };
        if let Some(waited) = &mut unsaved.waited {
            waited.change.drop_what(&part);
        }
        let apart = unsaved.kept.split(n, part);
        self.notes.push(Note::Keep(Box::new(apart.clone())));
        if unsaved.kept.change == SidecarChange::default() {
            self.remove(id);
        }
        (Some(apart), self.send(id))
    }

    /// Takes out what is unsaved of `id`, as another photo has its name or something rewrote
    /// it. The user chooses, as after a restart. The journal goes on having it.
    #[must_use]
    pub(super) fn strand(&mut self, id: AssetId) -> Option<Kept> {
        self.saved.remove(&id);
        self.take(id).map(|unsaved| unsaved.kept)
    }

    /// Writes every failed change again, with everything it holds.
    pub(super) fn retry(&mut self) -> Vec<Effect> {
        self.retry_matching(None)
    }

    fn retry_matching(&mut self, folder: Option<&Path>) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.failures.retain(|&id, _| {
            let unsaved = self
                .unsaved
                .get_mut(&id)
                .expect("failed writes are unsaved");
            if folder.is_some_and(|folder| !unsaved.asset.primary().path().starts_with(folder)) {
                return true;
            }
            self.next_seq += 1;
            unsaved.seq = self.next_seq;
            effects.push(unsaved.write(id));
            false
        });
        effects
    }

    pub(super) fn retry_folder(&mut self, folder: &Path) -> Vec<Effect> {
        self.missing_folders.remove(folder);
        self.retry_matching(Some(folder))
    }

    /// Whether a change waits for `folder` to come back.
    fn waits_for(&self, folder: &Path) -> bool {
        self.failed().any(|(path, _)| path.starts_with(folder))
    }

    /// Forgets what belongs to the open source alone. A missing folder stays known only
    /// for the changes that wait for it.
    pub(super) fn close_source(&mut self) {
        self.saved.clear();
        let missing = std::mem::take(&mut self.missing_folders);
        self.missing_folders = missing
            .into_iter()
            .filter(|folder| self.waits_for(folder))
            .collect();
    }

    /// Gives `arrival` what was saved after it was read, and what is not saved yet.
    pub(super) fn overlay(&self, arrival: &mut Scanned) {
        let id = arrival.asset.id();
        let file = arrival.file;
        if let Some(saved) = self.saved_since(id, arrival) {
            let sidecar = &saved.sidecar;
            arrival.meta.rating = sidecar.rating;
            arrival.meta.flag = sidecar.flag;
            arrival.meta.keywords = sidecar.keywords.clone();
            if let Ok(edits) = &sidecar.edits {
                arrival.meta.edits = edits.clone();
            }
            arrival.edits_lock = sidecar.edits_lock();
            arrival.sidecar = Some(SidecarStamp::Unverified(saved.mtime));
            arrival.metadata_readable = true;
        }
        if let Some(unsaved) = self.unsaved.get(&id) {
            debug_assert_eq!(unsaved.file, file);
            let change = &unsaved.kept.change;
            let meta = &mut arrival.meta;
            if let Some(rating) = change.rating {
                meta.rating = rating;
            }
            if let Some(flag) = change.flag {
                meta.flag = flag;
            }
            meta.keywords = change.keywords.apply(std::mem::take(&mut meta.keywords));
            if let Some(edits) = &change.edits {
                meta.edits = edits.clone();
            }
        }
    }

    /// Another app may have changed a field that the pending write leaves alone.
    pub(super) fn overlay_reread(&self, read: &mut Reread, current: &AssetMeta) {
        let Some(unsaved) = self.unsaved.get(&read.id) else {
            return;
        };
        let change = &unsaved.kept.change;
        read.rating = change.rating.unwrap_or(read.rating);
        read.flag = change.flag.unwrap_or(read.flag);
        if !change.keywords.is_empty() {
            // Keep the list being edited stable until the writer returns the merged keywords.
            read.keywords.clone_from(&current.keywords);
        }
        if let Some(edits) = &change.edits {
            read.edits = Some(edits.clone());
        }
    }

    fn landed(&mut self, written: &Written) -> Landed {
        let id = written.id;
        if let Ok((sidecar, mtime)) = &written.result {
            let saved = Saved {
                sidecar: (**sidecar).clone(),
                mtime: *mtime,
                file: written.file,
            };
            self.saved.insert(id, saved);
        }
        let saved = Landed {
            saved: written.result.is_ok(),
            ..Landed::default()
        };
        let Some(unsaved) = self.unsaved.get_mut(&id) else {
            return saved;
        };
        let newest = written.seq >= unsaved.seq;
        let cause = written.result.as_ref().err().map(|failure| failure.cause);
        if !matches!(cause, Some(Cause::FolderMissing | Cause::Failed)) {
            // The write reached the folder.
            let path = unsaved.asset.primary().path();
            self.missing_folders
                .retain(|folder| !path.starts_with(folder));
        }
        let failure = match &written.result {
            Ok((sidecar, _)) => {
                if newest {
                    self.remove(id);
                } else {
                    unsaved.saw(sidecar);
                    self.notes.push(Note::Keep(Box::new(unsaved.kept.clone())));
                }
                self.round = 0;
                return saved;
            }
            Err(failure) => failure,
        };
        let stranded = |kept| Landed {
            stranded: kept,
            ..Landed::default()
        };
        match failure.cause {
            Cause::EditsLocked => {
                self.locked.insert(id, failure.reason.clone());
                let edits = SidecarChange {
                    edits: unsaved.kept.change.edits.clone(),
                    ..SidecarChange::default()
                };
                let (edits, resend) = self.strand_part(id, edits);
                return Landed {
                    resend,
                    ..stranded(edits)
                };
            }
            Cause::Replaced if newest => return stranded(self.strand(id)),
            // What was decided just now is not in doubt.
            Cause::Outdated if newest => {
                let waited = unsaved.waited.take().map(|waited| waited.change);
                let (waited, resend) = self.strand_part(id, waited.unwrap_or_default());
                return Landed {
                    resend,
                    ..stranded(waited)
                };
            }
            Cause::FolderMissing => {
                let folder = unsaved.asset.sidecar_path();
                self.missing_folders
                    .extend(folder.parent().map(Path::to_path_buf));
            }
            Cause::Failed | Cause::Replaced | Cause::Outdated => {}
        }
        if newest {
            unsaved.wait();
            self.failures.insert(id, failure.reason.clone());
        }
        Landed::default()
    }

    /// The photo known as `old` is where `arrival` was read now, a place known as `there` so
    /// far. What is not saved yet of either goes there, the newer changes made at that place
    /// winning. The caller has made sure that what is unsaved of `old` is for this photo.
    /// Returns the write, and what is to be looked at again: what was waiting there for another
    /// photo, and what is older than something that is saved there.
    pub(super) fn follow(
        &mut self,
        old: AssetId,
        there: AssetId,
        arrival: &Scanned,
    ) -> (Vec<Kept>, Option<Effect>) {
        let (asset, meta) = (&arrival.asset, &arrival.meta);
        let id = asset.id();
        let file = arrival.file;
        let mut stranded: Vec<Kept> = Vec::new();
        if self.file(there).is_some_and(|there| there != file) {
            stranded.extend(self.strand(there));
        }
        if old != there
            && self.is_outdated(old, there, arrival)
            && let Some(outdated) = self.take(old)
        {
            let kept = Unsaved::new(asset.clone(), file, outdated.kept).kept;
            self.notes.push(Note::Keep(Box::new(kept.clone())));
            stranded.push(kept);
        }
        self.saved.remove(&old);
        if let Some(saved) = self.saved.remove(&there) {
            self.saved.insert(id, saved);
        }
        let mut both = [old, there].into_iter().filter_map(|id| self.take(id));
        let (first, second) = (both.next(), both.next());
        let Some(mut kept) = first.map(|unsaved| unsaved.kept) else {
            return (stranded, None);
        };
        let settled = second.map(|other| {
            let id = other.kept.id;
            kept.absorb(other.kept);
            Note::Settled(id)
        });
        let change = &kept.change;
        let was = SidecarChange {
            rating: change.rating.map(|_| meta.rating),
            flag: change.flag.map(|_| meta.flag),
            edits: change.edits.as_ref().map(|_| meta.edits.clone()),
            ..SidecarChange::default()
        };
        let write = self.go_on(id, asset.clone(), file, &was, kept);
        self.notes.extend(settled);
        (stranded, write)
    }

    /// What was saved of the photo `id` after `arrival` was read.
    fn saved_since(&self, id: AssetId, arrival: &Scanned) -> Option<&Saved> {
        let saved = self.saved.get(&id)?;
        (saved.file == arrival.file
            && arrival.sidecar.and_then(SidecarStamp::modified) <= saved.mtime)
            .then_some(saved)
    }

    /// Whether the sidecar beside `arrival`, a place known as `there` so far, holds what the
    /// change to `old` never saw: the same photo was decided about there, or by another app.
    /// What is unsaved of `there` is newer than either.
    fn is_outdated(&self, old: AssetId, there: AssetId, arrival: &Scanned) -> bool {
        let Some(unsaved) = self.unsaved.get(&old) else {
            return false;
        };
        let mut kept = unsaved.kept.clone();
        if let Some(newer) = self.unsaved.get(&there) {
            kept.change.drop_what(&newer.kept.change);
        }
        let meta = &arrival.meta;
        let mtime = arrival.sidecar.and_then(SidecarStamp::modified);
        let untouched = match self.saved_since(there, arrival) {
            Some(Saved { sidecar, mtime, .. }) => {
                let edits = sidecar.edits.as_ref().ok();
                kept.untouched(sidecar.rating, sidecar.flag, edits, *mtime)
            }
            // The sidecar was left behind.
            None if mtime.is_none() => return false,
            None => kept.untouched(meta.rating, meta.flag, Some(&meta.edits), mtime),
        };
        !untouched.unwrap_or(false)
    }

    pub(super) fn asset(&self, id: AssetId) -> Option<&Asset> {
        self.unsaved.get(&id).map(|unsaved| &unsaved.asset)
    }

    /// Forgets the changes to assets that left, as to the trash.
    pub fn forget(&mut self, ids: &[AssetId]) {
        for &id in ids {
            self.remove(id);
        }
    }

    fn take(&mut self, id: AssetId) -> Option<Box<Unsaved>> {
        self.failures.remove(&id);
        self.unsaved.remove(&id)
    }

    fn remove(&mut self, id: AssetId) {
        if let Some(unsaved) = self.take(id) {
            self.notes.push(Note::Settled(unsaved.kept.id));
        }
    }

    /// Takes on a change that was kept apart, for a photo that is `file` now. `was` is what it
    /// replaces. Returns the write.
    pub(super) fn recover(
        &mut self,
        id: AssetId,
        asset: Asset,
        file: FileStamp,
        was: &SidecarChange,
        kept: Kept,
    ) -> Option<Effect> {
        let Some(unsaved) = self.take(id) else {
            return self.go_on(id, asset, file, was, kept);
        };
        let settled = Note::Settled(kept.id);
        let mut both = unsaved.kept;
        both.absorb(kept);
        let write = self.go_on(id, asset, file, was, both);
        self.notes.push(settled);
        write
    }

    /// What `id` holds, given its file and its sidecar as they were read at some moment: with
    /// what was saved after that, and with what is not saved yet.
    pub(super) fn newest(
        &self,
        id: AssetId,
        file: FileStamp,
        read: Sidecar,
        mtime: Option<SystemTime>,
    ) -> (Sidecar, Option<SystemTime>) {
        let (sidecar, mtime) = match self.saved.get(&id) {
            Some(saved) if saved.file == file && saved.mtime > mtime => {
                (saved.sidecar.clone(), saved.mtime)
            }
            _ => (read, mtime),
        };
        match self.unsaved.get(&id) {
            Some(unsaved) => (sidecar.with(&unsaved.kept.change), mtime),
            None => (sidecar, mtime),
        }
    }

    /// The timer for the next retry round, unless one is already set.
    fn arm(&mut self) -> Option<Effect> {
        if self.armed.is_some() || self.failures.is_empty() {
            return None;
        }
        self.armed = Some(self.round);
        Some(Effect::RetryWrites {
            round: self.round,
            after: backoff(self.round),
        })
    }
}

/// One second, doubling each round up to a minute.
pub fn backoff(round: u32) -> Duration {
    Duration::from_secs(1u64 << round.min(6)).min(MAX_RETRY)
}

fn folder_missing_reason() -> String {
    "the folder is unavailable".into()
}

impl App {
    pub fn saves(&self) -> &Saves {
        &self.saves
    }

    pub fn quit(&self) -> Option<Quit> {
        self.quit
    }

    /// Whether a card covers the window because a quit is waiting for something to finish.
    pub(crate) fn quit_card(&self) -> bool {
        self.dialog.is_none()
            && matches!(
                self.quit,
                Some(Quit::Saving | Quit::StoppingExport | Quit::Recording | Quit::Settings)
            )
    }

    /// A sidecar write, tracked until it lands so a reread cannot undo it and a failure
    /// stays on screen. `was` is what the properties it sets held before.
    pub(super) fn write(
        &mut self,
        id: AssetId,
        asset: Asset,
        was: SidecarChange,
        change: SidecarChange,
    ) -> Vec<Effect> {
        let Some(file) = self.library.file(id) else {
            return Vec::new();
        };
        let overtaken = self
            .recovering
            .overtake(&asset, file, self.library.photo_key(id), &change);
        let write = self
            .saves
            .change(id, asset, file, self.library.photo_key(id), &was, change);
        self.saves.notes.extend(overtaken);
        write.into_iter().collect()
    }

    /// The person decided on what the photo `id` shows already. No write is needed for it,
    /// unless something that is not saved, or is being read this moment, says the same or
    /// something else: then this is the last word on it.
    pub(super) fn confirm(
        &mut self,
        id: AssetId,
        asset: Asset,
        change: SidecarChange,
    ) -> Vec<Effect> {
        let Some(file) = self.library.file(id) else {
            return Vec::new();
        };
        let overtaken = self
            .recovering
            .overtake(&asset, file, self.library.photo_key(id), &change);
        if overtaken.is_empty() && self.scan.rereads_due == 0 && !self.saves.lacks(id, &change) {
            return Vec::new();
        }
        let write = self.write(id, asset, change.clone(), change);
        self.saves.notes.extend(overtaken);
        write
    }

    /// Keeps `stranded` for the user to choose about, as it cannot go to its photo now. If that
    /// one is on its way to the Trash it stays, as a change to it could not be saved.
    pub(super) fn set_apart(&mut self, stranded: Option<Kept>, why: &str) {
        if let Some(kept) = stranded {
            self.refuse_trash(&kept.photo, why);
            self.recovering.add(kept, true);
        }
    }

    /// Gives each of `arrivals` the id its photo is known by. What is unsaved of another photo
    /// that had its name is for the user to choose about.
    pub(super) fn identify(&mut self, arrivals: &mut [Scanned]) {
        let mut old = Vec::new();
        for arrival in arrivals {
            let file = arrival.file;
            let asset = self.know(arrival.asset.clone(), file, &mut old);
            arrival.asset = asset;
        }
        self.part_with(&old);
    }

    /// The same for one photo, which was read as `file`.
    pub(super) fn identify_one(&mut self, asset: Asset, file: FileStamp) -> Asset {
        let mut old = Vec::new();
        let asset = self.know(asset, file, &mut old);
        self.part_with(&old);
        asset
    }

    /// Adds to `old` who had the name so far, if that was another photo, and a JPEG that has
    /// something unsaved from when it was alone and is half of this pair now.
    fn know(&mut self, asset: Asset, file: FileStamp, old: &mut Vec<AssetId>) -> Asset {
        let (asset, before) = self.identities.know(asset, file);
        old.extend(before);
        let main = asset.primary().path();
        let beside = asset.files().filter(|file| file.path() != main);
        let beside = beside.map(|file| self.identities.of(file.path()));
        old.extend(beside.filter(|&id| self.saves.contains(id)));
        asset
    }

    /// Other photos have the names of the ones known as `old`, or something rewrote those.
    /// Undo has nothing to put back any more.
    pub(super) fn part_with(&mut self, old: &[AssetId]) {
        if old.is_empty() {
            return;
        }
        for &id in old {
            let stranded = self.saves.strand(id);
            self.set_apart(stranded, REPLACED);
        }
        self.histories.forget(old);
        self.forget_changes(old);
    }

    /// A write's outcome. Once an asset has nothing left unsaved, the grid shows what its
    /// sidecar holds after the write, which merged in whatever another app changed.
    pub(super) fn written(&mut self, written: Written) -> Vec<Effect> {
        if let Err(failure) = &written.result
            && failure.cause == Cause::EditsLocked
            && let Some(asset) = self.saves.asset(written.id)
        {
            let name = asset.primary().name().display();
            let words = format!("Edits of {name} were not saved: {}", failure.reason);
            self.tell(Severity::Error, words);
        }
        let known = self.saves.contains(written.id);
        let locked = self.saves.edits_locked(written.id).is_some();
        let Landed {
            saved,
            resend,
            stranded,
        } = self.saves.landed(&written);
        let mut effects: Vec<Effect> = resend.into_iter().collect();
        if let Err(failure) = &written.result {
            self.set_apart(stranded, &failure.reason);
        }
        if known && !saved && !self.saves.contains(written.id) {
            effects.extend(self.read_again(written.id));
        }
        if saved && !self.saves.contains(written.id) {
            self.recovering.landed(written.id);
        }
        let shown = self.library.file(written.id) == Some(written.file);
        if shown && let Ok((sidecar, mtime)) = written.result {
            if !self.saves.contains(written.id) {
                let stamp = Some(SidecarStamp::Unverified(mtime));
                effects
                    .extend(self.refresh_metadata(vec![Reread::new(written.id, stamp, *sidecar)]));
            } else if let Some(lock) = sidecar.edits_lock() {
                // A partial save can reveal protected edits, but its other fields may be stale.
                self.saves.set_edits_lock(written.id, Some(&lock));
            }
        }
        if shown && !locked && self.saves.edits_locked(written.id).is_some() && self.filters_edits()
        {
            self.edit_filter.pending = true;
        }
        effects.extend(self.check_roots(RootCheck::Timer));
        if self.quit.is_none() {
            effects.extend(self.saves.arm());
        }
        effects
    }

    /// Goes on with a quit once nothing is left to save, and asks once the rest cannot be.
    /// Runs after every message, as many things can be the last one a quit waits for.
    pub(super) fn settle_quit(&mut self) -> Vec<Effect> {
        let waits = matches!(
            self.quit,
            Some(Quit::Saving | Quit::Asking | Quit::Recording)
        );
        if waits && self.ready_to_quit() {
            return self.exit();
        }
        let tried = self.saves.pending() == 0;
        let unrecorded = matches!(self.recovering.recorded(), Recorded::No(_))
            && self.recovering.at_risk().next().is_some();
        if self.quit == Some(Quit::Saving) && tried && (!self.saves.is_empty() || unrecorded) {
            self.quit = Some(Quit::Asking);
            self.dialog = Some(Dialog::Unsaved);
        }
        Vec::new()
    }

    /// The retry timer for `round` went off.
    pub(super) fn retry_writes(&mut self, round: u32) -> Vec<Effect> {
        if self.saves.armed != Some(round) {
            return Vec::new();
        }
        self.saves.armed = None;
        self.saves.round = round.saturating_add(1);
        self.saves.retry()
    }

    /// Retry from the Unsaved dialog: at once, and back to waiting when quitting.
    pub(super) fn retry_now(&mut self) -> Vec<Effect> {
        self.saves.armed = None;
        if self.quit == Some(Quit::Asking) {
            self.quit = Some(Quit::Saving);
        }
        let mut effects = self.saves.retry();
        if self.quit.is_some() {
            effects.push(Effect::FlushWrites);
            if self.recovering.at_risk().next().is_some() {
                self.recovering.ask_again();
                effects.push(Effect::Journal(Vec::new()));
            }
        }
        effects
    }

    /// A normal quit must finish deleting recognition data as well as saving edits.
    fn ready_to_quit(&self) -> bool {
        !self.recognition.deleting
            && self.saves.is_empty()
            && self.picks_asked() == 0
            && self.recovering.at_risk().next().is_none()
    }

    /// The window was asked to close: saves what is left, then quits, or asks first if
    /// something cannot be saved.
    pub(super) fn request_quit(&mut self) -> Vec<Effect> {
        if let Some(trash) = &mut self.trashing {
            trash.quit_after = true;
            return Vec::new();
        }
        if self.quit.is_some() {
            return Vec::new();
        }
        if !self.exporting.is_empty() {
            self.quit = Some(if self.export_can_stop() {
                Quit::Export
            } else {
                Quit::StoppingExport
            });
            return Vec::new();
        }
        if self.ready_to_quit() {
            return self.exit();
        }
        self.dialog = None;
        self.quit = Some(Quit::Saving);
        self.retry_now()
    }

    /// Closes the Unsaved dialog. While quitting, stays open instead: what is still being
    /// written goes on, and the failed changes keep retrying in the background.
    pub(super) fn stay(&mut self) -> Vec<Effect> {
        self.quit = None;
        self.saves.arm().into_iter().collect()
    }

    /// Quit Anyway: goes on to the next step without what the quit is waiting for. Unsaved
    /// changes stay in the recovery journal, once it has them.
    pub(super) fn quit_anyway(&mut self) -> Vec<Effect> {
        match self.quit {
            Some(Quit::Saving | Quit::Asking)
                if self.recovering.recorded() == Recorded::Pending =>
            {
                self.dialog = None;
                self.quit = Some(Quit::Recording);
                Vec::new()
            }
            Some(Quit::Saving | Quit::Asking | Quit::Recording) => self.exit(),
            Some(Quit::Settings | Quit::AskingSettings) => vec![Effect::ExitNow],
            Some(Quit::Export | Quit::StoppingExport) | None => Vec::new(),
        }
    }

    /// The last step of a quit: the window closes once albums and settings are on disk.
    pub(super) fn exit(&mut self) -> Vec<Effect> {
        self.dialog = None;
        self.quit = Some(Quit::Settings);
        vec![Effect::Exit]
    }

    /// Albums and settings could not be written for a quit, which asks what to do.
    pub(super) fn exit_failed(&mut self, reason: String) {
        self.settings_failed(reason);
        if self.quit == Some(Quit::Settings) {
            self.quit = Some(Quit::AskingSettings);
            self.dialog = Some(Dialog::SettingsUnsaved);
        }
    }

    pub(super) fn settings_failed(&mut self, reason: String) {
        self.tell(
            Severity::Error,
            format!("Albums and settings not saved: {reason}"),
        );
        self.settings_error = Some(reason);
    }

    /// `3 changes not saved: Read-only file system (os error 30)`, or the missing folder
    /// they wait for.
    pub fn unsaved_notice(&self) -> Option<String> {
        let failed = self.saves.failures.len();
        if failed == 0 {
            return None;
        }
        let words = self.unsaved_words(failed);
        Some(match self.recovering.recorded() {
            Recorded::No(why) => format!("A crash would lose unsaved changes ({why}); {words}"),
            Recorded::Yes | Recorded::Pending => words,
        })
    }

    fn unsaved_words(&self, failed: usize) -> String {
        let noun = if failed == 1 { "change" } else { "changes" };
        let count = super::thousands(failed);
        if let Some(folder) = self
            .saves
            .missing_folders
            .iter()
            .find(|folder| self.saves.waits_for(folder))
        {
            let wait = if failed == 1 { "waits" } else { "wait" };
            return format!(
                "{} is unavailable; {count} {noun} {wait} to be saved",
                folder.display()
            );
        }
        let reasons = self.saves.reasons();
        let (reason, _) = &reasons[0];
        let more = match reasons.len() {
            1 => String::new(),
            2 => " (and 1 other error)".to_owned(),
            n => format!(" (and {} other errors)", n - 1),
        };
        format!("{count} {noun} not saved: {reason}{more}")
    }

    /// Names a folder that is gone while nothing waits for it.
    pub fn unavailable_notice(&self) -> Option<String> {
        let folder = self.saves.missing_folders.first()?;
        Some(format!("{} is unavailable", folder.display()))
    }
}
