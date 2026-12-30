//! Thumbnail requests, cached tiles and late replies from workers.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ops::Range;

use crema_core::{Asset, AssetId, EditParams};
use iced::widget::image::Handle;

use super::{App, Effect, Route};
use crate::library::Library;
use crate::viewer::film_range;

/// Decoded thumbnails held at most, about 500 MB at 512 pixels: some twenty screens of the
/// default grid, for a sweep back to find its tiles.
const THUMBS_HELD: usize = 720;

/// A decoded thumbnail, ready for the GPU.
#[derive(Clone, Debug)]
pub struct ThumbImage {
    pub handle: Handle,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug)]
pub enum Thumb {
    /// Asked for with this ticket. A thumbnail being redone after an edit keeps showing
    /// the old picture until the new one arrives.
    Pending {
        ticket: u64,
        index: usize,
        stale: Option<ThumbImage>,
    },
    Ready(ThumbImage),
    /// Why there is no thumbnail, shown on hover. A change to what it was made from asks
    /// again.
    Failed {
        reason: String,
        from: Box<ThumbSource>,
    },
}

/// What a thumbnail is made from.
#[derive(Clone, Debug, PartialEq)]
pub struct ThumbSource {
    pub asset: Asset,
    pub edits: EditParams,
}

#[derive(Clone, Debug)]
pub struct ThumbRequest {
    pub ticket: u64,
    pub id: AssetId,
    pub index: usize,
    pub asset: Asset,
    pub edits: EditParams,
}

/// The worker pool takes a priority range, but photos between bursts may have no job.
enum Visible {
    Continuous(Range<usize>),
    Bursts(Vec<usize>),
}

impl Visible {
    fn priority(&self) -> Range<usize> {
        match self {
            Self::Continuous(range) => range.clone(),
            Self::Bursts(indices) => match (indices.first(), indices.last()) {
                (Some(&first), Some(&last)) => first..last + 1,
                _ => 0..0,
            },
        }
    }

    fn contains(&self, index: usize) -> bool {
        match self {
            Self::Continuous(range) => range.contains(&index),
            Self::Bursts(indices) => indices.binary_search(&index).is_ok(),
        }
    }

    fn indices(self) -> impl Iterator<Item = usize> {
        let (range, bursts) = match self {
            Self::Continuous(range) => (range, Vec::new()),
            Self::Bursts(indices) => (0..0, indices),
        };
        range.chain(bursts)
    }

    /// Prefetch a screen on either side. The burst shelf already includes its neighbors.
    fn prefetch(self, count: usize) -> (Self, usize) {
        match self {
            Self::Continuous(range) => {
                let margin = range.len();
                let want = range.start.saturating_sub(margin)..(range.end + margin).min(count);
                (Self::Continuous(want), margin * 3)
            }
            Self::Bursts(indices) => {
                let held = indices.len();
                (Self::Bursts(indices), held)
            }
        }
    }
}

impl App {
    pub(super) fn grid_range(&self) -> Range<usize> {
        let count = self.library.shown().len();
        let layout = self.layout();
        let rows = layout.visible_rows(self.scroll_y, self.grid_size.height, count);
        layout.indices(rows, count)
    }

    fn visible_thumbs(&self) -> Visible {
        let film = |id| {
            self.library.position(id).map_or(0..0, |focus| {
                film_range(focus, self.library.shown().len(), self.main_width())
            })
        };
        match &self.route {
            Route::Grid => Visible::Continuous(self.grid_range()),
            Route::People(_) => Visible::Continuous(0..0),
            Route::Cull => Visible::Bursts(self.burst_thumbs()),
            Route::Viewer(viewer) => Visible::Continuous(film(viewer.asset)),
            Route::Compare(compare) => Visible::Continuous(film(compare.right.asset)),
        }
    }

    pub fn visible_thumbs_settled(&self) -> bool {
        let settled = |i: usize| {
            let id = self.library.shown()[i];
            matches!(
                self.thumbs.get(&id),
                Some(Thumb::Ready(_) | Thumb::Failed { .. })
            )
        };
        match self.visible_thumbs() {
            Visible::Continuous(mut range) => range.all(settled),
            Visible::Bursts(indices) => indices.into_iter().all(settled),
        }
    }

    pub(super) fn refresh_thumbs(&mut self) -> Vec<Effect> {
        self.thumbs.refresh(&self.library, self.visible_thumbs())
    }

    /// Scrolling within the same rows changes no requests or priorities.
    pub(super) fn scroll_thumbs(&mut self) -> Vec<Effect> {
        let visible = self.visible_thumbs();
        if matches!(self.route, Route::Grid)
            && self.thumbs.priority.as_ref() == Some(&visible.priority())
        {
            return Vec::new();
        }
        self.thumbs.refresh(&self.library, visible)
    }

    pub(super) fn reorder_thumbs(&mut self) -> Vec<Effect> {
        self.thumbs.reordered(&self.library);
        self.refresh_thumbs()
    }

    /// A filter change may already have refreshed the tiles in their new order.
    pub(super) fn refresh_changed_thumbs(&mut self) -> Vec<Effect> {
        if self.thumbs.changed.is_empty() {
            Vec::new()
        } else {
            self.refresh_thumbs()
        }
    }
}

struct Tile {
    seen: u64,
    thumb: Thumb,
}

struct Abandoned {
    seen: u64,
    ticket: u64,
}

#[derive(Default)]
pub(crate) struct Thumbnails {
    tiles: HashMap<AssetId, Tile>,
    /// Keep old pixels on screen while a batch of edits gets new tickets.
    changed: HashMap<AssetId, Option<ThumbImage>>,
    /// Recent offscreen jobs may still finish. Jobs dropped from the queue never reply.
    abandoned: HashMap<AssetId, Abandoned>,
    clock: u64,
    next_ticket: u64,
    priority: Option<Range<usize>>,
    /// Only pending or failed tiles need checking when the visible rows change.
    needs_check: bool,
}

impl Thumbnails {
    pub(crate) fn get(&self, id: &AssetId) -> Option<&Thumb> {
        self.tiles.get(id).map(|tile| &tile.thumb)
    }

    pub(crate) fn picture(&self, id: &AssetId) -> Option<&ThumbImage> {
        match self.get(id)? {
            Thumb::Ready(image) => Some(image),
            Thumb::Pending { stale, .. } => stale.as_ref(),
            Thumb::Failed { .. } => None,
        }
    }

    pub(super) fn clear(&mut self) {
        // A worker can still reply after the same folder has been reopened.
        self.tiles.clear();
        self.changed.clear();
        self.abandoned.clear();
        self.priority = None;
        self.needs_check = false;
    }

    pub(super) fn retry_failed(&mut self) {
        self.tiles
            .retain(|_, tile| !matches!(tile.thumb, Thumb::Failed { .. }));
    }

    pub(super) fn remove(&mut self, id: &AssetId) {
        self.abandoned.remove(id);
        self.tiles.remove(id);
        self.changed.remove(id);
    }

    /// Reject late replies immediately. The last grid layout in this update decides what to fetch.
    pub(super) fn invalidate(&mut self, id: AssetId) {
        self.abandoned.remove(&id);
        if let Some(tile) = self.tiles.remove(&id) {
            let old = match tile.thumb {
                Thumb::Ready(image) => Some(image),
                Thumb::Pending { stale, .. } => stale,
                Thumb::Failed { .. } => None,
            };
            self.changed.insert(id, old);
        }
    }

    /// Keep waiting jobs in place when a scan batch leaves their grid positions unchanged.
    fn reordered(&mut self, library: &Library) {
        self.tiles.retain(|&id, tile| {
            let Some(position) = library.position(id) else {
                return false;
            };
            let Thumb::Pending {
                index,
                stale: picture,
                ..
            } = &mut tile.thumb
            else {
                return true;
            };
            if *index == position {
                return true;
            }
            if let Some(picture) = picture.take() {
                self.changed.insert(id, Some(picture));
            }
            false
        });
    }

    pub(super) fn deliver(
        &mut self,
        library: &Library,
        id: AssetId,
        ticket: u64,
        result: Result<ThumbImage, String>,
    ) {
        if let Some(job) = self.abandoned.get(&id)
            && job.ticket == ticket
        {
            if let Ok(image) = result
                && self.tiles.len() < THUMBS_HELD
            {
                self.tiles.insert(
                    id,
                    Tile {
                        seen: job.seen,
                        thumb: Thumb::Ready(image),
                    },
                );
            }
            self.abandoned.remove(&id);
            return;
        }
        if let Some(tile) = self.tiles.get_mut(&id)
            && matches!(tile.thumb, Thumb::Pending { ticket: t, .. } if t == ticket)
            && let Some((asset, meta)) = library.asset(id).zip(library.meta(id))
        {
            tile.thumb = match result {
                Ok(image) => Thumb::Ready(image),
                Err(reason) => Thumb::Failed {
                    reason,
                    from: Box::new(ThumbSource {
                        asset: asset.clone(),
                        edits: meta.edits.clone(),
                    }),
                },
            };
        }
    }

    fn refresh(&mut self, library: &Library, view: Visible) -> Vec<Effect> {
        let visible = view.priority();
        let (want, wanted) = view.prefetch(library.shown().len());
        self.clock += 1;
        let seen = self.clock;
        self.retain_current(library, &want);
        let mut requests = Vec::new();
        for index in want.indices() {
            let id = library.shown()[index];
            let entry = self.tiles.entry(id).and_modify(|tile| tile.seen = seen);
            let Entry::Vacant(entry) = entry else {
                continue;
            };
            let Some((asset, meta)) = library.asset(id).zip(library.meta(id)) else {
                continue;
            };
            self.needs_check = true;
            self.next_ticket += 1;
            let ticket = self.next_ticket;
            self.abandoned.remove(&id);
            entry.insert(Tile {
                seen,
                thumb: Thumb::Pending {
                    ticket,
                    index,
                    stale: self.changed.remove(&id).flatten(),
                },
            });
            requests.push(ThumbRequest {
                ticket,
                id,
                index,
                asset: asset.clone(),
                edits: meta.edits.clone(),
            });
        }
        self.changed.clear();
        self.evict(library, wanted);
        if requests.is_empty() && self.priority.as_ref() == Some(&visible) {
            return Vec::new();
        }
        self.priority = Some(visible.clone());
        vec![Effect::Thumbs { requests, visible }]
    }

    fn retain_current(&mut self, library: &Library, want: &Visible) {
        if !self.needs_check {
            return;
        }
        self.needs_check = false;
        self.tiles.retain(|&id, tile| {
            let keep = match &tile.thumb {
                Thumb::Ready(_) => return true,
                Thumb::Pending { ticket, index, .. } => {
                    let kept = want.contains(*index);
                    if !kept {
                        self.abandoned.insert(
                            id,
                            Abandoned {
                                ticket: *ticket,
                                seen: tile.seen,
                            },
                        );
                    }
                    kept
                }
                Thumb::Failed { from, .. } => {
                    library.asset(id) == Some(&from.asset)
                        && library.meta(id).is_some_and(|m| m.edits == from.edits)
                }
            };
            self.needs_check |= keep;
            keep
        });
    }

    /// Reserve room for pending tiles. Failed tiles also hold a copy of their edits.
    fn evict(&mut self, library: &Library, wanted: usize) {
        let oldest = self.next_ticket.saturating_sub(THUMBS_HELD as u64);
        self.abandoned
            .retain(|id, job| job.ticket > oldest && library.position(*id).is_some());
        let held = THUMBS_HELD.max(wanted);
        if self.tiles.len() <= held {
            return;
        }
        let mut tiles: Vec<_> = self
            .tiles
            .iter()
            .map(|(&id, tile)| (tile.seen, id))
            .collect();
        let over = tiles.len() - held;
        tiles.select_nth_unstable(over - 1);
        for (_, id) in &tiles[..over] {
            self.tiles.remove(id);
        }
    }
}

#[cfg(test)]
mod tests;
