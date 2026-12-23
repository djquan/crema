//! Sidecar saving as the user sees it: every change the app made and has not seen land,
//! retried until it does, and a quit that waits for them or asks before dropping them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crema_core::{Asset, AssetId, AssetMeta};
use crema_io::xmp::{EditsLock, Sidecar, SidecarChange};
use crema_library::{FileStamp, Kept, Note, Past, Unsaved as Noted};

use super::recovering::Recorded;
use super::{App, Dialog, Effect, Reread, RootCheck, Severity};
use crate::writer::{Cause, Written};

/// The longest wait between retries of failed writes.
const MAX_RETRY: Duration = Duration::from_secs(60);

/// What the app changed in one asset's sidecar and has not yet seen saved.
#[derive(Clone, Debug)]
pub struct Unsaved {
    pub asset: Asset,
    /// Every property changed since the sidecar last saved, newest value of each.
    change: SidecarChange,
    /// The photo's file, by which the photo is known again when it was away.
    file: Option<FileStamp>,
    /// A write of it failed, so another file may have the photo's name by the next one.
    waited: bool,
    /// The newest request sent for it.
    seq: u64,
    /// Why the last write failed. `None` while a write is on its way.
    pub failure: Option<String>,
}

impl Unsaved {
    fn write(&self, id: AssetId) -> Effect {
        Effect::Write {
            id,
            asset: self.asset.clone(),
            change: Box::new(self.change.clone()),
            file: self.file.filter(|_| self.waited),
            seq: self.seq,
        }
    }
}

/// No photo's file.
const UNKNOWN: FileStamp = FileStamp {
    modified: SystemTime::UNIX_EPOCH,
    size: 0,
};

fn stamp_of(meta: &AssetMeta) -> FileStamp {
    FileStamp {
        modified: meta.modified,
        size: meta.size,
    }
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
    unsaved: HashMap<AssetId, Unsaved>,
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
    saved: HashMap<AssetId, (Sidecar, Option<SystemTime>)>,
    /// What the recovery journal has not been told yet.
    pub(super) notes: Vec<Note>,
    /// The journal cannot be written, so no change can be left to it.
    pub(super) unjournaled: bool,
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
        self.unsaved.get(&id)?.failure.as_deref()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Unsaved> {
        self.unsaved.values()
    }

    /// Unsaved assets whose last write failed.
    pub fn failed(&self) -> impl Iterator<Item = &Unsaved> {
        self.unsaved.values().filter(|u| u.failure.is_some())
    }

    /// Each failure reason with how many assets it holds back, most common first.
    pub fn reasons(&self) -> Vec<(String, usize)> {
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for unsaved in self.failed() {
            *counts
                .entry(unsaved.failure.as_deref().unwrap_or_default())
                .or_default() += 1;
        }
        let mut reasons: Vec<(String, usize)> =
            counts.into_iter().map(|(r, n)| (r.to_owned(), n)).collect();
        reasons.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        reasons
    }

    /// Records `change` as unsaved and returns the write for it, or `None` while the
    /// folder is missing and the change waits. The write carries every property still
    /// unsaved, so a newer write that lands saves what an older failed one held.
    /// `was` is what the properties it sets held before, and `past` what an earlier session
    /// knew of that.
    fn change(
        &mut self,
        id: AssetId,
        asset: Asset,
        file: Option<FileStamp>,
        past: Past,
        was: SidecarChange,
        change: SidecarChange,
    ) -> Option<Effect> {
        if let Some(file) = file {
            self.strand_unless(id, file);
        }
        self.next_seq += 1;
        let seq = self.next_seq;
        let unsaved = self.unsaved.entry(id).or_insert_with(|| Unsaved {
            asset: asset.clone(),
            change: SidecarChange::default(),
            file,
            waited: false,
            seq,
            failure: None,
        });
        unsaved.asset = asset.clone();
        unsaved.change = std::mem::take(&mut unsaved.change).then(change.clone());
        unsaved.file = file.or(unsaved.file);
        unsaved.seq = seq;
        self.notes.push(Note::Keep(Box::new(Noted {
            photo: asset.primary().path().to_path_buf(),
            file: unsaved.file.unwrap_or(UNKNOWN),
            past,
            was,
            change: unsaved.change.clone(),
        })));
        if self
            .missing_folders
            .iter()
            .any(|folder| asset.primary().path().starts_with(folder))
        {
            unsaved.failure = Some(folder_missing_reason());
            unsaved.waited = true;
            return None;
        }
        unsaved.failure = None;
        Some(unsaved.write(id))
    }

    /// Leaves what waits for `id` to the journal if the photo's file is not `now`: another
    /// photo took its name, or something rewrote it. The user chooses, as after a restart.
    fn strand_unless(&mut self, id: AssetId, now: FileStamp) {
        let another = |unsaved: &Unsaved| unsaved.file.is_some_and(|file| file != now);
        if self
            .unsaved
            .get(&id)
            .is_some_and(|u| u.waited && another(u))
        {
            self.strand(id);
        }
    }

    /// Leaves the edits of `id`, which its sidecar must not be given, to the journal. Returns
    /// the write of the rest.
    fn strand_edits(&mut self, id: AssetId) -> Option<Effect> {
        let unsaved = self.unsaved.get_mut(&id)?;
        let photo = unsaved.asset.primary().path().to_path_buf();
        self.notes.push(Note::StrandedEdits(photo));
        unsaved.change.edits = None;
        let (asset, file) = (unsaved.asset.clone(), unsaved.file);
        if unsaved.change == SidecarChange::default() {
            self.remove(id);
            return None;
        }
        let nothing = SidecarChange::default();
        self.change(id, asset, file, Past::default(), nothing.clone(), nothing)
    }

    /// Returns whether the change is the journal's now. It stays while that cannot be written.
    fn strand(&mut self, id: AssetId) -> bool {
        if self.unjournaled {
            return false;
        }
        let gone = self.unsaved.remove(&id);
        let photo = gone.map(|unsaved| unsaved.asset.primary().path().to_path_buf());
        self.saved.remove(&id);
        self.notes.extend(photo.map(Note::Stranded));
        true
    }

    /// Writes every failed change again, with everything it holds.
    pub(super) fn retry(&mut self) -> Vec<Effect> {
        self.retry_matching(None)
    }

    fn retry_matching(&mut self, folder: Option<&Path>) -> Vec<Effect> {
        let mut effects = Vec::new();
        for (&id, unsaved) in &mut self.unsaved {
            if folder.is_some_and(|folder| !unsaved.asset.primary().path().starts_with(folder)) {
                continue;
            }
            if unsaved.failure.take().is_none() {
                continue;
            }
            self.next_seq += 1;
            unsaved.seq = self.next_seq;
            effects.push(unsaved.write(id));
        }
        effects
    }

    pub(super) fn retry_folder(&mut self, folder: &Path) -> Vec<Effect> {
        self.missing_folders.remove(folder);
        self.retry_matching(Some(folder))
    }

    /// Whether a change waits for `folder` to come back.
    fn waits_for(&self, folder: &Path) -> bool {
        self.failed()
            .any(|unsaved| unsaved.asset.primary().path().starts_with(folder))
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

    pub(super) fn overlay(&mut self, arrival: &mut crate::library::Arrival) {
        let id = arrival.scanned.asset.id();
        self.strand_unless(id, stamp_of(&arrival.scanned.meta));
        if let Some((sidecar, mtime)) = self.saved.get(&id)
            && arrival.sidecar_mtime <= *mtime
        {
            arrival.scanned.meta.rating = sidecar.rating;
            arrival.scanned.meta.flag = sidecar.flag;
            arrival.scanned.meta.keywords = sidecar.keywords.clone();
            if let Ok(edits) = &sidecar.edits {
                arrival.scanned.meta.edits = edits.clone();
            }
            arrival.sidecar_mtime = *mtime;
            arrival.scanned.metadata_readable = true;
        }
        if let Some(unsaved) = self.unsaved.get(&id) {
            let change = &unsaved.change;
            let meta = &mut arrival.scanned.meta;
            if let Some(rating) = change.rating {
                meta.rating = rating;
            }
            if let Some(flag) = change.flag {
                meta.flag = flag;
            }
            meta.keywords
                .retain(|k| !change.keywords.remove.contains(k));
            meta.keywords.extend(change.keywords.add.iter().cloned());
            if let Some(edits) = &change.edits {
                meta.edits = edits.clone();
            }
        }
    }

    /// Takes a write's outcome. Returns whether it saved, and the write to send again when
    /// the sidecar refused only the edits it carried.
    fn landed(&mut self, written: &Written) -> (bool, Option<Effect>) {
        let id = written.id;
        if let Ok((sidecar, mtime)) = &written.result {
            self.saved.insert(id, ((**sidecar).clone(), *mtime));
        }
        let Some(unsaved) = self.unsaved.get_mut(&id) else {
            return (written.result.is_ok(), None);
        };
        let newest = unsaved.seq;
        let cause = written.result.as_ref().err().map(|failure| failure.cause);
        if !matches!(cause, Some(Cause::FolderMissing | Cause::Failed)) {
            // The write reached the folder.
            let path = unsaved.asset.primary().path();
            self.missing_folders
                .retain(|folder| !path.starts_with(folder));
        }
        let failure = match &written.result {
            Ok(_) => {
                if written.seq >= newest {
                    self.remove(id);
                }
                self.round = 0;
                return (true, None);
            }
            Err(failure) => failure,
        };
        match failure.cause {
            Cause::EditsLocked => {
                self.locked.insert(id, failure.reason.clone());
                (false, self.strand_edits(id))
            }
            Cause::Replaced if written.seq >= newest && self.strand(id) => (false, None),
            Cause::FolderMissing | Cause::Failed | Cause::Replaced => {
                let Some(unsaved) = self.unsaved.get_mut(&id) else {
                    return (false, None);
                };
                unsaved.waited = true;
                if written.seq >= unsaved.seq {
                    unsaved.failure = Some(failure.reason.clone());
                }
                if failure.cause == Cause::FolderMissing
                    && let Some(folder) = unsaved.asset.sidecar_path().parent()
                {
                    self.missing_folders.insert(folder.to_path_buf());
                }
                (false, None)
            }
        }
    }

    /// The photo known as `old` is where `arrival` was read now, a place known as `there` so
    /// far. What is not saved yet of either goes there, the newer changes made at that place
    /// winning.
    pub(super) fn follow(
        &mut self,
        old: AssetId,
        there: AssetId,
        arrival: &crate::library::Arrival,
    ) -> Option<Effect> {
        let (asset, meta) = (&arrival.scanned.asset, &arrival.scanned.meta);
        let id = asset.id();
        let file = stamp_of(meta);
        self.strand_unless(there, file);
        self.saved.remove(&old);
        if let Some(saved) = self.saved.remove(&there) {
            self.saved.insert(id, saved);
        }
        let mut change: Option<SidecarChange> = None;
        for id in [old, there] {
            let Some(unsaved) = self.unsaved.remove(&id) else {
                continue;
            };
            let was_at = unsaved.asset.primary().path().to_path_buf();
            self.notes.push(Note::Saved(was_at));
            change = Some(change.unwrap_or_default().then(unsaved.change));
        }
        let change = change?;
        let was = SidecarChange {
            rating: change.rating.map(|_| meta.rating),
            flag: change.flag.map(|_| meta.flag),
            edits: change.edits.as_ref().map(|_| meta.edits.clone()),
            ..SidecarChange::default()
        };
        self.change(id, asset.clone(), Some(file), Past::default(), was, change)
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

    fn remove(&mut self, id: AssetId) {
        if let Some(unsaved) = self.unsaved.remove(&id) {
            let photo = unsaved.asset.primary().path().to_path_buf();
            self.notes.push(Note::Saved(photo));
        }
    }

    /// Takes on a change an earlier session left. `was` is what it replaces now.
    pub(super) fn recover(
        &mut self,
        id: AssetId,
        asset: Asset,
        file: FileStamp,
        was: SidecarChange,
        kept: Kept,
    ) -> Option<Effect> {
        self.change(id, asset, Some(file), kept.past, was, kept.change)
    }

    /// What `id` holds, given its sidecar as it was read at some moment: with what was saved
    /// after that, and with what is not saved yet.
    pub(super) fn newest(
        &self,
        id: AssetId,
        read: Sidecar,
        mtime: Option<SystemTime>,
    ) -> (Sidecar, Option<SystemTime>) {
        let (sidecar, mtime) = match self.saved.get(&id) {
            Some((saved, at)) if *at > mtime => (saved.clone(), *at),
            _ => (read, mtime),
        };
        match self.unsaved.get(&id) {
            Some(unsaved) => (sidecar.with(&unsaved.change), mtime),
            None => (sidecar, mtime),
        }
    }

    /// The timer for the next retry round, unless one is already set.
    fn arm(&mut self) -> Option<Effect> {
        if self.armed.is_some() || self.failed().next().is_none() {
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
        let file = self.library.meta(id).map(stamp_of);
        let overtaken = self.recovering.overtake(&asset, &change);
        let write = self
            .saves
            .change(id, asset, file, Past::default(), was, change);
        self.saves.notes.extend(overtaken);
        write.into_iter().collect()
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
        let (saved, resend) = self.saves.landed(&written);
        let mut effects: Vec<Effect> = resend.into_iter().collect();
        if known && !saved && !self.saves.contains(written.id) {
            effects.extend(self.read_again(written.id));
        }
        if saved && !self.saves.contains(written.id) {
            self.recovering.landed(written.id);
        }
        if saved && let Ok((sidecar, mtime)) = written.result {
            let sidecar = *sidecar;
            effects.extend(self.adopt(vec![Reread {
                id: written.id,
                sidecar_mtime: mtime,
                edits_lock: sidecar.edits_lock(),
                rating: sidecar.rating,
                flag: sidecar.flag,
                keywords: sidecar.keywords,
                edits: sidecar.edits.ok(),
            }]));
        }
        effects.extend(self.check_roots(RootCheck::Timer));
        let settled = self.saves.unsaved.values().all(|u| u.failure.is_some());
        match self.quit {
            Some(Quit::Saving | Quit::Recording) if self.all_saved() => {
                effects.extend(self.exit());
            }
            Some(Quit::Saving) if settled && !self.saves.is_empty() => {
                self.quit = Some(Quit::Asking);
                self.dialog = Some(Dialog::Unsaved);
            }
            Some(_) => {}
            None => effects.extend(self.saves.arm()),
        }
        effects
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
        }
        effects
    }

    /// Whether nothing the person asked for still has to reach a sidecar.
    pub(super) fn all_saved(&self) -> bool {
        self.saves.is_empty() && self.picks_asked() == 0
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
        if self.all_saved() {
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
        let failed = self.saves.failed().count();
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
