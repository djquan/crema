use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::SystemTime;

use crema_core::{Asset, AssetId, AssetMeta, Flag, KeywordPath, Metadata, Query, Rating, arrange};
use crema_io::FileStamp;
use crema_io::xmp::SidecarStamp;
use crema_library::{PhotoKey, Scanned};

/// One scanned asset and the sidecar mtime its metadata was read at (`None` when it had no
/// sidecar), so a later check can tell whether another app rewrote it.
#[derive(Clone, Debug)]
pub struct Arrival {
    pub scanned: Scanned,
    pub sidecar_mtime: Option<SystemTime>,
}

impl Arrival {
    /// The photo's file as it was read.
    pub fn file(&self) -> FileStamp {
        self.scanned.file
    }
}

#[derive(Debug)]
struct Files {
    primary: FileStamp,
    key: Option<PhotoKey>,
    companion: Option<FileStamp>,
}

impl From<&Scanned> for Files {
    fn from(scan: &Scanned) -> Self {
        Self {
            primary: scan.file,
            key: scan.key,
            companion: scan.companion,
        }
    }
}

/// Every asset of the open folder with its metadata, the ids the current query shows, in
/// order, and every keyword the folder's assets have.
#[derive(Debug, Default)]
pub struct Library {
    assets: Vec<Asset>,
    meta: Metadata,
    files: HashMap<AssetId, Files>,
    sidecars: HashMap<AssetId, Option<SidecarStamp>>,
    revisions: HashMap<AssetId, u64>,
    next_revision: u64,
    by_id: HashMap<AssetId, usize>,
    shown: Vec<AssetId>,
    position: HashMap<AssetId, usize>,
    /// How many assets have each keyword. Collecting them all again would take longer than
    /// the rest of a requery.
    keywords: BTreeMap<KeywordPath, usize>,
    /// The counted keywords of assets whose metadata was handed out to change since.
    touched: HashMap<AssetId, BTreeSet<KeywordPath>>,
    source_total: usize,
}

impl Library {
    /// A linked photo can have a different name outside every configured root.
    pub fn contains_file(&self, file: FileStamp) -> bool {
        let same = |f: FileStamp| (f.device, f.inode) == (file.device, file.inode);
        self.files
            .values()
            .any(|files| same(files.primary) || files.companion.is_some_and(same))
    }

    /// Adds or replaces assets. The shown list is stale until `requery`.
    pub fn add(&mut self, arrivals: impl IntoIterator<Item = Arrival>) {
        self.recount_touched();
        for Arrival { scanned, .. } in arrivals {
            let id = scanned.asset.id();
            self.revise(id);
            self.files.insert(id, Files::from(&scanned));
            count(&mut self.keywords, &scanned.meta.keywords);
            if let Some(old) = self.meta.insert(id, scanned.meta) {
                uncount(&mut self.keywords, &old.keywords);
            }
            self.sidecars.insert(id, scanned.sidecar);
            match self.by_id.get(&id) {
                Some(&i) => self.assets[i] = scanned.asset,
                None => {
                    self.by_id.insert(id, self.assets.len());
                    self.assets.push(scanned.asset);
                }
            }
        }
    }

    /// Updates file locations and stamps without changing ratings, keywords or edits.
    pub fn moved(&mut self, scanned: &Scanned) {
        let id = scanned.asset.id();
        if let Some(&at) = self.by_id.get(&id) {
            self.assets[at] = scanned.asset.clone();
            self.files.insert(id, Files::from(scanned));
            self.revise(id);
        }
        if let Some(meta) = self.meta.get_mut(&id) {
            (meta.modified, meta.size) = (scanned.meta.modified, scanned.meta.size);
        }
    }

    pub fn companion(&self, id: AssetId) -> Option<FileStamp> {
        self.files.get(&id)?.companion
    }

    pub fn photo_key(&self, id: AssetId) -> Option<PhotoKey> {
        self.files.get(&id)?.key
    }

    pub fn remove(&mut self, ids: &[AssetId]) {
        self.recount_touched();
        for id in ids {
            if let Some(old) = self.meta.remove(id) {
                uncount(&mut self.keywords, &old.keywords);
            }
            self.revisions.remove(id);
            self.files.remove(id);
            self.sidecars.remove(id);
        }
        let ids: HashSet<&AssetId> = ids.iter().collect();
        self.assets.retain(|a| !ids.contains(&a.id()));
        self.by_id = self
            .assets
            .iter()
            .enumerate()
            .map(|(i, a)| (a.id(), i))
            .collect();
    }

    /// Has `new` be where `old` was among the shown ones, until the next `requery`.
    pub fn take_place(&mut self, old: AssetId, new: AssetId) {
        if let Some(at) = self.position.remove(&old) {
            self.shown[at] = new;
            self.position.insert(new, at);
        }
    }

    /// Shows the assets `query` finds among those of the open source, which are the ones
    /// `belongs` accepts and, in a smart album, its `rules` find. The `held` ones are shown
    /// whatever any of these say.
    pub fn requery(
        &mut self,
        query: &Query,
        rules: Option<&Query>,
        belongs: impl Fn(&Asset) -> bool,
        held: &HashSet<AssetId>,
    ) {
        self.recount_touched();
        let needs_meta = query.filters_metadata() || rules.is_some_and(Query::filters_metadata);
        let rules = rules.map(Query::filter);
        let keep = query.filter();
        let mut found = 0;
        let shown: Vec<&Asset> = self
            .assets
            .iter()
            .filter(|asset| {
                let meta = if needs_meta {
                    self.meta.get(&asset.id())
                } else {
                    None
                };
                let in_source = belongs(asset) && rules.as_ref().is_none_or(|r| r(asset, meta));
                found += usize::from(in_source);
                in_source && keep(asset, meta) || held.contains(&asset.id())
            })
            .collect();
        self.shown = arrange(shown, &self.meta, query);
        self.source_total = found;
        self.position = self
            .shown
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
    }

    /// Every keyword of every asset, shown or not, as of the last `requery`.
    pub fn keywords(&self) -> impl Iterator<Item = &KeywordPath> {
        self.keywords.keys()
    }

    fn recount_touched(&mut self) {
        for (id, counted) in std::mem::take(&mut self.touched) {
            if let Some(meta) = self.meta.get(&id)
                && meta.keywords != counted
            {
                uncount(&mut self.keywords, &counted);
                count(&mut self.keywords, &meta.keywords);
            }
        }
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

    /// The file of the photo that is shown as `id`. Another one may have its name by now.
    pub fn file(&self, id: AssetId) -> Option<FileStamp> {
        Some(self.files.get(&id)?.primary)
    }

    pub fn set_tags(&mut self, id: AssetId, tags: (Rating, Flag)) {
        if let Some(meta) = self.meta.get_mut(&id) {
            (meta.rating, meta.flag) = tags;
            self.revise(id);
        }
    }

    pub fn meta_mut(&mut self, id: AssetId) -> Option<&mut AssetMeta> {
        if self.meta.contains_key(&id) {
            self.revise(id);
        }
        let meta = self.meta.get_mut(&id)?;
        self.touched
            .entry(id)
            .or_insert_with(|| meta.keywords.clone());
        Some(meta)
    }

    pub fn revision(&self, id: AssetId) -> Option<u64> {
        self.revisions.get(&id).copied()
    }

    fn revise(&mut self, id: AssetId) {
        self.next_revision += 1;
        self.revisions.insert(id, self.next_revision);
    }

    pub fn begin_recheck(&mut self, id: AssetId) -> u64 {
        self.revise(id);
        self.next_revision
    }

    #[cfg(test)]
    pub fn sidecar_mtime(&self, id: AssetId) -> Option<SystemTime> {
        self.sidecar_stamp(id).and_then(SidecarStamp::modified)
    }

    pub fn sidecar_stamp(&self, id: AssetId) -> Option<SidecarStamp> {
        self.sidecars.get(&id).copied().flatten()
    }

    pub fn set_sidecar_stamp(&mut self, id: AssetId, stamp: Option<SidecarStamp>) {
        if let Some(sidecar) = self.sidecars.get_mut(&id) {
            *sidecar = stamp;
        }
    }

    pub fn total(&self) -> usize {
        self.source_total
    }
}

fn count(counts: &mut BTreeMap<KeywordPath, usize>, keywords: &BTreeSet<KeywordPath>) {
    for keyword in keywords {
        match counts.get_mut(keyword) {
            Some(assets) => *assets += 1,
            None => {
                counts.insert(keyword.clone(), 1);
            }
        }
    }
}

fn uncount(counts: &mut BTreeMap<KeywordPath, usize>, keywords: &BTreeSet<KeywordPath>) {
    for keyword in keywords {
        if let Some(assets) = counts.get_mut(keyword) {
            *assets -= 1;
            if *assets == 0 {
                counts.remove(keyword);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crema_core::{EditParams, Flag, Rating, group_into_assets};

    use super::*;

    fn arrival(name: &str, keywords: &[&str]) -> Arrival {
        let path = PathBuf::from("/p").join(name);
        Arrival {
            scanned: Scanned {
                key: None,
                file: FileStamp {
                    modified: SystemTime::UNIX_EPOCH,
                    size: 0,
                    device: 0,
                    inode: 0,
                    changed: (0, 0),
                },
                companion: None,
                asset: group_into_assets([path]).remove(0),
                meta: AssetMeta {
                    rating: Rating::UNRATED,
                    flag: Flag::None,
                    keywords: keywords
                        .iter()
                        .map(|k| KeywordPath::parse(k).unwrap())
                        .collect(),
                    edits: EditParams::default(),
                    captured: None,
                    modified: SystemTime::UNIX_EPOCH,
                    size: 0,
                    camera: None,
                    exposure: None,
                },
                sidecar: None,
                metadata_readable: true,
                edits_lock: None,
            },
            sidecar_mtime: None,
        }
    }

    #[test]
    fn a_name_search_inside_a_smart_album_still_checks_its_keywords() {
        let mut library = Library::default();
        library.add([
            arrival("a.jpg", &["Cat"]),
            arrival("b.jpg", &["Dog"]),
            arrival("c.png", &["Cat"]),
        ]);
        let query = Query {
            name_contains: "JPG".into(),
            ..Query::default()
        };
        let rules = Query {
            keywords: [KeywordPath::parse("Cat").unwrap()].into(),
            ..Query::default()
        };
        let a = library.assets()[0].id();
        for (search, album) in [(&query, &rules), (&rules, &query)] {
            library.requery(search, Some(album), |_| true, &HashSet::new());
            assert_eq!(library.shown(), &[a]);
            assert_eq!(library.source_total, 2);
        }
    }

    #[test]
    fn a_keyword_is_known_for_as_long_as_an_asset_has_it() {
        let mut library = Library::default();
        let known = |library: &mut Library| -> Vec<String> {
            library.requery(&Query::default(), None, |_| true, &HashSet::new());
            library.keywords().map(ToString::to_string).collect()
        };
        library.add([
            arrival("a.jpg", &["Cat", "Dog"]),
            arrival("b.jpg", &["Dog"]),
        ]);
        assert_eq!(known(&mut library), ["Cat", "Dog"]);

        let (a, b) = (library.assets()[0].id(), library.assets()[1].id());
        library.meta_mut(a).unwrap().keywords.clear();
        library.meta_mut(a).unwrap().keywords = [KeywordPath::parse("Bird").unwrap()].into();
        assert_eq!(known(&mut library), ["Bird", "Dog"]);

        library.add([arrival("a.jpg", &["Fish"])]);
        assert_eq!(known(&mut library), ["Dog", "Fish"], "a rescan replaces it");

        library.meta_mut(b).unwrap().keywords.clear();
        library.remove(&[b]);
        assert_eq!(known(&mut library), ["Fish"]);
    }
}
