//! The Bursts page: the photos of the folder that were shot in a run, each run a group with
//! the sharpest frame suggested. Crema suggests; flags and ratings change only when the
//! person asks, and every such change can be taken back.

use std::collections::HashSet;
use std::ops::Range;

use crema_core::cull::{Basis, Mark, Ranking, Skip, Verdict};
use crema_core::{Asset, AssetId, Flag, Rating};
use crema_io::xmp::SidecarChange;
use crema_library::Progress;

use super::{App, Effect, Route, Severity, thousands};
use crate::culler::{Heard, Order};
use crate::keymap::Step;
use crate::selection::Selection;
use crate::shelf::Shelf;

/// The most photos one pass looks at. A folder of more is looked at in its first photos, and
/// the page says so; select the rest to look at them.
pub(crate) const MOST_PHOTOS: usize = 10_000;

/// How far a pass has come.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Pass {
    #[default]
    Idle,
    Measuring(Progress),
    Done(Progress),
    Failed(String),
}

/// One burst: its frames in the order they were shot, and what was found of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub frames: Vec<AssetId>,
    pub ranking: Ranking,
}

/// What a photo was before a change, for taking it back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Before {
    pub id: AssetId,
    pub rating: Rating,
    pub flag: Flag,
}

#[derive(Default)]
pub struct Culling {
    /// Numbers the passes, so that word of an earlier one is told apart.
    pub(crate) turn: u64,
    /// The photos the pass was asked about, in grid order.
    scope: Vec<AssetId>,
    pub(crate) pass: Pass,
    pub(crate) groups: Vec<Group>,
    /// Each change the person made on the page, newest last. A pick of the suggested frame
    /// and the rejects that go with it are one.
    undo: Vec<Vec<Before>>,
    /// The grid as it was when the page opened, put back when it closes.
    grid: Option<(f32, Selection)>,
    /// How far the page was scrolled when a picture was opened from it.
    scroll: f32,
    /// A picture is open that was opened from this page, which Back returns to.
    pub(crate) from_bursts: bool,
}

impl Culling {
    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Where `id` is on the page: its group and its place in it.
    pub(crate) fn place(&self, id: AssetId) -> Option<(usize, usize)> {
        self.groups.iter().enumerate().find_map(|(group, g)| {
            g.frames
                .iter()
                .position(|&frame| frame == id)
                .map(|at| (group, at))
        })
    }

    fn suggested(&self, group: usize) -> Option<AssetId> {
        let group = self.groups.get(group)?;
        match group.ranking.verdict {
            Verdict::Suggest(at) => group.frames.get(at).copied(),
            _ => None,
        }
    }
}

impl App {
    pub(crate) fn bursts_page(&self) -> bool {
        matches!(self.route, Route::Cull)
    }

    /// What the status bar says while the page measures photos.
    pub(crate) fn measuring_words(&self) -> Option<String> {
        match (&self.culling.pass, self.bursts_page()) {
            (Pass::Measuring(at), true) => Some(format!(
                "Measuring… {} of {}",
                thousands(at.done),
                thousands(at.total)
            )),
            _ => None,
        }
    }

    /// Whether the page has nothing left to measure. Anywhere else there is nothing to wait for.
    pub(crate) fn bursts_settled(&self) -> bool {
        !self.bursts_page() || matches!(self.culling.pass, Pass::Done(_) | Pass::Failed(_))
    }

    /// The shelf the page lays its bursts out on.
    pub(crate) fn shelf(&self) -> Shelf {
        Shelf::new(
            self.grid_size.width,
            self.config.thumbnail_size,
            self.culling.groups.iter().map(|group| group.frames.len()),
        )
    }

    /// Opens the page over the selected photos, or the whole grid when fewer than two are
    /// selected, and starts measuring them.
    pub(super) fn show_bursts(&mut self) -> Vec<Effect> {
        if !matches!(self.route, Route::Grid) || self.dialog.is_some() {
            return Vec::new();
        }
        let picked = self.selection.in_order(self.library.shown());
        let mut wanted = if picked.len() > 1 {
            picked
        } else {
            self.library.shown().to_vec()
        };
        let all = wanted.len();
        wanted.truncate(MOST_PHOTOS);
        let (scope, photos): (Vec<AssetId>, Vec<Asset>) = wanted
            .into_iter()
            .filter_map(|id| Some((id, self.library.asset(id)?.clone())))
            .unzip();
        self.culling = Culling {
            turn: self.culling.turn + 1,
            pass: Pass::Measuring(Progress {
                total: scope.len(),
                ..Progress::default()
            }),
            scope,
            grid: Some((self.scroll_y, std::mem::take(&mut self.selection))),
            ..Culling::default()
        };
        self.route = Route::Cull;
        self.scroll_y = 0.0;
        if all > MOST_PHOTOS {
            self.tell(
                Severity::Warning,
                format!(
                    "Looking at the first {} of {} photos. Select some to look at others.",
                    thousands(MOST_PHOTOS),
                    thousands(all)
                ),
            );
        }
        let mut effects = vec![Effect::Cull(Order::Measure {
            turn: self.culling.turn,
            photos,
            recognition: self.config.recognition.clone(),
        })];
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// Leaves the page for the grid, as it was.
    pub(super) fn close_bursts(&mut self) -> Vec<Effect> {
        self.route = Route::Grid;
        let mut effects = self.leave_bursts();
        effects.extend(self.reveal_focus());
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// Stops the pass and puts the grid's selection, scroll, and filter back, if the page, or
    /// a picture opened from it, was what the window showed.
    pub(super) fn leave_bursts(&mut self) -> Vec<Effect> {
        let Some((scroll, selection)) = self.culling.grid.take() else {
            return Vec::new();
        };
        self.scroll_y = scroll;
        self.selection = selection;
        self.culling.scope.clear();
        self.culling.pass = Pass::Idle;
        self.culling.from_bursts = false;
        let mut effects = vec![Effect::Cull(Order::Stop)];
        effects.extend(self.requery());
        effects
    }

    /// The photos the grid's list keeps whatever its filter says: those the page is about,
    /// so a frame just rejected under a filter for picks stays where it was.
    pub(super) fn held_for_bursts(&self) -> HashSet<AssetId> {
        self.culling.scope.iter().copied().collect()
    }

    /// Takes photos that are no longer in the library out of their bursts, and a burst with
    /// one frame left off the page. When the focused frame went, the next one still there
    /// has the keyboard.
    pub(super) fn drop_gone_frames(&mut self) {
        let library = &self.library;
        let here = |id: &AssetId| library.asset(*id).is_some();
        let groups = &mut self.culling.groups;
        if groups.iter().all(|group| group.frames.iter().all(here)) {
            return;
        }
        let was: Vec<AssetId> = groups.iter().flat_map(|g| g.frames.clone()).collect();
        for group in groups.iter_mut() {
            let kept: Vec<usize> = (0..group.frames.len())
                .filter(|&at| here(&group.frames[at]))
                .collect();
            if kept.len() < group.frames.len() {
                group.ranking.keep(&kept);
                group.frames.retain(here);
            }
        }
        groups.retain(|group| group.frames.len() > 1);
        if !self.bursts_page() || self.burst_focus().is_some() {
            return;
        }
        let focus = self.selection.focus();
        let at = was.iter().position(|&id| Some(id) == focus).unwrap_or(0);
        let next = was[at..].iter().chain(was[..at].iter().rev());
        match next.copied().find(|&id| self.culling.place(id).is_some()) {
            Some(id) => self.selection.select_only(id),
            None => self.selection.clear(),
        }
    }

    /// A press on a tile of the page.
    pub(super) fn press_frame(&mut self, id: AssetId) {
        if self.culling.place(id).is_some() {
            self.selection.select_only(id);
        }
    }

    /// Opens the picture in `id` from the page, noting where Back goes.
    pub(super) fn leave_page_for_picture(&mut self) {
        self.culling.scroll = self.scroll_y;
    }

    /// Back from a picture opened from the page.
    pub(super) fn return_to_bursts(&mut self) -> Vec<Effect> {
        self.route = Route::Cull;
        self.culling.from_bursts = false;
        self.scroll_y = self.culling.scroll;
        let mut effects = Vec::new();
        if self.burst_focus().is_none() {
            effects.extend(self.focus_first());
        }
        effects.extend(self.reveal_burst_focus());
        effects.extend(self.refresh_thumbs());
        effects
    }

    pub(super) fn heard_bursts(&mut self, heard: Heard) -> Vec<Effect> {
        match heard {
            Heard::Measuring { turn, progress } if self.current_pass(turn) => {
                self.culling.pass = Pass::Measuring(progress);
                Vec::new()
            }
            Heard::Bursts { turn, bursts } if self.current_pass(turn) => {
                let scope = &self.culling.scope;
                let mut found: Vec<(usize, Group)> = bursts
                    .into_iter()
                    .filter_map(|burst| {
                        let frames: Option<Vec<AssetId>> = burst
                            .frames
                            .iter()
                            .map(|&at| scope.get(at).copied())
                            .collect();
                        let first = burst.frames.iter().copied().min()?;
                        Some((
                            first,
                            Group {
                                frames: frames?,
                                ranking: burst.ranking,
                            },
                        ))
                    })
                    .collect();
                found.sort_by_key(|&(first, _)| first);
                self.culling.groups = found.into_iter().map(|(_, group)| group).collect();
                self.drop_gone_frames();
                if !self.bursts_page() {
                    return Vec::new();
                }
                let mut effects = match self.burst_focus() {
                    Some(_) => Vec::new(),
                    None => self.focus_first(),
                };
                effects.extend(self.keep_scroll_in_range());
                effects.extend(self.refresh_thumbs());
                effects
            }
            Heard::Measured { turn, result } if self.current_pass(turn) => {
                self.culling.pass = match result {
                    Ok(progress) => Pass::Done(progress),
                    Err(reason) => Pass::Failed(reason),
                };
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn current_pass(&self, turn: u64) -> bool {
        (self.bursts_page() || self.culling.from_bursts) && turn == self.culling.turn
    }

    /// Focuses the first frame of the first burst. With none, nothing has the keyboard, so
    /// no key reaches a photo that is not on the page.
    fn focus_first(&mut self) -> Vec<Effect> {
        let first = self
            .culling
            .groups
            .first()
            .and_then(|group| group.frames.first().copied());
        match first {
            Some(id) => {
                self.selection.select_only(id);
                self.reveal_burst_focus()
            }
            None => {
                self.selection.clear();
                Vec::new()
            }
        }
    }

    /// The burst and frame the keyboard is on.
    fn burst_focus(&self) -> Option<(usize, usize)> {
        self.culling.place(self.selection.focus()?)
    }

    /// Moves between frames, through each burst in turn.
    pub(super) fn burst_step(&mut self, step: Step) -> Vec<Effect> {
        let flat: Vec<AssetId> = self
            .culling
            .groups
            .iter()
            .flat_map(|group| group.frames.iter().copied())
            .collect();
        let at = self
            .selection
            .focus()
            .and_then(|id| flat.iter().position(|&frame| frame == id));
        let target = match (at, step) {
            (_, Step::First) => 0,
            (_, Step::Last) => flat.len().saturating_sub(1),
            (None, _) => 0,
            (Some(i), Step::Left | Step::Up | Step::PageUp) => i.saturating_sub(1),
            (Some(i), Step::Right | Step::Down | Step::PageDown) => {
                (i + 1).min(flat.len().saturating_sub(1))
            }
        };
        match flat.get(target) {
            Some(&id) => self.focus_frame(id),
            None => Vec::new(),
        }
    }

    /// Moves to the same place in the burst `by` bursts on, or its last frame.
    pub(super) fn burst_jump(&mut self, by: isize) -> Vec<Effect> {
        let Some((group, frame)) = self.burst_focus() else {
            return self.focus_first();
        };
        let Some(next) = group
            .checked_add_signed(by)
            .and_then(|next| self.culling.groups.get(next))
        else {
            return Vec::new();
        };
        let id = next.frames[frame.min(next.frames.len() - 1)];
        self.focus_frame(id)
    }

    fn focus_frame(&mut self, id: AssetId) -> Vec<Effect> {
        self.selection.select_only(id);
        let mut effects = self.reveal_burst_focus();
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// Scrolls the page so the focused frame is in view.
    pub(super) fn reveal_burst_focus(&mut self) -> Vec<Effect> {
        let Some((group, frame)) = self.burst_focus() else {
            return Vec::new();
        };
        match self
            .shelf()
            .reveal(group, frame, self.scroll_y, self.grid_size.height)
        {
            Some(y) => {
                self.scroll_y = y;
                vec![Effect::ScrollTo(y)]
            }
            None => Vec::new(),
        }
    }

    /// Picks the suggested frame of the burst the keyboard is on and rejects the rest of it
    /// that nobody has marked.
    pub(super) fn accept_suggestion(&mut self) -> Vec<Effect> {
        let Some((group, _)) = self.burst_focus() else {
            return Vec::new();
        };
        match (
            self.culling.suggested(group),
            &self.culling.groups[group].ranking.verdict,
        ) {
            (Some(id), _) => self.accept_suggestion_of(id),
            (None, Verdict::Gone) => self.refuse_suggestion(
                "The frame that led this burst is gone, so nothing was changed. Pick a frame yourself.",
            ),
            (None, _) => {
                self.tell(
                    Severity::Info,
                    "Nothing is suggested for this burst. Pick a frame yourself.",
                );
                Vec::new()
            }
        }
    }

    /// Asks the disk whether the frame in `id`, which is suggested, can be picked. The rest of
    /// its burst is rejected only once it can: rejecting them for a pick that then fails
    /// would leave the burst without its best frame.
    pub(super) fn accept_suggestion_of(&mut self, id: AssetId) -> Vec<Effect> {
        if !self.is_suggested(id) {
            return Vec::new();
        }
        let Some((asset, meta)) = self.library.asset(id).zip(self.library.meta(id)) else {
            return Vec::new();
        };
        if meta.flag == Flag::Rejected {
            return self.refuse_suggestion(
                "You rejected the suggested frame, so nothing was changed. Unflag it to use the suggestion.",
            );
        }
        if let Some(reason) = self.saves.failure(id) {
            let words = format!("Nothing was changed: the suggested frame is not saved. {reason}");
            return self.refuse_suggestion(words);
        }
        vec![Effect::CheckPick {
            id,
            asset: asset.clone(),
        }]
    }

    fn refuse_suggestion(&mut self, words: impl Into<String>) -> Vec<Effect> {
        self.tell(Severity::Warning, words);
        Vec::new()
    }

    fn is_suggested(&self, id: AssetId) -> bool {
        let place = self.culling.place(id);
        place.is_some_and(|(group, _)| self.culling.suggested(group) == Some(id))
    }

    /// Picks the suggested frame in `id` and rejects the frames of its burst that are free to
    /// be, as one change that one undo takes back. Frames with a flag or a rating stay as the
    /// person marked them, and frames that could not be judged are left to be looked at.
    pub(super) fn pick_checked(&mut self, id: AssetId, result: Result<(), String>) -> Vec<Effect> {
        if let Err(reason) = result {
            let words =
                format!("Nothing was changed: the suggested frame cannot be picked. {reason}");
            return self.refuse_suggestion(words);
        }
        let flag_of = |id| self.library.meta(id).map(|meta| meta.flag);
        let Some((group, _)) = self.culling.place(id).filter(|_| {
            self.is_suggested(id) && flag_of(id).is_some_and(|flag| flag != Flag::Rejected)
        }) else {
            return Vec::new();
        };
        let group = &self.culling.groups[group];
        let (mut free, mut marked, mut unjudged) = (Vec::new(), 0, 0);
        for (&frame, mark) in group.frames.iter().zip(&group.ranking.marks) {
            let Some(meta) = self.library.meta(frame).filter(|_| frame != id) else {
                continue;
            };
            if meta.flag != Flag::None || meta.rating != Rating::UNRATED {
                marked += 1;
            } else if matches!(mark, Mark::Left(_)) || self.unknown_metadata.contains(&frame) {
                unjudged += 1;
            } else {
                free.push(frame);
            }
        }
        let flag = |flag| SidecarChange {
            flag: Some(flag),
            ..SidecarChange::default()
        };
        let (mut effects, mut before) = self.tag_ids(&[id], flag(Flag::Picked));
        let (more, others) = self.tag_ids(&free, flag(Flag::Rejected));
        effects.extend(more);
        before.extend(others);
        let mut words = match (before.is_empty(), free.len()) {
            (true, _) => "Nothing left to change in this burst".to_owned(),
            (false, 0) => "Picked the suggested frame".to_owned(),
            (false, rejected) => {
                format!("Picked the suggested frame, rejected {rejected}")
            }
        };
        let left: Vec<String> = [
            (marked, "you had flagged or rated"),
            (unjudged, "that could not be judged"),
        ]
        .into_iter()
        .filter(|&(count, _)| count > 0)
        .map(|(count, why)| format!("{count} {why}"))
        .collect();
        if !left.is_empty() {
            words += &format!("; left alone {}", left.join(" and "));
        }
        self.tell(Severity::Info, words);
        self.culling.keep(before);
        effects
    }

    /// Takes back the last change made on the page.
    pub(super) fn undo_bursts(&mut self) -> Vec<Effect> {
        let Some(before) = self.culling.undo.pop() else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        for was in before {
            let change = SidecarChange {
                rating: Some(was.rating),
                flag: Some(was.flag),
                ..SidecarChange::default()
            };
            effects.extend(self.tag_ids(&[was.id], change).0);
        }
        effects
    }

    /// The frames whose thumbnails the page needs: those of the bursts on screen and one
    /// burst either side, as positions in the grid's list.
    pub(super) fn burst_thumbs(&self) -> Vec<usize> {
        let shelf = self.shelf();
        let seen = shelf.visible(self.scroll_y, self.grid_size.height);
        let wanted = seen.start.saturating_sub(1)..(seen.end + 1).min(shelf.groups());
        let mut positions: Vec<usize> = self.culling.groups[wanted]
            .iter()
            .flat_map(|group| group.frames.iter())
            .filter_map(|&id| self.library.position(id))
            .collect();
        positions.sort_unstable();
        positions
    }

    /// The bursts a screen shows.
    pub(crate) fn burst_range(&self) -> Range<usize> {
        self.shelf().visible(self.scroll_y, self.grid_size.height)
    }
}

impl Culling {
    /// Remembers what photos were before a change made on the page, if it changed any.
    pub(super) fn keep(&mut self, before: Vec<Before>) {
        if !before.is_empty() {
            self.undo.push(before);
        }
    }
}

/// What the page says under a frame, and whether it is the suggested one. `None` for a frame
/// that needs no words.
pub fn caption(mark: Mark, basis: Basis) -> Option<(&'static str, Tone)> {
    Some(match (mark, basis) {
        (Mark::Sharpest, Basis::Faces) => ("Suggested: sharpest face", Tone::Good),
        (Mark::Sharpest, Basis::Regions) => ("Suggested: sharpest", Tone::Good),
        (Mark::Tied, _) => ("Too close to call", Tone::Plain),
        (Mark::Fine, _) => return None,
        (Mark::Soft, Basis::Faces) => ("Soft: missed focus", Tone::Bad),
        (Mark::Soft, Basis::Regions) => ("Soft: less detail", Tone::Bad),
        (Mark::Differs, _) => ("Focus differs", Tone::Plain),
        (Mark::Left(Skip::TooSmall), _) => ("Preview too small to judge", Tone::Plain),
        (Mark::Left(Skip::NoEdges), _) => ("Nothing sharp enough to judge", Tone::Plain),
        (Mark::Left(Skip::NoFace), _) => ("No face to judge here", Tone::Plain),
    })
}

/// How a caption is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Good,
    Bad,
    Plain,
}

/// What is said of a burst as a whole.
pub fn verdict_words(ranking: &Ranking) -> &'static str {
    match (&ranking.verdict, ranking.basis) {
        (Verdict::Suggest(_), Basis::Faces) => "Judged on faces",
        (Verdict::Suggest(_), Basis::Regions) => "Judged on the sharpest regions",
        (Verdict::Tie(_), _) => "Too close to call, nothing suggested",
        (Verdict::Differs(_), _) => "Focus differs between frames, nothing suggested",
        (Verdict::Unjudged, _) => "Could not be judged, nothing suggested",
        (Verdict::Gone, _) => "The frame that led is gone, nothing suggested",
    }
}
