use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::path::PathBuf;
use std::time::SystemTime;

use crema_core::{
    Asset, AssetId, Direction, EditParams, Flag, Query, Rating, RatingFilter, SortKey,
};
use crema_io::xmp::SidecarChange;
use crema_library::{Config, Root};
use iced::Size;
use iced::widget::image::Handle;

use crate::grid::{self, Layout};
use crate::keymap::{self, Action, KeySpec, Mods, Scope, Step};
use crate::library::{Arrival, Library};
use crate::selection::Selection;
use crate::writer::Written;

pub const SIDEBAR_W: f32 = 200.0;
pub const TOOLBAR_H: f32 = 38.0;
pub const FILTER_BAR_H: f32 = 32.0;
pub const STATUS_H: f32 = 30.0;

/// A decoded thumbnail, ready for the GPU.
#[derive(Clone, Debug)]
pub struct ThumbImage {
    pub handle: Handle,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug)]
pub enum Thumb {
    Pending,
    Ready(ThumbImage),
    /// Why there is no thumbnail, shown on hover.
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Grid,
    Viewer(AssetId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dialog {
    /// Move these assets to the trash, in grid order.
    Trash(Vec<AssetId>),
}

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
}

impl FilterItem {
    pub const ALL: [FilterItem; 9] = [
        FilterItem::Unrated,
        FilterItem::UnratedOrBetter,
        FilterItem::AtLeast(1),
        FilterItem::AtLeast(2),
        FilterItem::AtLeast(3),
        FilterItem::AtLeast(4),
        FilterItem::Five,
        FilterItem::Flagged,
        FilterItem::Rejected,
    ];

    fn criteria(self) -> (RatingFilter, Option<Flag>) {
        let at_least = |stars| RatingFilter::AtLeast(Rating::new(stars).unwrap_or(Rating::MAX));
        match self {
            FilterItem::Unrated => (RatingFilter::Unrated, None),
            FilterItem::UnratedOrBetter => (RatingFilter::default(), None),
            FilterItem::AtLeast(stars) => (at_least(stars), None),
            FilterItem::Five => (RatingFilter::AtLeast(Rating::MAX), None),
            FilterItem::Flagged => (RatingFilter::default(), Some(Flag::Picked)),
            FilterItem::Rejected => (RatingFilter::default(), Some(Flag::Rejected)),
        }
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
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortChoice(pub SortKey);

impl SortChoice {
    pub const ALL: [SortChoice; 3] = [
        SortChoice(SortKey::Name),
        SortChoice(SortKey::Captured),
        SortChoice(SortKey::Modified),
    ];
}

impl fmt::Display for SortChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            SortKey::Name => "Name",
            SortKey::Captured => "Capture Date",
            SortKey::Modified => "Modified Date",
        })
    }
}

/// A sidecar's state as read again after another app may have changed it.
#[derive(Clone, Debug, PartialEq)]
pub struct Reread {
    pub id: AssetId,
    pub sidecar_mtime: Option<SystemTime>,
    pub rating: Rating,
    pub flag: Flag,
    pub edits: EditParams,
}

#[derive(Clone, Debug)]
pub enum Message {
    Scanned {
        generation: u64,
        arrivals: Vec<Arrival>,
        warnings: Vec<String>,
    },
    ScanFinished {
        generation: u64,
    },
    Thumb {
        generation: u64,
        id: AssetId,
        result: Result<ThumbImage, String>,
    },
    /// A thumbnail job that panicked. The pool cannot say which generation asked for it, so
    /// only a cell still waiting for its thumbnail takes the failure.
    ThumbPanicked {
        id: AssetId,
        reason: String,
    },
    Written(Written),
    Reread {
        generation: u64,
        rereads: Vec<Reread>,
    },
    Trashed(Vec<(AssetId, Result<(), String>)>),
    Failed(String),
    Key(KeySpec, Mods),
    Modifiers(Mods),
    Action(Action),
    CellPressed(AssetId),
    CellOpened(AssetId),
    Scrolled {
        offset_y: f32,
        viewport: Size,
    },
    /// Scrolls the grid to an offset, as a script or the scrollbar would.
    ScrollTo(f32),
    WindowResized(Size),
    WindowFocused,
    Sort(SortChoice),
    ToggleDirection,
    Filter(FilterItem),
    Search(String),
    ThumbSize(u32),
    SelectFolder(usize),
    ToggleSubfolders(usize),
    RemoveFolder(usize),
    FolderInput(String),
    AddFolder,
    ToggleSidebar,
    DismissNotice,
}

#[derive(Clone, Debug)]
pub struct ThumbRequest {
    pub id: AssetId,
    pub index: usize,
    pub asset: Asset,
    pub edits: EditParams,
}

#[derive(Clone, Debug)]
pub struct Recheck {
    pub id: AssetId,
    pub asset: Asset,
    pub known: Option<SystemTime>,
}

/// Work `update` asks the shell to do. `update` never touches the disk or a thread itself.
#[derive(Clone, Debug)]
pub enum Effect {
    Scan {
        generation: u64,
        root: Root,
    },
    /// Queue `requests` and order the queue by distance from `visible`, dropping waiting
    /// jobs further than one screen away.
    Thumbs {
        generation: u64,
        requests: Vec<ThumbRequest>,
        visible: Range<usize>,
    },
    CancelThumbs,
    Write {
        id: AssetId,
        asset: Asset,
        change: Box<SidecarChange>,
        seq: u64,
    },
    Recheck {
        generation: u64,
        entries: Vec<Recheck>,
    },
    Trash(Vec<(AssetId, Asset)>),
    SaveConfig(Config),
    ScrollTo(f32),
}

pub struct App {
    pub(crate) config: Config,
    pub(crate) folder: Option<usize>,
    pub(crate) library: Library,
    pub(crate) scan_generation: u64,
    pub(crate) scanning: bool,
    pub(crate) scan_warnings: usize,
    pub(crate) selection: Selection,
    pub(crate) route: Route,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) thumbs: HashMap<AssetId, Thumb>,
    requested_visible: Option<Range<usize>>,
    pub(crate) window: Size,
    pub(crate) grid_size: Size,
    pub(crate) scroll_y: f32,
    modifiers: Mods,
    pub(crate) sidebar: bool,
    pub(crate) folder_input: String,
    writes: HashMap<AssetId, u64>,
    next_seq: u64,
    pub(crate) notice: Option<String>,
}

impl App {
    /// `open` are folders named on the command line, already canonical; each becomes a root
    /// if it is not one, and the first is shown. Otherwise the first configured root is.
    pub fn new(mut config: Config, open: Vec<PathBuf>, window: Size) -> (App, Vec<Effect>) {
        let mut effects = Vec::new();
        let mut first = None;
        let roots_before = config.roots.len();
        for path in open {
            let index = match config.roots.iter().position(|r| r.path == path) {
                Some(index) => index,
                None => {
                    config.roots.push(Root {
                        path,
                        subfolders: true,
                    });
                    config.roots.len() - 1
                }
            };
            first.get_or_insert(index);
        }
        if config.roots.len() != roots_before {
            effects.push(Effect::SaveConfig(config.clone()));
        }
        let folder = first.or((!config.roots.is_empty()).then_some(0));
        let mut app = App {
            config,
            folder: None,
            library: Library::default(),
            scan_generation: 0,
            scanning: false,
            scan_warnings: 0,
            selection: Selection::default(),
            route: Route::Grid,
            dialog: None,
            thumbs: HashMap::new(),
            requested_visible: None,
            window,
            grid_size: Size::ZERO,
            scroll_y: 0.0,
            modifiers: Mods::NONE,
            sidebar: true,
            folder_input: String::new(),
            writes: HashMap::new(),
            next_seq: 0,
            notice: None,
        };
        app.grid_size = app.grid_size_for(window);
        if let Some(index) = folder {
            effects.extend(app.open_folder(index));
        }
        (app, effects)
    }

    pub fn update(&mut self, message: Message) -> Vec<Effect> {
        match message {
            Message::Scanned {
                generation,
                arrivals,
                warnings,
            } => {
                if generation != self.scan_generation {
                    return Vec::new();
                }
                if arrivals.is_empty() && self.library.total() == 0 {
                    self.notice = warnings.first().cloned().or(self.notice.take());
                }
                self.scan_warnings += warnings.len();
                self.library.add(arrivals);
                self.requery()
            }
            Message::ScanFinished { generation } => {
                if generation == self.scan_generation {
                    self.scanning = false;
                }
                Vec::new()
            }
            Message::Thumb {
                generation,
                id,
                result,
            } => {
                if generation == self.scan_generation && self.library.position(id).is_some() {
                    let thumb = match result {
                        Ok(image) => Thumb::Ready(image),
                        Err(reason) => Thumb::Failed(reason),
                    };
                    self.thumbs.insert(id, thumb);
                }
                Vec::new()
            }
            Message::ThumbPanicked { id, reason } => {
                if let Some(thumb @ Thumb::Pending) = self.thumbs.get_mut(&id) {
                    *thumb = Thumb::Failed(reason);
                }
                Vec::new()
            }
            Message::Written(written) => {
                if self
                    .writes
                    .get(&written.id)
                    .is_some_and(|&seq| seq <= written.seq)
                {
                    self.writes.remove(&written.id);
                }
                match written.result {
                    Ok(mtime) => self.library.set_sidecar_mtime(written.id, mtime),
                    Err(reason) => self.notice = Some(reason),
                }
                Vec::new()
            }
            Message::Reread {
                generation,
                rereads,
            } => {
                if generation != self.scan_generation {
                    return Vec::new();
                }
                let mut changed = false;
                for reread in rereads {
                    if self.writes.contains_key(&reread.id) {
                        continue;
                    }
                    if let Some(meta) = self.library.meta_mut(reread.id) {
                        meta.rating = reread.rating;
                        meta.flag = reread.flag;
                        meta.edits = reread.edits;
                        changed = true;
                    }
                    self.library
                        .set_sidecar_mtime(reread.id, reread.sidecar_mtime);
                }
                if changed { self.requery() } else { Vec::new() }
            }
            Message::Trashed(results) => {
                let mut gone = Vec::new();
                for (id, result) in results {
                    match result {
                        Ok(()) => gone.push(id),
                        Err(reason) => self.notice = Some(reason),
                    }
                }
                for id in &gone {
                    self.thumbs.remove(id);
                }
                self.library.remove(&gone);
                self.requery()
            }
            Message::Failed(reason) => {
                self.notice = Some(reason);
                Vec::new()
            }
            Message::Key(key, mods) => match keymap::lookup(key, mods, self.scope()) {
                Some(action) => self.act(action),
                None => Vec::new(),
            },
            Message::Modifiers(mods) => {
                self.modifiers = mods;
                Vec::new()
            }
            Message::Action(action) => self.act(action),
            Message::CellPressed(id) => {
                if self.modifiers.command {
                    self.selection.toggle(id);
                } else if self.modifiers.shift {
                    self.selection.extend_to(id, self.library.shown());
                } else {
                    self.selection.select_only(id);
                }
                Vec::new()
            }
            Message::CellOpened(id) => {
                self.selection.select_only(id);
                self.route = Route::Viewer(id);
                self.refresh_thumbs()
            }
            Message::Scrolled { offset_y, viewport } => {
                self.scroll_y = offset_y;
                self.grid_size = viewport;
                self.refresh_thumbs()
            }
            Message::ScrollTo(y) => {
                let count = self.library.shown().len();
                let end = (self.layout().content_height(count) - self.grid_size.height).max(0.0);
                self.scroll_y = y.clamp(0.0, end);
                let mut effects = vec![Effect::ScrollTo(self.scroll_y)];
                effects.extend(self.refresh_thumbs());
                effects
            }
            Message::WindowResized(size) => {
                self.window = size;
                self.grid_size = self.grid_size_for(size);
                self.refresh_thumbs()
            }
            Message::WindowFocused => self.recheck(),
            Message::Sort(SortChoice(key)) => {
                self.config.last_query.sort = key;
                self.query_changed()
            }
            Message::ToggleDirection => {
                self.config.last_query.dir = match self.config.last_query.dir {
                    Direction::Ascending => Direction::Descending,
                    Direction::Descending => Direction::Ascending,
                };
                self.query_changed()
            }
            Message::Filter(item) => {
                (self.config.last_query.rating, self.config.last_query.flag) = item.criteria();
                self.query_changed()
            }
            Message::Search(prefix) => {
                self.config.last_query.name_prefix = prefix;
                self.query_changed()
            }
            Message::ThumbSize(size) => self.set_thumb_size(size),
            Message::SelectFolder(index) => {
                if self.folder == Some(index) || index >= self.config.roots.len() {
                    Vec::new()
                } else {
                    self.open_folder(index)
                }
            }
            Message::ToggleSubfolders(index) => {
                let Some(root) = self.config.roots.get_mut(index) else {
                    return Vec::new();
                };
                root.subfolders = !root.subfolders;
                let mut effects = vec![self.save()];
                if self.folder == Some(index) {
                    effects.extend(self.open_folder(index));
                }
                effects
            }
            Message::RemoveFolder(index) => {
                if index >= self.config.roots.len() {
                    return Vec::new();
                }
                self.config.roots.remove(index);
                let mut effects = vec![self.save()];
                match self.folder {
                    Some(open) if open == index => {
                        self.folder = None;
                        if self.config.roots.is_empty() {
                            effects.extend(self.close_folder());
                        } else {
                            effects.extend(self.open_folder(0));
                        }
                    }
                    Some(open) if open > index => self.folder = Some(open - 1),
                    _ => {}
                }
                effects
            }
            Message::FolderInput(text) => {
                self.folder_input = text;
                Vec::new()
            }
            Message::AddFolder => {
                let text = std::mem::take(&mut self.folder_input);
                let Some(path) = folder_path(text.trim()) else {
                    return Vec::new();
                };
                let index = match self.config.roots.iter().position(|r| r.path == path) {
                    Some(index) => index,
                    None => {
                        self.config.roots.push(Root {
                            path,
                            subfolders: true,
                        });
                        self.config.roots.len() - 1
                    }
                };
                let mut effects = vec![self.save()];
                effects.extend(self.open_folder(index));
                effects
            }
            Message::ToggleSidebar => {
                self.sidebar = !self.sidebar;
                self.grid_size = self.grid_size_for(self.window);
                self.refresh_thumbs()
            }
            Message::DismissNotice => {
                self.notice = None;
                Vec::new()
            }
        }
    }

    pub fn scope(&self) -> Scope {
        match (&self.dialog, self.route) {
            (Some(_), _) => Scope::Dialog,
            (None, Route::Grid) => Scope::Grid,
            (None, Route::Viewer(_)) => Scope::Viewer,
        }
    }

    pub fn layout(&self) -> Layout {
        Layout::new(self.grid_size.width, self.config.thumbnail_size)
    }

    pub fn scan_done(&self) -> bool {
        !self.scanning
    }

    pub fn writes_pending(&self) -> usize {
        self.writes.len()
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Every shown asset whose thumbnail the grid is showing has arrived or failed.
    pub fn visible_thumbs_settled(&self) -> bool {
        self.visible_range().all(|i| {
            let id = self.library.shown()[i];
            matches!(
                self.thumbs.get(&id),
                Some(Thumb::Ready(_) | Thumb::Failed(_))
            )
        })
    }

    /// `Item 3,358 of 3,456; 1 Selected; Sort: Name ↑`
    pub fn status(&self) -> String {
        let query = &self.config.last_query;
        let arrow = match query.dir {
            Direction::Ascending => "↑",
            Direction::Descending => "↓",
        };
        let sort = format!("Sort: {} {arrow}", SortChoice(query.sort));
        let count = self.library.shown().len();
        let selected = format!("{} Selected", thousands(self.selection.len()));
        match self
            .selection
            .focus()
            .and_then(|id| self.library.position(id))
        {
            Some(index) => format!(
                "Item {} of {}; {selected}; {sort}",
                thousands(index + 1),
                thousands(count)
            ),
            None => {
                let noun = if count == 1 { "Item" } else { "Items" };
                format!("{} {noun}; {selected}; {sort}", thousands(count))
            }
        }
    }

    fn grid_size_for(&self, window: Size) -> Size {
        let sidebar = if self.sidebar { SIDEBAR_W } else { 0.0 };
        Size::new(
            (window.width - sidebar).max(0.0),
            (window.height - TOOLBAR_H - FILTER_BAR_H - STATUS_H).max(0.0),
        )
    }

    fn visible_range(&self) -> Range<usize> {
        let count = self.library.shown().len();
        match self.route {
            Route::Grid => {
                let layout = self.layout();
                let rows = layout.visible_rows(self.scroll_y, self.grid_size.height, count);
                layout.indices(rows, count)
            }
            Route::Viewer(id) => self.library.position(id).map_or(0..0, |i| i..i + 1),
        }
    }

    fn save(&self) -> Effect {
        Effect::SaveConfig(self.config.clone())
    }

    fn open_folder(&mut self, index: usize) -> Vec<Effect> {
        let mut effects = self.close_folder();
        self.folder = Some(index);
        self.scanning = true;
        effects.push(Effect::Scan {
            generation: self.scan_generation,
            root: self.config.roots[index].clone(),
        });
        effects
    }

    fn close_folder(&mut self) -> Vec<Effect> {
        self.scan_generation += 1;
        self.scanning = false;
        self.scan_warnings = 0;
        self.library = Library::default();
        self.thumbs.clear();
        self.selection.clear();
        self.route = Route::Grid;
        self.dialog = None;
        self.scroll_y = 0.0;
        self.requested_visible = None;
        vec![Effect::CancelThumbs, Effect::ScrollTo(0.0)]
    }

    fn query_changed(&mut self) -> Vec<Effect> {
        let mut effects = vec![self.save()];
        effects.extend(self.requery());
        effects.extend(self.reveal_focus());
        effects
    }

    /// Recomputes the shown list. A focused asset the query no longer shows hands the focus
    /// to the asset that takes its place.
    fn requery(&mut self) -> Vec<Effect> {
        let old = self
            .selection
            .focus()
            .and_then(|id| self.library.position(id));
        self.library.requery(&self.config.last_query);
        let shown = self.library.shown();
        let fallback = old.and_then(|i| shown.get(i.min(shown.len().saturating_sub(1))).copied());
        self.selection.retain(shown, fallback);
        if let Route::Viewer(id) = self.route
            && self.library.position(id).is_none()
        {
            self.route = self.selection.focus().map_or(Route::Grid, Route::Viewer);
        }
        // Waiting jobs carry their old grid positions; ask again with the new ones.
        self.thumbs
            .retain(|_, thumb| !matches!(thumb, Thumb::Pending));
        self.requested_visible = None;
        self.refresh_thumbs()
    }

    /// Requests thumbnails for the visible cells and one screen around them, reorders the
    /// pool around the visible ones, and evicts decoded thumbnails more than three screens
    /// away so memory stays bounded on a large folder.
    fn refresh_thumbs(&mut self) -> Vec<Effect> {
        let visible = self.visible_range();
        let count = self.library.shown().len();
        let margin = visible.len();
        let want = visible.start.saturating_sub(margin)..(visible.end + margin).min(count);
        let keep = visible.start.saturating_sub(3 * margin)..(visible.end + 3 * margin).min(count);
        let library = &self.library;
        self.thumbs.retain(|&id, thumb| {
            let Some(index) = library.position(id) else {
                return false;
            };
            match thumb {
                Thumb::Ready(_) => keep.contains(&index),
                Thumb::Pending => want.contains(&index),
                Thumb::Failed(_) => true,
            }
        });
        let mut requests = Vec::new();
        for index in want {
            let id = library.shown()[index];
            if self.thumbs.contains_key(&id) {
                continue;
            }
            let (Some(asset), Some(meta)) = (library.asset(id), library.meta(id)) else {
                continue;
            };
            self.thumbs.insert(id, Thumb::Pending);
            requests.push(ThumbRequest {
                id,
                index,
                asset: asset.clone(),
                edits: meta.edits.clone(),
            });
        }
        if requests.is_empty() && self.requested_visible.as_ref() == Some(&visible) {
            return Vec::new();
        }
        self.requested_visible = Some(visible.clone());
        vec![Effect::Thumbs {
            generation: self.scan_generation,
            requests,
            visible,
        }]
    }

    fn recheck(&self) -> Vec<Effect> {
        let entries: Vec<Recheck> = self
            .library
            .assets()
            .iter()
            .map(|asset| (asset.id(), asset))
            .filter(|(id, _)| !self.writes.contains_key(id))
            .map(|(id, asset)| Recheck {
                id,
                asset: asset.clone(),
                known: self.library.sidecar_mtime(id),
            })
            .collect();
        if entries.is_empty() {
            return Vec::new();
        }
        vec![Effect::Recheck {
            generation: self.scan_generation,
            entries,
        }]
    }

    fn act(&mut self, action: Action) -> Vec<Effect> {
        match action {
            Action::Rate(stars) => match Rating::new(stars) {
                Some(rating) => self.tag(SidecarChange {
                    rating: Some(rating),
                    ..SidecarChange::default()
                }),
                None => Vec::new(),
            },
            Action::SetFlag(flag) => self.tag(SidecarChange {
                flag: Some(flag),
                ..SidecarChange::default()
            }),
            Action::Move(step) => self.step(step, false),
            Action::Extend(step) => self.step(step, true),
            Action::SelectAll => {
                self.selection.select_all(self.library.shown());
                Vec::new()
            }
            Action::Open => match self.selection.focus() {
                Some(id) => {
                    self.route = Route::Viewer(id);
                    self.refresh_thumbs()
                }
                None => Vec::new(),
            },
            Action::Close => {
                self.route = Route::Grid;
                let mut effects = self.reveal_focus();
                effects.extend(self.refresh_thumbs());
                effects
            }
            Action::Trash => {
                let ids = self.selection.in_order(self.library.shown());
                if !ids.is_empty() {
                    self.dialog = Some(Dialog::Trash(ids));
                }
                Vec::new()
            }
            Action::Confirm => match self.dialog.take() {
                Some(Dialog::Trash(ids)) => {
                    let assets: Vec<(AssetId, Asset)> = ids
                        .into_iter()
                        .filter_map(|id| self.library.asset(id).map(|a| (id, a.clone())))
                        .collect();
                    vec![Effect::Trash(assets)]
                }
                None => Vec::new(),
            },
            Action::Cancel => {
                self.dialog = None;
                Vec::new()
            }
            Action::Larger => {
                self.set_thumb_size(self.config.thumbnail_size.saturating_add(grid::THUMB_STEP))
            }
            Action::Smaller => {
                self.set_thumb_size(self.config.thumbnail_size.saturating_sub(grid::THUMB_STEP))
            }
        }
    }

    /// Applies a rating or flag to every selected asset, in memory at once and to its
    /// sidecar through the writer.
    fn tag(&mut self, change: SidecarChange) -> Vec<Effect> {
        let mut effects = Vec::new();
        for id in self.selection.in_order(self.library.shown()) {
            let Some(asset) = self.library.asset(id).cloned() else {
                continue;
            };
            let Some(meta) = self.library.meta_mut(id) else {
                continue;
            };
            let before = (meta.rating, meta.flag);
            meta.rating = change.rating.unwrap_or(meta.rating);
            meta.flag = change.flag.unwrap_or(meta.flag);
            if (meta.rating, meta.flag) == before {
                continue;
            }
            self.next_seq += 1;
            self.writes.insert(id, self.next_seq);
            effects.push(Effect::Write {
                id,
                asset,
                change: Box::new(change.clone()),
                seq: self.next_seq,
            });
        }
        if !effects.is_empty() {
            effects.extend(self.requery());
        }
        effects
    }

    fn step(&mut self, step: Step, extend: bool) -> Vec<Effect> {
        let count = self.library.shown().len();
        if count == 0 {
            return Vec::new();
        }
        let layout = self.layout();
        let columns = layout.columns;
        let page = columns * layout.rows_per_screen(self.grid_size.height);
        let last = count - 1;
        let current = self
            .selection
            .focus()
            .and_then(|id| self.library.position(id));
        let target = match (current, step) {
            (_, Step::First) => 0,
            (_, Step::Last) => last,
            (None, _) => 0,
            (Some(i), Step::Left) => i.saturating_sub(1),
            (Some(i), Step::Right) => (i + 1).min(last),
            (Some(i), Step::Up) => i.checked_sub(columns).unwrap_or(i),
            (Some(i), Step::Down) if i + columns <= last => i + columns,
            (Some(i), Step::Down) if i / columns < last / columns => last,
            (Some(i), Step::Down) => i,
            (Some(i), Step::PageUp) => i.saturating_sub(page),
            (Some(i), Step::PageDown) => (i + page).min(last),
        };
        let id = self.library.shown()[target];
        if extend {
            self.selection.extend_to(id, self.library.shown());
        } else {
            self.selection.select_only(id);
        }
        if let Route::Viewer(_) = self.route {
            self.route = Route::Viewer(id);
        }
        let mut effects = self.reveal_focus();
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// Scrolls the grid so the focused cell is in view.
    fn reveal_focus(&mut self) -> Vec<Effect> {
        let Some(index) = self
            .selection
            .focus()
            .and_then(|id| self.library.position(id))
        else {
            return Vec::new();
        };
        match self
            .layout()
            .reveal(index, self.scroll_y, self.grid_size.height)
        {
            Some(y) => {
                self.scroll_y = y;
                vec![Effect::ScrollTo(y)]
            }
            None => Vec::new(),
        }
    }

    fn set_thumb_size(&mut self, size: u32) -> Vec<Effect> {
        let size = size.clamp(grid::MIN_THUMB, grid::MAX_THUMB);
        if size == self.config.thumbnail_size {
            return Vec::new();
        }
        self.config.thumbnail_size = size;
        let mut effects = vec![self.save()];
        effects.extend(self.reveal_focus());
        effects.extend(self.refresh_thumbs());
        effects
    }
}

/// A typed folder path, with a leading `~` meaning the home directory.
fn folder_path(text: &str) -> Option<PathBuf> {
    if text.is_empty() {
        return None;
    }
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let home = std::env::var_os("HOME")?;
            Some(PathBuf::from(home).join(rest.trim_start_matches('/')))
        }
        _ => Some(PathBuf::from(text)),
    }
}

/// `3456` as `3,456`.
pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests;
