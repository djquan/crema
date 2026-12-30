use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
#[cfg(test)]
use std::time::SystemTime;

use crema_core::{Asset, AssetId, AssetMeta, Flag, KeywordPath, Query, QueryIndex, Rating};
use crema_io::FileStamp;
use crema_io::xmp::SidecarStamp;
use crema_library::{PhotoKey, Scanned};

#[derive(Clone, Debug)]
pub struct Recheck {
    pub id: AssetId,
    pub revision: u64,
    pub asset: Asset,
    /// The photo's file, as the library has it.
    pub file: FileStamp,
    /// The current or legacy sidecar as the library last saw it.
    pub known: Option<SidecarStamp>,
}

#[derive(Debug)]
struct Files {
    primary: FileStamp,
    key: Option<PhotoKey>,
    companion: Option<FileStamp>,
    sidecar: Option<SidecarStamp>,
    /// A newer scan or check supersedes an older replacement, even if nothing changed.
    checked: u64,
    /// Local changes also supersede metadata, but cannot cancel a file replacement.
    revision: u64,
}

impl Files {
    fn new(scan: &Scanned, revision: u64) -> Self {
        Self {
            primary: scan.file,
            key: scan.key,
            companion: scan.companion,
            sidecar: scan.sidecar,
            checked: revision,
            revision,
        }
    }
}

/// Every asset of the open folder with its metadata, the ids the current query shows, in
/// order, and every keyword the folder's assets have.
#[derive(Debug, Default)]
pub struct Library {
    index: QueryIndex,
    files: HashMap<AssetId, Files>,
    next_revision: u64,
    shown: Vec<AssetId>,
    before_removal: Option<HashMap<AssetId, usize>>,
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

    /// Whether a new scan changes the pixels of a photo already in the library.
    pub fn thumbnail_changed(&self, arrival: &Scanned) -> bool {
        let id = arrival.asset.id();
        let Some(old) = self.asset(id) else {
            return false;
        };
        old != &arrival.asset
            || self.file(id) != Some(arrival.file)
            || self.companion(id) != arrival.companion
            || self
                .meta(id)
                .is_some_and(|meta| meta.edits != arrival.meta.edits)
    }

    /// Adds or replaces assets. The shown list is stale until `requery`.
    pub fn add(&mut self, arrivals: impl IntoIterator<Item = Scanned>) {
        self.recount_touched();
        for scanned in arrivals {
            self.record_files(&scanned);
            count(&mut self.keywords, &scanned.meta.keywords);
            if let Some(old) = self.index.insert(scanned.asset, scanned.meta) {
                uncount(&mut self.keywords, &old.keywords);
            }
        }
    }

    /// Updates file locations and stamps without changing ratings, keywords or edits.
    pub fn moved(&mut self, scanned: &Scanned) {
        if self
            .index
            .moved(&scanned.asset, scanned.meta.modified, scanned.meta.size)
        {
            self.record_files(scanned);
        }
    }

    pub fn companion(&self, id: AssetId) -> Option<FileStamp> {
        self.files.get(&id)?.companion
    }

    pub fn photo_key(&self, id: AssetId) -> Option<PhotoKey> {
        self.files.get(&id)?.key
    }

    pub fn remove(&mut self, ids: &[AssetId]) {
        if ids.is_empty() {
            return;
        }
        self.keep_positions();
        self.recount_touched();
        for id in ids {
            if self.files.remove(id).is_some()
                && let Some(old) = self.index.meta(*id)
            {
                uncount(&mut self.keywords, &old.keywords);
            }
        }
        self.index.remove(ids);
    }

    // Selection and replacements still refer to the old grid until the next query.
    fn keep_positions(&mut self) -> &mut HashMap<AssetId, usize> {
        self.before_removal.get_or_insert_with(|| {
            self.shown
                .iter()
                .enumerate()
                .map(|(i, &id)| (id, i))
                .collect()
        })
    }

    /// Has `new` be where `old` was among the shown ones, until the next `requery`.
    pub fn take_place(&mut self, old: AssetId, new: AssetId) {
        let positions = self.keep_positions();
        if let Some(at) = positions.remove(&old) {
            positions.insert(new, at);
            self.shown[at] = new;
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
        unknown: &BTreeSet<AssetId>,
        held: &HashSet<AssetId>,
        edit_state: impl Fn(AssetId, bool) -> Option<bool>,
    ) {
        self.recount_touched();
        let (shown, total) = self
            .index
            .matching_with_edits(query, rules, belongs, unknown, held, edit_state);
        self.source_total = total;
        self.shown = shown;
        self.before_removal = None;
    }

    /// Every keyword of every asset, shown or not, as of the last `requery`.
    pub fn keywords(&self) -> impl Iterator<Item = &KeywordPath> {
        self.keywords.keys()
    }

    fn recount_touched(&mut self) {
        for (id, counted) in std::mem::take(&mut self.touched) {
            if let Some(meta) = self.index.meta(id)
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
        match &self.before_removal {
            Some(positions) => positions.get(&id).copied(),
            None => self.index.position(id),
        }
    }

    pub fn asset(&self, id: AssetId) -> Option<&Asset> {
        self.index.asset(id)
    }

    pub fn assets(&self) -> &[Asset] {
        self.index.assets()
    }

    pub fn meta(&self, id: AssetId) -> Option<&AssetMeta> {
        self.index.meta(id)
    }

    /// The file of the photo that is shown as `id`. Another one may have its name by now.
    pub fn file(&self, id: AssetId) -> Option<FileStamp> {
        Some(self.files.get(&id)?.primary)
    }

    pub fn set_tags(&mut self, id: AssetId, tags: (Rating, Flag)) {
        if self.index.set_tags(id, tags) {
            self.revise(id);
        }
    }

    pub fn meta_mut(&mut self, id: AssetId) -> Option<&mut AssetMeta> {
        if self.index.meta(id).is_some() {
            self.revise(id);
        }
        let meta = self.index.meta_mut(id)?;
        self.touched
            .entry(id)
            .or_insert_with(|| meta.keywords.clone());
        Some(meta)
    }

    pub fn revision(&self, id: AssetId) -> Option<u64> {
        Some(self.files.get(&id)?.revision)
    }

    fn record_files(&mut self, scan: &Scanned) {
        self.next_revision += 1;
        self.files
            .insert(scan.asset.id(), Files::new(scan, self.next_revision));
    }

    fn revise(&mut self, id: AssetId) {
        self.next_revision += 1;
        self.files.get_mut(&id).unwrap().revision = self.next_revision;
    }

    /// Reserve the revision when asking, even if the check later finds no changes.
    pub fn begin_recheck(&mut self, id: AssetId) -> Option<Recheck> {
        let asset = self.asset(id)?.clone();
        let files = self.files.get_mut(&id)?;
        self.next_revision += 1;
        files.checked = self.next_revision;
        files.revision = self.next_revision;
        Some(Recheck {
            id,
            revision: files.revision,
            asset,
            file: files.primary,
            known: files.sidecar,
        })
    }

    pub fn accepts_replacement(&self, id: AssetId, revision: u64) -> bool {
        self.files
            .get(&id)
            .is_some_and(|files| revision == files.checked)
    }

    #[cfg(test)]
    pub fn sidecar_mtime(&self, id: AssetId) -> Option<SystemTime> {
        self.files.get(&id)?.sidecar?.modified()
    }

    pub fn set_sidecar_stamp(&mut self, id: AssetId, stamp: Option<SidecarStamp>) {
        if let Some(files) = self.files.get_mut(&id) {
            files.sidecar = stamp;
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

    fn arrival(name: &str, keywords: &[&str]) -> Scanned {
        let path = PathBuf::from("/p").join(name);
        Scanned {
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
            library.requery(
                search,
                Some(album),
                |_| true,
                &BTreeSet::new(),
                &HashSet::new(),
                |_, edited| Some(edited),
            );
            assert_eq!(library.shown(), &[a]);
            assert_eq!(library.source_total, 2);
        }
    }

    #[test]
    fn removing_the_same_photo_twice_keeps_a_keyword_on_another_photo() {
        let mut library = Library::default();
        library.add([arrival("a.jpg", &["Dog"]), arrival("b.jpg", &["Dog"])]);
        let a = library.assets()[0].id();
        library.remove(&[a, a]);
        library.requery(
            &Query::default(),
            None,
            |_| true,
            &BTreeSet::new(),
            &HashSet::new(),
            |_, edited| Some(edited),
        );
        assert_eq!(library.shown().len(), 1);
        assert_eq!(library.keywords().next().unwrap().to_string(), "Dog");
    }

    #[test]
    fn a_keyword_is_known_for_as_long_as_an_asset_has_it() {
        let mut library = Library::default();
        let known = |library: &mut Library| -> Vec<String> {
            library.requery(
                &Query::default(),
                None,
                |_| true,
                &BTreeSet::new(),
                &HashSet::new(),
                |_, edited| Some(edited),
            );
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

    #[test]
    fn replacements_keep_the_old_grid_positions_until_the_new_query() {
        let mut library = Library::default();
        let photos = ["d.jpg", "a.jpg", "c.jpg", "b.jpg"].map(|name| arrival(name, &[]));
        let [d, a, c, b] = photos.each_ref().map(|photo| photo.asset.id());
        library.add(photos);
        let query = |library: &mut Library| {
            library.requery(
                &Query::default(),
                None,
                |_| true,
                &BTreeSet::new(),
                &HashSet::new(),
                |_, edited| Some(edited),
            )
        };
        query(&mut library);
        assert_eq!(library.shown(), &[a, b, c, d]);
        library.remove(&[a, a]);
        library.remove(&[c]);
        assert_eq!(library.position(a), Some(0));
        assert_eq!(library.position(c), Some(2));
        let replacement = arrival("e.jpg", &["new"]);
        let e = replacement.asset.id();
        library.add([replacement]);
        library.take_place(c, e);
        assert_eq!(library.shown(), &[a, b, e, d]);
        assert_eq!(library.position(e), Some(2));
        assert_eq!(library.position(c), None);
        assert_eq!(library.position(d), Some(3));
        query(&mut library);
        assert_eq!(library.shown(), &[b, d, e]);
        assert_eq!(library.position(a), None);
        for (at, id) in [b, d, e].into_iter().enumerate() {
            assert_eq!(library.position(id), Some(at));
        }
    }
}
