//! Sidecar saving as the user sees it: every change the app made and has not seen land,
//! retried until it does, and a quit that waits for them or asks before dropping them.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use crema_core::{Asset, AssetId};
use crema_io::xmp::{EditsLock, SidecarChange};

use super::{App, Dialog, Effect, Reread};
use crate::writer::{Cause, Written};

/// The longest wait between retries of failed writes.
const MAX_RETRY: Duration = Duration::from_secs(60);

/// What the app changed in one asset's sidecar and has not yet seen saved.
#[derive(Clone, Debug)]
pub struct Unsaved {
    pub asset: Asset,
    /// Every property changed since the sidecar last saved, newest value of each.
    change: SidecarChange,
    /// The newest request sent for it.
    seq: u64,
    /// Why the last write failed. `None` while a write is on its way.
    pub failure: Option<String>,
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
    pub folder_missing: Option<PathBuf>,
    /// Assets whose sidecar edits this version must not replace, with why.
    locked: HashMap<AssetId, String>,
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
    fn change(&mut self, id: AssetId, asset: Asset, change: SidecarChange) -> Option<Effect> {
        self.next_seq += 1;
        let seq = self.next_seq;
        let unsaved = self.unsaved.entry(id).or_insert_with(|| Unsaved {
            asset: asset.clone(),
            change: SidecarChange::default(),
            seq,
            failure: None,
        });
        unsaved.asset = asset.clone();
        unsaved.change = std::mem::take(&mut unsaved.change).then(change.clone());
        unsaved.seq = seq;
        if self.folder_missing.is_some() {
            unsaved.failure = Some(folder_missing_reason());
            return None;
        }
        unsaved.failure = None;
        Some(Effect::Write {
            id,
            asset,
            change: Box::new(unsaved.change.clone()),
            seq,
        })
    }

    /// Writes every failed change again, with everything it holds.
    pub(super) fn retry(&mut self) -> Vec<Effect> {
        self.folder_missing = None;
        let mut effects = Vec::new();
        for (&id, unsaved) in &mut self.unsaved {
            if unsaved.failure.take().is_none() {
                continue;
            }
            self.next_seq += 1;
            unsaved.seq = self.next_seq;
            effects.push(Effect::Write {
                id,
                asset: unsaved.asset.clone(),
                change: Box::new(unsaved.change.clone()),
                seq: unsaved.seq,
            });
        }
        effects
    }

    /// Takes a write's outcome. Returns whether it saved, and the write to send again when
    /// the sidecar refused only the edits it carried.
    fn landed(&mut self, written: &Written) -> (bool, Option<Effect>) {
        let id = written.id;
        let Some(unsaved) = self.unsaved.get_mut(&id) else {
            return (written.result.is_ok(), None);
        };
        let failure = match &written.result {
            Ok(_) => {
                if written.seq >= unsaved.seq {
                    self.unsaved.remove(&id);
                }
                self.round = 0;
                self.folder_missing = None;
                return (true, None);
            }
            Err(failure) => failure,
        };
        match failure.cause {
            Cause::EditsLocked => {
                self.locked.insert(id, failure.reason.clone());
                unsaved.change.edits = None;
                let rest = unsaved.change.clone();
                if rest == SidecarChange::default() {
                    self.unsaved.remove(&id);
                    return (false, None);
                }
                let asset = unsaved.asset.clone();
                self.unsaved.remove(&id);
                (false, self.change(id, asset, rest))
            }
            Cause::FolderMissing | Cause::Failed => {
                if written.seq >= unsaved.seq {
                    unsaved.failure = Some(failure.reason.clone());
                }
                if failure.cause == Cause::FolderMissing {
                    self.folder_missing = unsaved.asset.sidecar_path().parent().map(Into::into);
                }
                (false, None)
            }
        }
    }

    /// Forgets the changes to assets that left, as to the trash.
    pub fn forget(&mut self, ids: &[AssetId]) {
        for id in ids {
            self.unsaved.remove(id);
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

    /// A sidecar write, tracked until it lands so a reread cannot undo it and a failure
    /// stays on screen.
    pub(super) fn write(
        &mut self,
        id: AssetId,
        asset: Asset,
        change: SidecarChange,
    ) -> Vec<Effect> {
        self.saves.change(id, asset, change).into_iter().collect()
    }

    /// A write's outcome. Once an asset has nothing left unsaved, the grid shows what its
    /// sidecar holds after the write, which merged in whatever another app changed.
    pub(super) fn written(&mut self, written: Written) -> Vec<Effect> {
        let (saved, resend) = self.saves.landed(&written);
        let mut effects: Vec<Effect> = resend.into_iter().collect();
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
        let settled = self.saves.unsaved.values().all(|u| u.failure.is_some());
        match self.quit {
            Some(Quit::Saving) if self.saves.is_empty() => effects.push(Effect::Exit),
            Some(Quit::Saving) if settled => {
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

    /// The window was asked to close: saves what is left, then quits, or asks first if
    /// something cannot be saved.
    pub(super) fn request_quit(&mut self) -> Vec<Effect> {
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
        if self.saves.is_empty() {
            return vec![Effect::Exit];
        }
        self.dialog = None;
        self.quit = Some(Quit::Saving);
        self.retry_now()
    }

    /// Closes the Unsaved dialog. While quitting, stays open instead: the failed changes
    /// keep retrying in the background.
    pub(super) fn stay(&mut self) -> Vec<Effect> {
        self.quit = None;
        self.saves.arm().into_iter().collect()
    }

    /// Quit Anyway: drops what is unsaved.
    pub(super) fn quit_anyway(&mut self) -> Vec<Effect> {
        if matches!(self.quit, Some(Quit::Saving | Quit::Asking)) {
            vec![Effect::Exit]
        } else {
            Vec::new()
        }
    }

    /// `3 changes not saved: Read-only file system (os error 30)`, or the missing folder.
    pub fn unsaved_notice(&self) -> Option<String> {
        let failed = self.saves.failed().count();
        let noun = if failed == 1 { "change" } else { "changes" };
        let count = super::thousands(failed);
        match &self.saves.folder_missing {
            Some(folder) if failed == 0 => {
                return Some(format!("{} is unavailable", folder.display()));
            }
            Some(folder) => {
                let wait = if failed == 1 { "waits" } else { "wait" };
                return Some(format!(
                    "{} is unavailable; {count} {noun} {wait} to be saved",
                    folder.display()
                ));
            }
            None if failed == 0 => return None,
            None => {}
        }
        let reasons = self.saves.reasons();
        let (reason, _) = &reasons[0];
        let more = match reasons.len() {
            1 => String::new(),
            2 => " (and 1 other error)".to_owned(),
            n => format!(" (and {} other errors)", n - 1),
        };
        Some(format!("{count} {noun} not saved: {reason}{more}"))
    }
}
