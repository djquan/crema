//! Keep file names and sort keys across changes to the active filter.

use std::collections::{HashMap, HashSet};
use std::time::SystemTime;

use super::{Order, Query, SortKey};
use crate::{Asset, AssetId, AssetMeta, Flag, Metadata, Rating};

/// Own the indexed files so a cached position cannot outlive a move or removal.
#[derive(Debug, Default)]
pub struct QueryIndex {
    assets: Vec<Asset>,
    by_id: HashMap<AssetId, usize>,
    meta: Metadata,
    order: Order,
}

impl QueryIndex {
    pub fn assets(&self) -> &[Asset] {
        &self.assets
    }

    pub fn asset(&self, id: AssetId) -> Option<&Asset> {
        self.by_id.get(&id).map(|&slot| &self.assets[slot])
    }

    pub fn meta(&self, id: AssetId) -> Option<&AssetMeta> {
        self.meta.get(&id)
    }

    pub fn meta_mut(&mut self, id: AssetId) -> Option<&mut AssetMeta> {
        let meta = self.meta.get_mut(&id)?;
        if self.order.sort != SortKey::Name {
            self.order = Order::default();
        }
        Some(meta)
    }

    pub fn set_tags(&mut self, id: AssetId, tags: (Rating, Flag)) -> bool {
        let Some(meta) = self.meta.get_mut(&id) else {
            return false;
        };
        if self.order.sort == SortKey::Rating && meta.rating != tags.0 {
            self.order = Order::default();
        }
        (meta.rating, meta.flag) = tags;
        true
    }

    pub fn insert(&mut self, asset: Asset, meta: AssetMeta) -> Option<AssetMeta> {
        let id = asset.id();
        match self.by_id.get(&id) {
            Some(&slot) => {
                self.order = Order::default();
                self.assets[slot] = asset;
            }
            None => {
                self.by_id.insert(id, self.assets.len());
                self.assets.push(asset);
            }
        }
        self.meta.insert(id, meta)
    }

    pub fn moved(&mut self, asset: &Asset, modified: SystemTime, size: u64) -> bool {
        let id = asset.id();
        let Some(&slot) = self.by_id.get(&id) else {
            return false;
        };
        self.order = Order::default();
        self.assets[slot] = asset.clone();
        let meta = self.meta.get_mut(&id).expect("indexed asset has metadata");
        (meta.modified, meta.size) = (modified, size);
        true
    }

    pub fn remove(&mut self, ids: &[AssetId]) {
        if ids.is_empty() {
            return;
        }
        for id in ids {
            self.meta.remove(id);
        }
        self.order = Order::default();
        self.assets.retain(|a| self.meta.contains_key(&a.id()));
        self.by_id = self
            .assets
            .iter()
            .enumerate()
            .map(|(i, a)| (a.id(), i))
            .collect();
    }

    /// Return the visible photos in order and the source count before filtering.
    /// Held photos stay visible without increasing the source count.
    pub fn matching(
        &mut self,
        query: &Query,
        rules: Option<&Query>,
        belongs: impl Fn(&Asset) -> bool,
        held: &HashSet<AssetId>,
    ) -> (Vec<AssetId>, usize) {
        self.order.extend(
            self.assets.len(),
            |slot| &self.assets[slot],
            &self.meta,
            query,
        );
        let needs_meta = query.filters_metadata() || rules.is_some_and(Query::filters_metadata);
        let rules = rules.map(Query::prepare);
        let keep = query.prepare();
        let mut total = 0;
        let mut shown = Vec::new();
        for row in &self.order.rows {
            let asset = &self.assets[row.slot];
            let id = asset.id();
            let meta = if needs_meta { self.meta.get(&id) } else { None };
            let matches = |filter| row.matches(asset, &self.order.names, filter, meta);
            let in_source = belongs(asset) && rules.as_ref().is_none_or(matches);
            total += usize::from(in_source);
            if in_source && matches(&keep) || held.contains(&id) {
                shown.push(id);
            }
        }
        (shown, total)
    }
}
