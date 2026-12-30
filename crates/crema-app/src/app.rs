use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use crema_core::{Asset, AssetId, Direction, KeywordPath, SortKey};
use crema_io::xmp::{EditsLock, SidecarStamp};
use crema_library::{ActiveSource, AlbumId, AlbumKind, Config, Root, Scanned, WindowPlacement};
use iced::{Point, Size};

use crate::compare::Compare;
use crate::export::{ExportSheet, Phase};
use crate::grid::{self, Layout};
use crate::identities::Identities;
use crate::keymap::{self, Action, KeySpec, Mods, Scope, Step};
use crate::library::{Library, Recheck};
use crate::selection::Selection;
use crate::viewer::{PanelLayout, Viewer};

mod actions;
mod comparing;
mod cropping;
mod culling;
mod exporting;
mod filtering;
mod keywording;
mod masking;
mod messages;
mod organization;
mod pasting;
mod presets;
mod recognition;
pub mod recovering;
mod relocating;
mod saving;
mod scanning;
mod sources;
mod spotting;
mod thumbnails;
mod trashing;
mod undoing;
mod viewing;
mod warnings;

pub use messages::{CropEdit, Effect, Message};

pub use comparing::{CAPTION_H, COMPARE_BAR_H, PANE_GAP};
pub(crate) use culling::not_measured;
pub use culling::{Culling, Pass, Tone, caption, verdict_words};
pub use filtering::{EditChoice, RuleFlag, RuleRating, SortChoice, TypeChoice};
pub use masking::MaskEdit;
pub(crate) use organization::AlbumUndo;
pub use organization::{AlbumEdit, AlbumSheet};
pub use recognition::{
    Ask, Naming, PeoplePage, Recognizing, Who, cover, faces_shown, species_name, stranger_faces,
};
use recovering::Recovering;
pub use relocating::Relocation;
use scanning::Scan;
pub use scanning::{Rechecked, Reread, RootCheck};
pub use spotting::SpotEdit;
use thumbnails::Thumbnails;
pub use thumbnails::{Thumb, ThumbImage, ThumbRequest};
pub use trashing::Doomed;
use trashing::Trashing;
use undoing::{Tag, Tagged};

pub use keywording::{KEYWORD_FIELD, KeywordEdit, KeywordFilter, KeywordList, KeywordSheet};
pub use pasting::{Copied, PasteSheet};
pub use presets::{PresetEdit, PresetSheet, with_preset};
pub use saving::{Quit, Saves};

pub const SIDEBAR_W: f32 = 200.0;
pub const TOOLBAR_H: f32 = 38.0;
pub const FILTER_BAR_H: f32 = 32.0;
pub const STATUS_H: f32 = 30.0;
/// The viewer's left rail, right panel, and filmstrip.
pub const RAIL_W: f32 = 44.0;
pub const PANEL_W: f32 = 300.0;
pub const FILM_H: f32 = 84.0;

pub enum Route {
    Grid,
    Viewer(Box<Viewer>),
    Compare(Box<Compare>),
    People(PeoplePage),
    /// The bursts of a folder; what it shows is in `App::culling`.
    Cull,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    /// Move these assets to the trash, in grid order.
    Trash(Vec<AssetId>),
    Export(Box<ExportSheet>),
    Keywords(Box<KeywordSheet>),
    FilterKeywords(Box<KeywordFilter>),
    /// Paste Special: pick the sections to paste.
    PasteSpecial(Box<PasteSheet>),
    Presets(Box<PresetSheet>),
    /// The keyboard help overlay.
    Help,
    Settings,
    /// The changes that could not be saved, with Retry; when quitting, also Quit Anyway.
    Unsaved,
    /// Quitting, albums and settings could not be written: Retry, or Quit Anyway.
    SettingsUnsaved,
    /// What an earlier session could not save, and has to be chosen about or waits.
    Recovered,
    /// The files the scan could not read in full.
    ScanWarnings(usize),
    Album(Box<AlbumSheet>),
    PhotoContext {
        at: Point,
    },
    AddToAlbum {
        query: String,
    },
    DeleteAlbum(AlbumId),
    FolderSettings {
        root: PathBuf,
        subfolders: bool,
    },
}

/// How much a notice matters, which sets its color and how long it stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// Something the user just did took effect.
    Info,
    /// Something was left undone, with nothing lost.
    Warning,
    /// Something failed. Stays until dismissed or replaced.
    Error,
}

impl Severity {
    /// How long a notice stays, unless it stays until dismissed.
    fn lifetime(self) -> Option<Duration> {
        match self {
            Severity::Info => Some(Duration::from_secs(4)),
            Severity::Warning => Some(Duration::from_secs(10)),
            Severity::Error => None,
        }
    }
}

/// What the status bar says. `serial` tells it from a later notice with the same words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub words: String,
    pub severity: Severity,
    serial: u64,
}

/// Why the grid has nothing to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyGrid {
    /// No folder has been added.
    FirstRun,
    EmptyFolder,
    EmptyManualAlbum,
    EmptySmartAlbum,
    Unavailable,
    /// There are pictures, and the filter or search hides them all.
    Filtered,
}

/// A file the scan could not read in full, and what went wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanNote {
    pub path: PathBuf,
    pub text: String,
}

pub struct App {
    pub(crate) config: Config,
    pub(crate) source: Option<ActiveSource>,
    pub(crate) picking_folder: bool,
    pub(crate) settings_error: Option<String>,
    pub(crate) unknown_metadata: BTreeSet<AssetId>,
    edit_filter: filtering::EditRefresh,
    pub(crate) library: Library,
    pub(crate) scan: Scan,
    pub(crate) identities: Identities,
    pub(crate) scan_warnings: Vec<ScanNote>,
    /// Why an asset's tile shows less than its files hold.
    pub(crate) warned: HashMap<AssetId, String>,
    pub(crate) selection: Selection,
    pub(crate) album_drag: Option<organization::AlbumDrag>,
    pub(crate) removed_album_members: Option<organization::RemovedAlbumMembers>,
    album_pointer: Option<Point>,
    pub(crate) route: Route,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) thumbs: Thumbnails,
    pub(crate) window: Size,
    position: Option<Point>,
    pub(crate) grid_size: Size,
    pub(crate) scroll_y: f32,
    modifiers: Mods,
    /// A text field has the keyboard focus.
    text_focus: bool,
    pub(crate) sidebar: bool,
    pub(crate) folder_input: String,
    /// A folder to add and open once nothing on screen waits for an answer.
    found_folder: Option<PathBuf>,
    saves: Saves,
    recovering: Recovering,
    trashing: Option<Trashing>,
    quit: Option<Quit>,
    pub(crate) notice: Option<Notice>,
    next_notice: u64,
    /// The newest notice whose lifetime has been asked for.
    timed_notice: u64,
    next_pick_ticket: u64,
    next_session: u64,
    /// Where in the shown list the viewer last opened.
    last_opened: Option<usize>,
    /// The side panel as the last viewer left it.
    panel_layout: PanelLayout,
    /// Physical pixels per logical pixel.
    pub(crate) scale_factor: f32,
    pub(crate) clipboard: Option<Copied>,
    /// The asset whose edits changed last in the viewer, for Paste Most Recent Edit.
    last_edited: Option<AssetId>,
    /// What Undo in the grid and on the Bursts page takes back, newest last.
    changes: Vec<undoing::Change>,
    undone: Vec<undoing::Change>,
    histories: viewing::Histories,
    pub(crate) keyword_clipboard: Option<BTreeSet<KeywordPath>>,
    /// What the keyword Add field holds.
    keyword_entry: String,
    next_export_ticket: u64,
    /// Batches started and not yet done, whose encoders hold temp files until they stop.
    exporting: BTreeSet<u64>,
    pub(crate) recognition: Recognizing,
    pub(crate) culling: Culling,
    pub(crate) relocation: Relocation,
}

impl App {
    /// `open` are folders named on the command line, already canonical; each becomes a root
    /// if it is not one, and the first is shown. Otherwise the root shown last is, or else
    /// the first configured root.
    pub fn new(mut config: Config, open: Vec<PathBuf>, window: Size) -> (App, Vec<Effect>) {
        let mut effects = Vec::new();
        let mut first = None;
        let before = config.clone();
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
        if let Some(index) = first {
            config.last_folder = Some(config.roots[index].path.clone());
        }
        let last = config
            .last_folder
            .as_ref()
            .and_then(|path| config.roots.iter().position(|r| &r.path == path));
        let folder = first.or(last).or((!config.roots.is_empty()).then_some(0));
        let mut app = App {
            config,
            source: None,
            picking_folder: false,
            settings_error: None,
            unknown_metadata: BTreeSet::new(),
            edit_filter: filtering::EditRefresh::default(),
            library: Library::default(),
            scan: Scan::default(),
            identities: Identities::default(),
            scan_warnings: Vec::new(),
            warned: HashMap::new(),
            selection: Selection::default(),
            album_drag: None,
            removed_album_members: None,
            album_pointer: None,
            route: Route::Grid,
            dialog: None,
            thumbs: Thumbnails::default(),
            window,
            position: None,
            grid_size: Size::ZERO,
            scroll_y: 0.0,
            modifiers: Mods::NONE,
            text_focus: false,
            sidebar: true,
            folder_input: String::new(),
            found_folder: None,
            saves: Saves::default(),
            recovering: Recovering::default(),
            trashing: None,
            quit: None,
            notice: None,
            next_notice: 0,
            timed_notice: 0,
            next_pick_ticket: 0,
            next_session: 0,
            last_opened: None,
            panel_layout: PanelLayout::default(),
            scale_factor: 1.0,
            clipboard: None,
            last_edited: None,
            changes: Vec::new(),
            undone: Vec::new(),
            histories: viewing::Histories::default(),
            keyword_clipboard: None,
            keyword_entry: String::new(),
            next_export_ticket: 0,
            exporting: BTreeSet::new(),
            recognition: Recognizing::default(),
            culling: Culling::default(),
            relocation: Relocation::default(),
        };
        app.grid_size = app.expected_grid_size();
        let source = first
            .map(|index| ActiveSource::Folder(app.config.roots[index].path.clone()))
            .or_else(|| {
                app.config
                    .organization
                    .last_source
                    .clone()
                    .filter(|source| match source {
                        ActiveSource::Album(id) => app.config.organization.album(*id).is_some(),
                        ActiveSource::Folder(path) => {
                            app.config.roots.iter().any(|r| &r.path == path)
                        }
                        ActiveSource::AllPhotos => true,
                    })
            })
            .or_else(|| {
                folder.map(|index| ActiveSource::Folder(app.config.roots[index].path.clone()))
            });
        if let Some(source) = source {
            effects.extend(app.open_source(source));
        }
        if first.is_some() && app.config != before {
            effects.push(app.save());
        }
        if app.config.organization.protected() {
            app.tell(Severity::Warning, "Album definitions need a newer Crema or repair. They are preserved and cannot be changed.");
        }
        (app, effects)
    }

    pub fn update(&mut self, message: Message) -> Vec<Effect> {
        let mut effects = self.handle(message);
        effects.extend(self.refresh_edit_filter());
        effects.extend(self.refresh_changed_thumbs());
        effects.extend(self.sync_lens());
        effects.extend(self.sync_cleaning());
        effects.extend(self.continue_trash());
        effects.extend(self.continue_recovery());
        effects.extend(self.settle_quit());
        let notes = std::mem::take(&mut self.saves.notes);
        if !notes.is_empty() {
            self.recovering.noted();
            effects.insert(0, Effect::Journal(notes));
        }
        if self.dialog.is_none()
            && self.trashing.is_none()
            && self.quit.is_none()
            && let Some(path) = self.found_folder.take()
        {
            effects.extend(self.add_folder(path));
        }
        if !matches!(self.route, Route::Grid) || self.picking_folder || self.quit.is_some() {
            self.dismiss_photo_context();
        }
        if !matches!(self.route, Route::Grid)
            || self.dialog.is_some()
            || !self.sidebar
            || self.picking_folder
            || self.quit.is_some()
        {
            self.album_drag = None;
            self.album_pointer = None;
        }
        if let Some(notice) = &self.notice
            && notice.serial != self.timed_notice
            && let Some(after) = notice.severity.lifetime()
        {
            self.timed_notice = notice.serial;
            effects.push(Effect::ExpireNotice {
                serial: notice.serial,
                after,
            });
        }
        effects
    }

    /// Puts `words` on the status bar in place of any notice there.
    pub fn tell(&mut self, severity: Severity, words: impl Into<String>) {
        self.next_notice += 1;
        self.notice = Some(Notice {
            words: words.into(),
            severity,
            serial: self.next_notice,
        });
    }

    pub fn notice_words(&self) -> Option<&str> {
        self.notice.as_ref().map(|n| n.words.as_str())
    }

    fn handle(&mut self, message: Message) -> Vec<Effect> {
        if self.trashing.is_some() {
            if matches!(
                message,
                Message::Action(Action::Cancel)
                    | Message::Key(KeySpec::Named(iced::keyboard::key::Named::Escape), _)
            ) {
                return self.cancel_trash();
            }
            if let Message::Key(key, mods) = message
                && self.bound(key, mods) == Some(Action::Quit)
            {
                return self.request_quit();
            }
            if !trashing::background(&message) {
                return Vec::new();
            }
        }
        if matches!(
            message,
            Message::WindowResized(_)
                | Message::WindowUnfocused
                | Message::Refresh
                | Message::SelectSource(_)
                | Message::SelectFolder(_)
        ) {
            self.dismiss_photo_context();
        }
        if self.album_drag.is_some()
            && matches!(message, Message::RemoveFromAlbum | Message::UndoAlbumChange)
        {
            return Vec::new();
        }
        if self.dragging_to_album()
            && matches!(
                message,
                Message::SelectSource(_) | Message::SelectFolder(_) | Message::EditAlbum(_)
            )
        {
            return Vec::new();
        }
        if self.dialog.is_some()
            && acts_behind_a_dialog(&message)
            && !(matches!(self.dialog, Some(Dialog::PhotoContext { .. }))
                && matches!(message, Message::ChooseAlbum))
        {
            return Vec::new();
        }
        match message {
            Message::SelectSource(source) => {
                let mut effects = self.open_source(source);
                effects.push(self.save());
                effects
            }
            Message::Refresh => {
                self.look_is_due();
                let who = self.recognition.who;
                let effects = match self.source.clone() {
                    Some(source) => self.open_source(source),
                    None => Vec::new(),
                };
                self.recognition.who = who;
                effects
            }
            Message::Recognize(ask) => self.ask(ask),
            Message::Heard(heard) => self.heard(heard),
            Message::Culled(heard) => self.heard_bursts(heard),
            Message::Relocated(heard) => self.relocated(heard),
            Message::PickSuggested(id) => self.accept_suggestion_of(id),
            Message::PickChecked { ticket, result } => self.pick_checked(ticket, result),
            Message::NewAlbum {
                smart,
                from_selection,
            } => self.new_album(smart, from_selection),
            Message::EditAlbum(id) => self.edit_album(id),
            Message::AlbumEdit(edit) => {
                self.edit_album_field(edit);
                Vec::new()
            }
            Message::DeleteAlbum(id) => {
                self.dialog = Some(Dialog::DeleteAlbum(id));
                Vec::new()
            }
            Message::ChooseAlbum => self.choose_album(),
            Message::AlbumSearch(text) => {
                if let Some(Dialog::AddToAlbum { query }) = &mut self.dialog {
                    *query = text;
                }
                Vec::new()
            }
            Message::AddToAlbum(id) => self.add_to_album(id),
            Message::RemoveFromAlbum => self.remove_from_album(),
            Message::UndoAlbumChange => self.undo_album_change(),
            Message::OpenFolderSettings(path) => {
                if self.dialog.is_none()
                    && self.album_drag.is_none()
                    && !self.picking_folder
                    && self.quit.is_none()
                    && let Some(root) = self.config.roots.iter().find(|root| root.path == path)
                {
                    self.dialog = Some(Dialog::FolderSettings {
                        root: root.path.clone(),
                        subfolders: root.subfolders,
                    });
                }
                Vec::new()
            }
            Message::FolderSettingsSubfolders(value) => {
                if let Some(Dialog::FolderSettings { subfolders, .. }) = &mut self.dialog {
                    *subfolders = value;
                }
                Vec::new()
            }
            Message::RemoveFolderSetting => {
                let Some(Dialog::FolderSettings { root, .. }) = &self.dialog else {
                    return Vec::new();
                };
                let index = self.config.roots.iter().position(|r| &r.path == root);
                self.dialog = None;
                index.map_or_else(Vec::new, |index| self.remove_folder(index))
            }
            Message::PickFolder => {
                if self.picking_folder {
                    Vec::new()
                } else {
                    self.picking_folder = true;
                    vec![Effect::PickFolder]
                }
            }
            Message::FolderPicked(result) => {
                self.picking_folder = false;
                match result {
                    Ok(Some(path)) => vec![Effect::ProbeFolder(path)],
                    Ok(None) => Vec::new(),
                    Err(reason) => {
                        self.tell(Severity::Error, reason);
                        Vec::new()
                    }
                }
            }
            Message::ScanFailed { generation, reason } => {
                if generation == self.scan.generation {
                    self.tell(Severity::Error, reason);
                }
                Vec::new()
            }
            Message::SettingsSaved(result) => {
                match result {
                    Ok(()) if self.settings_error.take().is_some() => {
                        self.tell(Severity::Info, "Albums and settings saved");
                    }
                    Ok(()) => {}
                    Err(reason) => self.settings_failed(reason),
                }
                Vec::new()
            }
            Message::ExitFailed(reason) => {
                self.exit_failed(reason);
                Vec::new()
            }
            Message::RetrySettings => vec![self.save()],
            Message::Scanned {
                generation,
                arrivals,
                warnings,
            } => self.scanned(generation, arrivals, warnings),
            Message::ScanFinished { generation, at } => self.scan_finished(generation, at),
            Message::Thumb { ticket, id, result } => {
                self.thumbs.deliver(&self.library, id, ticket, result);
                Vec::new()
            }
            Message::Written(written) => self.written(written),
            Message::NotCached(reason) => {
                self.tell(
                    Severity::Warning,
                    format!("Thumbnails are not being cached: {reason}"),
                );
                Vec::new()
            }
            Message::RetryWrites(round) => self.retry_writes(round),
            Message::Retry => {
                if self.dialog == Some(Dialog::Unsaved) {
                    self.dialog = None;
                }
                self.retry_now()
            }
            Message::ShowScanWarnings => {
                if self.dialog.is_none() && !self.scan_warnings.is_empty() {
                    self.dialog = Some(Dialog::ScanWarnings(0));
                }
                Vec::new()
            }
            Message::ScanWarningPage(page) => {
                if matches!(self.dialog, Some(Dialog::ScanWarnings(_))) {
                    self.dialog = Some(Dialog::ScanWarnings(page));
                }
                Vec::new()
            }
            Message::ScrollHelp(y) => vec![Effect::ScrollHelp(y)],
            Message::Journal(heard) => self.journal_heard(heard),
            Message::KeptChecked(checked) => self.kept_checked(checked),
            Message::LooksTimed => {
                self.recovering.looks_timed();
                Vec::new()
            }
            Message::ShowRecovered => {
                self.show_recovered();
                Vec::new()
            }
            Message::Recovered(choice) => {
                self.choose_recovered(choice);
                Vec::new()
            }
            Message::ShowUnsaved => {
                if self.dialog.is_none() && self.saves.failed().next().is_some() {
                    self.dialog = Some(Dialog::Unsaved);
                }
                Vec::new()
            }
            Message::QuitAnyway => self.quit_anyway(),
            Message::KeepExporting => {
                if self.quit == Some(Quit::Export) {
                    self.quit = None;
                }
                Vec::new()
            }
            Message::StopExportAndQuit => self.stop_export_and_quit(),
            Message::CheckCopies { generation, ids } => self.check_copies(generation, ids),
            Message::Reread { generation, read } => self.rechecked(generation, read),
            Message::Trashed(results) => self.trashed(results),
            Message::Failed(reason) => {
                self.tell(Severity::Error, reason);
                Vec::new()
            }
            Message::Key(KeySpec::Named(iced::keyboard::key::Named::Escape), _)
                if self.album_drag.is_some() =>
            {
                self.album_pointer_event(crate::widget::AlbumPointer::Cancel)
            }
            Message::Key(KeySpec::Named(iced::keyboard::key::Named::Escape), _)
                if self.scope() == Scope::Viewer
                    && !self.text_focus
                    && self.viewer().is_some_and(|v| v.picker.is_some()) =>
            {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.picker = None;
                }
                Vec::new()
            }
            Message::Key(key, mods) => match self.bound(key, mods) {
                Some(action)
                    if !self.text_focus || matches!(action, Action::Cancel | Action::Quit) =>
                {
                    self.act(action)
                }
                _ => Vec::new(),
            },
            Message::Modifiers(mods) => {
                self.modifiers = mods;
                Vec::new()
            }
            Message::TextFocus(focused) => {
                self.text_focus = focused;
                Vec::new()
            }
            Message::Action(action) => self.act(action),
            Message::AlbumPointer(event) => self.album_pointer_event(event),
            Message::AlbumTargetCandidate(_) | Message::CellContextCandidate(_) => Vec::new(),
            Message::PhotoContext { asset, at } => self.photo_context(asset, at),
            Message::CellPressed(id) => {
                if self.bursts_page() {
                    self.press_frame(id);
                } else {
                    self.press_album_cell(id);
                }
                Vec::new()
            }
            Message::FilmPressed(id) if self.compare().is_some() => {
                if self.compare().is_some_and(|c| c.left.asset == id) {
                    return Vec::new();
                }
                self.select_right(id);
                let mut effects = self.follow(id);
                effects.extend(self.refresh_thumbs());
                effects
            }
            Message::CellOpened(id) | Message::FilmPressed(id) => {
                self.album_drag = None;
                self.album_pointer = None;
                self.selection.select_only(id);
                self.open_viewer(id)
            }
            Message::PanePointer(pane, pointer) => self.pane_pointer(pane, pointer),
            Message::EditScrolled(y) => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.edit_scroll = y;
                }
                Vec::new()
            }
            Message::Scrolled { offset_y, viewport } => {
                let mut effects = Vec::new();
                if self.layout_at(viewport) == self.layout()
                    && (!self.bursts_page() || viewport.height == self.grid_size.height)
                {
                    self.scroll_y = offset_y;
                    self.grid_size = viewport;
                } else {
                    effects = self.relayout(|app| app.grid_size = viewport);
                }
                effects.extend(self.scroll_thumbs());
                effects
            }
            Message::ScrollTo(y) => {
                self.scroll_y = y.clamp(0.0, self.scroll_end());
                let mut effects = vec![Effect::ScrollTo(self.scroll_y)];
                effects.extend(self.scroll_thumbs());
                effects
            }
            Message::WindowResized(size) => {
                let mut effects = self.relayout(|app| {
                    app.window = size;
                    app.grid_size = app.expected_grid_size();
                });
                effects.extend(self.rerender());
                effects.extend(self.refresh_thumbs());
                effects
            }
            Message::WindowFocused => {
                for viewer in self.sessions_mut() {
                    viewer.lens.failed = None;
                }
                self.recheck_recovery();
                let mut effects = self.check_roots(RootCheck::Focus);
                effects.extend(self.look_for_moves());
                effects
            }
            Message::RootsChecked {
                generation,
                folders,
                by,
            } => self.roots_checked(generation, folders, by),
            Message::WindowUnfocused => {
                self.album_drag = None;
                self.album_pointer = None;
                // Another window hears the release of whatever is held.
                let mut effects = self.end_drag();
                effects.extend(self.show_before(false));
                effects
            }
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
            Message::FilterEdits(EditChoice(choice)) => {
                self.config.last_query.edited = choice;
                self.query_changed()
            }
            Message::FileType(TypeChoice(choice)) => {
                self.config.last_query.file_type = choice;
                self.query_changed()
            }
            Message::FilterRating(choice) => {
                self.config.last_query.rating = choice.filter();
                self.query_changed()
            }
            Message::FilterFlag(choice) => {
                self.config.last_query.flag = choice.flag();
                self.query_changed()
            }
            Message::ClearFilter => self.clear_filter(),
            Message::Keyword(edit) => self.update_keywords(edit),
            Message::Preset(edit) => self.update_presets(edit),
            Message::PasteSection(section) => {
                self.toggle_paste_section(section);
                Vec::new()
            }
            Message::Search(part) => {
                self.config.last_query.name_contains = part;
                self.query_changed()
            }
            Message::ThumbSize(size) => self.set_thumb_size(size),
            Message::SelectFolder(index) => {
                if index >= self.config.roots.len() {
                    Vec::new()
                } else if self.folder_index() == Some(index) {
                    self.leave_people()
                } else {
                    let mut effects = self.open_folder(index);
                    effects.push(self.save());
                    effects
                }
            }
            Message::ToggleSubfolders(index) => {
                let Some(root) = self.config.roots.get(index) else {
                    return Vec::new();
                };
                self.set_subfolders(index, !root.subfolders)
            }
            Message::RemoveFolder(index) => self.remove_folder(index),
            Message::FolderInput(text) => {
                self.folder_input = text;
                Vec::new()
            }
            Message::AddFolder => folder_path(self.folder_input.trim())
                .map(Effect::ProbeFolder)
                .into_iter()
                .collect(),
            Message::FolderProbed { path, is_folder } => {
                if !is_folder {
                    self.tell(
                        Severity::Warning,
                        format!("Not a folder: {}", path.display()),
                    );
                } else {
                    self.found_folder = Some(path);
                }
                Vec::new()
            }
            Message::ToggleSidebar => {
                let mut effects = self.relayout(|app| {
                    app.sidebar = !app.sidebar;
                    app.grid_size = app.expected_grid_size();
                });
                effects.extend(self.rerender());
                effects.extend(self.refresh_thumbs());
                effects
            }
            Message::DismissNotice => {
                self.notice = None;
                Vec::new()
            }
            Message::NoticeExpired(serial) => {
                if self.notice.as_ref().is_some_and(|n| n.serial == serial) {
                    self.notice = None;
                }
                Vec::new()
            }
            Message::WindowMoved(position) => {
                self.position = Some(position);
                Vec::new()
            }
            Message::Closing => {
                let mut effects = self.end_drag();
                effects.extend(self.finish_crop());
                let placement = WindowPlacement {
                    width: self.window.width,
                    height: self.window.height,
                    x: self.position.map(|p| p.x),
                    y: self.position.map(|p| p.y),
                };
                if self.config.window != Some(placement) {
                    self.config.window = Some(placement);
                    effects.push(self.save());
                }
                effects.extend(self.request_quit());
                effects
            }
            message @ (Message::ExportForm(_)
            | Message::PickExportFolder
            | Message::ExportFolderPicked { .. }
            | Message::ExportPreset(_)
            | Message::ExportReport { .. }
            | Message::Exported { .. }
            | Message::ExportDone { .. }) => self.update_export(message),
            message @ (Message::ScaleFactor(_)
            | Message::KeyReleased(_)
            | Message::Previewed { .. }
            | Message::Decoded { .. }
            | Message::Detailed { .. }
            | Message::Cleaned { .. }
            | Message::Info { .. }
            | Message::Rendered { .. }
            | Message::Presented { .. }
            | Message::Sampled { .. }
            | Message::Slide(..)
            | Message::SlideReleased
            | Message::SetKnob(..)
            | Message::Nudge(..)
            | Message::ToggleSection(_)
            | Message::ResetSection(_)
            | Message::ResetAll
            | Message::Expand(_)
            | Message::Crop(_)
            | Message::Mask(_)
            | Message::Spot(_)
            | Message::AreaFound { .. }
            | Message::AutoWhiteBalance
            | Message::Auto
            | Message::AutoAdjusted { .. }
            | Message::Pick(_)
            | Message::HslBand(_)
            | Message::CurveChannel(_)
            | Message::CurvePressed(_)
            | Message::CurveMoved(_)
            | Message::CurveReleased
            | Message::CurveRemove(_)
            | Message::HistogramChannel(_)
            | Message::Panel(_)
            | Message::ToggleClipping
            | Message::ToggleSide
            | Message::Zoom(_)
            | Message::Pointer(_)
            | Message::Before(_)) => self.update_viewer(message),
        }
    }

    pub fn scope(&self) -> Scope {
        match (&self.dialog, &self.route) {
            (Some(_), _) => Scope::Dialog,
            (None, _) if self.quit_card() => Scope::Dialog,
            (None, Route::Grid) => Scope::Grid,
            (None, Route::Viewer(viewer)) if viewer.crop.is_some() => Scope::Crop,
            (None, Route::Viewer(viewer)) if viewer.mask.is_some() => Scope::Mask,
            (None, Route::Viewer(viewer)) if viewer.spotting.is_some() => Scope::Spots,
            (None, Route::Viewer(_)) => Scope::Viewer,
            (None, Route::Compare(_)) => Scope::Compare,
            (None, Route::People(_)) => Scope::People,
            (None, Route::Cull) => Scope::Cull,
        }
    }

    /// What a key does now. The photo menu shows the grid's shortcuts, so they work in it.
    pub(crate) fn bound(&self, key: KeySpec, mods: Mods) -> Option<Action> {
        keymap::lookup(key, mods, self.scope()).or_else(|| {
            matches!(self.dialog, Some(Dialog::PhotoContext { .. }))
                .then(|| keymap::lookup(key, mods, Scope::Grid))
                .flatten()
        })
    }

    pub fn viewer(&self) -> Option<&Viewer> {
        match &self.route {
            Route::Viewer(viewer) => Some(viewer),
            Route::Grid | Route::Compare(_) | Route::People(_) | Route::Cull => None,
        }
    }

    pub(crate) fn viewer_mut(&mut self) -> Option<&mut Viewer> {
        match &mut self.route {
            Route::Viewer(viewer) => Some(viewer),
            Route::Grid | Route::Compare(_) | Route::People(_) | Route::Cull => None,
        }
    }

    /// The viewer sessions on screen, whose decodes and renders are still wanted.
    pub fn live_sessions(&self) -> impl Iterator<Item = u64> {
        self.sessions().map(|viewer| viewer.session)
    }

    pub fn render_failure(&self) -> Option<&str> {
        self.sessions().find_map(Viewer::render_failure)
    }

    /// Whatever the viewer or compare shows is decoded and on screen at full quality.
    pub fn settled(&self) -> bool {
        match &self.route {
            Route::Grid | Route::People(_) | Route::Cull => false,
            Route::Viewer(viewer) => viewer.settled(),
            Route::Compare(compare) => compare.settled(),
        }
    }

    pub fn layout(&self) -> Layout {
        self.layout_at(self.grid_size)
    }

    fn layout_at(&self, size: Size) -> Layout {
        Layout::new(size.width, self.config.thumbnail_size).within_height(size.height)
    }

    /// Why the grid is empty, once there is nothing more on the way.
    pub fn empty_grid(&self) -> Option<EmptyGrid> {
        if self.source.is_none() {
            Some(EmptyGrid::FirstRun)
        } else if !self.scan_done() || !self.library.shown().is_empty() {
            None
        } else if self.recognition.who.is_some() && !self.library.assets().is_empty() {
            Some(EmptyGrid::Filtered)
        } else if self.library.total() == 0 {
            if !self.scan_warnings.is_empty() {
                Some(EmptyGrid::Unavailable)
            } else if let Some(ActiveSource::Album(id)) = self.source {
                match self.config.organization.album(id).map(|a| &a.kind) {
                    Some(AlbumKind::Manual { .. }) => Some(EmptyGrid::EmptyManualAlbum),
                    _ => Some(EmptyGrid::EmptySmartAlbum),
                }
            } else {
                Some(EmptyGrid::EmptyFolder)
            }
        } else {
            Some(EmptyGrid::Filtered)
        }
    }

    pub fn scan_done(&self) -> bool {
        !self.scan.active
    }

    /// Writes on their way or about to be, not counting failed ones waiting for a retry.
    pub fn writes_pending(&self) -> usize {
        self.saves.len() - self.saves.failed().count() + self.picks_asked()
    }

    pub fn config(&self) -> &Config {
        &self.config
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

    /// The grid's size in this window, until its scrollable reports the one it has.
    fn expected_grid_size(&self) -> Size {
        let filters = if self.bursts_page() || self.culling.from_bursts {
            0.0
        } else {
            self.filter_bar_height()
        };
        Size::new(
            self.main_width(),
            (self.window.height - TOOLBAR_H - filters - STATUS_H).max(0.0),
        )
    }

    pub(crate) fn split_filters(&self) -> bool {
        self.main_width() < 910.0
    }

    pub(crate) fn filter_bar_height(&self) -> f32 {
        if self.split_filters() {
            2.0 * FILTER_BAR_H
        } else {
            FILTER_BAR_H
        }
    }

    /// The width right of the sidebar.
    pub(crate) fn main_width(&self) -> f32 {
        let sidebar = if self.sidebar { SIDEBAR_W + 1.0 } else { 0.0 };
        (self.window.width - sidebar).max(0.0)
    }

    fn save(&self) -> Effect {
        Effect::SaveConfig(Box::new(self.config.clone()))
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
        self.dismiss_photo_context();
        self.album_drag = None;
        self.album_pointer = None;
        self.arrange()
    }

    /// The same, leaving a menu and a drag as they are.
    fn arrange(&mut self) -> Vec<Effect> {
        self.drop_gone_frames();
        let old = self
            .selection
            .focus()
            .and_then(|id| self.library.position(id));
        let album = self.config.organization.kind_for(self.source.as_ref());
        let rules = match album {
            Some(AlbumKind::Smart { rules }) => Some(rules.query()),
            _ => None,
        };
        let in_album = matches!(self.source, Some(ActiveSource::Album(_)));
        let belongs = |asset: &Asset| {
            (!in_album || album.is_some_and(|a| a.contains(asset)))
                && self.recognition.shows(asset.primary().path())
        };
        let held = self.held_for_bursts();
        let open = self.viewer().map(|v| v.asset);
        let editing = self.edit_filter.held.filter(|(id, _)| Some(*id) == open);
        self.edit_filter.pending = false;
        self.library.requery(
            &self.config.last_query,
            rules.as_ref(),
            belongs,
            &self.unknown_metadata,
            &held,
            |id, edited| {
                if self.saves.edits_locked(id).is_some() {
                    return None;
                }
                Some(match editing {
                    Some((current, before)) if current == id => before,
                    _ => edited,
                })
            },
        );
        let shown = self.library.shown();
        let fallback = old
            .filter(|_| !self.bursts_page())
            .and_then(|i| shown.get(i.min(shown.len().saturating_sub(1))).copied());
        self.selection
            .retain(|id| self.library.position(id), fallback);
        let mut effects = self.keep_scroll_in_range();
        effects.extend(self.recheck_compare(old));
        if let Some(viewer) = self.viewer()
            && self.library.position(viewer.asset).is_none()
        {
            effects.extend(match self.selection.focus() {
                Some(focus) => self.open_viewer(focus),
                None => self.close_viewer(),
            });
        }
        effects.extend(self.reorder_thumbs());
        effects.extend(self.measure_arrivals());
        effects
    }

    /// Makes a change that may lay the grid out anew, keeping the items at the top of the
    /// view there, and the focused one in view if it was.
    fn relayout(&mut self, change: impl FnOnce(&mut Self)) -> Vec<Effect> {
        if self.bursts_page() {
            change(self);
            let mut effects = self.keep_scroll_in_range();
            effects.extend(self.reveal_burst_focus());
            return effects;
        }
        let before = self.layout();
        let rows = before.visible_rows(
            self.scroll_y,
            self.grid_size.height,
            self.library.shown().len(),
        );
        let focus = self
            .selection
            .focus()
            .and_then(|id| self.library.position(id));
        let focus_in_view = focus.is_some_and(|index| rows.contains(&(index / before.columns)));
        change(self);
        self.scroll_y = before.carry(self.scroll_y, &self.layout());
        let mut effects = self.keep_scroll_in_range();
        if focus_in_view {
            effects.extend(self.reveal_focus());
        }
        effects
    }

    /// Brings the scroll back when the grid got shorter. The scrollable clamps itself
    /// without saying so, which would leave `scroll_y` past the last row.
    fn keep_scroll_in_range(&mut self) -> Vec<Effect> {
        let end = self.scroll_end();
        if self.scroll_y <= end {
            return Vec::new();
        }
        self.scroll_y = end;
        vec![Effect::ScrollTo(end)]
    }

    fn scroll_end(&self) -> f32 {
        if self.bursts_page() {
            return (self.shelf().height() - self.grid_size.height).max(0.0);
        }
        let count = self.library.shown().len();
        (self.layout().content_height(count) - self.grid_size.height).max(0.0)
    }

    /// Has each second photo, which is in the library, be where the first one was in the
    /// window: selected, open and among the bursts. What was asked about the first one is not
    /// about the second.
    pub(super) fn hand_over(&mut self, heirs: &[(AssetId, AssetId)]) -> Vec<Effect> {
        let mut heirs = heirs.to_vec();
        heirs.retain(|(_, new)| self.library.asset(*new).is_some());
        if heirs.is_empty() {
            return Vec::new();
        }
        let old: HashSet<AssetId> = heirs.iter().map(|&(old, _)| old).collect();
        self.spare(&old);
        let asked = match &self.dialog {
            Some(Dialog::Trash(ids)) => ids.clone(),
            Some(Dialog::Keywords(sheet)) => sheet.ids.clone(),
            Some(Dialog::Export(sheet)) if sheet.phase == Phase::Editing => {
                sheet.targets.iter().map(|target| target.id).collect()
            }
            Some(Dialog::PasteSpecial(_) | Dialog::Presets(_)) => self.targets(),
            _ => Vec::new(),
        };
        for &(old, new) in &heirs {
            self.library.take_place(old, new);
            self.selection.replace(old, new);
        }
        if asked.iter().any(|id| old.contains(id)) {
            self.dialog = None;
            self.tell(
                Severity::Warning,
                "One of these photos changed on disk meanwhile. Look at it and ask again.",
            );
        }
        let mut effects = self.reopen(&heirs);
        effects.extend(self.measure_heirs(&heirs));
        effects
    }

    /// Applies a rating or flag to every selected asset, or in compare to the focused
    /// side, in memory at once and to its sidecar through the writer.
    fn tag(&mut self, tag: Tag) -> Vec<Effect> {
        self.mark(self.targets(), tag)
    }

    fn mark(&mut self, ids: impl IntoIterator<Item = AssetId>, tag: Tag) -> Vec<Effect> {
        let grid = matches!(self.route, Route::Grid);
        let bursts = self.bursts_page();
        let (effects, before) = self.tag_ids(ids.into_iter().map(|id| (id, tag)));
        if grid || bursts {
            self.keep_tags(before, bursts);
        }
        effects
    }

    fn tag_and_advance(&mut self, tag: Tag) -> Vec<Effect> {
        let Some(id) = self.current_asset() else {
            return Vec::new();
        };
        if self.selection.len() != 1 || self.selection.focus() != Some(id) {
            self.tell(Severity::Info, "Select one photo to mark and advance.");
            return Vec::new();
        }
        // A rating can move the photo to another row or out of the results entirely.
        let next = self
            .library
            .position(id)
            .and_then(|i| self.library.shown().get(i + 1))
            .copied();
        if let Some(next) = next {
            self.selection.select_only(next);
        }
        let mut effects = self.mark([id], tag);
        if let Some(next) = next
            && self.viewer().is_some_and(|v| v.asset != next)
        {
            effects.extend(self.open_viewer(next));
        }
        effects.extend(self.reveal_focus());
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// Rebuild the visible grid at most once, even for a batch of different ratings.
    fn tag_ids(
        &mut self,
        tags: impl IntoIterator<Item = (AssetId, Tag)>,
    ) -> (Vec<Effect>, Vec<Tagged>) {
        let mut effects = Vec::new();
        let mut was = Vec::new();
        let query = &self.config.last_query;
        let smart = match self.config.organization.kind_for(self.source.as_ref()) {
            Some(AlbumKind::Smart { rules }) => Some((rules.rating, rules.flag)),
            _ => None,
        };
        let filters = [Some((query.rating, query.flag)), smart];
        let by_rating = query.sort == SortKey::Rating;
        let mut reordered = false;
        let mut requery = false;
        for (id, set) in tags {
            let Some(asset) = self.library.asset(id).cloned() else {
                continue;
            };
            let Some(meta) = self.library.meta(id) else {
                continue;
            };
            let before = (meta.rating, meta.flag);
            let (old, after) = match set {
                Tag::Rating(rating) => (Tag::Rating(meta.rating), (rating, meta.flag)),
                Tag::Flag(flag) => (Tag::Flag(meta.flag), (meta.rating, flag)),
            };
            if old == set {
                effects.extend(self.confirm(id, asset, set.change()));
                continue;
            }
            // The album count and the visible grid can change independently.
            requery |= filters.iter().flatten().any(|&(stars, wanted)| {
                let matches = |(rating, flag)| {
                    stars.matches(rating) && wanted.is_none_or(|value| value == flag)
                };
                matches(before) != matches(after)
            });
            reordered |= by_rating && before.0 != after.0;
            self.library.set_tags(id, after);
            was.push(Tagged { id, was: old, set });
            effects.extend(self.write(id, asset, old.change(), set.change()));
        }
        if !was.is_empty() {
            if requery || reordered {
                effects.extend(self.requery());
                if reordered && matches!(self.route, Route::Grid) {
                    effects.extend(self.reveal_focus());
                }
            } else {
                self.dismiss_photo_context();
                self.album_drag = None;
                self.album_pointer = None;
            }
        }
        (effects, was)
    }

    fn step(&mut self, step: Step, extend: bool) -> Vec<Effect> {
        if self.bursts_page() {
            return self.burst_step(step);
        }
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
            .cursor()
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
        let Some(target) = self.past_pinned(current, target) else {
            return Vec::new();
        };
        let id = self.library.shown()[target];
        if extend {
            self.selection.extend_to(id, self.library.shown());
        } else {
            self.select_right(id);
        }
        let mut effects = self.follow(id);
        if self.viewer().is_some_and(|v| v.asset != id) {
            effects.extend(self.open_viewer(id));
        }
        effects.extend(self.reveal_focus());
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// A pinned photo can leave the filter and then become the selection after a swap.
    fn reveal_after_close(&mut self) -> Vec<Effect> {
        if matches!(self.route, Route::Grid)
            && self
                .selection
                .focus()
                .is_some_and(|id| self.library.position(id).is_none())
        {
            self.selection.retain(
                |id| self.library.position(id),
                self.library.shown().first().copied(),
            );
        }
        let mut effects = self.reveal_focus();
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// Scrolls the grid so the focused cell is in view.
    fn reveal_focus(&mut self) -> Vec<Effect> {
        if self.bursts_page() {
            return self.reveal_burst_focus();
        }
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
        let mut effects = self.relayout(|app| app.config.thumbnail_size = size);
        effects.push(self.save());
        effects.extend(self.refresh_thumbs());
        effects
    }
}

/// Input meant for the grid, sidebar, or filter bar, which a dialog covers. Keys are not
/// here: they reach the dialog's own scope.
fn acts_behind_a_dialog(message: &Message) -> bool {
    matches!(
        message,
        Message::PhotoContext { .. }
            | Message::CellPressed(_)
            | Message::CellOpened(_)
            | Message::FilmPressed(_)
            | Message::Sort(_)
            | Message::ToggleDirection
            | Message::FilterRating(_)
            | Message::FilterFlag(_)
            | Message::FilterEdits(_)
            | Message::FileType(_)
            | Message::ClearFilter
            | Message::Search(_)
            | Message::ThumbSize(_)
            | Message::SelectFolder(_)
            | Message::SelectSource(_)
            | Message::Refresh
            | Message::EditAlbum(_)
            | Message::ChooseAlbum
            | Message::RemoveFromAlbum
            | Message::UndoAlbumChange
            | Message::PickFolder
            | Message::OpenFolderSettings(_)
            | Message::ToggleSubfolders(_)
            | Message::RemoveFolder(_)
            | Message::AddFolder
            | Message::ToggleSidebar
            | Message::Keyword(KeywordEdit::Filter(_) | KeywordEdit::Unfilter(_))
    )
}

/// A typed folder path, with a leading `~` meaning the home directory.
pub(crate) fn folder_path(text: &str) -> Option<PathBuf> {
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
