use std::fmt;

use crema_core::{AssetId, Flag, PhotoType, Query, Rating, RatingFilter, SortKey};
use crema_library::AlbumKind;

use super::{App, Effect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleRating {
    Any,
    Unrated,
    AtLeast(Rating),
    Exactly(Rating),
}

impl RuleRating {
    pub const ALL: [Self; 11] = [
        Self::Any,
        Self::Unrated,
        Self::AtLeast(Rating::new(1).unwrap()),
        Self::AtLeast(Rating::new(2).unwrap()),
        Self::AtLeast(Rating::new(3).unwrap()),
        Self::AtLeast(Rating::new(4).unwrap()),
        Self::AtLeast(Rating::MAX),
        Self::Exactly(Rating::new(1).unwrap()),
        Self::Exactly(Rating::new(2).unwrap()),
        Self::Exactly(Rating::new(3).unwrap()),
        Self::Exactly(Rating::new(4).unwrap()),
    ];

    pub fn from_filter(filter: RatingFilter) -> Self {
        match filter {
            RatingFilter::Unrated => Self::Unrated,
            RatingFilter::AtLeast(r) if r == Rating::UNRATED => Self::Any,
            RatingFilter::AtLeast(r) => Self::AtLeast(r),
            RatingFilter::Exactly(Rating::UNRATED) => Self::Unrated,
            RatingFilter::Exactly(Rating::MAX) => Self::AtLeast(Rating::MAX),
            RatingFilter::Exactly(r) => Self::Exactly(r),
        }
    }

    pub(super) fn filter(self) -> RatingFilter {
        match self {
            Self::Any => RatingFilter::default(),
            Self::Unrated | Self::Exactly(Rating::UNRATED) => RatingFilter::Unrated,
            Self::Exactly(Rating::MAX) => RatingFilter::AtLeast(Rating::MAX),
            Self::AtLeast(r) => RatingFilter::AtLeast(r),
            Self::Exactly(r) => RatingFilter::Exactly(r),
        }
    }
}

impl fmt::Display for RuleRating {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("Any rating"),
            Self::Unrated => f.write_str("Unrated"),
            Self::AtLeast(Rating::MAX) => f.write_str("5 stars"),
            Self::AtLeast(n) if n.stars() == 1 => f.write_str("1 star or more"),
            Self::AtLeast(n) => write!(f, "{} stars or more", n.stars()),
            Self::Exactly(n) if n.stars() == 1 => f.write_str("Only 1 star"),
            Self::Exactly(n) => write!(f, "Only {} stars", n.stars()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleFlag {
    Any,
    Picked,
    Rejected,
    Unflagged,
}

impl RuleFlag {
    pub const ALL: [Self; 4] = [Self::Any, Self::Picked, Self::Rejected, Self::Unflagged];

    pub fn from_flag(flag: Option<Flag>) -> Self {
        match flag {
            None => Self::Any,
            Some(Flag::Picked) => Self::Picked,
            Some(Flag::Rejected) => Self::Rejected,
            Some(Flag::None) => Self::Unflagged,
        }
    }

    pub(super) fn flag(self) -> Option<Flag> {
        match self {
            Self::Any => None,
            Self::Picked => Some(Flag::Picked),
            Self::Rejected => Some(Flag::Rejected),
            Self::Unflagged => Some(Flag::None),
        }
    }
}

impl fmt::Display for RuleFlag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Any => "Any flag",
            Self::Picked => "Flagged",
            Self::Rejected => "Rejected",
            Self::Unflagged => "Unflagged",
        })
    }
}

/// F cycles common combinations. From a custom combination it resets just these two fields.
pub(super) fn next_quick(query: &mut Query) -> &'static str {
    let any = RatingFilter::default();
    let (rating, flag, label) = match (query.rating, query.flag) {
        (RatingFilter::AtLeast(Rating::UNRATED), None) => (any, Some(Flag::Picked), "Flagged"),
        (RatingFilter::AtLeast(Rating::UNRATED), Some(Flag::Picked)) => {
            (RatingFilter::Unrated, None, "Unrated")
        }
        (RatingFilter::Unrated, None) => (any, Some(Flag::Rejected), "Rejected"),
        (RatingFilter::AtLeast(Rating::UNRATED), Some(Flag::Rejected)) => {
            (any, Some(Flag::None), "Unflagged")
        }
        _ => (any, None, "All ratings and flags"),
    };
    query.rating = rating;
    query.flag = flag;
    label
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortChoice(pub SortKey);

impl SortChoice {
    pub const ALL: [SortChoice; 5] = [
        SortChoice(SortKey::Name),
        SortChoice(SortKey::Captured),
        SortChoice(SortKey::Modified),
        SortChoice(SortKey::Rating),
        SortChoice(SortKey::FileSize),
    ];

    pub(super) fn next(self) -> Self {
        let at = Self::ALL
            .iter()
            .position(|&choice| choice == self)
            .expect("every sort key is in the menu");
        Self::ALL[(at + 1) % Self::ALL.len()]
    }
}

impl fmt::Display for SortChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            SortKey::Name => "Name",
            SortKey::Captured => "Capture Date",
            SortKey::Modified => "Modified Date",
            SortKey::Rating => "Rating",
            SortKey::FileSize => "File Size",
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditChoice(pub Option<bool>);

impl EditChoice {
    pub const ALL: [Self; 3] = [Self(None), Self(Some(true)), Self(Some(false))];
}

impl fmt::Display for EditChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            None => "Any",
            Some(true) => "Edited",
            Some(false) => "Unedited",
        })
    }
}

#[derive(Default)]
pub(super) struct EditRefresh {
    /// Keep the photo in the viewer even if an adjustment removes it from the results.
    pub(super) held: Option<(AssetId, bool)>,
    /// A paste or redo needs only one refresh for the whole selection.
    pub(super) pending: bool,
}

impl App {
    pub(super) fn filters_edits(&self) -> bool {
        self.config.last_query.edited.is_some()
            || matches!(
                self.config.organization.kind_for(self.source.as_ref()),
                Some(AlbumKind::Smart { rules }) if rules.edited.is_some()
            )
    }

    pub(super) fn edit_membership_changed(&mut self, id: AssetId, before: bool) {
        if !self.filters_edits() {
            return;
        }
        if self.viewer().is_some_and(|viewer| viewer.asset == id) {
            self.edit_filter.held.get_or_insert((id, before));
        } else {
            self.edit_filter.pending = true;
        }
    }

    pub(super) fn refresh_edit_filter(&mut self) -> Vec<Effect> {
        if let Some((id, before)) = self.edit_filter.held
            && self.viewer().is_none_or(|viewer| viewer.asset != id)
        {
            self.edit_filter.held = None;
            self.edit_filter.pending |= self
                .library
                .meta(id)
                .is_some_and(|meta| meta.edits.any_enabled() != before);
        }
        if std::mem::take(&mut self.edit_filter.pending) && self.filters_edits() {
            let mut effects = self.requery();
            effects.extend(self.reveal_focus());
            effects
        } else {
            Vec::new()
        }
    }
}
