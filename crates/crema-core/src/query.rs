use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::ops::Range;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

mod index;
pub use index::QueryIndex;

use crate::{
    Asset, AssetId, AssetMeta, CaptureTime, File, Flag, Format, KeywordPath, Metadata, Rating,
};

/// The grid and smart albums use the same star criteria.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RatingFilter {
    Unrated,
    AtLeast(Rating),
    Exactly(Rating),
}

impl Default for RatingFilter {
    fn default() -> RatingFilter {
        RatingFilter::AtLeast(Rating::UNRATED)
    }
}

impl RatingFilter {
    /// Whether a star change leaves a photo in this filter.
    pub fn matches(self, rating: Rating) -> bool {
        match self {
            RatingFilter::Unrated => rating == Rating::UNRATED,
            RatingFilter::AtLeast(min) => rating >= min,
            RatingFilter::Exactly(wanted) => rating == wanted,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    #[default]
    Name,
    Captured,
    Modified,
    Rating,
    /// Size of the primary file, in bytes. A pair uses its RAW file.
    FileSize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Ascending,
    Descending,
}

impl Direction {
    fn apply(self, ordering: Ordering) -> Ordering {
        match self {
            Direction::Ascending => ordering,
            Direction::Descending => ordering.reverse(),
        }
    }
}

/// The type of one grid cell, with a paired RAW and JPEG kept together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhotoType {
    Raw,
    RawJpeg,
    Jpeg,
    Heic,
    Png,
    Tiff,
}

impl PhotoType {
    fn of(asset: &Asset) -> Self {
        let Asset::Single { file, .. } = asset else {
            return Self::RawJpeg;
        };
        match file.format() {
            Format::Raw(_) => Self::Raw,
            Format::Jpeg => Self::Jpeg,
            Format::Heic => Self::Heic,
            Format::Png => Self::Png,
            Format::Tiff => Self::Tiff,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Query {
    pub rating: RatingFilter,
    /// `None` keeps every flag state.
    pub flag: Option<Flag>,
    pub file_type: Option<PhotoType>,
    /// Whether the photo has active edits, as shown by the pencil on its thumbnail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited: Option<bool>,
    /// Matches anywhere in a file name, ignoring case. Empty keeps everything.
    #[serde(alias = "name_prefix")]
    pub name_contains: String,
    /// Matches the start of a file name, ignoring case. Empty keeps everything. Only
    /// smart albums ask for it, and they keep it among their own rules.
    #[serde(skip)]
    pub name_prefix: String,
    /// Keeps assets that have every one of these keywords or a keyword below it. Empty
    /// keeps everything.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub keywords: BTreeSet<KeywordPath>,
    pub sort: SortKey,
    pub dir: Direction,
}

impl Query {
    /// Whether sidecar data can change which files the filter accepts.
    pub fn filters_metadata(&self) -> bool {
        self.filters_marks() || self.edited.is_some()
    }

    fn filters_marks(&self) -> bool {
        self.rating != RatingFilter::default() || self.flag.is_some() || !self.keywords.is_empty()
    }

    /// A test of whether an asset passes the filters. One with no metadata counts as
    /// unrated, unflagged and without keywords. Its edit status is unknown.
    pub fn filter(&self) -> impl Fn(&Asset, Option<&AssetMeta>) -> bool {
        let filter = self.prepare();
        move |asset, meta| {
            let marks = meta.map(Marks::new).unwrap_or_default();
            let edited = self
                .edited
                .and_then(|_| meta.map(|m| m.edits.any_enabled()));
            filter.accepts(asset, meta, marks, edited)
                && (!filter.uses_names()
                    || asset
                        .files()
                        .any(|file| filter.name(&file.name().to_string_lossy().to_lowercase())))
        }
    }

    fn prepare(&self) -> Filter<'_> {
        Filter {
            query: self,
            part: self.name_contains.to_lowercase(),
            prefix: self.name_prefix.to_lowercase(),
        }
    }
}

/// A compact copy of the metadata used on each pass over the grid.
#[derive(Debug, Default, Clone, Copy)]
struct Marks {
    rating: Rating,
    flag: Flag,
    has_keywords: bool,
}

impl Marks {
    fn new(meta: &AssetMeta) -> Self {
        Self {
            rating: meta.rating,
            flag: meta.flag,
            has_keywords: !meta.keywords.is_empty(),
        }
    }
}

struct Filter<'a> {
    query: &'a Query,
    part: String,
    prefix: String,
}

impl Filter<'_> {
    fn uses_names(&self) -> bool {
        !self.part.is_empty() || !self.prefix.is_empty()
    }

    fn name(&self, name: &str) -> bool {
        name.contains(&self.part) && name.starts_with(&self.prefix)
    }

    fn accepts(
        &self,
        asset: &Asset,
        meta: Option<&AssetMeta>,
        marks: Marks,
        edited: Option<bool>,
    ) -> bool {
        self.query
            .file_type
            .is_none_or(|kind| PhotoType::of(asset) == kind)
            && self
                .query
                .edited
                .is_none_or(|wanted| edited == Some(wanted))
            && self.query.rating.matches(marks.rating)
            && self.query.flag.is_none_or(|wanted| wanted == marks.flag)
            && self.query.keywords.iter().all(|wanted| {
                marks.has_keywords
                    && meta.is_some_and(|m| m.keywords.iter().any(|k| k.is_within(wanted)))
            })
    }
}

/// Store sort keys together so ASCII camera names need no allocation of their own.
fn append_name(names: &mut String, file: &File) -> Range<usize> {
    let start = names.len();
    let name = file.name().to_string_lossy();
    if name.is_ascii() {
        names.push_str(&name);
        names[start..].make_ascii_lowercase();
    } else {
        names.push_str(&name.to_lowercase());
    }
    start..names.len()
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SortValue {
    Captured(CaptureTime),
    Modified(SystemTime),
    Rating(Rating),
    FileSize(u64),
}

impl SortKey {
    fn value(self, meta: Option<&AssetMeta>) -> Option<SortValue> {
        match self {
            SortKey::Name => None,
            SortKey::Captured => meta.and_then(|m| m.captured).map(SortValue::Captured),
            SortKey::Rating => Some(SortValue::Rating(
                meta.map_or(Rating::UNRATED, |m| m.rating),
            )),
            SortKey::Modified => meta.map(|m| SortValue::Modified(m.modified)),
            SortKey::FileSize => meta.map(|m| SortValue::FileSize(m.size)),
        }
    }
}

#[derive(Debug)]
struct Row {
    id: AssetId,
    slot: usize,
    name: Range<usize>,
    companion_end: usize,
    value: Option<SortValue>,
}

impl Row {
    fn new(slot: usize, photo: &Asset, names: &mut String, value: Option<SortValue>) -> Self {
        let name = append_name(names, photo.primary());
        if let Asset::Pair { jpeg, .. } = photo {
            append_name(names, jpeg);
        }
        Self {
            id: photo.id(),
            slot,
            name,
            companion_end: names.len(),
            value,
        }
    }

    fn matches(
        &self,
        asset: &Asset,
        names: &str,
        filter: &Filter<'_>,
        meta: Option<&AssetMeta>,
        marks: Marks,
        edited: Option<bool>,
    ) -> bool {
        filter.accepts(asset, meta, marks, edited)
            && (!filter.uses_names()
                || filter.name(&names[self.name.clone()])
                || self.companion_end > self.name.end
                    && filter.name(&names[self.name.end..self.companion_end]))
    }
}

#[derive(Debug, Default)]
enum ChangedKeys {
    #[default]
    None,
    One(usize),
    Many(Vec<bool>),
}

#[derive(Debug, Default)]
struct Order {
    rows: Vec<Row>,
    changed: ChangedKeys,
    names: String,
    sort: SortKey,
    dir: Direction,
}

impl Order {
    fn mark_changed(&mut self, slot: usize) {
        if slot >= self.rows.len() {
            return;
        }
        match &mut self.changed {
            ChangedKeys::None => self.changed = ChangedKeys::One(slot),
            ChangedKeys::One(old) if *old != slot => {
                let mut dirty = vec![false; self.rows.len()];
                dirty[*old] = true;
                dirty[slot] = true;
                self.changed = ChangedKeys::Many(dirty);
            }
            ChangedKeys::One(_) => {}
            ChangedKeys::Many(dirty) => dirty[slot] = true,
        }
    }

    /// Keep the unchanged rows in their sorted run. A large batch is cheaper to
    /// refresh in place than to copy into a second list.
    fn refresh_batch<'a>(
        &mut self,
        dirty: &[bool],
        meta: impl Fn(usize) -> Option<&'a AssetMeta>,
    ) -> bool {
        let refresh = |row: &mut Row| {
            if !dirty[row.slot] {
                return false;
            }
            let value = self.sort.value(meta(row.slot));
            let moved = row.value != value;
            row.value = value;
            moved
        };
        let count = dirty.iter().filter(|&&changed| changed).count();
        if count > dirty.len() / 2 {
            let mut changed = false;
            for row in &mut self.rows {
                changed |= refresh(row);
            }
            return changed;
        }
        let mut moved = Vec::with_capacity(count);
        moved.extend(self.rows.extract_if(.., refresh));
        if moved.is_empty() {
            return false;
        }
        self.rows.extend(moved);
        true
    }

    /// Reuse file names across sort changes. New arrivals always follow existing slots.
    fn update<'a>(
        &mut self,
        count: usize,
        asset: impl Fn(usize) -> &'a Asset,
        meta: impl Fn(usize) -> Option<&'a AssetMeta>,
        query: &Query,
    ) {
        let changed = std::mem::take(&mut self.changed);
        let refresh_all = self.sort != query.sort;
        let reorder = refresh_all || self.dir != query.dir || self.rows.len() != count;
        if !reorder && matches!(changed, ChangedKeys::None) {
            return;
        }
        self.sort = query.sort;
        self.dir = query.dir;
        if refresh_all {
            for row in &mut self.rows {
                row.value = self.sort.value(meta(row.slot));
            }
        } else if let ChangedKeys::Many(dirty) = &changed {
            let moved = self.refresh_batch(dirty, &meta);
            if !moved && !reorder {
                return;
            }
        }
        self.rows.extend((self.rows.len()..count).map(|slot| {
            Row::new(
                slot,
                asset(slot),
                &mut self.names,
                self.sort.value(meta(slot)),
            )
        }));
        let name_dir = if self.sort == SortKey::Name {
            self.dir
        } else {
            Direction::Ascending
        };
        let names = &self.names;
        let compare = |a: &Row, b: &Row| {
            dated(a.value.as_ref(), b.value.as_ref(), self.dir)
                .then_with(|| name_dir.apply(names[a.name.clone()].cmp(&names[b.name.clone()])))
                .then_with(|| {
                    asset(a.slot)
                        .primary()
                        .path()
                        .cmp(asset(b.slot).primary().path())
                })
        };
        // Moving one row preserves the order of the rest. New arrivals and batches
        // instead share one sort after all their keys have been updated.
        if let ChangedKeys::One(slot) = changed
            && !refresh_all
        {
            let at = self
                .rows
                .iter()
                .position(|row| row.slot == slot)
                .expect("the changed slot was indexed");
            let value = query.sort.value(meta(slot));
            if !reorder && self.rows[at].value == value {
                return;
            }
            self.rows[at].value = value;
            if !reorder {
                let row = self.rows.remove(at);
                let to = self
                    .rows
                    .partition_point(|other| compare(other, &row).is_lt());
                self.rows.insert(to, row);
                return;
            }
        }
        self.rows.sort_by(compare);
    }
}

/// Filters and sorts `assets`. An asset with no entry in `metadata` is undated.
pub fn select<'a>(
    assets: impl IntoIterator<Item = &'a Asset>,
    metadata: &Metadata,
    query: &Query,
) -> Vec<AssetId> {
    let filter_data = query.filters_metadata().then_some(metadata);
    let keep = query.filter();
    let kept = assets
        .into_iter()
        .filter(|asset| keep(asset, filter_data.and_then(|data| data.get(&asset.id()))));
    arrange(kept, metadata, query)
}

/// Sorts `assets` as `query` asks, whatever its filters say. Undated assets sort last in
/// either direction. Ties fall back to name, then path, both ascending, so the order is
/// total.
pub fn arrange<'a>(
    assets: impl IntoIterator<Item = &'a Asset>,
    metadata: &Metadata,
    query: &Query,
) -> Vec<AssetId> {
    let assets: Vec<_> = assets.into_iter().collect();
    let sort_data = (query.sort != SortKey::Name).then_some(metadata);
    let mut order = Order::default();
    order.update(
        assets.len(),
        |i| assets[i],
        |i| sort_data.and_then(|data| data.get(&assets[i].id())),
        query,
    );
    order.rows.into_iter().map(|row| row.id).collect()
}

fn dated<T: Ord>(a: Option<T>, b: Option<T>, dir: Direction) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => dir.apply(a.cmp(&b)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::{CaptureTime, EditParams, SidecarName};

    struct Library {
        assets: Vec<Asset>,
        metadata: Metadata,
    }

    impl Library {
        fn new() -> Library {
            Library {
                assets: Vec::new(),
                metadata: Metadata::new(),
            }
        }

        fn add(&mut self, asset: Asset, meta: Option<AssetMeta>) {
            if let Some(meta) = meta {
                self.metadata.insert(asset.id(), meta);
            }
            self.assets.push(asset);
        }

        fn names(&self, query: &Query) -> Vec<String> {
            select(&self.assets, &self.metadata, query)
                .into_iter()
                .map(|id| {
                    let asset = self.assets.iter().find(|a| a.id() == id).unwrap();
                    asset.primary().name().to_string_lossy().into_owned()
                })
                .collect()
        }
    }

    fn single(name: &str) -> Asset {
        Asset::Single {
            file: File::new(PathBuf::from("/p").join(name)).unwrap(),
            sidecar: SidecarName::Stem,
        }
    }

    fn meta(stars: u8, flag: Flag) -> AssetMeta {
        AssetMeta {
            rating: Rating::new(stars).unwrap(),
            flag,
            keywords: BTreeSet::new(),
            edits: EditParams::default(),
            captured: None,
            modified: SystemTime::UNIX_EPOCH,
            size: 0,
            camera: None,
            exposure: None,
        }
    }

    fn rated_library() -> Library {
        let mut library = Library::new();
        for (name, stars, flag) in [
            ("A0.jpg", 0, Flag::None),
            ("A1.jpg", 1, Flag::None),
            ("A2.jpg", 2, Flag::Picked),
            ("A3.jpg", 3, Flag::None),
            ("A4.jpg", 4, Flag::Rejected),
            ("A5.jpg", 5, Flag::Picked),
            ("R0.jpg", 0, Flag::Rejected),
        ] {
            library.add(single(name), Some(meta(stars, flag)));
        }
        library.add(single("N.jpg"), None);
        library
    }

    fn at_least(stars: u8) -> RatingFilter {
        RatingFilter::AtLeast(Rating::new(stars).unwrap())
    }

    #[test]
    fn the_edit_filter_follows_the_thumbnail_badge_and_skips_unknown_edits() {
        let mut library = Library::new();
        let mut pending = meta(4, Flag::Picked);
        pending.edits.tone.params.exposure_ev = 0.5;
        library.add(single("disabled.jpg"), Some(pending.clone()));
        pending.edits.tone.enabled = true;
        library.add(single("exposed.jpg"), Some(pending));
        let mut manual = meta(0, Flag::None);
        manual.edits.lens.enabled = false;
        library.add(single("lens-off.jpg"), Some(manual));
        library.add(single("plain.jpg"), Some(meta(0, Flag::None)));
        library.add(single("unknown.jpg"), None);
        let mut query = Query {
            edited: Some(true),
            ..Query::default()
        };
        assert_eq!(library.names(&query), ["exposed.jpg", "lens-off.jpg"]);
        query.edited = Some(false);
        assert_eq!(library.names(&query), ["disabled.jpg", "plain.jpg"]);
        query.rating = at_least(4);
        assert_eq!(library.names(&query), ["disabled.jpg"]);
    }

    #[test]
    fn smart_albums_track_marks_across_edits_replacements_and_removals() {
        let mut index = QueryIndex::default();
        let (a, b) = (single("a.jpg"), single("b.jpg"));
        let (one, two) = (a.id(), b.id());
        index.insert(a, meta(0, Flag::None));
        index.insert(b.clone(), meta(4, Flag::Picked));
        let rules = Query {
            flag: Some(Flag::Picked),
            rating: at_least(4),
            ..Query::default()
        };
        let query = Query {
            keywords: [path("Travel")].into(),
            ..Query::default()
        };
        let results = |index: &mut QueryIndex| {
            index.matching(
                &query,
                Some(&rules),
                |_| true,
                &BTreeSet::new(),
                &HashSet::new(),
            )
        };
        assert_eq!(results(&mut index), (vec![], 1));
        index
            .meta_mut(two)
            .unwrap()
            .keywords
            .insert(path("Travel > Rome"));
        assert_eq!(results(&mut index), (vec![two], 1));
        index.set_tags(one, (Rating::MAX, Flag::Picked));
        assert_eq!(results(&mut index), (vec![two], 2));
        index.remove(&[one]);
        assert_eq!(results(&mut index), (vec![two], 1));
        index.set_tags(two, (Rating::MAX, Flag::None));
        assert_eq!(results(&mut index), (vec![], 0));
        index.insert(b, meta(5, Flag::Picked));
        assert_eq!(results(&mut index), (vec![], 1));
    }

    #[test]
    fn edit_status_follows_changes_replacements_and_compacted_slots() {
        let mut index = QueryIndex::default();
        let (a, b) = (single("a.jpg"), single("b.jpg"));
        let (one, two) = (a.id(), b.id());
        let mut edited = meta(0, Flag::None);
        edited.edits.black_white.enabled = true;
        index.insert(a, meta(0, Flag::None));
        let query = Query {
            edited: Some(true),
            ..Query::default()
        };
        let matches = |index: &mut QueryIndex| {
            index
                .matching(&query, None, |_| true, &BTreeSet::new(), &HashSet::new())
                .0
        };
        assert!(matches(&mut index).is_empty());
        index.insert(b.clone(), edited.clone());
        assert_eq!(matches(&mut index), [two]);
        index.meta_mut(one).unwrap().edits.lens.enabled = false;
        assert_eq!(matches(&mut index), [one, two]);
        index.insert(b.clone(), meta(0, Flag::None));
        assert_eq!(matches(&mut index), [one]);
        index.remove(&[one]);
        assert!(matches(&mut index).is_empty());
        index.insert(b, edited);
        assert_eq!(matches(&mut index), [two]);
    }

    #[test]
    fn a_protected_edit_does_not_hide_a_readable_rating_from_a_smart_album() {
        let mut index = QueryIndex::default();
        let (a, b) = (single("a.jpg"), single("b.jpg"));
        let (one, two) = (a.id(), b.id());
        index.insert(a, meta(3, Flag::None));
        index.insert(b, meta(3, Flag::None));
        let rated = Query {
            rating: at_least(3),
            ..Query::default()
        };
        let unedited = Query {
            edited: Some(false),
            ..Query::default()
        };
        let mut matches = |query: &Query, rules: &Query| {
            index.matching_with_edits(
                query,
                Some(rules),
                |_| true,
                &BTreeSet::new(),
                &HashSet::new(),
                |id, edited| (id != one).then_some(edited),
            )
        };
        assert_eq!(matches(&unedited, &rated), (vec![two], 2));
        assert_eq!(matches(&rated, &unedited), (vec![two], 1));
        assert_eq!(matches(&rated, &rated), (vec![one, two], 2));
    }

    #[test]
    fn every_filter_menu_item() {
        let library = rated_library();
        let all = [
            "A0.jpg", "A1.jpg", "A2.jpg", "A3.jpg", "A4.jpg", "A5.jpg", "N.jpg", "R0.jpg",
        ];
        let cases: [(&str, RatingFilter, Option<Flag>, &[&str]); 9] = [
            (
                "Unrated",
                RatingFilter::Unrated,
                None,
                &["A0.jpg", "N.jpg", "R0.jpg"],
            ),
            ("Unrated or Better", at_least(0), None, &all),
            (
                "★ or Better",
                at_least(1),
                None,
                &["A1.jpg", "A2.jpg", "A3.jpg", "A4.jpg", "A5.jpg"],
            ),
            (
                "★★ or Better",
                at_least(2),
                None,
                &["A2.jpg", "A3.jpg", "A4.jpg", "A5.jpg"],
            ),
            (
                "★★★ or Better",
                at_least(3),
                None,
                &["A3.jpg", "A4.jpg", "A5.jpg"],
            ),
            ("★★★★ or Better", at_least(4), None, &["A4.jpg", "A5.jpg"]),
            ("★★★★★", at_least(5), None, &["A5.jpg"]),
            (
                "Flagged",
                at_least(0),
                Some(Flag::Picked),
                &["A2.jpg", "A5.jpg"],
            ),
            (
                "Rejected",
                at_least(0),
                Some(Flag::Rejected),
                &["A4.jpg", "R0.jpg"],
            ),
        ];
        for (label, rating, flag, expected) in cases {
            let query = Query {
                rating,
                flag,
                ..Query::default()
            };
            assert_eq!(library.names(&query), expected, "{label}");
        }
    }

    #[test]
    fn default_query_keeps_everything_sorted_by_name() {
        let library = rated_library();
        assert_eq!(
            library.names(&Query::default()),
            [
                "A0.jpg", "A1.jpg", "A2.jpg", "A3.jpg", "A4.jpg", "A5.jpg", "N.jpg", "R0.jpg"
            ]
        );
    }

    #[test]
    fn unflagged_filter_includes_assets_without_metadata() {
        let library = rated_library();
        let query = Query {
            flag: Some(Flag::None),
            ..Query::default()
        };
        assert_eq!(
            library.names(&query),
            ["A0.jpg", "A1.jpg", "A3.jpg", "N.jpg"]
        );
    }

    #[test]
    fn rating_and_flag_filters_combine() {
        let library = rated_library();
        let query = Query {
            rating: at_least(3),
            flag: Some(Flag::Picked),
            ..Query::default()
        };
        assert_eq!(library.names(&query), ["A5.jpg"]);
        let query = Query {
            rating: RatingFilter::Unrated,
            flag: Some(Flag::Rejected),
            ..Query::default()
        };
        assert_eq!(library.names(&query), ["R0.jpg"]);
    }

    #[test]
    fn name_prefix_matches_the_start_ignoring_case() {
        let mut library = Library::new();
        for name in ["IMG_1234.jpg", "img_2000.ORF", "P1234.jpg", "XIMG.jpg"] {
            library.add(single(name), None);
        }
        let by_prefix = |prefix: &str| {
            library.names(&Query {
                name_prefix: prefix.to_string(),
                ..Query::default()
            })
        };
        assert_eq!(by_prefix("IMG"), ["IMG_1234.jpg", "img_2000.ORF"]);
        assert_eq!(by_prefix("img"), ["IMG_1234.jpg", "img_2000.ORF"]);
        assert_eq!(by_prefix("Img_2"), ["img_2000.ORF"]);
        assert!(
            by_prefix("1234").is_empty(),
            "matches the start, not a substring"
        );
        assert!(by_prefix("IMG_1234.jpgx").is_empty());
        assert_eq!(by_prefix("").len(), 4);
    }

    #[test]
    fn a_name_search_matches_anywhere_ignoring_case() {
        let mut library = Library::new();
        for name in ["DSC00294.ARW", "dsc_2940.jpg", "IMG_1.jpg"] {
            library.add(single(name), None);
        }
        let by_name = |part: &str| {
            library.names(&Query {
                name_contains: part.to_string(),
                ..Query::default()
            })
        };
        assert_eq!(by_name("294"), ["DSC00294.ARW", "dsc_2940.jpg"]);
        assert_eq!(by_name("dSc"), ["DSC00294.ARW", "dsc_2940.jpg"]);
        assert_eq!(by_name(".jpg"), ["dsc_2940.jpg", "IMG_1.jpg"]);
        assert!(by_name("295").is_empty());
        assert_eq!(by_name("").len(), 3);
    }

    #[test]
    fn a_search_saved_as_a_prefix_loads_as_a_search() {
        let query: Query = toml::from_str("name_prefix = \"P90\"").unwrap();
        assert_eq!(query.name_contains, "P90");
        assert_eq!(query.name_prefix, "");
    }

    #[test]
    fn file_types_match_whole_photos_and_keep_pairs_separate() {
        let mut library = Library::new();
        let singles = [
            ("A.DNG", PhotoType::Raw),
            ("B.JPEG", PhotoType::Jpeg),
            ("C.heic", PhotoType::Heic),
            ("D.PNG", PhotoType::Png),
            ("E.tif", PhotoType::Tiff),
        ];
        for (name, _) in singles {
            library.add(single(name), None);
        }
        library.add(
            Asset::Pair {
                raw: File::new(PathBuf::from("/p/F.ORF")).unwrap(),
                jpeg: File::new(PathBuf::from("/p/F.JPG")).unwrap(),
                sidecar: SidecarName::Stem,
            },
            None,
        );
        for (name, kind) in singles.into_iter().chain([("F.ORF", PhotoType::RawJpeg)]) {
            let query = Query {
                file_type: Some(kind),
                ..Query::default()
            };
            assert!(!query.filters_metadata());
            assert_eq!(library.names(&query), [name]);
        }
        let query = Query {
            file_type: Some(PhotoType::RawJpeg),
            name_contains: ".jpg".into(),
            ..Query::default()
        };
        assert_eq!(library.names(&query), ["F.ORF"]);
        assert_eq!(library.names(&Query::default()).len(), 6);
    }

    #[test]
    fn name_prefix_matches_either_file_of_a_pair() {
        let mut library = Library::new();
        let pair = Asset::Pair {
            raw: File::new(PathBuf::from("/p/X.ORF")).unwrap(),
            jpeg: File::new(PathBuf::from("/p/X.jpg")).unwrap(),
            sidecar: SidecarName::Stem,
        };
        library.add(pair, None);
        for prefix in ["x", "X.O", "x.j", "X.JPG"] {
            let query = Query {
                name_prefix: prefix.to_string(),
                ..Query::default()
            };
            assert_eq!(library.names(&query), ["X.ORF"], "{prefix}");
        }
        let query = Query {
            name_prefix: "X.t".to_string(),
            ..Query::default()
        };
        assert!(library.names(&query).is_empty());
    }

    #[test]
    fn searching_a_pair_never_matches_across_the_end_of_a_file_name() {
        let mut index = QueryIndex::default();
        let pair = Asset::Pair {
            raw: File::new("/p/Café.ORF".into()).unwrap(),
            jpeg: File::new("/p/CAFÉ.jpg".into()).unwrap(),
            sidecar: SidecarName::Stem,
        };
        let id = pair.id();
        index.insert(pair, meta(2, Flag::Picked));
        let mut search = |part: &str, prefix: &str| {
            let query = Query {
                name_contains: part.into(),
                name_prefix: prefix.into(),
                ..Query::default()
            };
            index
                .matching(&query, None, |_| true, &BTreeSet::new(), &HashSet::new())
                .0
        };
        assert_eq!(search("É.J", "ca"), [id]);
        assert_eq!(search(".ORF", "CAFÉ"), [id]);
        assert!(search("orfca", "").is_empty());
        assert!(search(".jpg", "café.o").is_empty());
    }

    #[test]
    fn search_follows_arrivals_renames_replacements_and_removals() {
        let mut index = QueryIndex::default();
        let query = Query::default();
        let shown = |index: &mut QueryIndex| {
            index
                .matching(&query, None, |_| true, &BTreeSet::new(), &HashSet::new())
                .0
        };
        let a = single("a.jpg");
        let b = single("b.jpg");
        let (one, two) = (a.id(), b.id());
        index.insert(b, meta(0, Flag::None));
        assert_eq!(shown(&mut index), [two]);
        index.insert(a, meta(5, Flag::Picked));
        assert_eq!(shown(&mut index), [one, two]);
        assert!(index.moved(&single("z.jpg").known_as(one), SystemTime::UNIX_EPOCH, 70));
        assert_eq!(shown(&mut index), [two, one]);
        assert_eq!(index.meta(one).unwrap().rating, Rating::MAX);
        index.insert(single("c.png").known_as(two), meta(3, Flag::None));
        let old = Query {
            name_contains: "b.jpg".into(),
            ..Query::default()
        };
        assert!(
            index
                .matching(&old, None, |_| true, &BTreeSet::new(), &HashSet::new())
                .0
                .is_empty()
        );
        index.remove(&[two]);
        let d = single("d.jpg");
        let third = d.id();
        index.insert(d, meta(0, Flag::None));
        assert_eq!(shown(&mut index), [third, one]);
        assert!(index.asset(two).is_none() && index.meta(two).is_none());
    }

    #[test]
    fn refreshed_dates_and_flags_change_the_order_and_album_count() {
        let mut index = QueryIndex::default();
        let (a, b) = (single("a.jpg"), single("b.jpg"));
        let (one, two) = (a.id(), b.id());
        index.insert(a, meta(0, Flag::None));
        index.insert(b, meta(0, Flag::Picked));
        let mut query = Query {
            sort: SortKey::Captured,
            ..Query::default()
        };
        let matching = |index: &mut QueryIndex, query: &Query| {
            index
                .matching(query, None, |_| true, &BTreeSet::new(), &HashSet::new())
                .0
        };
        assert_eq!(matching(&mut index, &query), [one, two]);
        index.meta_mut(two).unwrap().captured = time(1);
        assert_eq!(matching(&mut index, &query), [two, one]);
        query.sort = SortKey::Modified;
        assert_eq!(matching(&mut index, &query), [one, two]);
        index.meta_mut(one).unwrap().modified += Duration::from_secs(1);
        assert_eq!(matching(&mut index, &query), [two, one]);
        query.dir = Direction::Descending;
        assert_eq!(matching(&mut index, &query), [one, two]);
        let rules = Query {
            flag: Some(Flag::Picked),
            ..Query::default()
        };
        let held = HashSet::from([one]);
        let album = |index: &mut QueryIndex| {
            index.matching(&query, Some(&rules), |_| true, &BTreeSet::new(), &held)
        };
        assert_eq!(album(&mut index), (vec![one, two], 1));
        index.set_tags(one, (Rating::MAX, Flag::Picked));
        assert_eq!(album(&mut index), (vec![one, two], 2));
    }

    #[test]
    fn changing_ratings_while_scanning_matches_sorting_the_whole_folder_again() {
        let mut index = QueryIndex::default();
        let mut query = Query::default();
        let mut ids = Vec::new();
        for step in 0..128 {
            if step < 10 || step % 7 == 0 {
                let photo = single(&format!("frame-{:03}.jpg", 128 - step));
                ids.push(photo.id());
                index.insert(photo, meta((step % 6) as u8, Flag::None));
            }
            query.sort = [
                SortKey::Rating,
                SortKey::Modified,
                SortKey::Name,
                SortKey::Captured,
                SortKey::FileSize,
            ][step / 16 % 5];
            query.dir = if step / 9 % 2 == 0 {
                Direction::Ascending
            } else {
                Direction::Descending
            };
            let id = ids[step * 11 % ids.len()];
            index.set_tags(id, (Rating::new((step % 6) as u8).unwrap(), Flag::Picked));
            let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs((step % 5) as u64);
            index.meta_mut(id).unwrap().modified = stamp;
            if step % 5 == 0 {
                index.set_tags(ids[0], (Rating::MAX, Flag::None));
            }
            let meta = ids
                .iter()
                .map(|&id| (id, index.meta(id).unwrap().clone()))
                .collect();
            let expected = select(index.assets(), &meta, &query);
            let (shown, total) =
                index.matching(&query, None, |_| true, &BTreeSet::new(), &HashSet::new());
            assert_eq!(total, ids.len());
            assert_eq!(shown, expected, "step {step}, {query:?}");
        }
    }

    #[test]
    fn sorted_batches_keep_each_photo_in_place_when_only_other_fields_change() {
        let mut index = QueryIndex::default();
        let mut ids = Vec::new();
        for i in 0..60 {
            let photo = single(&format!("roll-{:02}/frame-{:02}.jpg", i / 10, i % 10));
            ids.push(photo.id());
            index.insert(photo, meta((i % 6) as u8, Flag::None));
        }
        let mut query = Query {
            sort: SortKey::Rating,
            ..Query::default()
        };
        let check = |index: &mut QueryIndex, query: &Query| {
            let data = index
                .assets()
                .iter()
                .map(|photo| (photo.id(), index.meta(photo.id()).unwrap().clone()))
                .collect();
            let expected = select(index.assets(), &data, query);
            let (shown, total) =
                index.matching(query, None, |_| true, &BTreeSet::new(), &HashSet::new());
            assert_eq!(total, ids.len());
            assert_eq!(shown, expected);
            for id in &ids {
                assert_eq!(index.position(*id), expected.iter().position(|p| p == id));
            }
        };
        check(&mut index, &query);
        for (step, count) in [2, 29, 30, 31, 60, 2].into_iter().enumerate() {
            for i in 0..count {
                let id = ids[(i * 13 + step) % ids.len()];
                let rating = Rating::new(((step + i) % 6) as u8).unwrap();
                index.set_tags(id, (rating, Flag::Picked));
                index.meta_mut(id).unwrap().size = i as u64;
            }
            check(&mut index, &query);
            for id in &ids[..count] {
                index.meta_mut(*id).unwrap().flag = Flag::Rejected;
            }
            query.flag = Some(Flag::Rejected);
            check(&mut index, &query);
            query.flag = None;
            query.dir = Direction::Descending;
            if step == 2 {
                query.sort = SortKey::FileSize;
            }
            check(&mut index, &query);
        }
    }

    #[test]
    fn ratings_sort_numerically_with_name_ties_and_missing_ratings_count_as_zero() {
        let mut library = Library::new();
        for (name, stars) in [
            ("d.jpg", Some(0)),
            ("a.jpg", None),
            ("b.jpg", Some(5)),
            ("c.jpg", Some(5)),
            ("e.jpg", Some(2)),
        ] {
            library.add(single(name), stars.map(|n| meta(n, Flag::None)));
        }
        let sorted = |dir| {
            library.names(&Query {
                sort: SortKey::Rating,
                dir,
                ..Query::default()
            })
        };
        assert_eq!(
            sorted(Direction::Descending),
            ["b.jpg", "c.jpg", "e.jpg", "a.jpg", "d.jpg"]
        );
        assert_eq!(
            sorted(Direction::Ascending),
            ["a.jpg", "d.jpg", "e.jpg", "b.jpg", "c.jpg"]
        );
    }

    #[test]
    fn sorts_by_name_both_directions_ignoring_case() {
        let mut library = Library::new();
        for name in ["b.jpg", "C.jpg", "A.jpg"] {
            library.add(single(name), None);
        }
        let sorted = |dir| {
            library.names(&Query {
                sort: SortKey::Name,
                dir,
                ..Query::default()
            })
        };
        assert_eq!(sorted(Direction::Ascending), ["A.jpg", "b.jpg", "C.jpg"]);
        assert_eq!(sorted(Direction::Descending), ["C.jpg", "b.jpg", "A.jpg"]);
    }

    fn time(seconds: i64) -> Option<CaptureTime> {
        let day = u8::try_from(seconds / 86_400 + 1).unwrap();
        let rest = seconds % 86_400;
        CaptureTime::from_civil(
            2026,
            9,
            day,
            u8::try_from(rest / 3_600).unwrap(),
            u8::try_from(rest % 3_600 / 60).unwrap(),
            u8::try_from(rest % 60).unwrap(),
        )
    }

    fn dated_library() -> Library {
        let mut library = Library::new();
        for (name, captured, modified) in [
            ("b.jpg", Some(200), Some(10)),
            ("a.jpg", Some(300), Some(30)),
            ("d.jpg", None, Some(20)),
            ("c.jpg", Some(100), Some(40)),
            ("e.jpg", Some(200), Some(30)),
        ] {
            let mut meta = meta(0, Flag::None);
            meta.captured = captured.and_then(time);
            meta.modified = SystemTime::UNIX_EPOCH + Duration::from_secs(modified.unwrap());
            library.add(single(name), Some(meta));
        }
        library.add(single("z.jpg"), None);
        library
    }

    #[test]
    fn sorts_by_capture_date_both_directions_with_undated_last() {
        let library = dated_library();
        let sorted = |dir| {
            library.names(&Query {
                sort: SortKey::Captured,
                dir,
                ..Query::default()
            })
        };
        assert_eq!(
            sorted(Direction::Ascending),
            ["c.jpg", "b.jpg", "e.jpg", "a.jpg", "d.jpg", "z.jpg"]
        );
        assert_eq!(
            sorted(Direction::Descending),
            ["a.jpg", "b.jpg", "e.jpg", "c.jpg", "d.jpg", "z.jpg"],
            "ties and undated keep ascending name order"
        );
    }

    #[test]
    fn sorts_by_the_capture_instant_across_time_zones() {
        let mut library = Library::new();
        for (name, (h, mi), offset) in [
            ("sony.ARW", (16, 0), Some(-480)),
            ("iphone.DNG", (16, 35), Some(-420)),
            ("gopro.JPG", (18, 0), Some(-600)),
            ("unzoned.JPG", (23, 50), None),
        ] {
            let mut meta = meta(0, Flag::None);
            let wall = CaptureTime::from_civil(2026, 10, 4, h, mi, 0).unwrap();
            meta.captured = Some(offset.map_or(wall, |m| wall.at_offset(m).unwrap()));
            library.add(single(name), Some(meta));
        }
        assert_eq!(
            library.names(&Query {
                sort: SortKey::Captured,
                ..Query::default()
            }),
            ["iphone.DNG", "unzoned.JPG", "sony.ARW", "gopro.JPG"],
            "23:35 UTC, the unzoned 23:50 read as UTC, then 00:00 and 04:00 UTC the next day"
        );
    }

    #[test]
    fn file_sizes_sort_as_bytes_with_name_ties_and_unknown_sizes_last() {
        let mut library = Library::new();
        for (name, size) in [
            ("a.jpg", None),
            ("b.jpg", Some(12)),
            ("c.jpg", Some(100)),
            ("d.jpg", Some(12)),
            ("e.tif", Some(1_u64 << 34)),
        ] {
            library.add(
                single(name),
                size.map(|size| AssetMeta {
                    size,
                    ..meta(0, Flag::None)
                }),
            );
        }
        let sorted = |dir| {
            library.names(&Query {
                sort: SortKey::FileSize,
                dir,
                ..Query::default()
            })
        };
        assert_eq!(
            sorted(Direction::Ascending),
            ["b.jpg", "d.jpg", "c.jpg", "e.tif", "a.jpg"]
        );
        assert_eq!(
            sorted(Direction::Descending),
            ["e.tif", "c.jpg", "b.jpg", "d.jpg", "a.jpg"]
        );
    }

    #[test]
    fn sorts_by_modified_date_both_directions_with_undated_last() {
        let library = dated_library();
        let sorted = |dir| {
            library.names(&Query {
                sort: SortKey::Modified,
                dir,
                ..Query::default()
            })
        };
        assert_eq!(
            sorted(Direction::Ascending),
            ["b.jpg", "d.jpg", "a.jpg", "e.jpg", "c.jpg", "z.jpg"]
        );
        assert_eq!(
            sorted(Direction::Descending),
            ["c.jpg", "a.jpg", "e.jpg", "d.jpg", "b.jpg", "z.jpg"]
        );
    }

    #[test]
    fn same_name_in_two_folders_orders_by_path() {
        let mut library = Library::new();
        library.add(
            Asset::Single {
                file: File::new(PathBuf::from("/b/X.jpg")).unwrap(),
                sidecar: SidecarName::Stem,
            },
            None,
        );
        library.add(
            Asset::Single {
                file: File::new(PathBuf::from("/a/X.jpg")).unwrap(),
                sidecar: SidecarName::Stem,
            },
            None,
        );
        let ids = select(&library.assets, &library.metadata, &Query::default());
        assert_eq!(ids, [library.assets[1].id(), library.assets[0].id()]);
        let query = Query {
            dir: Direction::Descending,
            ..Query::default()
        };
        let ids = select(&library.assets, &library.metadata, &query);
        assert_eq!(ids, [library.assets[1].id(), library.assets[0].id()]);
    }

    #[test]
    fn sorting_and_search_agree_on_mixed_case_and_unicode_names() {
        let mut library = Library::new();
        for name in [
            "İzmir.JPG",
            "Z-1.jpg",
            "İZMİR.jpg",
            "2019.jpeg",
            "été.ARW",
            "ÉTÉ.arw",
        ] {
            library.add(single(name), None);
        }
        let mut query = Query::default();
        assert_eq!(
            library.names(&query),
            [
                "2019.jpeg",
                "İzmir.JPG",
                "İZMİR.jpg",
                "Z-1.jpg",
                "ÉTÉ.arw",
                "été.ARW"
            ]
        );
        query.name_contains = "İZ".into();
        query.dir = Direction::Descending;
        assert_eq!(library.names(&query), ["İZMİR.jpg", "İzmir.JPG"]);
        query.name_contains = "Été".into();
        assert_eq!(library.names(&query), ["ÉTÉ.arw", "été.ARW"]);
    }

    #[test]
    fn query_round_trips_through_toml() {
        let query = Query {
            rating: RatingFilter::AtLeast(Rating::new(3).unwrap()),
            flag: Some(Flag::Picked),
            file_type: Some(PhotoType::RawJpeg),
            edited: Some(true),
            name_contains: "P90".into(),
            name_prefix: String::new(),
            keywords: [path("Animals > Dog"), path("Sunset")].into(),
            sort: SortKey::Captured,
            dir: Direction::Descending,
        };
        let text = toml::to_string(&query).unwrap();
        assert_eq!(toml::from_str::<Query>(&text).unwrap(), query);

        let unflagged = Query {
            rating: RatingFilter::Unrated,
            ..Query::default()
        };
        let text = toml::to_string(&unflagged).unwrap();
        assert!(!text.contains("flag"), "{text}");
        assert!(!text.contains("edited"), "{text}");
        assert!(!text.contains("keywords"), "{text}");
        assert_eq!(toml::from_str::<Query>(&text).unwrap(), unflagged);
    }

    #[test]
    fn partial_query_takes_defaults() {
        assert_eq!(toml::from_str::<Query>("").unwrap(), Query::default());
        let query: Query = toml::from_str("sort = \"modified\"\n").unwrap();
        assert_eq!(
            query,
            Query {
                sort: SortKey::Modified,
                ..Query::default()
            }
        );
    }

    fn path(text: &str) -> KeywordPath {
        KeywordPath::parse(text).unwrap()
    }

    fn keyworded_library() -> Library {
        let mut library = Library::new();
        for (name, stars, flag, keywords) in [
            ("a.jpg", 3, Flag::Picked, &["Animals > Dog", "Beach"][..]),
            ("b.jpg", 1, Flag::None, &["Animals > Cat", "Beach"][..]),
            ("c.jpg", 4, Flag::Picked, &["Animals"][..]),
            ("d.jpg", 5, Flag::None, &["Dog", "Beach"][..]),
            ("e.jpg", 0, Flag::None, &[][..]),
            (
                "IMG_1.jpg",
                4,
                Flag::Picked,
                &["Animals > Dog > Puppy", "Beach"][..],
            ),
        ] {
            let mut meta = meta(stars, flag);
            meta.keywords = keywords.iter().copied().map(path).collect();
            library.add(single(name), Some(meta));
        }
        library.add(single("n.jpg"), None);
        library
    }

    fn with_keywords(keywords: &[&str]) -> Query {
        Query {
            keywords: keywords.iter().copied().map(path).collect(),
            ..Query::default()
        }
    }

    #[test]
    fn a_keyword_filter_keeps_assets_with_that_keyword_or_one_below_it() {
        let library = keyworded_library();
        assert_eq!(
            library.names(&with_keywords(&["Animals"])),
            ["a.jpg", "b.jpg", "c.jpg", "IMG_1.jpg"]
        );
        assert_eq!(
            library.names(&with_keywords(&["Animals > Dog"])),
            ["a.jpg", "IMG_1.jpg"],
            "a flat Dog is not Animals > Dog"
        );
        assert_eq!(library.names(&with_keywords(&["Dog"])), ["d.jpg"]);
        assert_eq!(
            library.names(&with_keywords(&["Animals > Dog > Puppy"])),
            ["IMG_1.jpg"]
        );
        assert!(
            library.names(&with_keywords(&["animals"])).is_empty(),
            "keywords match exactly"
        );
        assert!(library.names(&with_keywords(&["Nowhere"])).is_empty());
    }

    #[test]
    fn several_keywords_must_all_match() {
        let library = keyworded_library();
        assert_eq!(
            library.names(&with_keywords(&["Animals", "Beach"])),
            ["a.jpg", "b.jpg", "IMG_1.jpg"]
        );
        assert_eq!(
            library.names(&with_keywords(&["Animals > Dog", "Beach"])),
            ["a.jpg", "IMG_1.jpg"]
        );
        assert_eq!(library.names(&with_keywords(&["Dog", "Beach"])), ["d.jpg"]);
        assert!(
            library
                .names(&with_keywords(&["Animals > Cat", "Animals > Dog"]))
                .is_empty()
        );
    }

    #[test]
    fn keyword_rating_flag_and_name_filters_combine() {
        let library = keyworded_library();
        let query = Query {
            rating: at_least(3),
            ..with_keywords(&["Beach"])
        };
        assert_eq!(library.names(&query), ["a.jpg", "d.jpg", "IMG_1.jpg"]);
        let query = Query {
            rating: at_least(3),
            flag: Some(Flag::Picked),
            ..with_keywords(&["Beach"])
        };
        assert_eq!(library.names(&query), ["a.jpg", "IMG_1.jpg"]);
        let query = Query {
            rating: at_least(3),
            flag: Some(Flag::Picked),
            name_prefix: "img".into(),
            ..with_keywords(&["Animals > Dog", "Beach"])
        };
        assert_eq!(library.names(&query), ["IMG_1.jpg"]);
        let query = Query {
            rating: RatingFilter::Unrated,
            ..with_keywords(&["Beach"])
        };
        assert!(library.names(&query).is_empty());
        let query = Query {
            sort: SortKey::Name,
            dir: Direction::Descending,
            ..with_keywords(&["Beach"])
        };
        assert_eq!(
            library.names(&query),
            ["IMG_1.jpg", "d.jpg", "b.jpg", "a.jpg"],
            "filtering keeps the sort"
        );
    }

    #[test]
    fn no_keyword_filter_keeps_assets_without_keywords_or_metadata() {
        let library = keyworded_library();
        assert_eq!(library.names(&Query::default()).len(), 7);
        assert!(
            !library
                .names(&with_keywords(&["Beach"]))
                .contains(&"n.jpg".to_string())
        );
        assert!(
            !library
                .names(&with_keywords(&["Beach"]))
                .contains(&"e.jpg".to_string())
        );
    }

    #[test]
    fn empty_input_gives_empty_output() {
        assert!(select(&[], &Metadata::new(), &Query::default()).is_empty());
    }

    #[test]
    fn removing_rows_keeps_each_photos_own_marks_and_visible_position() {
        let mut index = QueryIndex::default();
        let mut photos = Vec::new();
        for step in 0..120 {
            let photo = single(&format!("shot-{step:03}.jpg"));
            let rating = (step % 6) as u8;
            let flag = if step % 4 == 0 {
                Flag::Picked
            } else {
                Flag::None
            };
            photos.push((photo.id(), meta(rating, flag)));
            index.insert(photo, meta(rating, flag));
        }
        for turn in 0..28 {
            let query = Query {
                rating: RatingFilter::AtLeast(Rating::new((turn % 6) as u8).unwrap()),
                sort: if turn % 2 == 0 {
                    SortKey::Name
                } else {
                    SortKey::Rating
                },
                ..Query::default()
            };
            let gone = photos.remove((turn * 17) % photos.len()).0;
            let second = photos.remove((turn * 11) % photos.len()).0;
            index.remove(&[second, gone, second]);
            let (shown, total) =
                index.matching(&query, None, |_| true, &BTreeSet::new(), &HashSet::new());
            assert_eq!(total, photos.len());
            assert_eq!(
                index.assets().iter().map(Asset::id).collect::<Vec<_>>(),
                photos.iter().map(|p| p.0).collect::<Vec<_>>()
            );
            for (id, data) in &photos {
                assert_eq!(index.meta(*id), Some(data));
                assert_eq!(
                    index.position(*id),
                    shown.iter().position(|shown| shown == id)
                );
                assert_eq!(
                    index.position(*id).is_some(),
                    query.rating.matches(data.rating)
                );
            }
            for removed in [gone, second] {
                assert!(index.meta(removed).is_none() && index.position(removed).is_none());
            }
        }
    }
}
