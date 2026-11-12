use std::collections::{BTreeSet, HashMap};
use std::time::SystemTime;

use crema_core::{Asset, AssetId, AssetMeta, KeywordPath, Metadata, Query, select};
use crema_library::Scanned;

/// One scanned asset and the sidecar mtime its metadata was read at (`None` when it had no
/// sidecar), so a later check can tell whether another app rewrote it.
#[derive(Clone, Debug)]
pub struct Arrival {
    pub scanned: Scanned,
    pub sidecar_mtime: Option<SystemTime>,
}

/// Every asset of the open folder with its metadata, the ids the current query shows, in
/// order, and every keyword the folder's assets have.
#[derive(Debug, Default)]
pub struct Library {
    assets: Vec<Asset>,
    meta: Metadata,
    sidecar_mtimes: HashMap<AssetId, Option<SystemTime>>,
    revisions: HashMap<AssetId, u64>,
    next_revision: u64,
    by_id: HashMap<AssetId, usize>,
    shown: Vec<AssetId>,
    position: HashMap<AssetId, usize>,
    keywords: BTreeSet<KeywordPath>,
    source_total: usize,
}

impl Library {
    /// Adds or replaces assets. The shown list is stale until `requery`.
    pub fn add(&mut self, arrivals: impl IntoIterator<Item = Arrival>) {
        for Arrival {
            scanned,
            sidecar_mtime,
        } in arrivals
        {
            let id = scanned.asset.id();
            self.revise(id);
            self.meta.insert(id, scanned.meta);
            self.sidecar_mtimes.insert(id, sidecar_mtime);
            match self.by_id.get(&id) {
                Some(&i) => self.assets[i] = scanned.asset,
                None => {
                    self.by_id.insert(id, self.assets.len());
                    self.assets.push(scanned.asset);
                }
            }
        }
    }

    pub fn remove(&mut self, ids: &[AssetId]) {
        for id in ids {
            self.meta.remove(id);
            self.revisions.remove(id);
            self.sidecar_mtimes.remove(id);
        }
        self.assets.retain(|a| !ids.contains(&a.id()));
        self.by_id = self
            .assets
            .iter()
            .enumerate()
            .map(|(i, a)| (a.id(), i))
            .collect();
    }

    pub fn requery_source(
        &mut self,
        query: &Query,
        rules: Option<&Query>,
        allowed: &BTreeSet<AssetId>,
    ) {
        self.keywords = self
            .meta
            .values()
            .flat_map(|meta| meta.keywords.iter().cloned())
            .collect();
        let mut assets: Vec<_> = self
            .assets
            .iter()
            .filter(|a| allowed.contains(&a.id()))
            .cloned()
            .collect();
        if let Some(rules) = rules {
            let matches: BTreeSet<_> = select(&assets, &self.meta, rules).into_iter().collect();
            assets.retain(|a| matches.contains(&a.id()));
        }
        self.source_total = assets.len();
        self.shown = select(&assets, &self.meta, query);
        self.position = self
            .shown
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
    }

    /// Every keyword of every asset, shown or not, as of the last `requery`.
    pub fn keywords(&self) -> &BTreeSet<KeywordPath> {
        &self.keywords
    }

    pub fn shown(&self) -> &[AssetId] {
        &self.shown
    }

    pub fn position(&self, id: AssetId) -> Option<usize> {
        self.position.get(&id).copied()
    }

    pub fn asset(&self, id: AssetId) -> Option<&Asset> {
        self.by_id.get(&id).map(|&i| &self.assets[i])
    }

    pub fn assets(&self) -> &[Asset] {
        &self.assets
    }

    pub fn meta(&self, id: AssetId) -> Option<&AssetMeta> {
        self.meta.get(&id)
    }

    pub fn meta_mut(&mut self, id: AssetId) -> Option<&mut AssetMeta> {
        if self.meta.contains_key(&id) {
            self.revise(id);
        }
        self.meta.get_mut(&id)
    }

    pub fn revision(&self, id: AssetId) -> Option<u64> {
        self.revisions.get(&id).copied()
    }

    fn revise(&mut self, id: AssetId) {
        self.next_revision += 1;
        self.revisions.insert(id, self.next_revision);
    }

    pub fn sidecar_mtime(&self, id: AssetId) -> Option<SystemTime> {
        self.sidecar_mtimes.get(&id).copied().flatten()
    }

    pub fn set_sidecar_mtime(&mut self, id: AssetId, mtime: Option<SystemTime>) {
        if self.by_id.contains_key(&id) {
            self.sidecar_mtimes.insert(id, mtime);
        }
    }

    pub fn total(&self) -> usize {
        self.source_total
    }
}
