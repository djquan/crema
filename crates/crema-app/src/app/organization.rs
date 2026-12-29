use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;

use crema_core::{AssetId, Flag, KeywordPath, Rating, RatingFilter};
use crema_library::{ActiveSource, AlbumId, AlbumKind, SmartRules};
use iced::Point;

use super::relocating::Repaired;
use super::{App, Dialog, Effect, Route, ScanNote, Severity, TypeChoice};
use crate::widget::AlbumPointer;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemovedAlbumMembers {
    pub album: AlbumId,
    pub paths: BTreeSet<PathBuf>,
    /// Which of the two kinds of undo came last.
    serial: u64,
}

pub(crate) enum AlbumUndo<'a> {
    Removed(&'a RemovedAlbumMembers),
    Repaired(&'a Repaired),
}

#[derive(Clone, Debug)]
pub(crate) enum AlbumDrag {
    Armed {
        start: Point,
        pressed: AssetId,
        paths: BTreeSet<PathBuf>,
    },
    Dragging {
        paths: BTreeSet<PathBuf>,
        target: Option<AlbumId>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleRating {
    Any,
    Unrated,
    AtLeast(Rating),
}
impl RuleRating {
    pub const ALL: [Self; 7] = [
        Self::Any,
        Self::Unrated,
        Self::AtLeast(Rating::new(1).unwrap()),
        Self::AtLeast(Rating::new(2).unwrap()),
        Self::AtLeast(Rating::new(3).unwrap()),
        Self::AtLeast(Rating::new(4).unwrap()),
        Self::AtLeast(Rating::new(5).unwrap()),
    ];
    pub fn from_filter(filter: RatingFilter) -> Self {
        match filter {
            RatingFilter::Unrated => Self::Unrated,
            RatingFilter::AtLeast(r) if r == Rating::UNRATED => Self::Any,
            RatingFilter::AtLeast(r) => Self::AtLeast(r),
        }
    }
    fn filter(self) -> RatingFilter {
        match self {
            Self::Any => RatingFilter::default(),
            Self::Unrated => RatingFilter::Unrated,
            Self::AtLeast(r) => RatingFilter::AtLeast(r),
        }
    }
}
impl fmt::Display for RuleRating {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("Any rating"),
            Self::Unrated => f.write_str("Unrated"),
            Self::AtLeast(n) => write!(f, "{} stars or more", n.stars()),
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
    fn flag(self) -> Option<Flag> {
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

#[derive(Clone, Debug, PartialEq)]
pub struct AlbumSheet {
    pub id: Option<AlbumId>,
    pub name: String,
    pub kind: AlbumKind,
    pub keywords: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum AlbumEdit {
    Name(String),
    Rating(RuleRating),
    Flag(RuleFlag),
    FileType(TypeChoice),
    Prefix(String),
    Keywords(usize, String),
    AddKeyword,
    RemoveKeyword(usize),
}

impl App {
    pub(super) fn dismiss_photo_context(&mut self) {
        if matches!(self.dialog, Some(Dialog::PhotoContext { .. })) {
            self.dialog = None;
        }
    }

    pub(super) fn photo_context(&mut self, asset: AssetId, at: Point) -> Vec<Effect> {
        if !matches!(self.route, Route::Grid)
            || self.dialog.is_some()
            || self.quit.is_some()
            || self.picking_folder
            || self.dragging_to_album()
            || self.library.position(asset).is_none()
        {
            return Vec::new();
        }
        if !self.selection.contains(asset) {
            self.selection.select_only(asset);
        }
        self.album_drag = None;
        self.album_pointer = None;
        self.dialog = Some(Dialog::PhotoContext { at });
        vec![Effect::Unfocus]
    }

    pub(super) fn choose_album(&mut self) -> Vec<Effect> {
        if !matches!(self.route, Route::Grid)
            || self.selection.len() == 0
            || self.config.organization.protected()
            || self.quit.is_some()
            || self.picking_folder
            || self.dragging_to_album()
            || !matches!(self.dialog, None | Some(Dialog::PhotoContext { .. }))
        {
            return Vec::new();
        }
        self.album_drag = None;
        self.album_pointer = None;
        self.dialog = Some(Dialog::AddToAlbum {
            query: String::new(),
        });
        vec![Effect::Focus(crate::view::ALBUM_SEARCH)]
    }

    pub(crate) fn matching_manual_albums(&self, query: &str) -> Vec<&crema_library::Album> {
        let query = query.trim().to_lowercase();
        self.config
            .organization
            .albums
            .iter()
            .filter(|album| {
                matches!(album.kind, AlbumKind::Manual { .. })
                    && album.name.to_lowercase().contains(&query)
            })
            .collect()
    }

    pub(crate) fn dragging_to_album(&self) -> bool {
        matches!(self.album_drag, Some(AlbumDrag::Dragging { .. }))
    }

    pub(crate) fn album_drag_target(&self) -> Option<AlbumId> {
        match &self.album_drag {
            Some(AlbumDrag::Dragging { target, .. }) => *target,
            _ => None,
        }
    }

    pub(crate) fn album_drop_allowed(&self, id: AlbumId) -> bool {
        !self.config.organization.protected()
            && self
                .config
                .organization
                .album(id)
                .is_some_and(|a| matches!(a.kind, AlbumKind::Manual { .. }))
    }

    pub(crate) fn album_drag_words(&self) -> Option<String> {
        let Some(AlbumDrag::Dragging { paths, target }) = &self.album_drag else {
            return None;
        };
        let count = paths.len();
        let noun = if count == 1 { "photo" } else { "photos" };
        Some(
            match target.and_then(|id| self.config.organization.album(id)) {
                Some(album) if self.album_drop_allowed(album.id) => {
                    format!("+ Add {count} {noun} to {}", album.name)
                }
                Some(_) => "Smart albums use rules and cannot accept photos".into(),
                None => format!("Drag {count} {noun} to an album"),
            },
        )
    }

    pub(super) fn press_album_cell(&mut self, id: AssetId) {
        self.album_drag = None;
        if self.modifiers.command {
            self.selection.toggle(id);
        } else if self.modifiers.shift {
            self.selection.extend_to(id, self.library.shown());
        } else if let Some(start) = self.album_pointer {
            if !self.selection.contains(id) {
                self.selection.select_only(id);
            }
            if self.library.asset(id).is_some() {
                self.album_drag = Some(AlbumDrag::Armed {
                    start,
                    pressed: id,
                    paths: self.selected_paths(),
                });
            }
        } else {
            self.selection.select_only(id);
        }
    }

    pub(super) fn album_pointer_event(&mut self, event: AlbumPointer) -> Vec<Effect> {
        match event {
            AlbumPointer::Press(position) => {
                self.album_pointer = position;
                self.album_drag = None;
            }
            AlbumPointer::Cancel => {
                self.album_pointer = None;
                self.album_drag = None;
            }
            AlbumPointer::Move(position, target) | AlbumPointer::Release(position, target) => {
                let release = matches!(event, AlbumPointer::Release(..));
                let Some(position) = position else {
                    self.album_drag = None;
                    self.album_pointer = None;
                    return Vec::new();
                };
                let drag = self.album_drag.take();
                let drag = match drag {
                    Some(AlbumDrag::Armed {
                        start,
                        pressed,
                        paths,
                    }) if start.distance(position) < 6.0 => {
                        if release {
                            self.selection.select_only(pressed);
                            None
                        } else {
                            Some(AlbumDrag::Armed {
                                start,
                                pressed,
                                paths,
                            })
                        }
                    }
                    Some(AlbumDrag::Armed { paths, .. } | AlbumDrag::Dragging { paths, .. }) => {
                        Some(AlbumDrag::Dragging { paths, target })
                    }
                    None => None,
                };
                if release {
                    self.album_pointer = None;
                    if let Some(AlbumDrag::Dragging {
                        paths,
                        target: Some(id),
                    }) = drag
                        && self.album_drop_allowed(id)
                    {
                        return self.add_paths_to_album(id, paths);
                    }
                } else {
                    self.album_drag = drag;
                }
            }
        }
        Vec::new()
    }

    pub(super) fn organization_writable(&mut self) -> bool {
        if self.config.organization.protected() {
            self.tell(Severity::Error, "Album definitions cannot be changed because they contain unsupported data. The original definitions are preserved.");
            false
        } else {
            true
        }
    }

    fn selected_paths(&self) -> BTreeSet<PathBuf> {
        self.selection
            .in_order(self.library.shown())
            .into_iter()
            .filter_map(|id| {
                self.library
                    .asset(id)
                    .map(|a| a.primary().path().to_path_buf())
            })
            .collect()
    }

    pub(super) fn new_album(&mut self, smart: bool, from_selection: bool) -> Vec<Effect> {
        if self.quit.is_some()
            || self.picking_folder
            || self.album_drag.is_some()
            || !matches!(self.dialog, None | Some(Dialog::AddToAlbum { .. }))
            || !self.organization_writable()
        {
            return Vec::new();
        }
        let query = &self.config.last_query;
        let rules = SmartRules {
            rating: query.rating,
            flag: query.flag,
            file_type: query.file_type,
            // A search matches anywhere, so it says nothing about how names start.
            name_prefix: String::new(),
            keywords: query.keywords.clone(),
        };
        let kind = if smart {
            AlbumKind::Smart { rules }
        } else {
            AlbumKind::Manual {
                members: if from_selection {
                    self.selected_paths()
                } else {
                    BTreeSet::new()
                },
            }
        };
        self.dialog = Some(Dialog::Album(Box::new(AlbumSheet {
            id: None,
            name: String::new(),
            keywords: match &kind {
                AlbumKind::Smart { rules } => rules
                    .keywords
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            },
            kind,
            error: None,
        })));
        vec![Effect::Focus(crate::view::ALBUM_NAME)]
    }

    pub(super) fn edit_album(&mut self, id: AlbumId) -> Vec<Effect> {
        if self.quit.is_some()
            || self.picking_folder
            || self.album_drag.is_some()
            || self.dialog.is_some()
            || !self.organization_writable()
        {
            return Vec::new();
        }
        if let Some(album) = self.config.organization.album(id) {
            self.dialog = Some(Dialog::Album(Box::new(AlbumSheet {
                id: Some(id),
                name: album.name.clone(),
                kind: album.kind.clone(),
                keywords: match &album.kind {
                    AlbumKind::Smart { rules } => rules
                        .keywords
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>(),
                    _ => Vec::new(),
                },
                error: None,
            })));
            return vec![Effect::Focus(crate::view::ALBUM_NAME)];
        }
        Vec::new()
    }

    pub(super) fn edit_album_field(&mut self, edit: AlbumEdit) {
        let Some(Dialog::Album(sheet)) = &mut self.dialog else {
            return;
        };
        sheet.error = None;
        match edit {
            AlbumEdit::Name(name) => sheet.name = name,
            AlbumEdit::Keywords(index, text) => {
                if let Some(keyword) = sheet.keywords.get_mut(index) {
                    *keyword = text;
                }
            }
            AlbumEdit::AddKeyword => sheet.keywords.push(String::new()),
            AlbumEdit::RemoveKeyword(index) => {
                if index < sheet.keywords.len() {
                    sheet.keywords.remove(index);
                }
            }
            other => {
                if let AlbumKind::Smart { rules } = &mut sheet.kind {
                    match other {
                        AlbumEdit::Rating(r) => rules.rating = r.filter(),
                        AlbumEdit::Flag(f) => rules.flag = f.flag(),
                        AlbumEdit::FileType(TypeChoice(choice)) => rules.file_type = choice,
                        AlbumEdit::Prefix(p) => rules.name_prefix = p,
                        _ => {}
                    }
                }
            }
        }
    }

    pub(super) fn confirm_album(&mut self, mut sheet: AlbumSheet) -> Vec<Effect> {
        if !self.organization_writable() {
            return Vec::new();
        }
        let parsed = if sheet.name.trim().is_empty() {
            Err("Enter an album name".to_owned())
        } else if let AlbumKind::Smart { rules } = &mut sheet.kind {
            sheet
                .keywords
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(KeywordPath::parse)
                .collect::<Result<BTreeSet<_>, _>>()
                .map(|keywords| rules.keywords = keywords)
                .map_err(|e| e.to_string())
        } else {
            Ok(())
        };
        if let Err(error) = parsed {
            sheet.error = Some(error);
            self.dialog = Some(Dialog::Album(Box::new(sheet)));
            return Vec::new();
        }
        let id = match sheet.id {
            Some(id) => {
                let Some(album) = self
                    .config
                    .organization
                    .albums
                    .iter_mut()
                    .find(|a| a.id == id)
                else {
                    return Vec::new();
                };
                let rules_changed =
                    matches!(sheet.kind, AlbumKind::Smart { .. }) && album.kind != sheet.kind;
                album.name = sheet.name.trim().to_owned();
                // The members may have changed since the sheet was opened.
                let both_manual = matches!(
                    (&album.kind, &sheet.kind),
                    (AlbumKind::Manual { .. }, AlbumKind::Manual { .. })
                );
                if !both_manual {
                    album.kind = sheet.kind;
                }
                if !matches!(album.kind, AlbumKind::Manual { .. })
                    && self
                        .removed_album_members
                        .as_ref()
                        .is_some_and(|removed| removed.album == id)
                {
                    self.removed_album_members = None;
                }
                let mut effects = vec![self.save()];
                if rules_changed && self.source == Some(ActiveSource::Album(id)) {
                    effects.extend(self.requery());
                }
                return effects;
            }
            None => match self.config.organization.create(sheet.name, sheet.kind) {
                Some(id) => id,
                None => {
                    self.tell(Severity::Error, "Could not create the album");
                    return Vec::new();
                }
            },
        };
        let chosen = match self.config.organization.album(id).map(|album| &album.kind) {
            Some(AlbumKind::Manual { members }) => members.clone(),
            _ => BTreeSet::new(),
        };
        let mut effects = self.choose(id, &chosen);
        effects.extend(self.open_source(ActiveSource::Album(id)));
        effects.push(self.save());
        effects
    }

    pub(super) fn delete_album(&mut self, id: AlbumId) -> Vec<Effect> {
        if !self.organization_writable() {
            return Vec::new();
        }
        self.config.organization.albums.retain(|a| a.id != id);
        if self
            .removed_album_members
            .as_ref()
            .is_some_and(|removed| removed.album == id)
        {
            self.removed_album_members = None;
        }
        self.relocation.forget_album(id);
        let mut effects = if self.source == Some(ActiveSource::Album(id)) {
            self.open_source(ActiveSource::AllPhotos)
        } else {
            Vec::new()
        };
        effects.push(self.save());
        effects
    }

    pub(super) fn add_to_album(&mut self, id: AlbumId) -> Vec<Effect> {
        self.add_paths_to_album(id, self.selected_paths())
    }

    fn add_paths_to_album(&mut self, id: AlbumId, paths: BTreeSet<PathBuf>) -> Vec<Effect> {
        if !self.organization_writable() || paths.is_empty() {
            return Vec::new();
        }
        let Some(album) = self
            .config
            .organization
            .albums
            .iter_mut()
            .find(|a| a.id == id)
        else {
            return Vec::new();
        };
        let AlbumKind::Manual { members } = &mut album.kind else {
            return Vec::new();
        };
        let before = members.len();
        members.extend(paths.iter().cloned());
        let count = members.len() - before;
        let name = album.name.clone();
        self.dialog = None;
        let noun = if count == 1 { "photo" } else { "photos" };
        self.tell(Severity::Info, format!("Added {count} {noun} to {name}"));
        let mut effects = vec![self.save()];
        effects.extend(self.choose(id, &paths));
        effects.extend(self.requery());
        effects.extend(self.look_for_moves());
        effects
    }

    pub(super) fn remove_from_album(&mut self) -> Vec<Effect> {
        if !self.organization_writable() {
            return Vec::new();
        }
        let Some(ActiveSource::Album(id)) = self.source else {
            return Vec::new();
        };
        let paths: BTreeSet<_> = self
            .selection
            .in_order(self.library.shown())
            .into_iter()
            .filter_map(|id| self.library.asset(id))
            .flat_map(|a| a.files().map(|f| f.path().to_path_buf()))
            .collect();
        let Some(album) = self
            .config
            .organization
            .albums
            .iter_mut()
            .find(|a| a.id == id)
        else {
            return Vec::new();
        };
        let AlbumKind::Manual { members } = &mut album.kind else {
            return Vec::new();
        };
        let removed: BTreeSet<_> = members.intersection(&paths).cloned().collect();
        if removed.is_empty() {
            return Vec::new();
        }
        members.retain(|p| !removed.contains(p));
        let name = album.name.clone();
        self.removed_album_members = Some(RemovedAlbumMembers {
            album: id,
            paths: removed,
            serial: self.relocation.tick(),
        });
        self.tell(
            Severity::Info,
            format!("Removed photos from {name}. Undo is available in the sidebar."),
        );
        let mut effects = vec![self.save()];
        effects.extend(self.requery());
        effects
    }

    pub(super) fn undo_album_change(&mut self) -> Vec<Effect> {
        if matches!(self.album_undo(), Some(AlbumUndo::Repaired(_))) {
            return self.undo_repair();
        }
        if !self.organization_writable() {
            return Vec::new();
        }
        let Some(removed) = self.removed_album_members.take() else {
            return Vec::new();
        };
        let Some(album) = self
            .config
            .organization
            .albums
            .iter_mut()
            .find(|a| a.id == removed.album)
        else {
            self.tell(
                Severity::Warning,
                "Cannot restore photos because the album no longer exists",
            );
            return Vec::new();
        };
        let AlbumKind::Manual { members } = &mut album.kind else {
            self.tell(Severity::Warning, "Cannot restore photos to a smart album");
            return Vec::new();
        };
        let before = members.len();
        members.extend(removed.paths.iter().cloned());
        let name = album.name.clone();
        if members.len() == before {
            self.tell(Severity::Info, format!("Photos already belong to {name}"));
            return Vec::new();
        }
        self.tell(Severity::Info, format!("Restored photos to {name}"));
        let mut effects = vec![self.save()];
        if self.source == Some(ActiveSource::Album(removed.album)) {
            let loaded: BTreeSet<_> = self
                .library
                .assets()
                .iter()
                .flat_map(|a| a.files().map(|f| f.path().to_path_buf()))
                .collect();
            if removed.paths.is_subset(&loaded) {
                effects.extend(self.requery());
            } else {
                effects.extend(self.open_source(ActiveSource::Album(removed.album)));
                return effects;
            }
        }
        effects.extend(self.look_for_moves());
        effects
    }

    /// What the sidebar's Undo takes back: the newest of a removal and a repair.
    pub(crate) fn album_undo(&self) -> Option<AlbumUndo<'_>> {
        match (&self.removed_album_members, &self.relocation.undo) {
            (Some(removed), Some(repaired)) if repaired.serial > removed.serial => {
                Some(AlbumUndo::Repaired(repaired))
            }
            (Some(removed), _) => Some(AlbumUndo::Removed(removed)),
            (None, Some(repaired)) => Some(AlbumUndo::Repaired(repaired)),
            (None, None) => None,
        }
    }

    /// Says which members of the open album are not there, in place of what was said before.
    pub(super) fn note_missing_members(&mut self) {
        let before = std::mem::take(&mut self.relocation.missing);
        self.scan_warnings
            .retain(|note| !before.contains(&note.path));
        let Some(ActiveSource::Album(id)) = self.source else {
            return;
        };
        let Some(album) = self.config.organization.album(id) else {
            return;
        };
        let AlbumKind::Manual { members } = &album.kind else {
            return;
        };
        let found: BTreeSet<_> = self
            .library
            .assets()
            .iter()
            .flat_map(|a| a.files().map(|f| f.path().to_path_buf()))
            .collect();
        let noted: BTreeSet<_> = self.scan_warnings.iter().map(|w| w.path.clone()).collect();
        let missing = members.difference(&found);
        let missing: BTreeSet<PathBuf> = missing
            .filter(|path| !noted.contains(*path))
            .cloned()
            .collect();
        self.scan_warnings
            .extend(missing.iter().map(|path| ScanNote {
                path: path.clone(),
                text: self.relocation.words_for(id, path).unwrap_or_else(|| {
                    format!(
                        "{} is unavailable. Album membership is retained.",
                        path.display()
                    )
                }),
            }));
        self.relocation.missing = missing;
    }
}
