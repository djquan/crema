//! The messages accepted by the app and the work it returns to the shell.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crema_core::{Area, AreaKind, Asset, AssetId, EditParams, WhiteBalance};
use crema_io::xmp::SidecarChange;
use crema_io::{FileStamp, LensCorrection};
use crema_library::{
    ActiveSource, AlbumId, Config, ExportItem, ExportSettings, Kept, Note, Root, Scanned, Verdict,
};
use crema_pipeline::crop::Field;
use crema_pipeline::{AutoAdjustments, Pyramid};
use iced::{Point, Size};

use super::{
    AlbumEdit, Ask, Doomed, EditChoice, KeywordEdit, MaskEdit, PresetEdit, Rechecked, RootCheck,
    RuleFlag, RuleRating, ScanNote, SortChoice, SpotEdit, ThumbImage, ThumbRequest, TypeChoice,
    recovering,
};
use crate::compare::Pane;
use crate::crop::{Guides, Preset};
use crate::disk::TrashResults;
use crate::export::{FormEdit, ReportAction};
use crate::keymap::{Action, KeySpec, Mods};
use crate::library::Recheck;
use crate::panel::{Knob, Section};
use crate::recognizer::{Heard, Order};
use crate::viewer::{
    Channel, Detail, DetailAsk, Frame, Info, NextPhoto, Opened, Panel, Picker, Pointer, RenderJob,
    ZoomTo,
};
use crate::writer::Written;
use crate::{culler, journaler, relocator};

#[derive(Clone, Debug)]
pub enum Message {
    Scanned {
        generation: u64,
        arrivals: Vec<Scanned>,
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
    CheckCopies {
        generation: u64,
        ids: Vec<AssetId>,
    },
    Reread {
        generation: u64,
        read: Result<Rechecked, String>,
    },
    Trashed(TrashResults),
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
    EditScrolled(f32),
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
        folders: Result<Vec<(PathBuf, bool)>, String>,
        by: RootCheck,
    },
    /// The window lost focus, so a drag in progress can no longer be finished in it.
    WindowUnfocused,
    Sort(SortChoice),
    ToggleDirection,
    FilterRating(RuleRating),
    FilterFlag(RuleFlag),
    FileType(TypeChoice),
    FilterEdits(EditChoice),
    /// Resets all grid filters and the filename search.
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
    ScanWarningPage(usize),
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
        white_balance: Result<WhiteBalance, String>,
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
    PickExportFolder,
    ExportFolderPicked {
        ticket: u64,
        result: Result<Option<PathBuf>, String>,
    },
    /// The preset the Export sheet puts over the edits, by name.
    ExportPreset(Option<String>),
    ExportReport {
        batch: u64,
        action: ReportAction,
    },
    /// One file of an export batch finished.
    Exported {
        batch: u64,
        result: Result<PathBuf, crate::export::ExportFailure>,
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
    WaitForCopies {
        generation: u64,
        ids: Vec<AssetId>,
        after: Duration,
    },
    Recheck {
        generation: u64,
        entries: Vec<Recheck>,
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
        next: Option<NextPhoto>,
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
    PickExportFolder(u64),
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
