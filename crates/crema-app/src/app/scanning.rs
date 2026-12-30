//! Scans, folder availability, and metadata refreshes for the open source.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use crema_core::{Asset, AssetId, EditParams, Flag, KeywordPath, Rating};
use crema_io::FileStamp;
use crema_io::xmp::{EditsLock, Sidecar, SidecarStamp};
use crema_library::Scanned;

use super::{App, Effect, Recheck, ScanNote, Severity};

#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) generation: u64,
    pub(crate) active: bool,
    root_timer: bool,
    /// A focus check counts until it hands off to the sidecar reread.
    pub(super) rereads_due: usize,
}

impl Scan {
    pub(super) fn close(&mut self) {
        *self = Self {
            generation: self.generation + 1,
            ..Self::default()
        };
    }
}

/// A sidecar's state as read again after another app may have changed it.
#[derive(Clone, Debug, PartialEq)]
pub struct Reread {
    pub id: AssetId,
    pub sidecar: Option<SidecarStamp>,
    pub rating: Rating,
    pub flag: Flag,
    pub keywords: BTreeSet<KeywordPath>,
    /// `None` when the sidecar's edits cannot be read: what is shown stays.
    pub edits: Option<EditParams>,
    /// Why this version must leave the sidecar's edits as they are, if it must.
    pub edits_lock: Option<EditsLock>,
}

#[derive(Clone, Debug)]
pub struct Rechecked {
    /// When they were read.
    pub at: SystemTime,
    pub rereads: Vec<(u64, Reread)>,
    /// Those that are other files now.
    pub others: Vec<(AssetId, u64)>,
    /// The photos that have the names of these now, read as a whole.
    pub arrivals: Vec<Scanned>,
    pub notes: Vec<ScanNote>,
    pub failures: Vec<(AssetId, u64, ScanNote)>,
}

/// What asked whether the open folders are still there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootCheck {
    /// The window came to the front: check now.
    Focus,
    /// The slow timer, which checks again each time.
    Timer,
}

impl RootCheck {
    /// How long to wait before checking.
    pub fn delay(self) -> Duration {
        match self {
            RootCheck::Focus => Duration::ZERO,
            RootCheck::Timer => Duration::from_secs(5),
        }
    }
}

/// How long a photo has to stay as it is before it counts as wholly written.
const SETTLED: Duration = Duration::from_secs(10);

/// How soon the photos that do not are read again.
const SETTLE: Duration = Duration::from_secs(2);

impl Reread {
    pub(crate) fn new(id: AssetId, stamp: Option<SidecarStamp>, sidecar: Sidecar) -> Self {
        Self {
            id,
            sidecar: stamp,
            edits_lock: sidecar.edits_lock(),
            rating: sidecar.rating,
            flag: sidecar.flag,
            keywords: sidecar.keywords,
            edits: sidecar.edits.ok(),
        }
    }
}

impl App {
    pub(super) fn scanned(
        &mut self,
        generation: u64,
        mut arrivals: Vec<Scanned>,
        mut warnings: Vec<ScanNote>,
    ) -> Vec<Effect> {
        if generation != self.scan.generation {
            return Vec::new();
        }
        self.identify(&mut arrivals);
        warnings.retain(|warning| !self.relocation.emptied.contains(&warning.path));
        if arrivals.is_empty()
            && self.library.total() == 0
            && let Some(first) = warnings.first()
        {
            self.tell(Severity::Error, first.text.clone());
        }
        self.arrive(arrivals, warnings);
        self.requery()
    }

    pub(super) fn scan_finished(&mut self, generation: u64, at: SystemTime) -> Vec<Effect> {
        if generation != self.scan.generation {
            return Vec::new();
        }
        self.scan.active = false;
        self.note_missing_members();
        self.recheck_recovery();
        let mut effects = self.look_for_new();
        effects.extend(self.settle_new(at));
        effects
    }

    /// Adds what was read of photos to the library, with what is known of them besides.
    pub(super) fn arrive(&mut self, mut arrivals: Vec<Scanned>, warnings: Vec<ScanNote>) {
        for arrival in &mut arrivals {
            self.saves.overlay(arrival);
            let id = arrival.asset.id();
            if self.library.thumbnail_changed(arrival) {
                self.thumbs.remove(&id);
            }
            if !arrival.metadata_readable {
                self.unknown_metadata.insert(id);
            } else {
                self.unknown_metadata.remove(&id);
            }
            self.saves.set_edits_lock(id, arrival.edits_lock.as_ref());
        }
        self.note_scan(&arrivals, warnings);
        self.library.add(arrivals);
    }

    /// Asks whether the open source's folders, and any found missing, are there: at once, or
    /// on the timer, which has one check under way at a time.
    pub(super) fn check_roots(&mut self, by: RootCheck) -> Vec<Effect> {
        if by == RootCheck::Timer && self.scan.root_timer {
            return Vec::new();
        }
        let mut folders = self.saves.missing_folders.clone();
        if let Some(source) = &self.source {
            let roots = self
                .config
                .organization
                .roots(source, &self.config.roots)
                .into_iter();
            folders.extend(roots.map(|root| root.path));
        }
        if folders.is_empty() {
            return Vec::new();
        }
        match by {
            RootCheck::Timer => self.scan.root_timer = true,
            // A reread follows the answer.
            RootCheck::Focus => self.scan.rereads_due += 1,
        }
        vec![Effect::CheckRoots {
            generation: self.scan.generation,
            folders: folders.into_iter().collect(),
            by,
        }]
    }

    /// Takes the answers of one check, sends the changes that waited for a folder now back,
    /// and rereads the library at most once.
    pub(super) fn roots_checked(
        &mut self,
        generation: u64,
        folders: Result<Vec<(PathBuf, bool)>, String>,
        by: RootCheck,
    ) -> Vec<Effect> {
        if generation != self.scan.generation {
            return Vec::new();
        }
        let mut effects = Vec::new();
        match by {
            RootCheck::Timer => self.scan.root_timer = false,
            RootCheck::Focus => self.scan.rereads_due = self.scan.rereads_due.saturating_sub(1),
        }
        let folders = match folders {
            Ok(folders) => folders,
            Err(reason) => {
                self.tell(Severity::Error, reason);
                return self.check_roots(RootCheck::Timer);
            }
        };
        let mut returned = false;
        for (folder, present) in folders {
            if !present {
                self.saves.missing_folders.insert(folder);
            } else if self.saves.missing_folders.contains(&folder) {
                returned = true;
                effects.extend(self.saves.retry_folder(&folder));
            }
        }
        if returned || by == RootCheck::Focus {
            effects.extend(self.recheck());
        }
        if returned {
            self.thumbs.retry_failed();
            effects.extend(self.refresh_thumbs());
            self.recheck_recovery();
        }
        if by == RootCheck::Timer {
            effects.extend(self.check_roots(RootCheck::Timer));
        }
        effects
    }

    pub(super) fn recheck(&mut self) -> Vec<Effect> {
        let missing = &self.saves.missing_folders;
        let ids: Vec<_> = self
            .library
            .assets()
            .iter()
            .filter(|asset| {
                !missing
                    .iter()
                    .any(|folder| asset.primary().path().starts_with(folder))
            })
            .map(Asset::id)
            .collect();
        self.recheck_photos(ids)
    }

    pub(super) fn recheck_photos(&mut self, ids: impl IntoIterator<Item = AssetId>) -> Vec<Effect> {
        let entries = ids
            .into_iter()
            .filter_map(|id| self.library.begin_recheck(id))
            .collect();
        self.recheck_all(entries)
    }

    /// A copy may still be in progress. Keep only the ids until the timer fires, since a
    /// focus check or a write can change the sidecar in the meantime.
    fn settle_new(&mut self, at: SystemTime) -> Vec<Effect> {
        let ids: Vec<_> = self
            .library
            .assets()
            .iter()
            .map(Asset::id)
            .filter(|&id| {
                self.library
                    .file(id)
                    .is_some_and(|file| file.modified.checked_add(SETTLED).is_none_or(|by| by > at))
            })
            .collect();
        if ids.is_empty() {
            return Vec::new();
        }
        self.scan.rereads_due += 1;
        vec![Effect::WaitForCopies {
            generation: self.scan.generation,
            ids,
            after: SETTLE,
        }]
    }

    pub(super) fn check_copies(&mut self, generation: u64, ids: Vec<AssetId>) -> Vec<Effect> {
        if generation != self.scan.generation {
            return Vec::new();
        }
        self.scan.rereads_due = self.scan.rereads_due.saturating_sub(1);
        self.recheck_photos(ids)
    }

    fn recheck_all(&mut self, entries: Vec<Recheck>) -> Vec<Effect> {
        if entries.is_empty() {
            return Vec::new();
        }
        self.scan.rereads_due += 1;
        vec![Effect::Recheck {
            generation: self.scan.generation,
            entries,
        }]
    }

    /// A refused write left the sidecar untouched. Show what is on disk even if its
    /// timestamp didn't change.
    pub(super) fn read_again(&mut self, id: AssetId) -> Vec<Effect> {
        let Some(mut entry) = self.library.begin_recheck(id) else {
            return Vec::new();
        };
        entry.known = Some(SidecarStamp::Unverified(None));
        let mut effects = self.forget_thumbs(&[id]);
        effects.extend(self.recheck_all(vec![entry]));
        effects
    }

    /// Shows `arrivals`, which have the names of the photos `others` that are shown so far and
    /// were read at `at`. They are other photos: what was decided about the old ones, also while
    /// these were read, is not for them.
    fn show_replaced(
        &mut self,
        others: &[AssetId],
        arrivals: Vec<Scanned>,
        mut notes: Vec<ScanNote>,
        at: SystemTime,
    ) -> Vec<Effect> {
        let shown: HashMap<PathBuf, (AssetId, FileStamp)> = (others.iter())
            .filter_map(|&id| {
                let (asset, file) = (self.library.asset(id)?, self.library.file(id)?);
                Some((asset.primary().path().to_path_buf(), (id, file)))
            })
            .collect();
        let mut new = Vec::new();
        let mut taken: Vec<(AssetId, usize)> = Vec::new();
        let mut superseded = HashSet::new();
        for arrival in arrivals {
            let its: Vec<AssetId> = (arrival.asset.files())
                .filter_map(|now| shown.get(now.path()))
                .filter(|(_, file)| *file != arrival.file)
                .map(|&(id, _)| id)
                .collect();
            if !its.is_empty() {
                taken.extend(its.into_iter().map(|id| (id, new.len())));
                new.push(arrival);
            } else if !notes.is_empty() {
                superseded.extend(super::warnings::warning_paths(&arrival.asset));
            }
        }
        if new.is_empty() {
            return Vec::new();
        }
        notes.retain(|note| !superseded.contains(&note.path));
        let old: Vec<AssetId> = taken.iter().map(|&(id, _)| id).collect();
        let mut effects = Vec::new();
        if self.sessions().any(|v| old.contains(&v.asset)) {
            effects.extend(self.end_drag());
            effects.extend(self.finish_crop());
        }
        self.identify(&mut new);
        self.part_with(&old);
        self.forget_warnings(&old);
        self.drop_photos(&old);
        let heirs: Vec<(AssetId, AssetId)> = (taken.iter())
            .map(|&(id, to)| (id, new[to].asset.id()))
            .collect();
        self.arrive(new, notes);
        effects.extend(self.hand_over(&heirs));
        effects.extend(self.requery());
        self.look_is_due();
        effects.extend(self.look_for_new());
        effects.extend(self.settle_new(at));
        effects
    }

    pub(super) fn rechecked(
        &mut self,
        generation: u64,
        read: Result<Rechecked, String>,
    ) -> Vec<Effect> {
        if generation != self.scan.generation {
            return Vec::new();
        }
        self.scan.rereads_due = self.scan.rereads_due.saturating_sub(1);
        let read = match read {
            Ok(read) => read,
            Err(reason) => {
                self.tell(Severity::Error, reason);
                return Vec::new();
            }
        };
        self.recovery_caught_up();
        let others: Vec<_> = read
            .others
            .into_iter()
            .filter_map(|(id, revision)| {
                self.library.accepts_replacement(id, revision).then_some(id)
            })
            .collect();
        let mut effects = self.show_replaced(&others, read.arrivals, read.notes, read.at);
        let rereads = read
            .rereads
            .into_iter()
            .filter_map(|(revision, mut reread)| {
                if self.library.revision(reread.id) != Some(revision) {
                    return None;
                }
                let current = self.library.meta(reread.id)?;
                self.saves.overlay_reread(&mut reread, current);
                Some(reread)
            })
            .collect();
        let failures: Vec<_> = read
            .failures
            .into_iter()
            .filter_map(|(id, revision, note)| {
                (self.library.revision(id) == Some(revision)).then_some((id, note))
            })
            .collect();
        let (updated, changed) = self.apply_metadata(rereads);
        effects.extend(updated);
        let failed = !failures.is_empty();
        if failed {
            self.note_failures(failures);
        }
        if changed || failed {
            effects.extend(self.requery());
        }
        effects
    }

    pub(super) fn refresh_metadata(&mut self, rereads: Vec<Reread>) -> Vec<Effect> {
        let (mut effects, changed) = self.apply_metadata(rereads);
        if changed {
            effects.extend(self.requery());
        }
        effects
    }

    /// Callers handling moves rebuild the grid only after handing over the selection.
    pub(super) fn apply_metadata(&mut self, rereads: Vec<Reread>) -> (Vec<Effect>, bool) {
        let mut changed = false;
        let mut redo = Vec::new();
        let mut effects = Vec::new();
        self.note_rereads(&rereads);
        for reread in rereads {
            let locked = self.saves.edits_locked(reread.id).is_some();
            self.saves
                .set_edits_lock(reread.id, reread.edits_lock.as_ref());
            changed |= locked != reread.edits_lock.is_some() && self.filters_edits();
            changed |= self.unknown_metadata.remove(&reread.id);
            if let Some(meta) = self.library.meta_mut(reread.id) {
                changed |= meta.rating != reread.rating
                    || meta.flag != reread.flag
                    || meta.keywords != reread.keywords;
                meta.rating = reread.rating;
                meta.flag = reread.flag;
                meta.keywords = reread.keywords;
                if let Some(edits) = reread.edits
                    && meta.edits != edits
                {
                    let before = meta.edits.any_enabled();
                    meta.edits = edits.clone();
                    if before != edits.any_enabled() {
                        self.edit_membership_changed(reread.id, before);
                    }
                    redo.push(reread.id);
                    effects.extend(self.adopt_edits(reread.id, &edits));
                }
            }
            self.library.set_sidecar_stamp(reread.id, reread.sidecar);
        }
        effects.extend(self.forget_thumbs(&redo));
        (effects, changed)
    }
}
