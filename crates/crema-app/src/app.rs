use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crema_core::{
    Area, AreaKind, Asset, AssetId, Direction, EditParams, Flag, KeywordPath, Query, Rating,
    RatingFilter, SortKey, WhiteBalance,
};
use crema_io::xmp::{EditsLock, SidecarChange, SidecarStamp};
use crema_io::{FileStamp, LensCorrection};
use crema_library::{
    ActiveSource, AlbumId, AlbumKind, Config, ExportItem, ExportSettings, Kept, Note, Root,
    Verdict, WindowPlacement,
};
use crema_pipeline::crop::Field;
use crema_pipeline::{AutoAdjustments, Pyramid};
use iced::widget::image::Handle;
use iced::{Point, Size};

use crate::compare::{Compare, Pane};
use crate::crop::{Guides, Preset};
use crate::culler;
use crate::disk::TrashFailure;
use crate::export::{ExportSheet, FormEdit, Phase};
use crate::grid::{self, Layout};
use crate::identities::Identities;
use crate::journaler;
use crate::keymap::{self, Action, KeySpec, Mods, Scope, Step};
use crate::library::{Arrival, Library};
use crate::mask::Tip;
use crate::panel::{Knob, Section};
use crate::recognizer::{Heard, Order};
use crate::relocator;
use crate::selection::Selection;
use crate::viewer::{
    Channel, Detail, DetailAsk, Frame, Info, Opened, Panel, PanelLayout, Picker, Pointer,
    RenderJob, Viewer, ZoomTo,
};
use crate::writer::Written;

mod comparing;

pub use comparing::{CAPTION_H, COMPARE_BAR_H, PANE_GAP};
mod cropping;
mod culling;
pub(crate) use culling::not_measured;
pub use culling::{Culling, Pass, Tone, caption, verdict_words};
mod exporting;
mod keywording;
mod masking;
mod spotting;
pub use masking::MaskEdit;
pub use spotting::SpotEdit;
mod organization;
pub(crate) use organization::AlbumUndo;
pub use organization::{AlbumEdit, AlbumSheet, RuleFlag, RuleRating};
mod pasting;
mod presets;
mod recognition;
pub mod recovering;
pub use recognition::{
    Ask, Naming, PeoplePage, Recognizing, Who, cover, faces_shown, species_name, stranger_faces,
};
use recovering::Recovering;
mod relocating;
pub use relocating::Relocation;
mod saving;
mod trashing;
pub use trashing::Doomed;
use trashing::Trashing;
mod undoing;
use undoing::{Tag, Tagged};
mod viewing;

pub use keywording::{KEYWORD_FIELD, KeywordEdit, KeywordSheet};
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

/// A decoded thumbnail, ready for the GPU.
#[derive(Clone, Debug)]
pub struct ThumbImage {
    pub handle: Handle,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug)]
pub enum Thumb {
    /// Asked for with this ticket. A thumbnail being redone after an edit keeps showing
    /// the old picture until the new one arrives.
    Pending {
        ticket: u64,
        stale: Option<ThumbImage>,
    },
    Ready(ThumbImage),
    /// Why there is no thumbnail, shown on hover. A change to what it was made from asks
    /// again.
    Failed {
        reason: String,
        from: Box<ThumbSource>,
    },
}

/// What a thumbnail is made from.
#[derive(Clone, Debug, PartialEq)]
pub struct ThumbSource {
    pub asset: Asset,
    pub edits: EditParams,
}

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
    ScanWarnings,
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

    /// What the Quick Filter key moves on to from `query`: a pass over the flagged and
    /// the unrated without the mouse. Any other filter starts the round again.
    fn next_quick(query: &Query) -> FilterItem {
        const ROUND: [FilterItem; 4] = [
            FilterItem::UnratedOrBetter,
            FilterItem::Flagged,
            FilterItem::Unrated,
            FilterItem::Rejected,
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
    pub sidecar: Option<SidecarStamp>,
    pub rating: Rating,
    pub flag: Flag,
    pub keywords: BTreeSet<KeywordPath>,
    /// `None` when the sidecar's edits cannot be read: what is shown stays.
    pub edits: Option<EditParams>,
    /// Why this version must leave the sidecar's edits as they are, if it must.
    pub edits_lock: Option<EditsLock>,
}

#[derive(Clone, Debug)]
pub struct Rechecked {
    /// When they were read.
    pub at: SystemTime,
    pub rereads: Vec<Reread>,
    /// Those that are other files now.
    pub others: Vec<AssetId>,
    /// The photos that have the names of these now, read as a whole.
    pub arrivals: Vec<Arrival>,
    pub notes: Vec<ScanNote>,
    pub failures: Vec<(AssetId, ScanNote)>,
    pub revisions: HashMap<AssetId, u64>,
}

/// What asked whether the open folders are still there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootCheck {
    /// The window came to the front: check now.
    Focus,
    /// The slow timer, which checks again each time.
    Timer,
}

impl RootCheck {
    /// How long to wait before checking.
    pub fn delay(self) -> Duration {
        match self {
            RootCheck::Focus => Duration::ZERO,
            RootCheck::Timer => Duration::from_secs(5),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Message {
    Scanned {
        generation: u64,
        arrivals: Vec<Arrival>,
        warnings: Vec<ScanNote>,
    },
    ScanFailed {
        generation: u64,
        reason: String,
    },
    SettingsSaved(Result<(), String>),
    /// `Effect::Exit` could not write albums and settings, so the window stays open.
    ExitFailed(String),
    RetrySettings,
    SelectSource(ActiveSource),
    Refresh,
    NewAlbum {
        smart: bool,
        from_selection: bool,
    },
    EditAlbum(AlbumId),
    AlbumEdit(AlbumEdit),
    DeleteAlbum(AlbumId),
    ChooseAlbum,
    AlbumSearch(String),
    AddToAlbum(AlbumId),
    RemoveFromAlbum,
    /// Undoes the newest album change that has an undo: a removal of photos or a repair.
    UndoAlbumChange,
    PickFolder,
    OpenFolderSettings(PathBuf),
    FolderSettingsSubfolders(bool),
    RemoveFolderSetting,
    FolderPicked(Result<Option<PathBuf>, String>),
    ScanFinished {
        generation: u64,
        at: SystemTime,
    },
    /// A thumbnail for the request with this ticket.
    Thumb {
        ticket: u64,
        id: AssetId,
        result: Result<ThumbImage, String>,
    },
    Written(Written),
    /// The thumbnail cache could not store a thumbnail, for this reason. Sent once until
    /// it stores one again.
    NotCached(String),
    /// The retry timer for failed writes of this round went off.
    RetryWrites(u32),
    /// Retry from the Unsaved dialog.
    Retry,
    /// Shows the Unsaved dialog.
    ShowUnsaved,
    QuitAnyway,
    /// At the question a quit during an export asks.
    KeepExporting,
    StopExportAndQuit,
    Reread {
        generation: u64,
        read: Rechecked,
    },
    Trashed(Vec<(AssetId, Result<(), TrashFailure>)>),
    Failed(String),
    Key(KeySpec, Mods),
    Modifiers(Mods),
    /// A text field gained or lost the keyboard focus. While one has it, keys are its own.
    TextFocus(bool),
    Action(Action),
    CellPressed(AssetId),
    CellContextCandidate(AssetId),
    PhotoContext {
        asset: AssetId,
        at: Point,
    },
    AlbumPointer(crate::widget::AlbumPointer),
    AlbumTargetCandidate(AlbumId),
    CellOpened(AssetId),
    Scrolled {
        offset_y: f32,
        viewport: Size,
    },
    /// Scrolls the grid to an offset, as a script or the scrollbar would.
    ScrollTo(f32),
    WindowResized(Size),
    WindowFocused,
    /// Whether each folder, an open one or a part of one found missing, is there.
    RootsChecked {
        generation: u64,
        folders: Vec<(PathBuf, bool)>,
        by: RootCheck,
    },
    /// The window lost focus, so a drag in progress can no longer be finished in it.
    WindowUnfocused,
    Sort(SortChoice),
    ToggleDirection,
    Filter(FilterItem),
    /// Resets the rating, flag, and keyword filters.
    ClearFilter,
    Search(String),
    Keyword(KeywordEdit),
    /// Checks or unchecks a section in Paste Special.
    PasteSection(Section),
    Preset(PresetEdit),
    ThumbSize(u32),
    SelectFolder(usize),
    ToggleSubfolders(usize),
    RemoveFolder(usize),
    FolderInput(String),
    AddFolder,
    /// Whether the path typed to add is a folder.
    FolderProbed {
        path: PathBuf,
        is_folder: bool,
    },
    ToggleSidebar,
    DismissNotice,
    /// The notice with this serial has been up for its lifetime.
    NoticeExpired(u64),
    ShowScanWarnings,
    Recognize(Ask),
    /// Word from the recognizer.
    Heard(Heard),
    /// Word from the pass that measures photos for culling.
    Culled(culler::Heard),
    /// Word from the recovery journal.
    Journal(journaler::Heard),
    /// What can be done with changes an earlier session left.
    KeptChecked(Vec<(u64, Verdict)>),
    /// The time of `Effect::TimeLooks` is up.
    LooksTimed,
    ShowRecovered,
    Recovered(recovering::Choice),
    /// Word from the look for album photos that moved.
    Relocated(relocator::Heard),
    /// The button of a burst that picks its suggested frame and rejects the rest.
    PickSuggested(AssetId),
    /// Whether the suggested frame for `ticket` can take the pick just asked for.
    PickChecked {
        ticket: u64,
        result: Result<(), String>,
    },
    ScrollHelp(f32),
    ScaleFactor(f32),
    /// A held key, one `keymap::held` names, came up.
    KeyReleased(KeySpec),
    /// A filmstrip cell: open that asset in the viewer.
    FilmPressed(AssetId),
    Previewed {
        session: u64,
        preview: ThumbImage,
    },
    Decoded {
        session: u64,
        result: Result<Opened, String>,
    },
    Info {
        session: u64,
        result: Result<Info, String>,
    },
    /// The full-resolution part of a shrunk picture that was asked for.
    Detailed {
        session: u64,
        ask: DetailAsk,
        /// What the part was decoded with, which must be what the picture was.
        lens: LensCorrection,
        result: Result<Arc<Detail>, String>,
    },
    /// `source` without its noise.
    Cleaned {
        session: u64,
        source: Arc<Pyramid>,
        result: Result<Arc<Pyramid>, String>,
    },
    Rendered {
        session: u64,
        generation: u64,
        result: Result<Frame, String>,
    },
    /// A rendered frame or preview is in the renderer's memory, ready to draw.
    Presented {
        session: u64,
        frame: Box<Frame>,
    },
    /// The White Balance an eyedropper click or Auto measured.
    Sampled {
        request: u64,
        session: u64,
        white_balance: WhiteBalance,
    },
    /// A slider moved; the edit shows but is not recorded until release.
    Slide(Knob, f32),
    SlideReleased,
    /// Sets a value and records it, as a stepper or a script does.
    SetKnob(Knob, f32),
    /// A stepper: one step down (-1) or up (1).
    Nudge(Knob, i8),
    ToggleSection(Section),
    ResetSection(Section),
    ResetAll,
    Expand(Section),
    Crop(CropEdit),
    Mask(MaskEdit),
    Spot(SpotEdit),
    /// What a search for a part of the picture came to, `None` when it shows none.
    AreaFound {
        request: u64,
        session: u64,
        of: AreaKind,
        found: Result<Option<Area>, String>,
    },
    AutoWhiteBalance,
    Auto,
    AutoAdjusted {
        session: u64,
        request: u64,
        result: Result<AutoAdjustments, String>,
    },
    Pick(Picker),
    HslBand(u8),
    CurveChannel(Channel),
    /// A press, move, or release on the curve, in curve coordinates (0 to 1, y up).
    CurvePressed([f32; 2]),
    CurveMoved([f32; 2]),
    CurveReleased,
    /// Removes the curve point nearest this position, if one is close.
    CurveRemove([f32; 2]),
    HistogramChannel(usize),
    Panel(Panel),
    ToggleClipping,
    ToggleSide,
    Zoom(ZoomTo),
    Pointer(Pointer),
    /// The mouse over one side of compare.
    PanePointer(Pane, Pointer),
    Before(bool),
    ExportForm(FormEdit),
    /// The preset the Export sheet puts over the edits, by name.
    ExportPreset(Option<String>),
    /// One file of an export batch finished.
    Exported {
        batch: u64,
        result: Result<PathBuf, String>,
    },
    /// An export batch ran out of files or was cancelled.
    ExportDone {
        batch: u64,
        cancelled: bool,
    },
    /// The window's outer position, in logical pixels.
    WindowMoved(Point),
    /// The window was asked to close. A drag in progress is recorded, and the window
    /// closes once every change is saved.
    Closing,
}

/// A control of the crop tool's panel.
#[derive(Clone, Debug, PartialEq)]
pub enum CropEdit {
    Preset(Preset),
    Swap,
    Guides(Guides),
    /// The angle set at once, as a stepper does.
    Angle(f32),
    /// The angle slider moved; the picture shows it as a draft until `AngleReleased`.
    AngleSlid(f32),
    AngleReleased,
    /// A field's text changed; it applies on `Submit`.
    Type(Field, String),
    Submit(Field),
}

#[derive(Clone, Debug)]
pub struct ThumbRequest {
    pub ticket: u64,
    pub id: AssetId,
    pub index: usize,
    pub asset: Asset,
    pub edits: EditParams,
}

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

/// Work `update` asks the shell to do. `update` never touches the disk or a thread itself.
#[derive(Clone, Debug)]
pub enum Effect {
    Scan {
        generation: u64,
        roots: Vec<Root>,
    },
    /// Queue `requests` and order the queue by distance from `visible`, dropping waiting
    /// jobs further than one screen away.
    Thumbs {
        requests: Vec<ThumbRequest>,
        visible: Range<usize>,
    },
    CancelThumbs,
    Write {
        id: AssetId,
        asset: Asset,
        change: Box<SidecarChange>,
        /// Refuse it if the photo is not this file by then.
        file: FileStamp,
        seq: u64,
        /// The change waited: refuse it if its sidecar was changed since.
        waited: Option<Box<Kept>>,
    },
    Recheck {
        generation: u64,
        entries: Vec<Recheck>,
        after: Duration,
    },
    /// Write what is waiting now instead of after the debounce, as when quitting.
    FlushWrites,
    /// Send `Message::RootsChecked` saying which of `folders` are there, after `by`'s delay.
    CheckRoots {
        generation: u64,
        folders: Vec<PathBuf>,
        by: RootCheck,
    },
    /// Send `Message::RetryWrites(round)` after `after`.
    RetryWrites {
        round: u32,
        after: Duration,
    },
    /// Tell the recovery journal what is unsaved and what no longer is.
    Journal(Vec<Note>),
    /// Send `Message::KeptChecked` for these changes, all to photos of one folder.
    CheckKept(Vec<Kept>),
    /// Send `Message::LooksTimed` after this long.
    TimeLooks(Duration),
    /// Send `Message::FolderProbed` saying whether this is a folder.
    ProbeFolder(PathBuf),
    PickFolder,
    /// Send `Message::NoticeExpired(serial)` after `after`.
    ExpireNotice {
        serial: u64,
        after: Duration,
    },
    /// Write albums and settings, then close the window and end the program.
    Exit,
    /// End the program without waiting for anything.
    ExitNow,
    Trash(Vec<Doomed>),
    SaveConfig(Box<Config>),
    ScrollTo(f32),
    /// Scroll the help overlay.
    ScrollHelp(f32),
    /// Decode a file for the viewer, showing its embedded preview and info meanwhile, then
    /// the file likely to be opened after it.
    Open {
        session: u64,
        path: PathBuf,
        next: Option<PathBuf>,
        lens: LensCorrection,
    },
    Render(Box<RenderJob>),
    /// Take the noise out of `source`, the picture `session` shows.
    Clean {
        session: u64,
        source: Arc<Pyramid>,
    },
    /// Decode a part of the upright picture at full resolution for the viewer.
    Detail {
        session: u64,
        path: PathBuf,
        ask: DetailAsk,
        lens: LensCorrection,
    },
    /// Have the renderer take `frame`'s image into memory, then hand it back to show.
    Present {
        session: u64,
        frame: Box<Frame>,
    },
    /// Measure the White Balance that neutralizes `point` (a fraction of the frame) of the
    /// image under `edits`' geometry, or the whole image's average when `None`.
    SampleWhite {
        request: u64,
        session: u64,
        source: Arc<Pyramid>,
        edits: Box<EditParams>,
        point: Option<[f32; 2]>,
    },
    AutoAdjust {
        session: u64,
        request: u64,
        source: Arc<Pyramid>,
        edits: Box<EditParams>,
    },
    /// Look for a part of the picture, for a mask of it.
    FindArea {
        request: u64,
        of: AreaKind,
        session: u64,
        source: Arc<Pyramid>,
        edits: Box<EditParams>,
    },
    /// Write `items` one at a time, reporting each, until done or cancelled.
    Export {
        batch: u64,
        items: Vec<ExportItem>,
        settings: ExportSettings,
    },
    CancelExport(u64),
    /// Show these files in the file manager.
    Reveal(Vec<PathBuf>),
    Recognize(Order),
    Cull(culler::Order),
    Relocate(relocator::Order),
    /// Send `Message::PickChecked` saying whether `asset` can take a pick.
    CheckPick {
        sources: Vec<crema_library::BurstSource>,
        ticket: u64,
        asset: Asset,
        file: FileStamp,
    },
    /// Put the keyboard focus in the text field with this id.
    Focus(&'static str),
    Unfocus,
}

pub struct App {
    pub(crate) config: Config,
    pub(crate) source: Option<ActiveSource>,
    pub(crate) picking_folder: bool,
    pub(crate) settings_error: Option<String>,
    pub(crate) unknown_metadata: BTreeSet<AssetId>,
    /// A timed check of the folders is under way.
    root_timer: bool,
    pub(crate) library: Library,
    pub(crate) scan_generation: u64,
    pub(crate) scanning: bool,
    pub(crate) identities: Identities,
    /// How many answers to rechecks are on their way.
    rereads_due: usize,
    pub(crate) scan_warnings: Vec<ScanNote>,
    /// Why an asset's tile shows less than its files hold.
    pub(crate) warned: HashMap<AssetId, String>,
    pub(crate) selection: Selection,
    pub(crate) album_drag: Option<organization::AlbumDrag>,
    pub(crate) removed_album_members: Option<organization::RemovedAlbumMembers>,
    album_pointer: Option<Point>,
    pub(crate) route: Route,
    pub(crate) dialog: Option<Dialog>,
    pub(crate) thumbs: HashMap<AssetId, Thumb>,
    /// When each thumbnail was last wanted, for eviction, on `thumb_clock`.
    thumb_seen: HashMap<AssetId, u64>,
    thumb_clock: u64,
    /// Tickets of thumbnails being decoded that the grid scrolled away from. The work is
    /// done either way, so what they deliver is kept.
    abandoned_thumbs: HashMap<AssetId, u64>,
    requested_visible: Option<Range<usize>>,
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
    next_ticket: u64,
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
    histories: viewing::Histories,
    pub(crate) keyword_clipboard: Option<BTreeSet<KeywordPath>>,
    /// What the keyword Add field holds.
    keyword_entry: String,
    next_batch: u64,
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
            root_timer: false,
            library: Library::default(),
            scan_generation: 0,
            scanning: false,
            identities: Identities::default(),
            rereads_due: 0,
            scan_warnings: Vec::new(),
            warned: HashMap::new(),
            selection: Selection::default(),
            album_drag: None,
            removed_album_members: None,
            album_pointer: None,
            route: Route::Grid,
            dialog: None,
            thumbs: HashMap::new(),
            thumb_seen: HashMap::new(),
            thumb_clock: 0,
            abandoned_thumbs: HashMap::new(),
            requested_visible: None,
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
            next_ticket: 0,
            next_session: 0,
            last_opened: None,
            panel_layout: PanelLayout::default(),
            scale_factor: 1.0,
            clipboard: None,
            last_edited: None,
            changes: Vec::new(),
            histories: viewing::Histories::default(),
            keyword_clipboard: None,
            keyword_entry: String::new(),
            next_batch: 0,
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
                if generation == self.scan_generation {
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
                mut arrivals,
                mut warnings,
            } => {
                if generation != self.scan_generation {
                    return Vec::new();
                }
                self.identify(&mut arrivals);
                warnings.retain(|warning| !self.relocation.emptied.contains(&warning.path));
                if arrivals.is_empty()
                    && self.library.total() == 0
                    && let Some(first) = warnings.first()
                {
                    self.tell(Severity::Error, first.text.clone());
                }
                self.arrive(arrivals, warnings);
                self.requery()
            }
            Message::ScanFinished { generation, at } => {
                if generation == self.scan_generation {
                    self.scanning = false;
                    self.note_missing_members();
                    self.recheck_recovery();
                    let mut effects = self.look_for_new();
                    effects.extend(self.settle_new(at));
                    return effects;
                }
                Vec::new()
            }
            Message::Thumb { ticket, id, result } => {
                let abandoned = self.abandoned_thumbs.get(&id) == Some(&ticket);
                if abandoned {
                    self.abandoned_thumbs.remove(&id);
                    if let (Ok(image), false) = (&result, self.thumbs.contains_key(&id)) {
                        self.thumbs.insert(id, Thumb::Ready(image.clone()));
                    }
                }
                if let Some(thumb) = self.thumbs.get_mut(&id)
                    && matches!(thumb, Thumb::Pending { ticket: t, .. } if *t == ticket)
                    && let (Some(asset), Some(meta)) =
                        (self.library.asset(id), self.library.meta(id))
                {
                    *thumb = match result {
                        Ok(image) => Thumb::Ready(image),
                        Err(reason) => Thumb::Failed {
                            reason,
                            from: Box::new(ThumbSource {
                                asset: asset.clone(),
                                edits: meta.edits.clone(),
                            }),
                        },
                    };
                }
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
                    self.dialog = Some(Dialog::ScanWarnings);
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
            Message::Reread {
                generation,
                mut read,
            } => {
                if generation != self.scan_generation {
                    return Vec::new();
                }
                let current =
                    |id: &AssetId| self.library.revision(*id) == read.revisions.get(id).copied();
                read.rereads.retain(|reread| current(&reread.id));
                read.failures.retain(|(id, _)| current(id));
                self.rereads_due = self.rereads_due.saturating_sub(1);
                self.recovery_caught_up();
                let mut effects =
                    self.show_replaced(&read.others, read.arrivals, read.notes, read.at);
                effects.extend(self.adopt(read.rereads));
                let failed = !read.failures.is_empty();
                for (id, note) in read.failures {
                    self.library
                        .set_sidecar_stamp(id, Some(SidecarStamp::Unverified(None)));
                    self.unknown_metadata.insert(id);
                    self.warned.insert(id, note.text.clone());
                    self.scan_warnings.retain(|old| old.path != note.path);
                    self.scan_warnings.push(note);
                }
                if failed {
                    effects.extend(self.requery());
                }
                effects
            }
            Message::Trashed(results) => {
                let quit_after = self.trashing.take().is_some_and(|trash| trash.quit_after);
                let mut gone = Vec::new();
                let mut failures = Vec::new();
                let mut stayed = BTreeSet::new();
                for (id, result) in results {
                    match result {
                        Ok(()) => gone.push(id),
                        Err(failure) => {
                            stayed.insert(id);
                            failures.push(failure);
                        }
                    }
                }
                self.saves.forget(&gone);
                self.forget_changes(&gone);
                self.forget_recovered(&gone);
                self.drop_photos(&gone);
                if let Some(first) = failures.first() {
                    let words = match failures.len() {
                        1 => format!("Not moved to the Trash: {}", first.reason),
                        n => format!(
                            "{} items not moved to the Trash: {}",
                            thousands(n),
                            first.reason
                        ),
                    };
                    self.tell(Severity::Error, words);
                }
                let mut effects = match self.source.clone() {
                    Some(source) if failures.iter().any(|f| f.rescan) => self.open_source(source),
                    _ => self.requery(),
                };
                effects.extend(self.recheck_photos(&stayed));
                effects.extend(self.look_for_moves());
                // Leaving the viewer of a trashed picture keeps its history.
                self.histories.forget(&gone);
                if quit_after && failures.is_empty() {
                    effects.extend(self.request_quit());
                }
                effects
            }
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
            Message::Scrolled { offset_y, viewport } => {
                let mut effects = Vec::new();
                if Layout::new(viewport.width, self.config.thumbnail_size) == self.layout() {
                    self.scroll_y = offset_y;
                    self.grid_size = viewport;
                } else {
                    effects = self.relayout(|app| app.grid_size = viewport);
                }
                effects.extend(self.refresh_thumbs());
                effects
            }
            Message::ScrollTo(y) => {
                self.scroll_y = y.clamp(0.0, self.scroll_end());
                let mut effects = vec![Effect::ScrollTo(self.scroll_y)];
                effects.extend(self.refresh_thumbs());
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
            Message::Filter(item) => {
                (self.config.last_query.rating, self.config.last_query.flag) = item.criteria();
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
            | Message::ExportPreset(_)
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

    /// Shows what sidecars hold now, as read after another app may have changed them or
    /// as a write left them, except for assets with changes still unsaved.
    pub(crate) fn adopt(&mut self, rereads: Vec<Reread>) -> Vec<Effect> {
        let (mut effects, changed) = self.take_in(rereads, false);
        if changed {
            effects.extend(self.requery());
        }
        effects
    }

    /// The same for what already holds the unsaved changes.
    pub(crate) fn show(&mut self, rereads: Vec<Reread>) -> Vec<Effect> {
        let (mut effects, changed) = self.take_in(rereads, true);
        if changed {
            effects.extend(self.requery());
        }
        effects
    }

    /// Adds what was read of photos to the library, with what is known of them besides.
    fn arrive(&mut self, mut arrivals: Vec<Arrival>, mut warnings: Vec<ScanNote>) {
        for arrival in &mut arrivals {
            self.saves.overlay(arrival);
            let asset = &arrival.scanned.asset;
            if !arrival.scanned.metadata_readable {
                self.unknown_metadata.insert(asset.id());
            } else {
                self.unknown_metadata.remove(&asset.id());
            }
        }
        for arrival in &arrivals {
            let asset = &arrival.scanned.asset;
            let id = asset.id();
            if let Some(note) = warnings.iter().find(|w| warned_about(asset, &w.path)) {
                self.warned.insert(id, note.text.clone());
            }
            self.saves
                .set_edits_lock(id, arrival.scanned.edits_lock.as_ref());
        }
        self.library.add(arrivals);
        let noted: BTreeSet<&PathBuf> = self.scan_warnings.iter().map(|w| &w.path).collect();
        warnings.retain(|warning| !noted.contains(&warning.path));
        self.scan_warnings.extend(warnings);
    }

    /// Returns whether the shown list may be stale, too.
    fn take_in(&mut self, rereads: Vec<Reread>, merged: bool) -> (Vec<Effect>, bool) {
        let mut changed = false;
        let mut redo = Vec::new();
        let mut effects = Vec::new();
        for reread in rereads {
            self.saves
                .set_edits_lock(reread.id, reread.edits_lock.as_ref());
            if self.warned.remove(&reread.id).is_some()
                && let Some(asset) = self.library.asset(reread.id)
            {
                let sidecar = asset.sidecar_path();
                self.scan_warnings.retain(|note| note.path != sidecar);
            }
            changed |= self.unknown_metadata.remove(&reread.id);
            if !merged && self.saves.contains(reread.id) {
                continue;
            }
            if let Some(meta) = self.library.meta_mut(reread.id) {
                let before = (meta.rating, meta.flag, meta.keywords.clone());
                meta.rating = reread.rating;
                meta.flag = reread.flag;
                meta.keywords = reread.keywords;
                changed |= before != (meta.rating, meta.flag, meta.keywords.clone());
                if let Some(edits) = reread.edits
                    && meta.edits != edits
                {
                    meta.edits = edits.clone();
                    redo.push(reread.id);
                    effects.extend(self.adopt_edits(reread.id, &edits));
                }
            }
            self.library.set_sidecar_stamp(reread.id, reread.sidecar);
        }
        effects.extend(self.forget_thumbs(&redo));
        (effects, changed)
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
    fn bound(&self, key: KeySpec, mods: Mods) -> Option<Action> {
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
    pub fn live_sessions(&self) -> Vec<u64> {
        match &self.route {
            Route::Grid | Route::People(_) | Route::Cull => Vec::new(),
            Route::Viewer(viewer) => vec![viewer.session],
            Route::Compare(compare) => vec![compare.left.session, compare.right.session],
        }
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
        Layout::new(self.grid_size.width, self.config.thumbnail_size)
    }

    /// Why the grid is empty, once there is nothing more on the way.
    pub fn empty_grid(&self) -> Option<EmptyGrid> {
        if self.source.is_none() {
            Some(EmptyGrid::FirstRun)
        } else if self.scanning || !self.library.shown().is_empty() {
            None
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
        !self.scanning
    }

    /// Writes on their way or about to be, not counting failed ones waiting for a retry.
    pub fn writes_pending(&self) -> usize {
        self.saves.len() - self.saves.failed().count() + self.picks_asked()
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Every shown asset whose thumbnail the grid or filmstrip shows has arrived or failed.
    pub fn visible_thumbs_settled(&self) -> bool {
        self.visible_range().all(|i| {
            let id = self.library.shown()[i];
            matches!(
                self.thumbs.get(&id),
                Some(Thumb::Ready(_) | Thumb::Failed { .. })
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

    fn set_subfolders(&mut self, index: usize, subfolders: bool) -> Vec<Effect> {
        let Some(root) = self.config.roots.get_mut(index) else {
            return Vec::new();
        };
        if root.subfolders == subfolders {
            return Vec::new();
        }
        root.subfolders = subfolders;
        let mut effects = vec![self.save()];
        if let Some(source) = self.source.clone() {
            effects.extend(self.open_source(source));
        }
        effects
    }

    fn remove_folder(&mut self, index: usize) -> Vec<Effect> {
        if index >= self.config.roots.len() {
            return Vec::new();
        }
        self.config.roots.remove(index);
        let mut effects = Vec::new();
        if let Some(ActiveSource::Folder(path)) = &self.source {
            if !self.config.roots.iter().any(|r| &r.path == path) {
                self.config.last_folder = None;
                if self.config.roots.is_empty() {
                    self.source = None;
                    self.config.organization.last_source = None;
                    effects.extend(self.close_folder());
                } else {
                    effects.extend(self.open_folder(0));
                }
            }
        } else if let Some(source) = self.source.clone() {
            effects.extend(self.open_source(source));
        }
        effects.push(self.save());
        effects.extend(self.look());
        effects
    }

    /// The grid's size in this window, until its scrollable reports the one it has.
    fn expected_grid_size(&self) -> Size {
        Size::new(
            self.main_width(),
            (self.window.height - TOOLBAR_H - FILTER_BAR_H - STATUS_H).max(0.0),
        )
    }

    pub(crate) fn visible_range(&self) -> Range<usize> {
        let count = self.library.shown().len();
        match &self.route {
            Route::Grid => {
                let layout = self.layout();
                let rows = layout.visible_rows(self.scroll_y, self.grid_size.height, count);
                layout.indices(rows, count)
            }
            Route::People(_) => 0..0,
            Route::Cull => {
                let wanted = self.burst_thumbs();
                match (wanted.first(), wanted.last()) {
                    (Some(&first), Some(&last)) => first..last + 1,
                    _ => 0..0,
                }
            }
            Route::Viewer(viewer) => match self.library.position(viewer.asset) {
                Some(focus) => crate::viewer::film_range(focus, count, self.main_width()),
                None => 0..0,
            },
            Route::Compare(compare) => match self.library.position(compare.right.asset) {
                Some(focus) => crate::viewer::film_range(focus, count, self.main_width()),
                None => 0..0,
            },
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

    pub(crate) fn folder_index(&self) -> Option<usize> {
        match &self.source {
            Some(ActiveSource::Folder(path)) => {
                self.config.roots.iter().position(|r| &r.path == path)
            }
            _ => None,
        }
    }

    fn open_folder(&mut self, index: usize) -> Vec<Effect> {
        self.open_source(ActiveSource::Folder(self.config.roots[index].path.clone()))
    }

    fn open_source(&mut self, source: ActiveSource) -> Vec<Effect> {
        if let ActiveSource::Album(id) = source
            && self.config.organization.album(id).is_none()
        {
            return Vec::new();
        }
        let mut effects = self.close_folder();
        self.recognition.who = None;
        if let ActiveSource::Folder(path) = &source {
            self.config.last_folder = Some(path.clone());
        }
        if !self.config.organization.protected() {
            self.config.organization.last_source = Some(source.clone());
        }
        let roots = self.config.organization.roots(&source, &self.config.roots);
        self.source = Some(source);
        self.scanning = true;
        effects.push(Effect::Scan {
            generation: self.scan_generation,
            roots,
        });
        effects.extend(self.check_roots(RootCheck::Timer));
        effects.extend(self.look_for_moves());
        effects
    }

    /// Asks whether the open source's folders, and any found missing, are there: at once, or
    /// on the timer, which has one check under way at a time.
    fn check_roots(&mut self, by: RootCheck) -> Vec<Effect> {
        if by == RootCheck::Timer && self.root_timer {
            return Vec::new();
        }
        let mut folders = self.saves.missing_folders.clone();
        if let Some(source) = &self.source {
            let roots = self
                .config
                .organization
                .roots(source, &self.config.roots)
                .into_iter();
            folders.extend(roots.map(|root| root.path));
        }
        if folders.is_empty() {
            return Vec::new();
        }
        match by {
            RootCheck::Timer => self.root_timer = true,
            // A reread follows the answer.
            RootCheck::Focus => self.rereads_due += 1,
        }
        vec![Effect::CheckRoots {
            generation: self.scan_generation,
            folders: folders.into_iter().collect(),
            by,
        }]
    }

    /// Takes the answers of one check, sends the changes that waited for a folder now back,
    /// and rereads the library at most once.
    fn roots_checked(
        &mut self,
        generation: u64,
        folders: Vec<(PathBuf, bool)>,
        by: RootCheck,
    ) -> Vec<Effect> {
        if generation != self.scan_generation {
            return Vec::new();
        }
        let mut effects = Vec::new();
        let mut returned = false;
        for (folder, present) in folders {
            if !present {
                self.saves.missing_folders.insert(folder);
            } else if self.saves.missing_folders.contains(&folder) {
                returned = true;
                effects.extend(self.saves.retry_folder(&folder));
            }
        }
        if returned || by == RootCheck::Focus {
            effects.extend(self.recheck());
        }
        if by == RootCheck::Focus {
            self.rereads_due = self.rereads_due.saturating_sub(1);
        }
        if returned {
            self.thumbs
                .retain(|_, thumb| !matches!(thumb, Thumb::Failed { .. }));
            effects.extend(self.refresh_thumbs());
            self.recheck_recovery();
        }
        if by == RootCheck::Timer {
            self.root_timer = false;
            effects.extend(self.check_roots(RootCheck::Timer));
        }
        effects
    }

    /// Adds the folder at `path` to the sidebar unless it is there, and opens it.
    fn add_folder(&mut self, path: PathBuf) -> Vec<Effect> {
        self.folder_input.clear();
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
        let mut effects = self.open_folder(index);
        effects.push(self.save());
        effects
    }

    fn close_folder(&mut self) -> Vec<Effect> {
        self.album_drag = None;
        self.album_pointer = None;
        let mut effects = self.close_viewer();
        effects.extend(self.running_batch().map(Effect::CancelExport));
        self.scan_generation += 1;
        self.rereads_due = 0;
        self.scanning = false;
        self.scan_warnings.clear();
        self.warned.clear();
        self.unknown_metadata.clear();
        self.root_timer = false;
        self.saves.close_source();
        self.library = Library::default();
        self.relocation.close_source();
        self.thumbs.clear();
        self.thumb_seen.clear();
        self.abandoned_thumbs.clear();
        self.selection.clear();
        self.dialog = None;
        self.scroll_y = 0.0;
        self.requested_visible = None;
        effects.extend([Effect::CancelThumbs, Effect::ScrollTo(0.0)]);
        effects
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
        // A smart album leaves out what its rules cannot judge.
        let reads_metadata = rules.as_ref().is_some_and(|rules| {
            rules.rating != RatingFilter::default()
                || rules.flag.is_some()
                || !rules.keywords.is_empty()
        });
        let in_album = matches!(self.source, Some(ActiveSource::Album(_)));
        let belongs = |asset: &Asset| {
            (!in_album || album.is_some_and(|a| a.contains(asset)))
                && self.recognition.shows(asset.primary().path())
                && !(reads_metadata && self.unknown_metadata.contains(&asset.id()))
        };
        let held = self.held_for_bursts();
        self.library
            .requery(&self.config.last_query, rules.as_ref(), belongs, &held);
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
        // Waiting jobs carry their old grid positions; ask again with the new ones.
        let stale = self.take_pending();
        self.requested_visible = None;
        effects.extend(self.refresh_with(stale));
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

    /// Requests thumbnails for the visible cells and one screen around them, reorders the
    /// pool around the visible ones, and evicts the decoded thumbnails seen longest ago past
    /// `THUMBS_HELD`, so a sweep back finds its tiles while memory stays bounded.
    fn refresh_thumbs(&mut self) -> Vec<Effect> {
        self.refresh_with(HashMap::new())
    }

    /// Drops pending requests, keeping the pictures they were redoing.
    fn take_pending(&mut self) -> HashMap<AssetId, ThumbImage> {
        let mut stale = HashMap::new();
        self.thumbs.retain(|&id, thumb| match thumb {
            Thumb::Pending { stale: picture, .. } => {
                if let Some(picture) = picture.take() {
                    stale.insert(id, picture);
                }
                false
            }
            _ => true,
        });
        stale
    }

    /// Asks again for these assets' thumbnails, as after their edits change. The old
    /// pictures stay on screen until the new ones arrive.
    pub(crate) fn forget_thumbs(&mut self, ids: &[AssetId]) -> Vec<Effect> {
        if ids.is_empty() {
            return Vec::new();
        }
        let mut stale = HashMap::new();
        for id in ids {
            self.abandoned_thumbs.remove(id);
            if let Some(
                Thumb::Ready(picture)
                | Thumb::Pending {
                    stale: Some(picture),
                    ..
                },
            ) = self.thumbs.remove(id)
            {
                stale.insert(*id, picture);
            }
        }
        self.refresh_with(stale)
    }

    fn refresh_with(&mut self, mut stale: HashMap<AssetId, ThumbImage>) -> Vec<Effect> {
        let visible = self.visible_range();
        let count = self.library.shown().len();
        let (want, wanted): (Vec<usize>, usize) = if self.bursts_page() {
            let want = self.burst_thumbs();
            let held = want.len();
            (want, held)
        } else {
            let margin = visible.len();
            let want = visible.start.saturating_sub(margin)..(visible.end + margin).min(count);
            (want.collect(), margin * 3)
        };
        self.thumb_clock += 1;
        let clock = self.thumb_clock;
        for &index in &want {
            self.thumb_seen.insert(self.library.shown()[index], clock);
        }
        let library = &self.library;
        let abandoned = &mut self.abandoned_thumbs;
        self.thumbs.retain(|&id, thumb| {
            let Some(index) = library.position(id) else {
                return false;
            };
            match thumb {
                Thumb::Ready(_) => true,
                Thumb::Pending { ticket, .. } => {
                    let kept = want.binary_search(&index).is_ok();
                    if !kept {
                        abandoned.insert(id, *ticket);
                    }
                    kept
                }
                Thumb::Failed { from, .. } => {
                    library.asset(id) == Some(&from.asset)
                        && library.meta(id).is_some_and(|m| m.edits == from.edits)
                }
            }
        });
        self.evict_thumbs(wanted);
        let library = &self.library;
        let mut requests = Vec::new();
        for index in want {
            let id = library.shown()[index];
            if self.thumbs.contains_key(&id) {
                continue;
            }
            let (Some(asset), Some(meta)) = (library.asset(id), library.meta(id)) else {
                continue;
            };
            self.next_ticket += 1;
            let ticket = self.next_ticket;
            self.abandoned_thumbs.remove(&id);
            self.thumbs.insert(
                id,
                Thumb::Pending {
                    ticket,
                    stale: stale.remove(&id),
                },
            );
            requests.push(ThumbRequest {
                ticket,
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
        vec![Effect::Thumbs { requests, visible }]
    }

    /// Drops the decoded thumbnails seen longest ago past `THUMBS_HELD`, or past `wanted`
    /// when the grid wants more than that: what is on screen is seen just now, so it goes
    /// last.
    fn evict_thumbs(&mut self, wanted: usize) {
        let held = THUMBS_HELD.max(wanted);
        let mut ready: Vec<(u64, AssetId)> = self
            .thumbs
            .iter()
            .filter(|(_, thumb)| matches!(thumb, Thumb::Ready(_)))
            .map(|(&id, _)| (self.thumb_seen.get(&id).copied().unwrap_or(0), id))
            .collect();
        if ready.len() <= held {
            return;
        }
        let over = ready.len() - held;
        ready.select_nth_unstable(over - 1);
        for (_, id) in &ready[..over] {
            self.thumbs.remove(id);
            self.thumb_seen.remove(id);
        }
    }

    fn recheck(&mut self) -> Vec<Effect> {
        let entries: Vec<Recheck> = self
            .library
            .assets()
            .iter()
            .filter(|asset| {
                let missing = &self.saves.missing_folders;
                !(missing.iter()).any(|folder| asset.primary().path().starts_with(folder))
            })
            .map(|asset| (asset.id(), asset))
            .map(|(id, asset)| self.recheck_of(id, asset, self.library.sidecar_stamp(id)))
            .collect();
        self.recheck_all(entries, Duration::ZERO)
    }

    /// Reads the photos `ids` again where they are other files by now.
    pub(super) fn recheck_photos(&mut self, ids: &BTreeSet<AssetId>) -> Vec<Effect> {
        let entry = |&id: &AssetId| {
            let asset = self.library.asset(id)?;
            Some(self.recheck_of(id, asset, self.library.sidecar_stamp(id)))
        };
        let entries = ids.iter().filter_map(entry).collect();
        self.recheck_all(entries, Duration::ZERO)
    }

    /// Reads the photos again soon that were written just before `at`, as when they are being
    /// copied into the folder, until they stay as they are.
    fn settle_new(&mut self, at: SystemTime) -> Vec<Effect> {
        let new = |asset: &&Asset| {
            let file = self.library.file(asset.id());
            file.is_some_and(|file| file.modified.checked_add(SETTLED).is_none_or(|by| by > at))
        };
        let assets = self.library.assets().iter().filter(new);
        let entries: Vec<Recheck> = assets
            .map(|asset| {
                let id = asset.id();
                self.recheck_of(id, asset, self.library.sidecar_stamp(id))
            })
            .collect();
        self.recheck_all(entries, SETTLE)
    }

    fn recheck_all(&mut self, mut entries: Vec<Recheck>, after: Duration) -> Vec<Effect> {
        if entries.is_empty() {
            return Vec::new();
        }
        // Supersede earlier reads on dispatch, even if the newer check finds no changes.
        if after.is_zero() {
            for entry in &mut entries {
                entry.revision = self.library.begin_recheck(entry.id);
            }
        }
        self.rereads_due += 1;
        vec![Effect::Recheck {
            generation: self.scan_generation,
            entries,
            after,
        }]
    }

    /// Shows what the photo `id` holds on disk, once something else than what was read has its
    /// name.
    fn read_again(&mut self, id: AssetId) -> Vec<Effect> {
        let Some(asset) = self.library.asset(id) else {
            return Vec::new();
        };
        // No sidecar was written then, so it is read whatever its time.
        let entry = self.recheck_of(id, asset, Some(SidecarStamp::Unverified(None)));
        let mut effects = self.forget_thumbs(&[id]);
        effects.extend(self.recheck_all(vec![entry], Duration::ZERO));
        effects
    }

    fn recheck_of(&self, id: AssetId, asset: &Asset, known: Option<SidecarStamp>) -> Recheck {
        Recheck {
            id,
            revision: self.library.revision(id).unwrap(),
            asset: asset.clone(),
            file: self.library.file(id).unwrap(),
            known,
        }
    }

    /// Drops what was said to be wrong with the files of the photos `ids`.
    pub(super) fn forget_warnings(&mut self, ids: &[AssetId]) {
        let photos = ids.iter().filter_map(|&id| self.library.asset(id));
        let paths: BTreeSet<PathBuf> = photos.flat_map(warning_paths).collect();
        self.scan_warnings
            .retain(|note| !paths.contains(&note.path));
        for id in ids {
            self.warned.remove(id);
            self.unknown_metadata.remove(id);
        }
    }

    /// Shows `arrivals`, which have the names of the photos `others` that are shown so far and
    /// were read at `at`. They are other photos: what was decided about the old ones, also while
    /// these were read, is not for them.
    fn show_replaced(
        &mut self,
        others: &[AssetId],
        arrivals: Vec<Arrival>,
        notes: Vec<ScanNote>,
        at: SystemTime,
    ) -> Vec<Effect> {
        let shown: HashMap<PathBuf, (AssetId, FileStamp)> = (others.iter())
            .filter_map(|&id| {
                let (asset, file) = (self.library.asset(id)?, self.library.file(id)?);
                Some((asset.primary().path().to_path_buf(), (id, file)))
            })
            .collect();
        let mut new = Vec::new();
        let mut taken: Vec<(AssetId, usize)> = Vec::new();
        for arrival in arrivals {
            let its: Vec<AssetId> = (arrival.scanned.asset.files())
                .filter_map(|now| shown.get(now.path()))
                .filter(|(_, file)| *file != arrival.file())
                .map(|&(id, _)| id)
                .collect();
            if !its.is_empty() {
                taken.extend(its.into_iter().map(|id| (id, new.len())));
                new.push(arrival);
            }
        }
        if new.is_empty() {
            return Vec::new();
        }
        let old: Vec<AssetId> = taken.iter().map(|&(id, _)| id).collect();
        let mut effects = Vec::new();
        if self.sessions().iter().any(|v| old.contains(&v.asset)) {
            effects.extend(self.end_drag());
            effects.extend(self.finish_crop());
        }
        self.identify(&mut new);
        self.part_with(&old);
        self.forget_warnings(&old);
        self.drop_photos(&old);
        let heirs: Vec<(AssetId, AssetId)> = (taken.iter())
            .map(|&(id, to)| (id, new[to].scanned.asset.id()))
            .collect();
        self.arrive(new, notes);
        effects.extend(self.hand_over(&heirs));
        effects.extend(self.requery());
        self.look_is_due();
        effects.extend(self.look_for_new());
        effects.extend(self.settle_new(at));
        effects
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
            Some(Dialog::Export(sheet)) if sheet.phase == Phase::Editing => sheet.ids.clone(),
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

    fn act(&mut self, action: Action) -> Vec<Effect> {
        if action == Action::Cancel {
            self.album_drag = None;
            self.album_pointer = None;
        }
        if !matches!(
            action,
            Action::Confirm | Action::Cancel | Action::ChooseAlbum
        ) {
            self.dismiss_photo_context();
        }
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
            Action::DeselectAll => {
                self.selection.clear();
                Vec::new()
            }
            Action::ChooseAlbum => self.choose_album(),
            Action::FocusSearch => vec![Effect::Focus(crate::view::SEARCH)],
            Action::NextFilter => {
                let next = FilterItem::next_quick(&self.config.last_query);
                (self.config.last_query.rating, self.config.last_query.flag) = next.criteria();
                self.tell(Severity::Info, format!("Filter: {next}"));
                self.query_changed()
            }
            Action::Open => match self.selection.focus() {
                Some(id) => self.open_viewer(id),
                None => Vec::new(),
            },
            Action::Close => {
                if let Some(effects) = self.back_to_everyone() {
                    return effects;
                }
                if self.bursts_page() {
                    return self.close_bursts();
                }
                if self.culling.from_bursts && self.viewer().is_some() {
                    let mut effects = self.release_viewer();
                    effects.extend(self.return_to_bursts());
                    return effects;
                }
                let mut effects = self.close_viewer();
                effects.extend(self.reveal_focus());
                effects.extend(self.refresh_thumbs());
                effects
            }
            Action::ShowBursts => self.show_bursts(),
            Action::NextBurst => self.burst_jump(1),
            Action::PreviousBurst => self.burst_jump(-1),
            Action::AcceptSuggestion => self.accept_suggestion(),
            Action::Trash => {
                let ids = self.targets();
                if !ids.is_empty() {
                    self.dialog = Some(Dialog::Trash(ids));
                }
                Vec::new()
            }
            Action::Confirm => match self.dialog.take() {
                Some(Dialog::Trash(ids)) => self.begin_trash(ids),
                Some(Dialog::Export(sheet)) => self.confirm_export(sheet),
                Some(Dialog::Keywords(sheet)) => self.close_keyword_sheet(*sheet, true),
                Some(Dialog::PasteSpecial(sheet)) => self.confirm_paste_special(*sheet),
                Some(Dialog::Presets(sheet)) => self.confirm_presets(*sheet),
                Some(Dialog::Unsaved) => self.retry_now(),
                Some(Dialog::SettingsUnsaved) => self.exit(),
                Some(Dialog::Album(sheet)) => self.confirm_album(*sheet),
                Some(Dialog::FolderSettings { root, subfolders }) => self
                    .config
                    .roots
                    .iter()
                    .position(|r| r.path == root)
                    .map_or_else(Vec::new, |index| self.set_subfolders(index, subfolders)),
                Some(Dialog::DeleteAlbum(id)) => self.delete_album(id),
                Some(Dialog::PhotoContext { .. }) => self.act(Action::Open),
                Some(Dialog::AddToAlbum { query }) => {
                    let matches = self.matching_manual_albums(&query);
                    let id = (matches.len() == 1).then(|| matches[0].id);
                    self.dialog = Some(Dialog::AddToAlbum { query });
                    id.map_or_else(Vec::new, |id| self.add_to_album(id))
                }
                Some(Dialog::Recovered) => {
                    self.dialog = Some(Dialog::Recovered);
                    Vec::new()
                }
                Some(Dialog::Help | Dialog::Settings | Dialog::ScanWarnings) | None => Vec::new(),
            },
            Action::Cancel => match self.dialog.take() {
                Some(Dialog::Export(sheet)) => self.cancel_export(sheet),
                Some(Dialog::Keywords(sheet)) => self.close_keyword_sheet(*sheet, false),
                Some(Dialog::Presets(sheet)) => self.cancel_presets(*sheet),
                Some(Dialog::Unsaved | Dialog::SettingsUnsaved) => self.stay(),
                Some(
                    Dialog::Trash(_)
                    | Dialog::PasteSpecial(_)
                    | Dialog::Help
                    | Dialog::Settings
                    | Dialog::ScanWarnings
                    | Dialog::Recovered
                    | Dialog::Album(_)
                    | Dialog::FolderSettings { .. }
                    | Dialog::AddToAlbum { .. }
                    | Dialog::PhotoContext { .. }
                    | Dialog::DeleteAlbum(_),
                ) => Vec::new(),
                None if self.quit_card() => self.stay(),
                None => Vec::new(),
            },
            Action::Export => self.open_export(),
            Action::FocusKeywords => self.focus_keywords(),
            Action::EditKeywords => self.open_keyword_sheet(),
            Action::CopyKeywords => {
                self.copy_keywords();
                Vec::new()
            }
            Action::PasteKeywords => self.paste_keywords(),
            Action::Quit => self.handle(Message::Closing),
            Action::QuitAnyway => self.quit_anyway(),
            Action::Help => {
                match self.dialog {
                    None => self.dialog = Some(Dialog::Help),
                    Some(Dialog::Help) => self.dialog = None,
                    Some(_) => {}
                }
                Vec::new()
            }
            Action::Larger => {
                self.set_thumb_size(self.config.thumbnail_size.saturating_add(grid::THUMB_STEP))
            }
            Action::Smaller => {
                self.set_thumb_size(self.config.thumbnail_size.saturating_sub(grid::THUMB_STEP))
            }
            Action::Auto => self.update_viewer(Message::Auto),
            Action::Undo => self.undo(),
            Action::UndoChange => self.undo_change(),
            Action::Redo => self.redo(),
            Action::CopyEdits => {
                self.copy_edits();
                Vec::new()
            }
            Action::PasteEdits => self.paste_edits(),
            Action::PasteSpecial => self.open_paste_special(),
            Action::Presets => self.open_presets(),
            Action::PasteRecent => self.paste_recent(),
            Action::ShowOriginal => self.update_viewer(Message::Before(true)),
            Action::Zoom(to) if self.compare().is_some() => self.compare_zoom(to),
            Action::Zoom(to) => self.update_viewer(Message::Zoom(to)),
            Action::ToggleCompare => self.toggle_compare(),
            Action::LeaveCompare => self.toggle_compare(),
            Action::ToggleSidebar => self.update(Message::ToggleSidebar),
            Action::ToggleSide => self.update_viewer(Message::ToggleSide),
            Action::ClearFilter => self.clear_filter(),
            Action::NextSort => {
                let next = match self.config.last_query.sort {
                    SortKey::Name => SortKey::Captured,
                    SortKey::Captured => SortKey::Modified,
                    SortKey::Modified => SortKey::Name,
                };
                self.update(Message::Sort(SortChoice(next)))
            }
            Action::ReverseSort => self.update(Message::ToggleDirection),
            Action::SwapCompare => self.swap_compare(),
            Action::SelectLeft => self.select_left(),
            Action::SyncPan => self.toggle_sync(),
            Action::SwitchPane => self.switch_pane(),
            Action::ToggleClipping => self.update_viewer(Message::ToggleClipping),
            Action::OpenCrop => self.start_crop(),
            Action::FinishCrop => self.finish_crop(),
            Action::OpenMasks => self.update_mask(MaskEdit::Panel(true)),
            Action::CloseMasks => self.update_mask(MaskEdit::Panel(false)),
            Action::DeleteMask => match self.viewer().and_then(Viewer::selected_mask) {
                Some((index, _)) => self.update_mask(MaskEdit::Remove(index)),
                None => Vec::new(),
            },
            Action::ShowMask => match self.viewer() {
                Some(viewer) => self.update_mask(MaskEdit::Show(!viewer.show_mask)),
                None => Vec::new(),
            },
            Action::ToggleEraser | Action::ResizeBrush { .. } => match self.viewer() {
                Some(viewer) => {
                    let tip = match action {
                        Action::ResizeBrush { larger } => viewer.tip.resized(larger),
                        _ => Tip {
                            erase: !viewer.tip.erase,
                            ..viewer.tip
                        },
                    };
                    self.update_mask(MaskEdit::Tip(tip))
                }
                None => Vec::new(),
            },
            Action::OpenSpots => self.update_spot(SpotEdit::Panel(true)),
            Action::CloseSpots => self.update_spot(SpotEdit::Panel(false)),
            Action::DeleteSpot => match self.viewer().and_then(Viewer::selected_spot) {
                Some((index, _)) => self.update_spot(SpotEdit::Remove(index)),
                None => Vec::new(),
            },
            Action::ShowSpots => match self.viewer() {
                Some(viewer) => self.update_spot(SpotEdit::Circles(!viewer.spot_tip.circles)),
                None => Vec::new(),
            },
            Action::ResizeSpot { larger } => self.step_spot_size(larger),
            Action::CancelCrop => self.cancel_crop(),
            Action::Rotate { clockwise } => self.rotate(clockwise),
            Action::SwapAspect => self.update_viewer(Message::Crop(CropEdit::Swap)),
            Action::ToggleInfo => {
                let panel = match self.viewer().map(|v| v.panel) {
                    Some(Panel::Info) => Panel::Edit,
                    _ => Panel::Info,
                };
                self.update_viewer(Message::Panel(panel))
            }
        }
    }

    /// Applies a rating or flag to every selected asset, or in compare to the focused
    /// side, in memory at once and to its sidecar through the writer.
    fn tag(&mut self, change: SidecarChange) -> Vec<Effect> {
        let ids = self.targets();
        let (effects, before) = self.tag_ids(&ids, change);
        if self.bursts_page() {
            self.keep_tags(before);
        }
        effects
    }

    /// Applies a rating or flag to `ids`, and says what each was before, for those it changed.
    pub(super) fn tag_ids(
        &mut self,
        ids: &[AssetId],
        change: SidecarChange,
    ) -> (Vec<Effect>, Vec<Tagged>) {
        let mut effects = Vec::new();
        let mut was = Vec::new();
        let query = &self.config.last_query;
        let smart = match self.config.organization.kind_for(self.source.as_ref()) {
            Some(AlbumKind::Smart { rules }) => Some((rules.rating, rules.flag)),
            _ => None,
        };
        let filters = [Some((query.rating, query.flag)), smart];
        let mut requery = false;
        for &id in ids {
            let Some(asset) = self.library.asset(id).cloned() else {
                continue;
            };
            let Some(before) = self.library.meta(id).map(|meta| (meta.rating, meta.flag)) else {
                continue;
            };
            let after = (
                change.rating.unwrap_or(before.0),
                change.flag.unwrap_or(before.1),
            );
            if after == before {
                effects.extend(self.confirm(id, asset, change.clone()));
                continue;
            }
            // The album count and the visible grid can change independently.
            requery |= filters.iter().flatten().any(|&(stars, wanted)| {
                let matches = |(rating, flag)| {
                    stars.matches(rating) && wanted.is_none_or(|value| value == flag)
                };
                matches(before) != matches(after)
            });
            self.library.set_tags(id, after);
            let ratings = (Tag::Rating(before.0), Tag::Rating(after.0));
            let flags = (Tag::Flag(before.1), Tag::Flag(after.1));
            let changed = [ratings, flags].into_iter().filter(|(was, set)| was != set);
            was.extend(changed.map(|(was, set)| Tagged { id, was, set }));
            let was = SidecarChange {
                rating: change.rating.map(|_| before.0),
                flag: change.flag.map(|_| before.1),
                ..SidecarChange::default()
            };
            effects.extend(self.write(id, asset, was, change.clone()));
        }
        if !was.is_empty() {
            if requery {
                effects.extend(self.requery());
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
        let id = self.library.shown()[self.past_pinned(current, target)];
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
            | Message::Filter(_)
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

/// Decoded thumbnails held at most, about 500 MB at 512 pixels: some twenty screens of the
/// default grid, for a sweep back to find its tiles.
pub(crate) const THUMBS_HELD: usize = 720;

/// How long a photo has to stay as it is before it counts as wholly written.
const SETTLED: Duration = Duration::from_secs(10);

/// How soon the photos that do not are read again.
const SETTLE: Duration = Duration::from_secs(2);

/// Whether a scan warning about `path` is about one of `asset`'s files.
/// The files of `asset` that a warning of a scan can be about.
fn warning_paths(asset: &Asset) -> impl Iterator<Item = PathBuf> {
    let photo = asset.primary().path().to_path_buf();
    [
        Some(asset.sidecar_path()),
        asset.old_sidecar_path(),
        Some(photo),
    ]
    .into_iter()
    .flatten()
}

fn warned_about(asset: &Asset, path: &Path) -> bool {
    warning_paths(asset).any(|its| its == path)
}

#[cfg(test)]
mod tests;
