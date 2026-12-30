//! Keep file names and sort keys across changes to the active filter.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::num::NonZeroUsize;
use std::time::SystemTime;

use super::{Order, Query, SortKey};
use crate::{Asset, AssetId, AssetMeta, Flag, Rating};

/// Own the indexed files so a cached position cannot outlive a move or removal.
#[derive(Debug, Default)]
pub struct QueryIndex {
    assets: Vec<Asset>,
    by_id: HashMap<AssetId, usize>,
    // Assets and metadata share a slot, even when the grid order changes.
    meta: Vec<AssetMeta>,
    // Read the module switches once per slot, only when filtering by edit status.
    edited: Vec<Option<bool>>,
    // One-based so a hidden photo and a visible position each cost one word.
    positions: Vec<Option<NonZeroUsize>>,
    order: Order,
}

impl QueryIndex {
    pub fn assets(&self) -> &[Asset] {
        &self.assets
    }

    /// The photo's position in the last result, until the index is compacted.
    pub fn position(&self, id: AssetId) -> Option<usize> {
        let position = self.positions.get(*self.by_id.get(&id)?)?;
        position.map(|p| p.get() - 1)
    }

    pub fn asset(&self, id: AssetId) -> Option<&Asset> {
        self.by_id.get(&id).map(|&slot| &self.assets[slot])
    }

    pub fn meta(&self, id: AssetId) -> Option<&AssetMeta> {
        self.by_id.get(&id).map(|&slot| &self.meta[slot])
    }

    pub fn meta_mut(&mut self, id: AssetId) -> Option<&mut AssetMeta> {
        let slot = *self.by_id.get(&id)?;
        self.invalidate_edits(slot);
        let meta = &mut self.meta[slot];
        if self.order.sort != SortKey::Name {
            self.order.mark_changed(slot);
        }
        Some(meta)
    }

    fn invalidate_edits(&mut self, slot: usize) {
        if let Some(edited) = self.edited.get_mut(slot) {
            *edited = None;
        }
    }

    pub fn set_tags(&mut self, id: AssetId, tags: (Rating, Flag)) -> bool {
        let Some(&slot) = self.by_id.get(&id) else {
            return false;
        };
        let meta = &mut self.meta[slot];
        if self.order.sort == SortKey::Rating && meta.rating != tags.0 {
            self.order.mark_changed(slot);
        }
        (meta.rating, meta.flag) = tags;
        true
    }

    pub fn insert(&mut self, asset: Asset, meta: AssetMeta) -> Option<AssetMeta> {
        let id = asset.id();
        match self.by_id.get(&id) {
            Some(&slot) => {
                self.order = Order::default();
                self.invalidate_edits(slot);
                self.assets[slot] = asset;
                Some(std::mem::replace(&mut self.meta[slot], meta))
            }
            None => {
                self.by_id.insert(id, self.assets.len());
                self.assets.push(asset);
                self.meta.push(meta);
                None
            }
        }
    }

    pub fn moved(&mut self, asset: &Asset, modified: SystemTime, size: u64) -> bool {
        let id = asset.id();
        let Some(&slot) = self.by_id.get(&id) else {
            return false;
        };
        self.order = Order::default();
        self.assets[slot] = asset.clone();
        let meta = &mut self.meta[slot];
        (meta.modified, meta.size) = (modified, size);
        true
    }

    pub fn remove(&mut self, ids: &[AssetId]) {
        if ids.is_empty() {
            return;
        }
        let mut keep = vec![true; self.assets.len()];
        for id in ids {
            if let Some(slot) = self.by_id.remove(id) {
                keep[slot] = false;
            }
        }
        if self.by_id.len() == self.assets.len() {
            return;
        }
        self.order = Order::default();
        self.positions.clear();
        self.edited.clear();
        // Compact both columns in scan order using the original slots.
        let mut retained = keep.into_iter();
        self.meta.retain(|_| retained.next().unwrap());
        let mut next = 0;
        self.assets.retain(|asset| {
            if let Some(slot) = self.by_id.get_mut(&asset.id()) {
                *slot = next;
                next += 1;
                true
            } else {
                false
            }
        });
    }

    /// Return the visible photos in order and the source count before filtering.
    /// An unreadable sidecar cannot satisfy a metadata filter.
    /// Held photos stay visible without increasing the source count.
    pub fn matching(
        &mut self,
        query: &Query,
        rules: Option<&Query>,
        belongs: impl Fn(&Asset) -> bool,
        unknown: &BTreeSet<AssetId>,
        held: &HashSet<AssetId>,
    ) -> (Vec<AssetId>, usize) {
        self.matching_with_edits(query, rules, belongs, unknown, held, |_, edited| {
            Some(edited)
        })
    }

    /// A protected edit record has no known state. Its readable flags and ratings still count.
    pub fn matching_with_edits(
        &mut self,
        query: &Query,
        rules: Option<&Query>,
        belongs: impl Fn(&Asset) -> bool,
        unknown: &BTreeSet<AssetId>,
        held: &HashSet<AssetId>,
        edit_state: impl Fn(AssetId, bool) -> Option<bool>,
    ) -> (Vec<AssetId>, usize) {
        self.order.update(
            self.assets.len(),
            |slot| &self.assets[slot],
            |slot| Some(&self.meta[slot]),
            query,
        );
        let query_needs_meta = query.filters_metadata();
        let rules_need_meta = rules.is_some_and(Query::filters_metadata);
        let needs_meta = query_needs_meta || rules_need_meta;
        let needs_edits = query.edited.is_some() || rules.is_some_and(|r| r.edited.is_some());
        if needs_edits {
            self.edited.resize(self.meta.len(), None);
        }
        let rules = rules.map(Query::prepare);
        let keep = query.prepare();
        let filtered = query_needs_meta || query.file_type.is_some() || keep.uses_names();
        let mut total = 0;
        let mut shown = Vec::new();
        self.positions.resize(self.assets.len(), None);
        for row in &self.order.rows {
            let asset = &self.assets[row.slot];
            let id = row.id;
            let readable = !needs_meta || !unknown.contains(&id);
            let meta = if needs_meta && readable {
                Some(&self.meta[row.slot])
            } else {
                None
            };
            let edited = if needs_edits {
                meta.and_then(|m| {
                    let active = self.edited[row.slot].get_or_insert_with(|| m.edits.any_enabled());
                    edit_state(id, *active)
                })
            } else {
                None
            };
            let matches = |filter| row.matches(asset, &self.order.names, filter, meta, edited);
            let in_source = belongs(asset)
                && (readable || !rules_need_meta)
                && rules.as_ref().is_none_or(matches);
            total += usize::from(in_source);
            let visible =
                in_source && (!filtered || (readable || !query_needs_meta) && matches(&keep));
            self.positions[row.slot] = if visible || held.contains(&id) {
                shown.push(id);
                NonZeroUsize::new(shown.len())
            } else {
                None
            };
        }
        (shown, total)
    }
}
