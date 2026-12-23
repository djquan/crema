//! What an earlier session could not save, as the user sees it: saved on its own where
//! nothing else touched the photo since, offered where something did, and kept while the
//! photo is away.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crema_core::AssetId;
use crema_library::{Current, Kept, Note, Verdict};

use super::{App, Dialog, Effect, Reread, Route, Severity, thousands};
use crate::journaler::Heard;

/// Folders looked at once. One on a dead network share may never answer.
const AT_ONCE: usize = 8;

/// The changes of earlier sessions that are not settled yet.
#[derive(Debug, Default)]
pub struct Recovering {
    entries: BTreeMap<u64, Entry>,
    /// Changes that went on to be saved, not yet told.
    recovered: usize,
    /// Where the journal was put because part of it could not be read, not yet told.
    aside: Option<PathBuf>,
    /// Why unsaved changes are not on disk either, if they are not.
    unrecorded: Option<String>,
}

#[derive(Debug)]
struct Entry {
    kept: Kept,
    state: State,
    /// The photo was changed in this session before the entry was settled.
    overtaken: bool,
    /// The dialog has shown it.
    shown: bool,
}

#[derive(Debug)]
enum State {
    /// To be looked at.
    Due,
    Looking,
    Waiting(String),
    /// Something else changed the photo since, so the user chooses.
    Offered(Box<Current>),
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

    pub fn unrecorded(&self) -> Option<&str> {
        self.unrecorded.as_deref()
    }

    /// Those to choose about first, then those that wait.
    pub fn rows(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = self
            .entries
            .iter()
            .filter_map(|(&id, entry)| {
                let (why, usable) = match &entry.state {
                    State::Due | State::Looking => return None,
                    State::Waiting(why) => (format!("Waiting: {why}"), false),
                    State::Offered(_) => ("The photo was changed since".to_owned(), true),
                };
                Some(Row {
                    id,
                    photo: entry.kept.photo.clone(),
                    what: what(&entry.kept),
                    why,
                    usable,
                })
            })
            .collect();
        rows.sort_by_key(|row| !row.usable);
        rows
    }

    fn settled(&self) -> bool {
        self.entries
            .values()
            .all(|entry| !matches!(entry.state, State::Due | State::Looking))
    }

    /// A change made now to `photo`, which an older one must not undo.
    pub(super) fn overtake(&mut self, photo: &Path) {
        for entry in self.entries.values_mut() {
            entry.overtaken |= entry.kept.photo == photo;
        }
    }

    /// The next folders to look at.
    fn next_checks(&mut self) -> Vec<Effect> {
        let looking: BTreeSet<&Path> = self
            .entries
            .values()
            .filter(|entry| matches!(entry.state, State::Looking))
            .filter_map(|entry| entry.kept.photo.parent())
            .collect();
        let folders: BTreeSet<PathBuf> = self
            .entries
            .values()
            .filter(|entry| matches!(entry.state, State::Due))
            .filter_map(|entry| entry.kept.photo.parent())
            .filter(|folder| !looking.contains(folder))
            .map(Path::to_path_buf)
            .collect();
        let room = AT_ONCE.saturating_sub(looking.len());
        folders
            .into_iter()
            .take(room)
            .map(|folder| {
                let mut kept = Vec::new();
                for entry in self.entries.values_mut() {
                    if matches!(entry.state, State::Due)
                        && entry.kept.photo.parent() == Some(&folder)
                    {
                        entry.state = State::Looking;
                        kept.push(entry.kept.clone());
                    }
                }
                Effect::CheckKept(kept)
            })
            .collect()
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

    pub(super) fn journal_heard(&mut self, heard: Heard) {
        match heard {
            Heard::Found { kept, aside } => {
                self.recovering.aside = aside;
                for kept in kept {
                    // The reducer hears of them after it started, so a photo may already have
                    // been changed again.
                    let overtaken = self.saves.touched(&kept.photo);
                    self.recovering.entries.insert(
                        kept.id,
                        Entry {
                            kept,
                            state: State::Due,
                            overtaken,
                            shown: false,
                        },
                    );
                }
            }
            Heard::Recording(result) => {
                if let Err(reason) = &result {
                    self.tell(
                        Severity::Warning,
                        format!("A crash could lose changes not saved yet: {reason}"),
                    );
                }
                self.recovering.unrecorded = result.err();
            }
        }
    }

    /// Looks again for the photos that were away.
    pub(super) fn recheck_recovery(&mut self) {
        for entry in self.recovering.entries.values_mut() {
            if matches!(entry.state, State::Waiting(_)) {
                entry.state = State::Due;
            }
        }
    }

    /// After every message: looks at what is due, and says how it ended once nothing is.
    /// Saving more while a quit waits for the rest, or while photos go to the Trash, would get
    /// in the way of both.
    pub(super) fn continue_recovery(&mut self) -> Vec<Effect> {
        if self.quit.is_some() || self.trashing.is_some() {
            return Vec::new();
        }
        let effects = self.recovering.next_checks();
        if !self.recovering.settled() {
            return effects;
        }
        let recovered = match std::mem::take(&mut self.recovering.recovered) {
            0 => None,
            1 => Some("Recovered 1 change not saved last time".to_owned()),
            n => Some(format!(
                "Recovered {} changes not saved last time",
                thousands(n)
            )),
        };
        if let Some(aside) = self.recovering.aside.take() {
            let lost = format!(
                "Part of what was not saved last time cannot be read. It is kept in {}",
                aside.display()
            );
            let words = recovered.into_iter().chain([lost]).collect::<Vec<_>>();
            self.tell(Severity::Error, words.join(". "));
        } else if let Some(words) = recovered {
            self.tell(Severity::Info, words);
        }
        let new = |entry: &Entry| matches!(entry.state, State::Offered(_)) && !entry.shown;
        if self.dialog.is_none()
            && matches!(self.route, Route::Grid)
            && self.recovering.entries.values().any(new)
        {
            self.show_recovered();
        }
        effects
    }

    pub(super) fn show_recovered(&mut self) {
        if self.dialog.is_some() || self.recovering.rows().is_empty() {
            return;
        }
        for entry in self.recovering.entries.values_mut() {
            entry.shown |= matches!(entry.state, State::Offered(_));
        }
        self.dialog = Some(Dialog::Recovered);
    }

    pub(super) fn kept_checked(&mut self, checked: Vec<(u64, Verdict)>) -> Vec<Effect> {
        let mut effects = Vec::new();
        let hold = self.quit.is_some() || self.trashing.is_some();
        for (id, verdict) in checked {
            let Some(entry) = self.recovering.entries.get_mut(&id) else {
                continue;
            };
            match verdict {
                Verdict::Saved => {
                    self.recovering.entries.remove(&id);
                    self.saves.settle(id);
                }
                Verdict::Ready(_) if hold => entry.state = State::Due,
                Verdict::Ready(current) if !entry.overtaken => {
                    self.recovering.recovered += 1;
                    effects.extend(self.recover(id, *current));
                }
                Verdict::Ready(current) | Verdict::Changed(current) => {
                    entry.state = State::Offered(current);
                }
                Verdict::Waiting(why) => entry.state = State::Waiting(why),
            }
        }
        effects
    }

    /// Makes a recovered change an ordinary unsaved one, shown at once and written.
    fn recover(&mut self, id: u64, current: Current) -> Vec<Effect> {
        let Some(entry) = self.recovering.entries.remove(&id) else {
            return Vec::new();
        };
        let asset = current.asset.id();
        let sidecar = current.sidecar.with(&entry.kept.change);
        let mut effects = self.adopt(vec![Reread {
            id: asset,
            sidecar_mtime: current.sidecar_mtime,
            edits_lock: sidecar.edits_lock(),
            rating: sidecar.rating,
            flag: sidecar.flag,
            keywords: sidecar.keywords,
            edits: sidecar.edits.ok(),
        }]);
        effects.extend(self.saves.recover(asset, current.asset, entry.kept));
        self.saves.settle(id);
        effects
    }

    pub(super) fn choose_recovered(&mut self, choice: Choice) -> Vec<Effect> {
        let mut effects = Vec::new();
        match choice {
            Choice::Discard(id) => {
                if self.recovering.entries.remove(&id).is_some() {
                    self.saves.settle(id);
                }
            }
            Choice::Use(id) => effects.extend(self.use_recovered(id)),
            Choice::UseAll => {
                let ids: Vec<u64> = self.recovering.entries.keys().copied().collect();
                for id in ids {
                    effects.extend(self.use_recovered(id));
                }
            }
        }
        if self.recovering.rows().is_empty() && self.dialog == Some(Dialog::Recovered) {
            self.dialog = None;
        }
        effects
    }

    fn use_recovered(&mut self, id: u64) -> Vec<Effect> {
        let Some(entry) = self.recovering.entries.get(&id) else {
            return Vec::new();
        };
        let State::Offered(current) = &entry.state else {
            return Vec::new();
        };
        let current = (**current).clone();
        self.recover(id, current)
    }

    /// Forgets what waits for photos that went to the Trash.
    pub(super) fn forget_recovered(&mut self, ids: &[AssetId]) {
        let gone: Vec<u64> = self
            .recovering
            .entries
            .iter()
            .filter(|(_, entry)| ids.contains(&AssetId::of_path(&entry.kept.photo)))
            .map(|(&id, _)| id)
            .collect();
        for id in gone {
            self.recovering.entries.remove(&id);
            self.saves.settle(id);
        }
    }

    /// `2 recovered changes need a choice` or `3 unsaved changes wait for their photos`.
    pub fn recovered_notice(&self) -> Option<String> {
        let rows = self.recovering.rows();
        let usable = rows.iter().filter(|row| row.usable).count();
        let (count, one, many) = if usable > 0 {
            (
                usable,
                "recovered change needs a choice",
                "recovered changes need a choice",
            )
        } else {
            (
                rows.len(),
                "recovered change waits for its photo",
                "recovered changes wait for their photos",
            )
        };
        match count {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{} {many}", thousands(n))),
        }
    }
}

impl super::saving::Saves {
    /// Tells the journal that a change it held from before is dealt with.
    pub(super) fn settle(&mut self, id: u64) {
        self.notes.push(Note::Settled(id));
    }
}
