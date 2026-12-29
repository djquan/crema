use std::fmt;

use crema_core::{Flag, PhotoType, Query, Rating, RatingFilter, SortKey};

/// The Filter menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterItem {
    Unrated,
    UnratedOrBetter,
    /// One to four stars or better.
    AtLeast(u8),
    Five,
    Flagged,
    Rejected,
    Unflagged,
}

impl FilterItem {
    pub const ALL: [FilterItem; 10] = [
        FilterItem::Unrated,
        FilterItem::UnratedOrBetter,
        FilterItem::AtLeast(1),
        FilterItem::AtLeast(2),
        FilterItem::AtLeast(3),
        FilterItem::AtLeast(4),
        FilterItem::Five,
        FilterItem::Flagged,
        FilterItem::Rejected,
        FilterItem::Unflagged,
    ];

    pub(super) fn criteria(self) -> (RatingFilter, Option<Flag>) {
        let at_least = |stars| RatingFilter::AtLeast(Rating::new(stars).unwrap_or(Rating::MAX));
        match self {
            FilterItem::Unrated => (RatingFilter::Unrated, None),
            FilterItem::UnratedOrBetter => (RatingFilter::default(), None),
            FilterItem::AtLeast(stars) => (at_least(stars), None),
            FilterItem::Five => (RatingFilter::AtLeast(Rating::MAX), None),
            FilterItem::Flagged => (RatingFilter::default(), Some(Flag::Picked)),
            FilterItem::Rejected => (RatingFilter::default(), Some(Flag::Rejected)),
            FilterItem::Unflagged => (RatingFilter::default(), Some(Flag::None)),
        }
    }

    /// Other filters return to showing every photo on the first press.
    pub(super) fn next_quick(query: &Query) -> FilterItem {
        const ROUND: [FilterItem; 5] = [
            FilterItem::UnratedOrBetter,
            FilterItem::Flagged,
            FilterItem::Unrated,
            FilterItem::Rejected,
            FilterItem::Unflagged,
        ];
        let at = FilterItem::of(query).and_then(|item| ROUND.iter().position(|&r| r == item));
        ROUND[at.map_or(0, |at| (at + 1) % ROUND.len())]
    }

    pub fn of(query: &Query) -> Option<FilterItem> {
        FilterItem::ALL
            .into_iter()
            .find(|item| item.criteria() == (query.rating, query.flag))
    }
}

impl fmt::Display for FilterItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FilterItem::Unrated => f.write_str("Unrated"),
            FilterItem::UnratedOrBetter => f.write_str("Unrated or Better"),
            FilterItem::AtLeast(stars) => write!(f, "{} or Better", "★".repeat(*stars as usize)),
            FilterItem::Five => f.write_str("★★★★★"),
            FilterItem::Flagged => f.write_str("Flagged"),
            FilterItem::Rejected => f.write_str("Rejected"),
            FilterItem::Unflagged => f.write_str("Unflagged"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortChoice(pub SortKey);

impl SortChoice {
    pub const ALL: [SortChoice; 4] = [
        SortChoice(SortKey::Name),
        SortChoice(SortKey::Captured),
        SortChoice(SortKey::Modified),
        SortChoice(SortKey::Rating),
    ];
}

impl fmt::Display for SortChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            SortKey::Name => "Name",
            SortKey::Captured => "Capture Date",
            SortKey::Modified => "Modified Date",
            SortKey::Rating => "Rating",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeChoice(pub Option<PhotoType>);

impl TypeChoice {
    pub const ALL: [Self; 7] = [
        Self(None),
        Self(Some(PhotoType::Raw)),
        Self(Some(PhotoType::RawJpeg)),
        Self(Some(PhotoType::Jpeg)),
        Self(Some(PhotoType::Heic)),
        Self(Some(PhotoType::Png)),
        Self(Some(PhotoType::Tiff)),
    ];
}

impl fmt::Display for TypeChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            None => "All Types",
            Some(PhotoType::Raw) => "RAW only",
            Some(PhotoType::RawJpeg) => "RAW + JPEG",
            Some(PhotoType::Jpeg) => "JPEG only",
            Some(PhotoType::Heic) => "HEIC",
            Some(PhotoType::Png) => "PNG",
            Some(PhotoType::Tiff) => "TIFF",
        })
    }
}
