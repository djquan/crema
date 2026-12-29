//! Undo grid and burst changes. Leave photos alone where the value has since changed.

use std::collections::HashSet;

use crema_core::{AssetId, Flag, Rating};
use crema_io::xmp::SidecarChange;

use super::culling::Asked;
use super::keywording::KeywordUndo;
use super::pasting::{Pasted, pictures};
use super::{App, Effect, Severity, thousands};

/// One thing Undo takes back as a whole.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Change {
    Paste(Vec<Pasted>),
    Keywords(KeywordUndo),
    Tags {
        tagged: Vec<Tagged>,
        bursts: bool,
    },
    /// A suggestion taken, whose flags are given once the disk has said that they can be.
    /// They then take this place, so Undo keeps the order things were asked for in.
    Asked(Asked),
}

/// The rating or the flag of a photo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tag {
    Rating(Rating),
    Flag(Flag),
}

/// A rating or a flag that was set, and what it was before.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tagged {
    pub(super) id: AssetId,
    pub(super) was: Tag,
    pub(super) set: Tag,
}

impl Tag {
    pub(super) fn change(self) -> SidecarChange {
        let change = SidecarChange::default();
        match self {
            Tag::Rating(rating) => SidecarChange {
                rating: Some(rating),
                ..change
            },
            Tag::Flag(flag) => SidecarChange {
                flag: Some(flag),
                ..change
            },
        }
    }
}

impl Change {
    fn any(&self, matches: impl Fn(AssetId) -> bool) -> bool {
        match self {
            Change::Keywords(words) => words.keys().copied().any(matches),
            Change::Paste(pasted) => pasted.iter().any(|paste| matches(paste.id)),
            Change::Tags { tagged, .. } => tagged.iter().any(|tag| matches(tag.id)),
            Change::Asked(asked) => matches(asked.id),
        }
    }

    /// Move the part for another folder aside without copying large edit histories.
    fn split_off(&mut self, away: impl Fn(AssetId) -> bool) -> Option<Change> {
        match self {
            Change::Keywords(words) => {
                let rest: KeywordUndo = words.extract_if(.., |&id, _| away(id)).collect();
                (!rest.is_empty()).then_some(Change::Keywords(rest))
            }
            Change::Paste(pasted) => {
                let rest = pasted
                    .extract_if(.., |paste| away(paste.id))
                    .collect::<Vec<_>>();
                (!rest.is_empty()).then_some(Change::Paste(rest))
            }
            Change::Tags { tagged, bursts } => {
                let rest = tagged
                    .extract_if(.., |tag| away(tag.id))
                    .collect::<Vec<_>>();
                (!rest.is_empty()).then_some(Change::Tags {
                    tagged: rest,
                    bursts: *bursts,
                })
            }
            Change::Asked(_) => None,
        }
    }

    /// What of it is about the photos `keep` picks, if anything.
    fn only(self, keep: impl Fn(AssetId) -> bool) -> Option<Change> {
        match self {
            Change::Keywords(mut words) => {
                words.retain(|&id, _| keep(id));
                (!words.is_empty()).then_some(Change::Keywords(words))
            }
            Change::Paste(mut pasted) => {
                pasted.retain(|paste| keep(paste.id));
                (!pasted.is_empty()).then_some(Change::Paste(pasted))
            }
            Change::Tags { mut tagged, bursts } => {
                tagged.retain(|tag| keep(tag.id));
                (!tagged.is_empty()).then_some(Change::Tags { tagged, bursts })
            }
            Change::Asked(asked) => keep(asked.id).then_some(Change::Asked(asked)),
        }
    }
}

impl App {
    /// Keeps a paste for Undo in the grid, in place of the paste before it.
    pub(super) fn keep_paste(&mut self, pasted: Vec<Pasted>) {
        self.changes
            .retain(|change| !matches!(change, Change::Paste(_)));
        self.changes.push(Change::Paste(pasted));
    }

    pub(super) fn keep_tags(&mut self, at: usize, tagged: Vec<Tagged>, bursts: bool) {
        if tagged.is_empty() {
            return;
        }
        self.changes.insert(at, Change::Tags { tagged, bursts });
        self.trim_marks();
    }

    pub(super) fn keep_keywords(&mut self, words: KeywordUndo) {
        if !words.is_empty() {
            self.changes.push(Change::Keywords(words));
            self.trim_marks();
        }
    }

    fn trim_marks(&mut self) {
        // Keep whole steps, including the latest even if it covered a very large folder.
        // Pending disk checks and the last paste have their own lifetimes.
        let (mut steps, mut photos) = (0, 0);
        let mut cutoff = None;
        for (i, change) in self.changes.iter().enumerate().rev() {
            photos += match change {
                Change::Tags { tagged, .. } => tagged.len(),
                Change::Keywords(words) => words.len(),
                Change::Asked(_) | Change::Paste(_) => continue,
            };
            steps += 1;
            if steps > 1 && (steps > 1_000 || photos > 100_000) {
                cutoff = Some(i);
                break;
            }
        }
        if let Some(last) = cutoff {
            self.changes
                .extract_if(..=last, |step| {
                    matches!(step, Change::Tags { .. } | Change::Keywords(_))
                })
                .for_each(drop);
        }
    }

    /// Forgets photos that went to the Trash, which nothing can be put back on.
    pub(super) fn forget_changes(&mut self, gone: &[AssetId]) {
        let gone: HashSet<&AssetId> = gone.iter().collect();
        self.changes = std::mem::take(&mut self.changes)
            .into_iter()
            .filter_map(|change| change.only(|id| !gone.contains(&id)))
            .collect();
    }

    /// A grid selection can include pictures outside the bursts on this page.
    pub(crate) fn can_undo_here(&self) -> bool {
        self.changes.last().is_some_and(|change| {
            matches!(change, Change::Asked(_) | Change::Tags { bursts: true, .. })
                && change.any(|id| self.culling.place(id).is_some())
        })
    }

    /// Takes back the last change to pictures of the open folder, except where a picture
    /// changed again since. Pictures outside the folder wait for an undo there.
    pub(super) fn undo_change(&mut self) -> Vec<Effect> {
        if self.bursts_page() && !self.can_undo_here() && !self.changes.is_empty() {
            self.tell(
                Severity::Info,
                "The last change was not made to these bursts. Undo it in the grid.",
            );
            return Vec::new();
        }
        let here = |change: &Change| change.any(|id| self.library.asset(id).is_some());
        let last = self.changes.len().checked_sub(1);
        let Some(at) = self.changes.iter().rposition(here).or(last) else {
            self.tell(Severity::Info, "Nothing to undo");
            return Vec::new();
        };
        let mut whole = self.changes.remove(at);
        let away = whole.split_off(|id| self.library.asset(id).is_none());
        let waiting = match &away {
            Some(Change::Keywords(words)) => words.len(),
            Some(Change::Paste(pasted)) => pasted.len(),
            Some(Change::Tags { tagged, .. }) => tagged.len(),
            _ => 0,
        };
        if let Some(away) = away {
            self.changes.insert(at, away);
        }
        let (effects, what, undone, changed) = match whole {
            Change::Asked(_) => {
                self.tell(Severity::Info, "Pick taken back");
                return Vec::new();
            }
            Change::Keywords(words) => {
                let (effects, undone, changed) = self.undo_keywords(words);
                (effects, "Keyword edits undone on", undone, changed)
            }
            Change::Paste(pasted) => {
                let (effects, undone, changed) = self.undo_paste(pasted);
                (effects, "Paste undone on", undone, changed)
            }
            Change::Tags { tagged, .. } => {
                let what = match tagged.first().map(|tag| tag.set) {
                    Some(Tag::Rating(_)) => "Rating undone on",
                    _ => "Flag undone on",
                };
                let (effects, undone, changed) = self.undo_tags(tagged);
                (effects, what, undone, changed)
            }
        };
        let mut words = match undone {
            0 => "Nothing to undo".to_owned(),
            _ => format!("{what} {}", pictures(undone)),
        };
        if changed > 0 {
            words += &format!("; {} edited since left alone", thousands(changed));
        }
        if waiting > 0 {
            words += &format!("; {} not in this folder", thousands(waiting));
        }
        self.tell(Severity::Info, words);
        effects
    }

    /// Puts back what a paste replaced, and says how many pictures it did so on and how many
    /// it left alone.
    fn undo_paste(&mut self, pasted: Vec<Pasted>) -> (Vec<Effect>, usize, usize) {
        let mut effects = Vec::new();
        let (mut undone, mut changed) = (0, 0);
        for paste in pasted {
            match self.library.meta(paste.id).map(|m| &m.edits) {
                None => {}
                Some(edits) if *edits == paste.before => {}
                Some(edits)
                    if *edits != paste.after || self.saves.edits_locked(paste.id).is_some() =>
                {
                    changed += 1;
                }
                Some(_) => {
                    undone += 1;
                    effects.extend(self.save_edits(paste.id, paste.before));
                }
            }
        }
        (effects, undone, changed)
    }

    /// Puts back the ratings and flags that are still as they were set, and nothing else
    /// about those photos.
    fn undo_tags(&mut self, tagged: Vec<Tagged>) -> (Vec<Effect>, usize, usize) {
        let mut restore = Vec::new();
        let mut changed = 0;
        for tag in tagged {
            let Some(meta) = self.library.meta(tag.id) else {
                continue;
            };
            let now = match tag.set {
                Tag::Rating(_) => Tag::Rating(meta.rating),
                Tag::Flag(_) => Tag::Flag(meta.flag),
            };
            if now == tag.was {
                continue;
            }
            if now != tag.set {
                changed += 1;
                continue;
            }
            restore.push((tag.id, tag.was));
        }
        let undone = restore.len();
        (self.tag_ids(restore).0, undone, changed)
    }
}
