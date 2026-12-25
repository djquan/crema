use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{Asset, AssetId, AssetMeta, File, Flag, KeywordPath, Metadata, Rating};

/// The rating half of the filter menu. "Unrated or Better" is `AtLeast(Rating::UNRATED)`,
/// which keeps everything, and "★★★★★" is `AtLeast(Rating::MAX)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RatingFilter {
    Unrated,
    AtLeast(Rating),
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Query {
    pub rating: RatingFilter,
    /// `None` keeps every flag state.
    pub flag: Option<Flag>,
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
    /// Whether rating, flag or keyword data can change which files the filter accepts.
    pub fn filters_metadata(&self) -> bool {
        self.rating != RatingFilter::default() || self.flag.is_some() || !self.keywords.is_empty()
    }

    /// A test of whether an asset passes the filters. One with no metadata counts as
    /// unrated, unflagged and without keywords.
    pub fn filter(&self) -> impl Fn(&Asset, Option<&AssetMeta>) -> bool {
        let part = self.name_contains.to_lowercase();
        let prefix = self.name_prefix.to_lowercase();
        move |asset, meta| {
            let rating = meta.map_or(Rating::UNRATED, |m| m.rating);
            let flag = meta.map_or(Flag::None, |m| m.flag);
            self.rating.matches(rating)
                && self.flag.is_none_or(|wanted| wanted == flag)
                && (part.is_empty() && prefix.is_empty()
                    || asset.files().any(|file| {
                        let name = lowercase_name(file);
                        name.contains(&part) && name.starts_with(&prefix)
                    }))
                && self.keywords.iter().all(|wanted| {
                    meta.is_some_and(|m| m.keywords.iter().any(|k| k.is_within(wanted)))
                })
        }
    }
}

fn lowercase_name(file: &File) -> String {
    file.name().to_string_lossy().to_lowercase()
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

struct Row<'a, T> {
    id: AssetId,
    name: Range<usize>,
    path: &'a Path,
    date: Option<T>,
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
    match query.sort {
        SortKey::Name => ordered(assets, query, |_| None::<()>),
        SortKey::Captured => ordered(assets, query, |id| metadata.get(&id)?.captured),
        SortKey::Modified => ordered(assets, query, |id| Some(metadata.get(&id)?.modified)),
    }
}

fn ordered<'a, T: Ord>(
    assets: impl IntoIterator<Item = &'a Asset>,
    query: &Query,
    date: impl Fn(AssetId) -> Option<T>,
) -> Vec<AssetId> {
    let mut names = String::new();
    let mut rows: Vec<_> = assets
        .into_iter()
        .map(|asset| Row {
            id: asset.id(),
            name: append_name(&mut names, asset.primary()),
            path: asset.primary().path(),
            date: date(asset.id()),
        })
        .collect();

    let name_dir = if query.sort == SortKey::Name {
        query.dir
    } else {
        Direction::Ascending
    };
    rows.sort_by(|a, b| {
        dated(a.date.as_ref(), b.date.as_ref(), query.dir)
            .then_with(|| name_dir.apply(names[a.name.clone()].cmp(&names[b.name.clone()])))
            .then_with(|| a.path.cmp(b.path))
    });
    rows.into_iter().map(|row| row.id).collect()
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
}
