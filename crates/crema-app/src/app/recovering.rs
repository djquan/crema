//! What an earlier session could not save, and what this one could not give to the file that
//! has the photo's name now, as the user sees it: saved on its own where nothing else touched
//! the photo since, offered where something did, and kept while the photo is away.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crema_core::{Asset, AssetId};
use crema_io::FileStamp;
use crema_io::xmp::SidecarChange;
use crema_library::{Current, Kept, Note, PhotoKey, Verdict};

use super::{App, Dialog, Effect, Notice, Quit, Reread, Route, Severity, thousands};
use crate::journaler::Heard;

/// Folders looked at once.
const AT_ONCE: usize = 8;
/// A folder that takes longer, as one on a dead network share, no longer holds up the others.
const SLOW: Duration = Duration::from_secs(5);

/// The changes that are kept apart from their photos and not settled yet, and how far the
/// journal is with those of this session.
#[derive(Debug, Default)]
pub struct Recovering {
    entries: BTreeMap<u64, Entry>,
    by_photo: HashMap<PathBuf, Vec<u64>>,
    /// The journal was read.
    read: bool,
    /// What was changed before that, by path, and to which file if that is known.
    early: HashMap<PathBuf, Vec<(FileStamp, Option<PhotoKey>, SidecarChange)>>,
    /// The number of the newest look.
    looks: u64,
    /// While a timer runs for the looks up to this one.
    timed: Option<u64>,
    /// Photos whose recovered change is on its way to the sidecar.
    landing: BTreeSet<AssetId>,
    /// Those that got there, not yet told.
    recovered: usize,
    unread: Option<Unread>,
    /// How often the journal was told something, and how much of that a crash cannot undo.
    sent: u64,
    recorded: u64,
    /// Why the newest is not on disk, if it cannot be written.
    trouble: Option<String>,
}

/// The journal of an earlier session that could not be read in full.
#[derive(Debug)]
struct Unread {
    path: PathBuf,
    /// The dialog has named it.
    shown: bool,
}

#[derive(Debug)]
struct Entry {
    kept: Kept,
    look: Look,
    stand: Stand,
    /// The user asked for it. It is looked at again first, as the photo may have newer work.
    wanted: bool,
    /// The dialog opened by itself for it.
    shown: bool,
    /// It was set apart in this session, so the journal may not have it as it is now.
    ours: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Look {
    Idle,
    Due,
    /// Its photo is there, but the window shows the one that had the name before. It is
    /// looked at again once that is read.
    Behind,
    Under {
        number: u64,
        slow: bool,
        /// The entry was changed meanwhile, so the answer is about something else.
        stale: bool,
    },
}

/// What the last look said.
#[derive(Debug)]
enum Stand {
    New,
    Waiting(String),
    /// Something else changed the photo since, so the user chooses.
    Offered,
}

impl Entry {
    /// Why it is not saved, and whether the user can have it now. Nothing while a first look
    /// or a use is under way.
    fn line(&self) -> Option<(&str, bool)> {
        match &self.stand {
            Stand::New | Stand::Offered
                if matches!(self.look, Look::Under { slow: true, .. })
                    && (self.wanted || matches!(self.stand, Stand::New)) =>
            {
                Some(("its folder does not answer", false))
            }
            Stand::New => None,
            Stand::Waiting(why) => Some((why, false)),
            Stand::Offered if self.wanted => None,
            Stand::Offered => Some(("The photo was changed since", true)),
        }
    }
}

/// Whether unsaved changes would outlive a crash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recorded<'a> {
    Yes,
    /// The journal has not answered yet.
    Pending,
    No(&'a str),
}

/// One line of the dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: u64,
    pub photo: PathBuf,
    /// `Rating and edits`.
    pub what: String,
    pub why: String,
    /// Whether it can be used now.
    pub usable: bool,
}

/// What the user does with changes in the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Use(u64),
    Discard(u64),
    /// Every one that can be used now.
    UseAll,
}

impl Recovering {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn recorded(&self) -> Recorded<'_> {
        match &self.trouble {
            Some(reason) => Recorded::No(reason),
            None if self.recorded < self.sent => Recorded::Pending,
            None => Recorded::Yes,
        }
    }

    /// The journal is told something more.
    pub(super) fn noted(&mut self) {
        self.sent += 1;
    }

    /// The journal is to answer whether it can be written by now. Nobody knows until then.
    pub(super) fn ask_again(&mut self) {
        self.trouble = None;
        self.noted();
    }

    /// Where the part of the last journal is that could not be read.
    pub fn unread(&self) -> Option<&Path> {
        self.unread.as_ref().map(|unread| unread.path.as_path())
    }

    /// Those to choose about first, then those that wait.
    pub fn rows(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = self
            .entries
            .iter()
            .filter_map(|(&id, entry)| {
                let (why, usable) = entry.line()?;
                Some(Row {
                    id,
                    photo: entry.kept.photo.clone(),
                    what: what(&entry.kept),
                    why: if usable {
                        why.to_owned()
                    } else {
                        format!("Waiting: {why}")
                    },
                    usable,
                })
            })
            .collect();
        rows.sort_by_key(|row| !row.usable);
        rows
    }

    /// How many can be used now, and how many wait.
    fn counts(&self) -> (usize, usize) {
        let mut counts = (0, 0);
        for (_, usable) in self.entries.values().filter_map(Entry::line) {
            if usable {
                counts.0 += 1;
            } else {
                counts.1 += 1;
            }
        }
        counts
    }

    fn nothing_to_show(&self) -> bool {
        self.counts() == (0, 0) && self.unread.is_none()
    }

    fn found(&mut self, kept: Vec<Kept>) -> Vec<Note> {
        self.read = true;
        let early = std::mem::take(&mut self.early);
        let mut notes = Vec::new();
        for kept in kept {
            let id = kept.id;
            let changes: Vec<&SidecarChange> = (early.get(&kept.photo).into_iter().flatten())
                .filter(|(file, key, _)| kept.matches_photo(*file, *key))
                .map(|(_, _, change)| change)
                .collect();
            self.add(kept, false);
            for change in changes {
                notes.extend(self.overtake_one(id, change));
            }
        }
        notes
    }

    /// Takes on a change that is not with its photo, and is `ours` if this session set it apart.
    pub(super) fn add(&mut self, kept: Kept, ours: bool) {
        let id = kept.id;
        self.by_photo
            .entry(kept.photo.clone())
            .or_default()
            .push(id);
        let entry = Entry {
            kept,
            look: Look::Due,
            stand: Stand::New,
            wanted: false,
            shown: false,
            ours,
        };
        self.entries.insert(id, entry);
    }

    /// The changes that would go with Crema now, because the journal is not known to have them:
    /// their photos, and why they are not saved.
    pub fn at_risk(&self) -> impl Iterator<Item = (&Path, &str)> {
        let recorded = self.recorded() == Recorded::Yes;
        self.entries
            .values()
            .filter(move |entry| !recorded && entry.ours)
            .map(|entry| {
                let why = entry.line().map_or("still being looked at", |(why, _)| why);
                (entry.kept.photo.as_path(), why)
            })
    }

    /// Takes in that `change` was made to `asset` now, which is `file`, and which an older one
    /// must not undo, at this start or any later one.
    pub(super) fn overtake(
        &mut self,
        asset: &Asset,
        file: FileStamp,
        key: Option<PhotoKey>,
        change: &SidecarChange,
    ) -> Vec<Note> {
        if !self.read {
            let at = asset.primary().path().to_path_buf();
            let early = self.early.entry(at).or_default();
            match early.last_mut() {
                Some((last, _, all)) if *last == file => {
                    *all = std::mem::take(all).then(change.clone());
                }
                _ => early.push((file, key, change.clone())),
            }
        }
        let mut notes = Vec::new();
        for id in self.waiting_for(asset, file, key) {
            notes.extend(self.overtake_one(id, change));
        }
        notes
    }

    /// The changes that wait for `asset`, which is `file`, and not for another photo of its
    /// name. Of a pair only the main file is known, so what waits for the other one stays, and
    /// is never used without asking.
    fn waiting_for(&self, asset: &Asset, file: FileStamp, key: Option<PhotoKey>) -> Vec<u64> {
        let is_its = |id: &&u64| {
            let entry = self.entries.get(id);
            entry.is_some_and(|entry| entry.kept.matches_photo(file, key))
        };
        (self.by_photo.get(asset.primary().path()).into_iter())
            .flatten()
            .filter(is_its)
            .copied()
            .collect()
    }

    /// What waits for the photo at `from` waits for it at `to` now. `known` is what its file
    /// was. What waits for another photo of that name stays.
    pub(super) fn follow(
        &mut self,
        from: &Path,
        to: &Path,
        known: &[FileStamp],
        key: Option<PhotoKey>,
    ) -> Vec<Note> {
        let mut notes = Vec::new();
        let (its, others): (Vec<u64>, Vec<u64>) = (self.by_photo.remove(from))
            .unwrap_or_default()
            .into_iter()
            .partition(|id| {
                let entry = self.entries.get(id);
                entry.is_some_and(|entry| {
                    known
                        .iter()
                        .any(|&file| entry.kept.matches_photo(file, key))
                })
            });
        if !others.is_empty() {
            self.by_photo.insert(from.to_path_buf(), others);
        }
        for id in its {
            let Some(entry) = self.entries.get_mut(&id) else {
                continue;
            };
            entry.kept.photo = to.to_path_buf();
            if let Some(&now) = known.last() {
                entry.kept.set_file(now);
            }
            match &mut entry.look {
                Look::Under { stale, .. } => *stale = true,
                look => *look = Look::Due,
            }
            notes.push(Note::Keep(Box::new(entry.kept.clone())));
            self.by_photo.entry(to.to_path_buf()).or_default().push(id);
        }
        notes
    }

    fn overtake_one(&mut self, id: u64, change: &SidecarChange) -> Option<Note> {
        let entry = self.entries.get_mut(&id)?;
        // Newer edits also take back that these were asked for since the last ones.
        let edited = change.edits.is_some() && entry.kept.change.edits.is_some();
        let news = entry.kept.overtake(change);
        if news || edited {
            entry.wanted = false;
            if let Look::Under { stale, .. } = &mut entry.look {
                *stale = true;
            }
        }
        if !news {
            return None;
        }
        if entry.kept.change == SidecarChange::default() {
            self.entries.remove(&id);
            return Some(Note::Settled(id));
        }
        Some(Note::Keep(Box::new(entry.kept.clone())))
    }

    /// The next folders to look at. Photos in `held` are being edited this moment.
    fn next_checks(&mut self, held: &BTreeSet<PathBuf>) -> Vec<Effect> {
        let due = |entry: &Entry| {
            entry.look == Look::Due
                && !(entry.kept.change.edits.is_some() && held.contains(&entry.kept.photo))
        };
        let folders: BTreeSet<PathBuf> = self
            .entries
            .values()
            .filter(|entry| due(entry))
            .filter_map(|entry| entry.kept.photo.parent())
            .map(Path::to_path_buf)
            .collect();
        if folders.is_empty() {
            return Vec::new();
        }
        let (mut under, mut quick) = (BTreeSet::new(), BTreeSet::new());
        for entry in self.entries.values() {
            if let Look::Under { slow, .. } = entry.look {
                under.extend(entry.kept.photo.parent().map(Path::to_path_buf));
                if !slow {
                    quick.extend(entry.kept.photo.parent());
                }
            }
        }
        let room = AT_ONCE.saturating_sub(quick.len());
        let mut effects = Vec::new();
        for folder in folders.difference(&under).take(room) {
            self.looks += 1;
            let mut kept = Vec::new();
            for entry in self.entries.values_mut() {
                if due(entry) && entry.kept.photo.parent() == Some(folder) {
                    entry.look = Look::Under {
                        number: self.looks,
                        slow: false,
                        stale: false,
                    };
                    kept.push(entry.kept.clone());
                }
            }
            effects.push(Effect::CheckKept(kept));
        }
        effects
    }

    /// The timer after which the looks under way now are slow, unless one runs.
    fn time_looks(&mut self) -> Option<Effect> {
        let quick = |entry: &Entry| matches!(entry.look, Look::Under { slow: false, .. });
        if self.timed.is_some() || !self.entries.values().any(quick) {
            return None;
        }
        self.timed = Some(self.looks);
        Some(Effect::TimeLooks(SLOW))
    }

    pub(super) fn looks_timed(&mut self) {
        let timed = self.timed.take().unwrap_or_default();
        for entry in self.entries.values_mut() {
            if let Look::Under { number, slow, .. } = &mut entry.look {
                *slow |= *number <= timed;
            }
        }
    }

    /// A first look is still to come, from a folder that may answer.
    fn unsure(&self) -> bool {
        self.entries.values().any(|entry| {
            matches!(entry.stand, Stand::New)
                && !matches!(entry.look, Look::Under { slow: true, .. })
        })
    }

    /// The photo has nothing unsaved any more.
    pub(super) fn landed(&mut self, id: AssetId) {
        self.recovered += usize::from(self.landing.remove(&id));
    }
}

fn what(kept: &Kept) -> String {
    let change = &kept.change;
    let parts: Vec<&str> = [
        (change.rating.is_some(), "rating"),
        (change.flag.is_some(), "flag"),
        (!change.keywords.is_empty(), "keywords"),
        (change.edits.is_some(), "edits"),
    ]
    .into_iter()
    .filter_map(|(there, name)| there.then_some(name))
    .collect();
    let mut words = parts.join(", ");
    if let Some(first) = words.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    words
}

impl App {
    pub fn recovering(&self) -> &Recovering {
        &self.recovering
    }

    pub(super) fn journal_heard(&mut self, heard: Heard) -> Vec<Effect> {
        match heard {
            Heard::Found(kept) => {
                let notes = self.recovering.found(kept);
                self.saves.notes.extend(notes);
            }
            Heard::Unread(path) => {
                self.recovering.unread = Some(Unread { path, shown: false });
            }
            Heard::Recording(Ok(recorded)) => {
                self.recovering.trouble = None;
                self.recovering.recorded = recorded;
                if self.quit == Some(Quit::Recording) && recorded >= self.recovering.sent {
                    return self.exit();
                }
            }
            Heard::Recording(Err(reason)) => {
                if self.recovering.trouble.as_ref() != Some(&reason) {
                    self.tell(
                        Severity::Warning,
                        format!("A crash could lose changes not saved yet: {reason}"),
                    );
                }
                self.recovering.trouble = Some(reason);
                if self.quit == Some(Quit::Recording) {
                    self.quit = Some(Quit::Asking);
                    self.dialog = Some(Dialog::Unsaved);
                }
            }
        }
        Vec::new()
    }

    /// Looks again at the photos that were away or were changed by something else.
    pub(super) fn recheck_recovery(&mut self) {
        for entry in self.recovering.entries.values_mut() {
            if matches!(entry.look, Look::Idle | Look::Behind) {
                entry.look = Look::Due;
            }
        }
    }

    /// The photos that were not on screen yet have been read.
    pub(super) fn recovery_caught_up(&mut self) {
        for entry in self.recovering.entries.values_mut() {
            if entry.look == Look::Behind {
                entry.look = Look::Due;
            }
        }
    }

    /// After every message: looks at what is due, and says how it ended once nothing is.
    /// Saving more while a quit waits for the rest, or while photos go to the Trash, would get
    /// in the way of both.
    pub(super) fn continue_recovery(&mut self) -> Vec<Effect> {
        if self.recovering.is_empty()
            && self.recovering.unread.is_none()
            && self.recovering.landing.is_empty()
            && self.recovering.recovered == 0
            || self.quit.is_some()
            || self.trashing.is_some()
        {
            return Vec::new();
        }
        let held = self.held_photos();
        let mut effects = self.recovering.next_checks(&held);
        effects.extend(self.recovering.time_looks());

        self.recovering
            .landing
            .retain(|id| self.saves.contains(*id));
        let on_the_way = |id: &AssetId| self.saves.failure(*id).is_none();
        let unsure = self.recovering.unsure();
        let error = |notice: &Notice| notice.severity == Severity::Error;
        if !unsure
            && !self.recovering.landing.iter().any(on_the_way)
            && !self.notice.as_ref().is_some_and(error)
        {
            match std::mem::take(&mut self.recovering.recovered) {
                0 => {}
                1 => self.tell(Severity::Info, "Recovered 1 change not saved last time"),
                n => {
                    let words = format!("Recovered {} changes not saved last time", thousands(n));
                    self.tell(Severity::Info, words);
                }
            }
        }

        if self.dialog == Some(Dialog::Recovered) {
            if self.recovering.nothing_to_show() {
                self.dialog = None;
            }
        } else {
            self.recovering.unread.take_if(|unread| unread.shown);
            let new =
                |entry: &Entry| entry.line().is_some_and(|(_, usable)| usable) && !entry.shown;
            if !unsure
                && matches!(self.route, Route::Grid)
                && self.recovering.entries.values().any(new)
            {
                self.show_recovered();
            }
        }
        effects
    }

    /// The photos with a slider or a stroke in the hand, or in the crop tool. Recovered edits
    /// would be lost to it.
    fn held_photos(&self) -> BTreeSet<PathBuf> {
        self.sessions()
            .into_iter()
            .filter(|viewer| viewer.drag().is_some() || viewer.crop.is_some())
            .filter_map(|viewer| self.library.asset(viewer.asset))
            .map(|asset| asset.primary().path().to_path_buf())
            .collect()
    }

    pub(super) fn show_recovered(&mut self) {
        if self.dialog.is_some() || self.recovering.nothing_to_show() {
            return;
        }
        for entry in self.recovering.entries.values_mut() {
            entry.shown |= matches!(entry.stand, Stand::Offered);
        }
        if let Some(unread) = &mut self.recovering.unread {
            unread.shown = true;
        }
        self.dialog = Some(Dialog::Recovered);
    }

    pub(super) fn kept_checked(&mut self, checked: Vec<(u64, Verdict)>) -> Vec<Effect> {
        let hold = self.quit.is_some() || self.trashing.is_some();
        let held = self.held_photos();
        let mut usable = Vec::new();
        let mut behind = BTreeSet::new();
        for (id, verdict) in checked {
            let Some(entry) = self.recovering.entries.get_mut(&id) else {
                continue;
            };
            let look = std::mem::replace(&mut entry.look, Look::Idle);
            if matches!(look, Look::Under { stale: true, .. }) {
                entry.look = Look::Due;
                continue;
            }
            let (current, ready) = match verdict {
                Verdict::Saved => {
                    self.recovering.entries.remove(&id);
                    self.saves.settle(id);
                    continue;
                }
                Verdict::Waiting(why) => {
                    entry.stand = Stand::Waiting(why);
                    entry.wanted = false;
                    continue;
                }
                Verdict::Ready(current) => (current, true),
                Verdict::Changed(current) => (current, false),
            };
            if !entry.wanted && (!ready || matches!(entry.stand, Stand::Offered)) {
                entry.stand = Stand::Offered;
            } else if hold
                || entry.kept.change.edits.is_some()
                    && held.contains(current.asset.primary().path())
            {
                entry.look = Look::Due;
            } else {
                let photo = self.identities.of(current.asset.primary().path());
                let shown = self.library.file(photo);
                if shown.is_some_and(|shown| shown != current.file) {
                    entry.look = Look::Behind;
                    behind.insert(photo);
                } else {
                    usable.push((id, *current));
                }
            }
        }
        let mut effects = self.recover(usable);
        effects.extend(self.recheck_photos(&behind));
        effects
    }

    /// Makes recovered changes ordinary unsaved ones, shown at once and written.
    fn recover(&mut self, usable: Vec<(u64, Current)>) -> Vec<Effect> {
        let mut shown: BTreeMap<AssetId, Reread> = BTreeMap::new();
        let mut writes = Vec::new();
        for (id, current) in usable {
            let Some(entry) = self.recovering.entries.remove(&id) else {
                continue;
            };
            let photo = self.identify_one(current.asset, current.file);
            let asset = photo.id();
            let (sidecar, sidecar_mtime) =
                self.saves
                    .newest(asset, current.file, current.sidecar, current.sidecar_mtime);
            let was = entry.kept.change.held_by(&sidecar);
            writes.extend(
                self.saves
                    .recover(asset, photo, current.file, &was, entry.kept),
            );
            self.recovering.landing.insert(asset);
            let (sidecar, _) = self
                .saves
                .newest(asset, current.file, sidecar, sidecar_mtime);
            shown.insert(
                asset,
                Reread {
                    id: asset,
                    sidecar: Some(crema_io::xmp::SidecarStamp::Unverified(sidecar_mtime)),
                    edits_lock: sidecar.edits_lock(),
                    rating: sidecar.rating,
                    flag: sidecar.flag,
                    keywords: sidecar.keywords,
                    edits: sidecar.edits.ok(),
                },
            );
        }
        let mut effects = self.show(shown.into_values().collect());
        effects.extend(writes);
        effects
    }

    pub(super) fn choose_recovered(&mut self, choice: Choice) {
        let use_it = |entry: &mut Entry| {
            if matches!(entry.stand, Stand::Offered) {
                entry.wanted = true;
                match &mut entry.look {
                    Look::Under { stale, .. } => *stale = true,
                    look => *look = Look::Due,
                }
            }
        };
        let entries = &mut self.recovering.entries;
        match choice {
            Choice::Discard(id) => {
                if entries.remove(&id).is_some() {
                    self.saves.settle(id);
                }
            }
            Choice::Use(id) => entries.get_mut(&id).into_iter().for_each(use_it),
            Choice::UseAll => entries.values_mut().for_each(use_it),
        }
    }

    /// Forgets what waits for photos that went to the Trash.
    pub(super) fn forget_recovered(&mut self, gone: &[AssetId]) {
        for &id in gone {
            let (Some(asset), Some(file)) = (self.library.asset(id), self.library.file(id)) else {
                continue;
            };
            for id in self
                .recovering
                .waiting_for(asset, file, self.library.photo_key(id))
            {
                self.recovering.entries.remove(&id);
                self.saves.settle(id);
            }
        }
    }

    /// `2 recovered changes need a choice` or `3 recovered changes cannot be saved yet`.
    pub fn recovered_notice(&self) -> Option<String> {
        let (count, one, many) = match self.recovering.counts() {
            (0, 0) => {
                let lost = "Part of what was not saved last time cannot be read";
                return self.recovering.unread().map(|_| lost.to_owned());
            }
            (0, waiting) => (
                waiting,
                "recovered change cannot be saved yet",
                "recovered changes cannot be saved yet",
            ),
            (usable, _) => (
                usable,
                "recovered change needs a choice",
                "recovered changes need a choice",
            ),
        };
        Some(match count {
            1 => format!("1 {one}"),
            n => format!("{} {many}", thousands(n)),
        })
    }
}

impl super::saving::Saves {
    /// Tells the journal that a change it held from before is dealt with.
    pub(super) fn settle(&mut self, id: u64) {
        self.notes.push(Note::Settled(id));
    }
}
