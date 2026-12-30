//! Undo and redo grid and burst changes. Leave photos alone where the value has since changed.

use std::collections::HashSet;

use crema_core::{AssetId, Flag, Rating};
use crema_io::xmp::SidecarChange;

use super::culling::Asked;
use super::keywording::KeywordUndo;
use super::pasting::{Pasted, pictures};
use super::{App, Effect, Severity, thousands};

#[derive(Clone, Copy)]
pub(super) enum Replay {
    Undo,
    Redo,
}

/// One step to apply. Only the changes that take effect go on the opposite stack.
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
    fn len(&self) -> usize {
        match self {
            Change::Keywords(words) => words.len(),
            Change::Paste(pasted) => pasted.len(),
            Change::Tags { tagged, .. } => tagged.len(),
            Change::Asked(_) => 0,
        }
    }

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
        self.undone.clear();
        self.changes
            .retain(|change| !matches!(change, Change::Paste(_)));
        self.changes.push(Change::Paste(pasted));
    }

    pub(super) fn keep_tags(&mut self, tagged: Vec<Tagged>, bursts: bool) {
        if !tagged.is_empty() {
            self.undone.clear();
            self.changes.push(Change::Tags { tagged, bursts });
            self.trim_marks();
        }
    }

    pub(super) fn keep_suggestion(&mut self, at: usize, tagged: Vec<Tagged>) {
        if !tagged.is_empty() {
            self.changes.insert(
                at,
                Change::Tags {
                    tagged,
                    bursts: true,
                },
            );
            self.trim_marks();
        }
    }

    pub(super) fn keep_keywords(&mut self, words: KeywordUndo) {
        if !words.is_empty() {
            self.undone.clear();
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

    /// Neither stack may change a photo that took a trashed or replaced file's name.
    pub(super) fn forget_changes(&mut self, gone: &[AssetId]) {
        let gone: HashSet<&AssetId> = gone.iter().collect();
        for stack in [&mut self.changes, &mut self.undone] {
            *stack = std::mem::take(stack)
                .into_iter()
                .filter_map(|change| change.only(|id| !gone.contains(&id)))
                .collect();
        }
    }

    pub(crate) fn can_undo_here(&self) -> bool {
        self.changes
            .last()
            .is_some_and(|step| self.in_these_bursts(step))
    }

    pub(crate) fn can_redo_here(&self) -> bool {
        self.undone
            .last()
            .is_some_and(|step| self.in_these_bursts(step))
    }

    /// A grid selection can include pictures outside the bursts on this page.
    fn in_these_bursts(&self, step: &Change) -> bool {
        matches!(step, Change::Asked(_) | Change::Tags { bursts: true, .. })
            && step.any(|id| self.culling.place(id).is_some())
    }

    /// Only replay the part of the step that belongs to the current folder.
    pub(super) fn replay(&mut self, direction: Replay) -> Vec<Effect> {
        let (verb, done) = match direction {
            Replay::Undo => ("undo", "undone"),
            Replay::Redo => ("redo", "redone"),
        };
        if self.bursts_page() {
            let blocked = match direction {
                Replay::Undo if !self.changes.is_empty() && !self.can_undo_here() => Some("Undo"),
                Replay::Redo if !self.undone.is_empty() && !self.can_redo_here() => Some("Redo"),
                _ => None,
            };
            if let Some(action) = blocked {
                self.tell(
                    Severity::Info,
                    format!(
                        "The last change was not made to these bursts. {action} it in the grid."
                    ),
                );
                return Vec::new();
            }
        }
        let stack = match direction {
            Replay::Undo => &mut self.changes,
            Replay::Redo => &mut self.undone,
        };
        let here = |change: &Change| change.any(|id| self.library.asset(id).is_some());
        let last = stack.len().checked_sub(1);
        let Some(at) = stack.iter().rposition(here).or(last) else {
            self.tell(Severity::Info, format!("Nothing to {verb}"));
            return Vec::new();
        };
        let mut step = stack.remove(at);
        let away = step.split_off(|id| self.library.asset(id).is_none());
        let waiting = away.as_ref().map_or(0, Change::len);
        if let Some(away) = away {
            stack.insert(at, away);
        }
        let (effects, what, inverse, changed) = match step {
            Change::Asked(_) => {
                self.tell(Severity::Info, "Pick taken back");
                return Vec::new();
            }
            Change::Keywords(words) => {
                let (effects, inverse, changed) = self.undo_keywords(words);
                (effects, "Keyword edits", Change::Keywords(inverse), changed)
            }
            Change::Paste(pasted) => {
                let (effects, inverse, changed) = self.undo_paste(pasted);
                (effects, "Paste", Change::Paste(inverse), changed)
            }
            Change::Tags { tagged, bursts } => {
                let what = match tagged.first().map(|tag| tag.set) {
                    Some(Tag::Rating(_)) => "Rating",
                    _ => "Flag",
                };
                let (effects, tagged, changed) = self.undo_tags(tagged);
                (effects, what, Change::Tags { tagged, bursts }, changed)
            }
        };
        let count = inverse.len();
        let mut words = if count == 0 {
            format!("Nothing to {verb}")
        } else {
            match direction {
                Replay::Undo => self.undone.push(inverse),
                Replay::Redo => self.changes.push(inverse),
            }
            format!("{what} {done} on {}", pictures(count))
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

    fn undo_paste(&mut self, mut pasted: Vec<Pasted>) -> (Vec<Effect>, Vec<Pasted>, usize) {
        let mut effects = Vec::new();
        let mut changed = 0;
        pasted.retain_mut(|paste| {
            let Some(meta) = self.library.meta(paste.id) else {
                return false;
            };
            if meta.edits == paste.before {
                return false;
            }
            if meta.edits != paste.after || self.saves.edits_locked(paste.id).is_some() {
                changed += 1;
                return false;
            }
            effects.extend(self.save_edits(paste.id, paste.before.clone()));
            std::mem::swap(&mut paste.before, &mut paste.after);
            true
        });
        // A folder may hold only a few of the photos in a large paste.
        if pasted.len() < pasted.capacity() / 2 {
            pasted.shrink_to_fit();
        }
        (effects, pasted, changed)
    }

    /// Puts back the ratings and flags that are still as they were set, and nothing else
    /// about those photos.
    fn undo_tags(&mut self, tagged: Vec<Tagged>) -> (Vec<Effect>, Vec<Tagged>, usize) {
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
        let (effects, inverse) = self.tag_ids(restore);
        (effects, inverse, changed)
    }
}
