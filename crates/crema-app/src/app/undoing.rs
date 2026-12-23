//! Undo outside the viewer: one history of the pastes of edits and of the flags and ratings
//! given on the Bursts page. A picture that changed again since is left as it is.

use crema_core::{AssetId, Flag, Rating};
use crema_io::xmp::SidecarChange;

use super::pasting::{Pasted, pictures};
use super::{App, Effect, Severity, thousands};

/// One thing Undo takes back as a whole.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Change {
    Paste(Vec<Pasted>),
    Tags(Vec<Tagged>),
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
    fn change(self) -> SidecarChange {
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
    fn ids(&self) -> Vec<AssetId> {
        match self {
            Change::Paste(pasted) => pasted.iter().map(|paste| paste.id).collect(),
            Change::Tags(tagged) => tagged.iter().map(|tag| tag.id).collect(),
        }
    }

    fn retain(&mut self, keep: impl Fn(AssetId) -> bool) {
        match self {
            Change::Paste(pasted) => pasted.retain(|paste| keep(paste.id)),
            Change::Tags(tagged) => tagged.retain(|tag| keep(tag.id)),
        }
    }
}

impl App {
    /// Keeps a paste for Undo in the grid, in place of the paste before it.
    pub(super) fn keep_paste(&mut self, pasted: Vec<Pasted>) {
        self.changes
            .retain(|change| matches!(change, Change::Tags(_)));
        self.changes.push(Change::Paste(pasted));
    }

    pub(super) fn keep_tags(&mut self, tagged: Vec<Tagged>) {
        if !tagged.is_empty() {
            self.changes.push(Change::Tags(tagged));
        }
    }

    /// Forgets photos that went to the Trash, which nothing can be put back on.
    pub(super) fn forget_changes(&mut self, gone: &[AssetId]) {
        for change in &mut self.changes {
            change.retain(|id| !gone.contains(&id));
        }
        self.changes.retain(|change| !change.ids().is_empty());
    }

    /// Whether Undo on the Bursts page would take something back: the last change set flags
    /// or ratings of frames the page shows. Any other waits for the grid, which shows what
    /// it changes.
    pub(crate) fn can_undo_here(&self) -> bool {
        match self.changes.last() {
            Some(change @ Change::Tags(_)) => {
                let ids = change.ids();
                ids.iter().any(|&id| self.culling.place(id).is_some())
            }
            _ => false,
        }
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
        let here = |change: &Change| {
            let ids = change.ids();
            ids.iter().any(|&id| self.library.asset(id).is_some())
        };
        let last = self.changes.len().checked_sub(1);
        let Some(at) = self.changes.iter().rposition(here).or(last) else {
            self.tell(Severity::Info, "Nothing to undo");
            return Vec::new();
        };
        let mut away = self.changes.remove(at);
        let mut change = away.clone();
        change.retain(|id| self.library.asset(id).is_some());
        away.retain(|id| self.library.asset(id).is_none());
        let waiting = away.ids().len();
        if waiting > 0 {
            self.changes.insert(at, away);
        }
        let (effects, what, undone, changed) = match change {
            Change::Paste(pasted) => {
                let (effects, undone, changed) = self.undo_paste(pasted);
                (effects, "Paste undone on", undone, changed)
            }
            Change::Tags(tagged) => {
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
        let mut effects = Vec::new();
        let (mut undone, mut changed) = (0, 0);
        for tag in tagged {
            let now = self.library.meta(tag.id).map(|meta| match tag.set {
                Tag::Rating(_) => Tag::Rating(meta.rating),
                Tag::Flag(_) => Tag::Flag(meta.flag),
            });
            if now == Some(tag.was) {
                continue;
            }
            if now != Some(tag.set) {
                changed += 1;
                continue;
            }
            undone += 1;
            effects.extend(self.tag_ids(&[tag.id], tag.was.change()).0);
        }
        (effects, undone, changed)
    }
}
