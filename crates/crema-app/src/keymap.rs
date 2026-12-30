use crema_core::Flag;

use crate::viewer::ZoomTo;
use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};

/// A key as the keymap names it. Characters are stored lowercase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeySpec {
    Char(char),
    Named(Named),
}

impl KeySpec {
    pub fn from_iced(key: &Key) -> Option<KeySpec> {
        match key {
            Key::Named(named) => Some(KeySpec::Named(*named)),
            Key::Character(text) => {
                let mut chars = text.chars();
                let c = chars.next()?;
                chars
                    .next()
                    .is_none()
                    .then(|| KeySpec::Char(c.to_ascii_lowercase()))
            }
            Key::Unidentified => None,
        }
    }

    /// Help uses the typed `?`. Ratings need the unshifted digit even when Shift types a symbol.
    pub fn pressed(key: &Key, modified: &Key, mods: Mods) -> Option<KeySpec> {
        match KeySpec::from_iced(modified) {
            Some(symbol @ KeySpec::Char('?')) if mods.shift => Some(symbol),
            _ => KeySpec::from_iced(key),
        }
    }

    /// `3`, `p`, `Right`, `Enter`, `Backspace`, as scripts and help text spell them.
    pub fn parse(text: &str) -> Option<KeySpec> {
        let mut chars = text.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return Some(KeySpec::Char(c.to_ascii_lowercase()));
        }
        NAMED
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(text))
            .map(|&(_, named)| KeySpec::Named(named))
    }

    pub fn label(self) -> String {
        match self {
            KeySpec::Char(c) => c.to_ascii_uppercase().to_string(),
            KeySpec::Named(named) => NAMED
                .iter()
                .find(|(_, n)| *n == named)
                .map_or_else(|| format!("{named:?}"), |(name, _)| (*name).to_string()),
        }
    }
}

const NAMED: &[(&str, Named)] = &[
    ("Left", Named::ArrowLeft),
    ("Right", Named::ArrowRight),
    ("Up", Named::ArrowUp),
    ("Down", Named::ArrowDown),
    ("Home", Named::Home),
    ("End", Named::End),
    ("PageUp", Named::PageUp),
    ("PageDown", Named::PageDown),
    ("Enter", Named::Enter),
    ("Escape", Named::Escape),
    ("Backspace", Named::Backspace),
    ("Delete", Named::Delete),
    ("Space", Named::Space),
    ("Tab", Named::Tab),
];

/// A key with its modifiers as scripts and tests write it: `3`, `shift+Right`, `cmd+=`,
/// `shift+cmd+z`, `alt+cmd+c`. `ctrl` is another name for `cmd`, `opt` for `alt`, and
/// `cmd++` is Command with `+`.
pub fn parse_chord(text: &str) -> Result<(KeySpec, Mods), String> {
    let (prefix, key) = match text.strip_suffix("++") {
        Some(prefix) => (Some(prefix), "+"),
        None if text == "+" => (None, "+"),
        None => match text.rsplit_once('+') {
            Some((prefix, key)) => (Some(prefix), key),
            None => (None, text),
        },
    };
    let mut mods = Mods::NONE;
    for part in prefix.into_iter().flat_map(|prefix| prefix.split('+')) {
        match part {
            "shift" => mods.shift = true,
            "cmd" | "ctrl" => mods.command = true,
            "alt" | "opt" => mods.alt = true,
            other => return Err(format!("{text}: unknown modifier {other:?}")),
        }
    }
    let key = KeySpec::parse(key).ok_or_else(|| format!("{text}: unknown key"))?;
    Ok((key, mods))
}

/// Modifiers the keymap distinguishes. `command` is Cmd or Ctrl on macOS and Ctrl elsewhere;
/// `alt` is Option on macOS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods {
    pub shift: bool,
    pub command: bool,
    pub alt: bool,
}

impl Mods {
    pub const NONE: Mods = Mods {
        shift: false,
        command: false,
        alt: false,
    };
    pub const SHIFT: Mods = Mods {
        shift: true,
        ..Mods::NONE
    };
    pub const COMMAND: Mods = Mods {
        command: true,
        ..Mods::NONE
    };
    pub const SHIFT_COMMAND: Mods = Mods {
        shift: true,
        command: true,
        alt: false,
    };
    pub const ALT_COMMAND: Mods = Mods {
        command: true,
        alt: true,
        ..Mods::NONE
    };
    pub const ALT_SHIFT_COMMAND: Mods = Mods {
        shift: true,
        command: true,
        alt: true,
    };

    pub fn from_iced(modifiers: Modifiers) -> Mods {
        Mods {
            shift: modifiers.shift(),
            command: modifiers.control() || (cfg!(target_os = "macos") && modifiers.logo()),
            alt: modifiers.alt(),
        }
    }
}

/// Where a binding applies. `Browse` covers the grid, the viewer, and compare. `Crop` is
/// the viewer with the crop tool open, `Mask` with the mask tool open, and `Spots` with the
/// spot tool open; each takes the keyboard to itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Grid,
    Viewer,
    Compare,
    Browse,
    /// A single selection can advance in the grid or viewer.
    Review,
    Crop,
    Mask,
    Spots,
    People,
    /// The Bursts page.
    Cull,
    Dialog,
}

impl Scope {
    fn covers(self, active: Scope) -> bool {
        self == active
            || (self == Scope::Browse
                && matches!(
                    active,
                    Scope::Grid | Scope::Viewer | Scope::Compare | Scope::Review
                ))
            || (self == Scope::Review && matches!(active, Scope::Grid | Scope::Viewer))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    Last,
}

/// What a key or a button asks for. Rating, flag, and trash act on the whole selection, or
/// in compare on the focused side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Stars, 0 to 5.
    Rate(u8),
    RateAndAdvance(u8),
    SetFlag(Flag),
    FlagAndAdvance(Flag),
    /// Moves the focus and selects only it.
    Move(Step),
    /// Moves the focus and selects the range from the anchor to it.
    Extend(Step),
    SelectAll,
    InvertSelection,
    DeselectAll,
    /// Puts the keyboard focus in the file name search.
    FocusSearch,
    ChooseAlbum,
    /// Moves the Quick Filter on: everything, flagged, unrated, rejected, unflagged.
    NextFilter,
    Open,
    Close,
    Trash,
    Confirm,
    Cancel,
    Larger,
    Smaller,
    Auto,
    Undo,
    /// Undo a batch in the grid, or a flag or rating in Bursts.
    UndoChange,
    RedoChange,
    Redo,
    CopyEdits,
    PasteEdits,
    /// Opens Paste Special to pick which sections of the copied edits to paste.
    PasteSpecial,
    /// Open the looks saved under a name.
    Presets,
    /// Pastes the edits of the picture edited last, without copying first.
    PasteRecent,
    /// Shows the unedited picture while the key is held.
    ShowOriginal,
    Zoom(ZoomTo),
    ToggleClipping,
    ToggleInfo,
    /// Opens the crop tool.
    OpenCrop,
    /// Closes the crop tool, keeping what it shows as one edit.
    FinishCrop,
    /// Closes the crop tool, dropping what it did.
    CancelCrop,
    /// Opens the mask tool.
    OpenMasks,
    CloseMasks,
    DeleteMask,
    /// Shows or hides the red tint where the selected mask applies.
    ShowMask,
    /// Opens the spot tool.
    OpenSpots,
    CloseSpots,
    DeleteSpot,
    /// Shows or hides the circles of the spots.
    ShowSpots,
    ResizeSpot {
        larger: bool,
    },
    ToggleEraser,
    ResizeBrush {
        larger: bool,
    },
    /// A quarter turn of the picture.
    Rotate {
        clockwise: bool,
    },
    /// Turns the crop between landscape and portrait.
    SwapAspect,
    /// Shows two selected pictures side by side, or goes back.
    ToggleCompare,
    /// Leaves compare for where it was opened from.
    LeaveCompare,
    /// Shows or hides the folder sidebar.
    ToggleSidebar,
    /// Switches the viewer between a pair's RAW and its JPEG.
    ToggleSide,
    /// Clears all grid filters without changing the source or sort order.
    ClearFilter,
    /// Cycles through the sort menu in order.
    NextSort,
    ReverseSort,
    /// Exchanges compare's sides.
    SwapCompare,
    /// Leaves compare for the viewer on the pinned left picture.
    SelectLeft,
    /// Turns compare's synchronized zoom and pan on or off.
    SyncPan,
    /// Moves compare's focus, which ratings and zoom act on, to the other side.
    SwitchPane,
    /// Opens the export sheet over the selection.
    Export,
    /// Shows the viewer's Keywords panel and puts the cursor in its Add field.
    FocusKeywords,
    /// Opens the keyword sheet over the selection.
    EditKeywords,
    CopyKeywords,
    /// Adds the copied keywords to the selection.
    PasteKeywords,
    /// Shows the bursts among the photos, with the sharpest frame of each suggested.
    ShowBursts,
    /// Moves to the same frame of the next burst.
    NextBurst,
    PreviousBurst,
    /// Picks the suggested frame of a burst and rejects the rest of it.
    AcceptSuggestion,
    /// Shows or hides the keyboard help.
    Help,
    /// Closes the window, once what is unsaved is saved.
    Quit,
    /// Quits although some changes could not be saved.
    QuitAnyway,
}

impl Action {
    /// The same key can turn a photo once or resize a brush continuously.
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Action::Move(_)
                | Action::Extend(_)
                | Action::PreviousBurst
                | Action::NextBurst
                | Action::Larger
                | Action::Smaller
                | Action::ResizeBrush { .. }
                | Action::ResizeSpot { .. }
                | Action::Zoom(ZoomTo::In | ZoomTo::Out)
                | Action::Undo
                | Action::Redo
                | Action::UndoChange
                | Action::RedoChange
        )
    }

    /// What the help overlay says the action does.
    pub fn describe(self) -> String {
        match self {
            Action::RateAndAdvance(0) => "Clear rating and advance".into(),
            Action::RateAndAdvance(n) => format!("Rate {} and advance", "★".repeat(n as usize)),
            Action::Rate(0) => "Clear rating".into(),
            Action::Rate(n) => format!("Rate {}", "★".repeat(n as usize)),
            Action::SetFlag(Flag::Picked) => "Flag".into(),
            Action::SetFlag(Flag::Rejected) => "Reject".into(),
            Action::SetFlag(Flag::None) => "Unflag".into(),
            Action::FlagAndAdvance(Flag::Picked) => "Pick and advance".into(),
            Action::FlagAndAdvance(Flag::Rejected) => "Reject and advance".into(),
            Action::FlagAndAdvance(Flag::None) => "Unflag and advance".into(),
            Action::Move(step) => format!("Move {}", step.describe()),
            Action::Extend(step) => format!("Extend selection {}", step.describe()),
            Action::SelectAll => "Select all".into(),
            Action::InvertSelection => "Invert selection".into(),
            Action::DeselectAll => "Deselect all".into(),
            Action::ChooseAlbum => "Add to Album…".into(),
            Action::FocusSearch => "Search file names".into(),
            Action::NextFilter => "Next Quick Filter".into(),
            Action::Open => "Open in viewer".into(),
            Action::Close => "Back".into(),
            Action::Trash => "Move to Trash".into(),
            Action::Confirm => "Confirm".into(),
            Action::Cancel => "Cancel or close".into(),
            Action::Larger => "Larger thumbnails".into(),
            Action::Smaller => "Smaller thumbnails".into(),
            Action::Auto => "Auto adjust tone and color".into(),
            Action::Undo => "Undo".into(),
            Action::UndoChange => "Undo a paste, flag, rating or keyword edit".into(),
            Action::RedoChange => "Redo a paste, flag, rating or keyword edit".into(),
            Action::Redo => "Redo".into(),
            Action::CopyEdits => "Copy edits".into(),
            Action::PasteEdits => "Paste edits".into(),
            Action::PasteSpecial => "Paste some sections of the edits".into(),
            Action::Presets => "Presets".into(),
            Action::PasteRecent => "Paste the most recent edit".into(),
            Action::ShowOriginal => "Show original while held".into(),
            Action::Zoom(ZoomTo::Fit) => "Zoom to fit".into(),
            Action::Zoom(ZoomTo::In) => "Zoom in".into(),
            Action::Zoom(ZoomTo::Out) => "Zoom out".into(),
            Action::Zoom(ZoomTo::Scale(scale)) => format!("Zoom to {:.0}%", scale * 100.0),
            Action::ToggleClipping => "Clipping warning".into(),
            Action::ToggleInfo => "Info or Edit panel".into(),
            Action::OpenCrop => "Crop and straighten".into(),
            Action::FinishCrop => "Finish crop".into(),
            Action::CancelCrop => "Cancel crop".into(),
            Action::OpenMasks => "Masks".into(),
            Action::CloseMasks => "Close masks".into(),
            Action::DeleteMask => "Delete the selected mask".into(),
            Action::ShowMask => "Show where the mask applies".into(),
            Action::OpenSpots => "Spot removal".into(),
            Action::CloseSpots => "Close spot removal".into(),
            Action::DeleteSpot => "Delete the selected spot".into(),
            Action::ShowSpots => "Show the circles".into(),
            Action::ResizeSpot { larger: true } => "Larger spot".into(),
            Action::ResizeSpot { larger: false } => "Smaller spot".into(),
            Action::ToggleEraser => "Paint or erase".into(),
            Action::ResizeBrush { larger: true } => "Larger brush".into(),
            Action::ResizeBrush { larger: false } => "Smaller brush".into(),
            Action::Rotate { clockwise: false } => "Rotate left".into(),
            Action::Rotate { clockwise: true } => "Rotate right".into(),
            Action::SwapAspect => "Swap crop orientation".into(),
            Action::ToggleCompare => "Compare two pictures".into(),
            Action::LeaveCompare => "Leave compare".into(),
            Action::ToggleSidebar => "Show or hide the sidebar".into(),
            Action::ToggleSide => "RAW or JPEG of a pair".into(),
            Action::ClearFilter => "Clear the filter".into(),
            Action::NextSort => "Sort by the next key".into(),
            Action::ReverseSort => "Reverse the sort".into(),
            Action::SwapCompare => "Swap left and right".into(),
            Action::SelectLeft => "Select left item".into(),
            Action::SyncPan => "Synchronize pan".into(),
            Action::SwitchPane => "Focus the other side".into(),
            Action::Export => "Export selection".into(),
            Action::FocusKeywords => "Add a keyword".into(),
            Action::EditKeywords => "Add or remove keywords".into(),
            Action::CopyKeywords => "Copy keywords".into(),
            Action::PasteKeywords => "Paste keywords".into(),
            Action::ShowBursts => "Bursts".into(),
            Action::NextBurst => "Next burst".into(),
            Action::PreviousBurst => "Previous burst".into(),
            Action::AcceptSuggestion => "Pick the suggested frame, reject the unmarked".into(),
            Action::Help => "Keyboard help".into(),
            Action::Quit => "Quit".into(),
            Action::QuitAnyway => "Quit without the unsaved changes".into(),
        }
    }
}

impl Step {
    fn describe(self) -> &'static str {
        match self {
            Step::Left => "left",
            Step::Right => "right",
            Step::Up => "up",
            Step::Down => "down",
            Step::PageUp => "a page up",
            Step::PageDown => "a page down",
            Step::First => "to first",
            Step::Last => "to last",
        }
    }
}

pub struct Binding {
    pub key: KeySpec,
    pub mods: Mods,
    pub scope: Scope,
    pub action: Action,
}

const fn bind(key: KeySpec, mods: Mods, scope: Scope, action: Action) -> Binding {
    Binding {
        key,
        mods,
        scope,
        action,
    }
}

const fn ch(c: char) -> KeySpec {
    KeySpec::Char(c)
}

const fn named(n: Named) -> KeySpec {
    KeySpec::Named(n)
}

pub const KEYMAP: &[Binding] = {
    use Action::*;
    use Mods as M;
    use Scope::*;
    &[
        bind(ch('0'), M::NONE, Browse, Rate(0)),
        bind(ch('1'), M::NONE, Browse, Rate(1)),
        bind(ch('2'), M::NONE, Browse, Rate(2)),
        bind(ch('3'), M::NONE, Browse, Rate(3)),
        bind(ch('4'), M::NONE, Browse, Rate(4)),
        bind(ch('5'), M::NONE, Browse, Rate(5)),
        bind(ch('p'), M::NONE, Browse, SetFlag(Flag::Picked)),
        bind(ch('x'), M::NONE, Browse, SetFlag(Flag::Rejected)),
        bind(ch('u'), M::NONE, Browse, SetFlag(Flag::None)),
        bind(ch('0'), M::SHIFT, Review, RateAndAdvance(0)),
        bind(ch('1'), M::SHIFT, Review, RateAndAdvance(1)),
        bind(ch('2'), M::SHIFT, Review, RateAndAdvance(2)),
        bind(ch('3'), M::SHIFT, Review, RateAndAdvance(3)),
        bind(ch('4'), M::SHIFT, Review, RateAndAdvance(4)),
        bind(ch('5'), M::SHIFT, Review, RateAndAdvance(5)),
        bind(ch('p'), M::SHIFT, Review, FlagAndAdvance(Flag::Picked)),
        bind(ch('x'), M::SHIFT, Review, FlagAndAdvance(Flag::Rejected)),
        bind(ch('u'), M::SHIFT, Review, FlagAndAdvance(Flag::None)),
        bind(named(Named::ArrowLeft), M::NONE, Browse, Move(Step::Left)),
        bind(named(Named::ArrowRight), M::NONE, Browse, Move(Step::Right)),
        bind(named(Named::ArrowUp), M::NONE, Grid, Move(Step::Up)),
        bind(named(Named::ArrowDown), M::NONE, Grid, Move(Step::Down)),
        bind(named(Named::PageUp), M::NONE, Grid, Move(Step::PageUp)),
        bind(named(Named::PageDown), M::NONE, Grid, Move(Step::PageDown)),
        bind(named(Named::Home), M::NONE, Browse, Move(Step::First)),
        bind(named(Named::End), M::NONE, Browse, Move(Step::Last)),
        bind(named(Named::ArrowLeft), M::SHIFT, Grid, Extend(Step::Left)),
        bind(
            named(Named::ArrowRight),
            M::SHIFT,
            Grid,
            Extend(Step::Right),
        ),
        bind(named(Named::ArrowUp), M::SHIFT, Grid, Extend(Step::Up)),
        bind(named(Named::ArrowDown), M::SHIFT, Grid, Extend(Step::Down)),
        bind(named(Named::Home), M::SHIFT, Grid, Extend(Step::First)),
        bind(named(Named::End), M::SHIFT, Grid, Extend(Step::Last)),
        bind(ch('a'), M::COMMAND, Grid, SelectAll),
        bind(ch('i'), M::COMMAND, Grid, InvertSelection),
        bind(ch('a'), M::SHIFT_COMMAND, Grid, DeselectAll),
        bind(ch('a'), M::ALT_COMMAND, Grid, ChooseAlbum),
        bind(named(Named::Escape), M::NONE, Grid, DeselectAll),
        bind(ch('f'), M::COMMAND, Grid, FocusSearch),
        bind(ch('f'), M::NONE, Browse, NextFilter),
        bind(named(Named::Enter), M::NONE, Grid, Open),
        bind(named(Named::Enter), M::NONE, Viewer, Close),
        bind(named(Named::Escape), M::NONE, Viewer, Close),
        bind(named(Named::Backspace), M::NONE, Browse, Trash),
        bind(named(Named::Delete), M::NONE, Browse, Trash),
        bind(named(Named::Backspace), M::COMMAND, Browse, Trash),
        bind(ch('='), M::COMMAND, Grid, Larger),
        bind(ch('-'), M::COMMAND, Grid, Smaller),
        bind(named(Named::Enter), M::NONE, Dialog, Confirm),
        bind(named(Named::Escape), M::NONE, Dialog, Cancel),
        bind(named(Named::Escape), M::NONE, People, Close),
        bind(ch('g'), M::NONE, Grid, ShowBursts),
        bind(ch('0'), M::NONE, Cull, Rate(0)),
        bind(ch('1'), M::NONE, Cull, Rate(1)),
        bind(ch('2'), M::NONE, Cull, Rate(2)),
        bind(ch('3'), M::NONE, Cull, Rate(3)),
        bind(ch('4'), M::NONE, Cull, Rate(4)),
        bind(ch('5'), M::NONE, Cull, Rate(5)),
        bind(ch('p'), M::NONE, Cull, SetFlag(Flag::Picked)),
        bind(ch('x'), M::NONE, Cull, SetFlag(Flag::Rejected)),
        bind(ch('u'), M::NONE, Cull, SetFlag(Flag::None)),
        bind(named(Named::ArrowLeft), M::NONE, Cull, Move(Step::Left)),
        bind(named(Named::ArrowRight), M::NONE, Cull, Move(Step::Right)),
        bind(named(Named::ArrowUp), M::NONE, Cull, PreviousBurst),
        bind(named(Named::ArrowDown), M::NONE, Cull, NextBurst),
        bind(named(Named::Home), M::NONE, Cull, Move(Step::First)),
        bind(named(Named::End), M::NONE, Cull, Move(Step::Last)),
        bind(ch('a'), M::NONE, Cull, AcceptSuggestion),
        bind(named(Named::Enter), M::NONE, Cull, Open),
        bind(named(Named::Escape), M::NONE, Cull, Close),
        bind(ch('z'), M::COMMAND, Cull, UndoChange),
        bind(ch('z'), M::SHIFT_COMMAND, Cull, RedoChange),
        bind(ch('y'), M::COMMAND, Cull, RedoChange),
        bind(ch('d'), M::COMMAND, Dialog, QuitAnyway),
        bind(ch('u'), M::COMMAND, Viewer, Auto),
        bind(ch('z'), M::COMMAND, Grid, UndoChange),
        bind(ch('z'), M::SHIFT_COMMAND, Grid, RedoChange),
        bind(ch('y'), M::COMMAND, Grid, RedoChange),
        bind(ch('z'), M::COMMAND, Viewer, Undo),
        bind(ch('z'), M::SHIFT_COMMAND, Viewer, Redo),
        bind(ch('y'), M::COMMAND, Viewer, Redo),
        bind(ch('c'), M::SHIFT_COMMAND, Browse, CopyEdits),
        bind(ch('v'), M::SHIFT_COMMAND, Browse, PasteEdits),
        bind(ch('v'), M::ALT_SHIFT_COMMAND, Browse, PasteSpecial),
        bind(ch('p'), M::SHIFT_COMMAND, Browse, Presets),
        bind(ch('r'), M::SHIFT_COMMAND, Browse, PasteRecent),
        bind(ch('\\'), M::NONE, Viewer, ShowOriginal),
        bind(ch('0'), M::COMMAND, Viewer, Zoom(ZoomTo::Fit)),
        bind(ch('1'), M::COMMAND, Viewer, Zoom(ZoomTo::Scale(1.0))),
        bind(ch('2'), M::COMMAND, Viewer, Zoom(ZoomTo::Scale(2.0))),
        bind(ch('='), M::COMMAND, Viewer, Zoom(ZoomTo::In)),
        bind(ch('-'), M::COMMAND, Viewer, Zoom(ZoomTo::Out)),
        bind(ch('j'), M::NONE, Viewer, ToggleClipping),
        bind(ch('i'), M::NONE, Viewer, ToggleInfo),
        bind(ch('c'), M::NONE, Viewer, OpenCrop),
        bind(ch('['), M::NONE, Review, Rotate { clockwise: false }),
        bind(ch(']'), M::NONE, Review, Rotate { clockwise: true }),
        bind(named(Named::Enter), M::NONE, Crop, FinishCrop),
        bind(ch('c'), M::NONE, Crop, FinishCrop),
        bind(named(Named::Escape), M::NONE, Crop, CancelCrop),
        bind(ch('['), M::NONE, Crop, Rotate { clockwise: false }),
        bind(ch(']'), M::NONE, Crop, Rotate { clockwise: true }),
        bind(ch('x'), M::NONE, Crop, SwapAspect),
        bind(ch('m'), M::NONE, Viewer, OpenMasks),
        bind(ch('m'), M::NONE, Mask, CloseMasks),
        bind(named(Named::Escape), M::NONE, Mask, CloseMasks),
        bind(named(Named::Enter), M::NONE, Mask, CloseMasks),
        bind(named(Named::Delete), M::NONE, Mask, DeleteMask),
        bind(named(Named::Backspace), M::NONE, Mask, DeleteMask),
        bind(ch('o'), M::NONE, Mask, ShowMask),
        bind(ch('x'), M::NONE, Mask, ToggleEraser),
        bind(ch(']'), M::NONE, Mask, ResizeBrush { larger: true }),
        bind(ch('['), M::NONE, Mask, ResizeBrush { larger: false }),
        bind(ch('z'), M::COMMAND, Mask, Undo),
        bind(ch('z'), M::SHIFT_COMMAND, Mask, Redo),
        bind(ch('y'), M::COMMAND, Mask, Redo),
        bind(ch('\\'), M::NONE, Mask, ShowOriginal),
        bind(ch('0'), M::COMMAND, Mask, Zoom(ZoomTo::Fit)),
        bind(ch('1'), M::COMMAND, Mask, Zoom(ZoomTo::Scale(1.0))),
        bind(ch('2'), M::COMMAND, Mask, Zoom(ZoomTo::Scale(2.0))),
        bind(ch('='), M::COMMAND, Mask, Zoom(ZoomTo::In)),
        bind(ch('-'), M::COMMAND, Mask, Zoom(ZoomTo::Out)),
        bind(ch('s'), M::NONE, Viewer, OpenSpots),
        bind(ch('s'), M::NONE, Spots, CloseSpots),
        bind(named(Named::Escape), M::NONE, Spots, CloseSpots),
        bind(named(Named::Enter), M::NONE, Spots, CloseSpots),
        bind(named(Named::Delete), M::NONE, Spots, DeleteSpot),
        bind(named(Named::Backspace), M::NONE, Spots, DeleteSpot),
        bind(ch('o'), M::NONE, Spots, ShowSpots),
        bind(ch(']'), M::NONE, Spots, ResizeSpot { larger: true }),
        bind(ch('['), M::NONE, Spots, ResizeSpot { larger: false }),
        bind(ch('z'), M::COMMAND, Spots, Undo),
        bind(ch('z'), M::SHIFT_COMMAND, Spots, Redo),
        bind(ch('y'), M::COMMAND, Spots, Redo),
        bind(ch('\\'), M::NONE, Spots, ShowOriginal),
        bind(ch('0'), M::COMMAND, Spots, Zoom(ZoomTo::Fit)),
        bind(ch('1'), M::COMMAND, Spots, Zoom(ZoomTo::Scale(1.0))),
        bind(ch('2'), M::COMMAND, Spots, Zoom(ZoomTo::Scale(2.0))),
        bind(ch('='), M::COMMAND, Spots, Zoom(ZoomTo::In)),
        bind(ch('-'), M::COMMAND, Spots, Zoom(ZoomTo::Out)),
        bind(ch('k'), M::NONE, Browse, ToggleCompare),
        bind(named(Named::Escape), M::NONE, Compare, LeaveCompare),
        bind(ch('s'), M::ALT_COMMAND, Browse, ToggleSidebar),
        bind(ch('s'), M::ALT_COMMAND, People, ToggleSidebar),
        bind(ch('s'), M::ALT_COMMAND, Cull, ToggleSidebar),
        bind(ch('r'), M::NONE, Viewer, ToggleSide),
        bind(ch('l'), M::COMMAND, Grid, ClearFilter),
        bind(ch('o'), M::NONE, Grid, NextSort),
        bind(ch('o'), M::SHIFT, Grid, ReverseSort),
        bind(named(Named::Tab), M::NONE, Compare, SwitchPane),
        bind(ch('s'), M::NONE, Compare, SyncPan),
        bind(ch('s'), M::SHIFT, Compare, SwapCompare),
        bind(ch('j'), M::NONE, Compare, ToggleClipping),
        bind(ch('\\'), M::NONE, Compare, ShowOriginal),
        bind(ch('0'), M::COMMAND, Compare, Zoom(ZoomTo::Fit)),
        bind(ch('1'), M::COMMAND, Compare, Zoom(ZoomTo::Scale(1.0))),
        bind(ch('2'), M::COMMAND, Compare, Zoom(ZoomTo::Scale(2.0))),
        bind(ch('='), M::COMMAND, Compare, Zoom(ZoomTo::In)),
        bind(ch('-'), M::COMMAND, Compare, Zoom(ZoomTo::Out)),
        bind(ch('e'), M::COMMAND, Browse, Export),
        bind(ch('k'), M::COMMAND, Viewer, FocusKeywords),
        bind(ch('k'), M::SHIFT_COMMAND, Browse, EditKeywords),
        bind(ch('c'), M::ALT_COMMAND, Browse, CopyKeywords),
        bind(ch('v'), M::ALT_COMMAND, Browse, PasteKeywords),
        bind(ch('?'), M::SHIFT, Browse, Help),
        bind(ch('/'), M::COMMAND, Browse, Help),
        bind(ch('?'), M::SHIFT, People, Help),
        bind(ch('/'), M::COMMAND, People, Help),
        bind(ch('?'), M::SHIFT, Cull, Help),
        bind(ch('/'), M::COMMAND, Cull, Help),
        bind(ch('?'), M::SHIFT, Dialog, Help),
        bind(ch('/'), M::COMMAND, Dialog, Help),
        bind(ch('q'), M::COMMAND, Browse, Quit),
        bind(ch('q'), M::COMMAND, Crop, Quit),
        bind(ch('q'), M::COMMAND, Mask, Quit),
        bind(ch('q'), M::COMMAND, Spots, Quit),
        bind(ch('q'), M::COMMAND, People, Quit),
        bind(ch('q'), M::COMMAND, Cull, Quit),
        bind(ch('q'), M::COMMAND, Dialog, Quit),
    ]
};

/// One line of the help overlay: an action and every key that does it in one scope.
#[derive(Clone, Debug, PartialEq)]
pub struct HelpRow {
    pub action: Action,
    pub keys: Vec<(KeySpec, Mods)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HelpSection {
    pub scope: Scope,
    pub rows: Vec<HelpRow>,
}

impl Scope {
    pub const ALL: [Scope; 11] = [
        Scope::Browse,
        Scope::Review,
        Scope::Grid,
        Scope::Viewer,
        Scope::Crop,
        Scope::Mask,
        Scope::Spots,
        Scope::Compare,
        Scope::People,
        Scope::Cull,
        Scope::Dialog,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Scope::Browse => "Grid, Viewer, and Compare",
            Scope::Review => "Grid and Viewer",
            Scope::Grid => "Grid",
            Scope::Viewer => "Viewer",
            Scope::Crop => "Crop",
            Scope::Mask => "Masks",
            Scope::Spots => "Spot Removal",
            Scope::Compare => "Compare",
            Scope::People => "People & Pets",
            Scope::Cull => "Bursts",
            Scope::Dialog => "Sheets and Dialogs",
        }
    }
}

/// The keymap grouped for the help overlay: a section per scope, a row per action, in table
/// order.
pub fn help() -> Vec<HelpSection> {
    Scope::ALL
        .into_iter()
        .map(|scope| {
            let mut rows: Vec<HelpRow> = Vec::new();
            for binding in KEYMAP.iter().filter(|b| b.scope == scope) {
                let key = (binding.key, binding.mods);
                match rows.iter_mut().find(|row| row.action == binding.action) {
                    Some(row) => row.keys.push(key),
                    None => rows.push(HelpRow {
                        action: binding.action,
                        keys: vec![key],
                    }),
                }
            }
            HelpSection { scope, rows }
        })
        .collect()
}

/// A key with its modifiers in the platform's own notation: `⇧⌘Z` on macOS, `Ctrl+Shift+Z`
/// elsewhere.
pub fn chord(key: KeySpec, mods: Mods) -> String {
    const MAC: bool = cfg!(target_os = "macos");
    let shift = mods.shift && key != KeySpec::Char('?');
    let held = if MAC {
        [(mods.alt, "⌥"), (shift, "⇧"), (mods.command, "⌘")]
    } else {
        [
            (mods.command, "Ctrl+"),
            (mods.alt, "Alt+"),
            (shift, "Shift+"),
        ]
    };
    let mut out: String = held
        .into_iter()
        .filter_map(|(held, name)| held.then_some(name))
        .collect();
    out.push_str(&match key {
        KeySpec::Named(Named::ArrowLeft) => "←".into(),
        KeySpec::Named(Named::ArrowRight) => "→".into(),
        KeySpec::Named(Named::ArrowUp) => "↑".into(),
        KeySpec::Named(Named::ArrowDown) => "↓".into(),
        key => key.label(),
    });
    out
}

/// The first shortcut in the table for `action`.
pub fn shortcut(action: Action) -> Option<String> {
    KEYMAP
        .iter()
        .find(|b| b.action == action)
        .map(|b| chord(b.key, b.mods))
}

/// What a button's tooltip says: `Zoom in (Ctrl+=)`.
pub fn tip(action: Action) -> String {
    let does = action.describe();
    match shortcut(action) {
        Some(keys) => format!("{does} ({keys})"),
        None => does,
    }
}

/// Whether `key` is held for an action, so its release matters: the before view.
pub fn held(key: KeySpec) -> bool {
    KEYMAP
        .iter()
        .any(|b| b.key == key && b.action == Action::ShowOriginal)
}

pub fn lookup(key: KeySpec, mods: Mods, scope: Scope) -> Option<Action> {
    KEYMAP
        .iter()
        .find(|b| b.key == key && b.mods == mods && b.scope.covers(scope))
        .map(|b| b.action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    use Mods as M;
    use Scope::*;

    fn overlap(a: Scope, b: Scope) -> bool {
        a.covers(b) || b.covers(a)
    }

    #[test]
    fn no_two_bindings_share_a_key_in_overlapping_scopes() {
        for (i, a) in KEYMAP.iter().enumerate() {
            for b in &KEYMAP[i + 1..] {
                assert!(
                    !(a.key == b.key && a.mods == b.mods && overlap(a.scope, b.scope)),
                    "{:?} {:?} is bound in {:?} and {:?}",
                    a.mods,
                    a.key,
                    a.scope,
                    b.scope
                );
            }
        }
    }

    #[test]
    fn every_rating_binding_is_a_valid_rating() {
        for scope in [Browse, Cull, Review] {
            let mut stars: Vec<u8> = KEYMAP
                .iter()
                .filter(|b| b.scope == scope)
                .filter_map(|b| match b.action {
                    Rate(n) | RateAndAdvance(n) => Some(n),
                    _ => None,
                })
                .collect();
            stars.sort_unstable();
            assert_eq!(stars, [0, 1, 2, 3, 4, 5]);
            assert!(stars.iter().all(|&n| crema_core::Rating::new(n).is_some()));
        }
    }

    #[test]
    fn shifted_digits_advance_only_in_the_grid_and_viewer() {
        for (stars, symbol) in [")", "!", "@", "#", "$", "%"].into_iter().enumerate() {
            let digit = Key::Character(stars.to_string().into());
            let key = KeySpec::pressed(&digit, &Key::Character(symbol.into()), M::SHIFT).unwrap();
            assert!(!lookup(key, M::SHIFT, Grid).unwrap().repeats());
            for scope in [Grid, Viewer] {
                assert_eq!(
                    lookup(key, M::SHIFT, scope),
                    Some(RateAndAdvance(stars as u8))
                );
            }
            for scope in [Compare, Cull, Crop, Mask, Spots, Dialog, People] {
                assert_eq!(lookup(key, M::SHIFT, scope), None);
            }
        }
    }

    #[test]
    fn culling_keys_work_in_grid_and_viewer() {
        for scope in [Grid, Viewer] {
            assert_eq!(lookup(ch('3'), M::NONE, scope), Some(Rate(3)));
            assert_eq!(lookup(ch('p'), M::NONE, scope), Some(SetFlag(Flag::Picked)));
            assert_eq!(
                lookup(ch('x'), M::NONE, scope),
                Some(SetFlag(Flag::Rejected))
            );
            assert_eq!(lookup(ch('u'), M::NONE, scope), Some(SetFlag(Flag::None)));
            assert_eq!(
                lookup(named(Named::ArrowRight), M::NONE, scope),
                Some(Move(Step::Right))
            );
        }
        assert_eq!(
            lookup(ch('3'), M::NONE, Dialog),
            None,
            "a dialog swallows culling keys"
        );
        assert_eq!(lookup(ch('3'), M::COMMAND, Grid), None);
    }

    #[test]
    fn the_bursts_page_has_its_own_keys_and_g_opens_it_from_the_grid() {
        assert_eq!(lookup(ch('g'), M::NONE, Grid), Some(ShowBursts));
        assert_eq!(lookup(ch('g'), M::NONE, Cull), None);
        assert_eq!(lookup(ch('a'), M::NONE, Cull), Some(AcceptSuggestion));
        assert_eq!(lookup(ch('a'), M::NONE, Grid), None);
        assert_eq!(lookup(ch('z'), M::COMMAND, Cull), Some(UndoChange));
        assert_eq!(
            lookup(named(Named::ArrowDown), M::NONE, Cull),
            Some(NextBurst)
        );
        assert_eq!(
            lookup(named(Named::ArrowUp), M::NONE, Cull),
            Some(PreviousBurst)
        );
        assert_eq!(
            lookup(named(Named::ArrowRight), M::NONE, Cull),
            Some(Move(Step::Right))
        );
        assert_eq!(lookup(named(Named::Enter), M::NONE, Cull), Some(Open));
        assert_eq!(lookup(named(Named::Escape), M::NONE, Cull), Some(Close));
        for stars in 0..=5 {
            let key = char::from_digit(stars, 10).unwrap();
            assert_eq!(lookup(ch(key), M::NONE, Cull), Some(Rate(stars as u8)));
        }
        assert_eq!(
            lookup(ch('x'), M::NONE, Cull),
            Some(SetFlag(Flag::Rejected))
        );
    }

    #[test]
    fn enter_depends_on_scope() {
        let enter = named(Named::Enter);
        assert_eq!(lookup(enter, M::NONE, Grid), Some(Open));
        assert_eq!(lookup(enter, M::NONE, Viewer), Some(Close));
        assert_eq!(lookup(enter, M::NONE, Dialog), Some(Confirm));
    }

    #[test]
    fn only_the_before_key_is_held() {
        assert!(held(ch('\\')));
        for binding in KEYMAP.iter().filter(|b| b.action != ShowOriginal) {
            assert!(!held(binding.key), "{:?}", binding.key);
        }
    }

    #[test]
    fn shift_extends_only_in_the_grid() {
        let right = named(Named::ArrowRight);
        assert_eq!(lookup(right, M::SHIFT, Grid), Some(Extend(Step::Right)));
        assert_eq!(lookup(right, M::SHIFT, Viewer), None);
    }

    #[test]
    fn command_is_ctrl_everywhere_and_cmd_on_macos() {
        assert_eq!(Mods::from_iced(Modifiers::CTRL), M::COMMAND);
        assert_eq!(
            Mods::from_iced(Modifiers::LOGO),
            if cfg!(target_os = "macos") {
                M::COMMAND
            } else {
                M::NONE
            }
        );
        assert_eq!(Mods::from_iced(Modifiers::SHIFT), M::SHIFT);
        assert_eq!(
            Mods::from_iced(Modifiers::ALT),
            Mods {
                alt: true,
                ..M::NONE
            }
        );
        assert_eq!(
            Mods::from_iced(Modifiers::ALT | Modifiers::CTRL),
            M::ALT_COMMAND
        );
    }

    #[test]
    fn help_lists_every_binding_once_under_its_scope_and_action() {
        let mut listed: Vec<(Scope, KeySpec, Mods, String)> = Vec::new();
        for section in help() {
            assert!(!section.rows.is_empty(), "{:?} has bindings", section.scope);
            for row in &section.rows {
                for &(key, mods) in &row.keys {
                    listed.push((section.scope, key, mods, format!("{:?}", row.action)));
                    assert_eq!(
                        lookup(key, mods, section.scope),
                        Some(row.action),
                        "{} does what its row says",
                        chord(key, mods)
                    );
                }
            }
            let actions: Vec<String> = section
                .rows
                .iter()
                .map(|r| format!("{:?}", r.action))
                .collect();
            let mut unique = actions.clone();
            unique.dedup();
            assert_eq!(actions.len(), unique.len(), "one row per action");
        }
        let table: Vec<(Scope, KeySpec, Mods, String)> = KEYMAP
            .iter()
            .map(|b| (b.scope, b.key, b.mods, format!("{:?}", b.action)))
            .collect();
        let mut sorted_listed: Vec<String> = listed.iter().map(|e| format!("{e:?}")).collect();
        let mut sorted_table: Vec<String> = table.iter().map(|e| format!("{e:?}")).collect();
        sorted_listed.sort();
        sorted_table.sort();
        assert_eq!(
            sorted_listed, sorted_table,
            "the overlay is exactly the table"
        );
    }

    #[test]
    fn help_groups_keys_that_share_an_action_in_table_order() {
        let sections = help();
        let titles: Vec<&str> = sections.iter().map(|s| s.scope.title()).collect();
        assert_eq!(
            titles,
            [
                "Grid, Viewer, and Compare",
                "Grid and Viewer",
                "Grid",
                "Viewer",
                "Crop",
                "Masks",
                "Spot Removal",
                "Compare",
                "People & Pets",
                "Bursts",
                "Sheets and Dialogs"
            ]
        );
        let browse = &sections[0];
        assert_eq!(browse.rows[0].action, Rate(0));
        assert_eq!(browse.rows[0].action.describe(), "Clear rating");
        assert_eq!(browse.rows[3].action.describe(), "Rate ★★★");
        let trash = browse.rows.iter().find(|r| r.action == Trash).unwrap();
        let keys: Vec<String> = trash.keys.iter().map(|&(k, m)| chord(k, m)).collect();
        let cmd = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        assert_eq!(
            keys,
            [
                "Backspace".to_string(),
                "Delete".into(),
                format!("{cmd}Backspace")
            ]
        );
        let help_row = browse.rows.iter().find(|r| r.action == Help).unwrap();
        let keys: Vec<String> = help_row.keys.iter().map(|&(k, m)| chord(k, m)).collect();
        assert_eq!(keys, ["?".to_string(), format!("{cmd}/")]);
        let (undo, left, special) = if cfg!(target_os = "macos") {
            ("⇧⌘Z", "⇧←", "⌥⇧⌘V")
        } else {
            ("Ctrl+Shift+Z", "Shift+←", "Ctrl+Alt+Shift+V")
        };
        assert_eq!(chord(ch('z'), M::SHIFT_COMMAND), undo);
        assert_eq!(chord(named(Named::ArrowLeft), M::SHIFT), left);
        assert_eq!(chord(ch('v'), M::ALT_SHIFT_COMMAND), special);
    }

    #[test]
    fn export_and_help_open_from_grid_and_viewer_and_help_closes_from_a_sheet() {
        for scope in [Grid, Viewer] {
            assert_eq!(lookup(ch('e'), M::COMMAND, scope), Some(Export));
            assert_eq!(lookup(ch('?'), M::SHIFT, scope), Some(Help));
            assert_eq!(lookup(ch('/'), M::COMMAND, scope), Some(Help));
        }
        assert_eq!(lookup(ch('?'), M::SHIFT, Dialog), Some(Help));
        assert_eq!(lookup(ch('e'), M::COMMAND, Dialog), None);
    }

    #[test]
    fn arrows_and_brush_sizes_repeat_but_marks_rotations_and_compare_switches_do_not() {
        let held = |key, scope| lookup(key, M::NONE, scope).unwrap().repeats();
        for key in [ch('['), ch(']')] {
            for scope in [Grid, Viewer, Crop] {
                assert!(!held(key, scope));
            }
            for scope in [Mask, Spots] {
                assert!(held(key, scope));
            }
        }
        for scope in [Grid, Viewer, Compare] {
            assert!(held(named(Named::ArrowRight), scope));
            for key in ['x', 'u', 'p', '4', 'k'] {
                assert!(!held(ch(key), scope));
            }
        }
        for key in ['s', 'j'] {
            assert!(!held(ch(key), Compare));
        }
        for scope in [Viewer, Spots] {
            assert!(!held(ch('s'), scope));
        }
        for scope in [Grid, Dialog] {
            assert!(!held(named(Named::Enter), scope));
        }
    }

    #[test]
    fn the_crop_tool_keeps_the_keyboard_to_itself() {
        assert_eq!(lookup(ch('c'), M::NONE, Viewer), Some(OpenCrop));
        assert_eq!(lookup(ch('c'), M::NONE, Crop), Some(FinishCrop));
        assert_eq!(lookup(named(Named::Enter), M::NONE, Crop), Some(FinishCrop));
        assert_eq!(
            lookup(named(Named::Escape), M::NONE, Crop),
            Some(CancelCrop)
        );
        for scope in [Grid, Viewer, Crop] {
            assert_eq!(
                lookup(ch(']'), M::NONE, scope),
                Some(Rotate { clockwise: true })
            );
            assert_eq!(
                lookup(ch('['), M::NONE, scope),
                Some(Rotate { clockwise: false })
            );
        }
        assert_eq!(lookup(ch('x'), M::NONE, Crop), Some(SwapAspect));
        for (key, mods) in [
            (ch('3'), M::NONE),
            (ch('z'), M::COMMAND),
            (named(Named::ArrowRight), M::NONE),
            (named(Named::Backspace), M::NONE),
        ] {
            assert_eq!(lookup(key, mods, Crop), None, "{key:?} waits for Done");
        }
    }

    /// Escape in compare used to read "Compare two pictures" in the help, the opposite of
    /// what it does.
    #[test]
    fn help_says_what_each_key_does_in_its_scope() {
        let row = |scope: Scope, key: KeySpec, mods: Mods| {
            help()
                .into_iter()
                .find(|s| s.scope == scope)
                .and_then(|s| s.rows.into_iter().find(|r| r.keys.contains(&(key, mods))))
                .map(|r| r.action.describe())
        };
        assert_eq!(
            row(Compare, named(Named::Escape), M::NONE).as_deref(),
            Some("Leave compare")
        );
        assert_eq!(
            row(Browse, ch('s'), M::ALT_COMMAND).as_deref(),
            Some("Show or hide the sidebar")
        );
        assert_eq!(
            row(Viewer, ch('r'), M::NONE).as_deref(),
            Some("RAW or JPEG of a pair")
        );
        assert_eq!(
            row(Grid, ch('l'), M::COMMAND).as_deref(),
            Some("Clear the filter")
        );
    }

    #[test]
    fn compare_takes_the_culling_keys_and_its_own() {
        assert_eq!(lookup(ch('k'), M::NONE, Grid), Some(ToggleCompare));
        assert_eq!(lookup(ch('k'), M::NONE, Viewer), Some(ToggleCompare));
        assert_eq!(lookup(ch('k'), M::NONE, Compare), Some(ToggleCompare));
        assert_eq!(
            lookup(named(Named::Escape), M::NONE, Compare),
            Some(LeaveCompare)
        );
        assert_eq!(lookup(ch('3'), M::NONE, Compare), Some(Rate(3)));
        assert_eq!(lookup(ch('s'), M::SHIFT, Compare), Some(SwapCompare));
        assert_eq!(lookup(ch('s'), M::NONE, Compare), Some(SyncPan));
        assert_eq!(lookup(ch('j'), M::NONE, Compare), Some(ToggleClipping));
        assert_eq!(lookup(ch('\\'), M::NONE, Compare), Some(ShowOriginal));
        assert_eq!(lookup(ch('s'), M::SHIFT, Viewer), None);
        assert_eq!(lookup(ch('j'), M::NONE, Grid), None);
        assert_eq!(
            lookup(named(Named::ArrowRight), M::NONE, Compare),
            Some(Move(Step::Right))
        );
        assert_eq!(
            lookup(named(Named::Tab), M::NONE, Compare),
            Some(SwitchPane)
        );
        assert_eq!(lookup(ch('k'), M::NONE, Crop), None);
        assert_eq!(
            lookup(ch('z'), M::COMMAND, Compare),
            None,
            "no edits in compare"
        );
    }

    #[test]
    fn every_action_has_a_description() {
        for binding in KEYMAP {
            assert!(!binding.action.describe().is_empty());
        }
        assert_eq!(Zoom(ZoomTo::Scale(2.0)).describe(), "Zoom to 200%");
        assert_eq!(
            Extend(Step::PageUp).describe(),
            "Extend selection a page up"
        );
    }

    #[test]
    fn keyword_keys_open_the_panel_field_the_sheet_and_the_clipboard() {
        assert_eq!(lookup(ch('k'), M::COMMAND, Viewer), Some(FocusKeywords));
        assert_eq!(lookup(ch('k'), M::COMMAND, Grid), None);
        for scope in [Grid, Viewer, Compare] {
            assert_eq!(lookup(ch('k'), M::SHIFT_COMMAND, scope), Some(EditKeywords));
            assert_eq!(lookup(ch('c'), M::ALT_COMMAND, scope), Some(CopyKeywords));
            assert_eq!(lookup(ch('v'), M::ALT_COMMAND, scope), Some(PasteKeywords));
        }
        assert_eq!(
            lookup(ch('k'), M::NONE, Grid),
            Some(ToggleCompare),
            "plain K stays compare"
        );
        assert_eq!(lookup(ch('c'), M::SHIFT_COMMAND, Grid), Some(CopyEdits));
        assert_eq!(lookup(ch('k'), M::SHIFT_COMMAND, Dialog), None);
        assert_eq!(lookup(ch('3'), M::ALT_COMMAND, Grid), None);
        let cmd = if cfg!(target_os = "macos") {
            "⌥⌘"
        } else {
            "Ctrl+Alt+"
        };
        assert_eq!(chord(ch('c'), M::ALT_COMMAND), format!("{cmd}C"));
    }

    #[test]
    fn chords_parse_their_modifiers() {
        assert_eq!(parse_chord("3"), Ok((ch('3'), M::NONE)));
        assert_eq!(
            parse_chord("shift+Right"),
            Ok((named(Named::ArrowRight), M::SHIFT))
        );
        assert_eq!(parse_chord("cmd+a"), Ok((ch('a'), M::COMMAND)));
        assert_eq!(parse_chord("ctrl+a"), Ok((ch('a'), M::COMMAND)));
        assert_eq!(parse_chord("shift+cmd+z"), Ok((ch('z'), M::SHIFT_COMMAND)));
        assert_eq!(parse_chord("cmd+="), Ok((ch('='), M::COMMAND)));
        assert_eq!(parse_chord("cmd++"), Ok((ch('+'), M::COMMAND)));
        assert_eq!(parse_chord("+"), Ok((ch('+'), M::NONE)));
        assert_eq!(parse_chord("alt+cmd+c"), Ok((ch('c'), M::ALT_COMMAND)));
        assert_eq!(parse_chord("opt+cmd+c"), Ok((ch('c'), M::ALT_COMMAND)));
        assert!(
            parse_chord("meta+a")
                .unwrap_err()
                .contains("unknown modifier")
        );
        assert!(parse_chord("+a").unwrap_err().contains("unknown modifier"));
        assert!(parse_chord("cmd+Nope").unwrap_err().contains("unknown key"));
        assert!(parse_chord("").is_err());
    }

    #[test]
    fn keys_parse_from_iced_and_from_text() {
        assert_eq!(
            KeySpec::from_iced(&Key::Character("P".into())),
            Some(ch('p'))
        );
        assert_eq!(
            KeySpec::from_iced(&Key::Named(Named::ArrowUp)),
            Some(named(Named::ArrowUp))
        );
        assert_eq!(KeySpec::from_iced(&Key::Character("ab".into())), None);
        assert_eq!(KeySpec::parse("3"), Some(ch('3')));
        assert_eq!(KeySpec::parse("X"), Some(ch('x')));
        assert_eq!(KeySpec::parse("right"), Some(named(Named::ArrowRight)));
        assert_eq!(KeySpec::parse("PageDown"), Some(named(Named::PageDown)));
        assert_eq!(KeySpec::parse("Nope"), None);
        for binding in KEYMAP {
            assert_eq!(
                KeySpec::parse(&binding.key.label()),
                Some(binding.key),
                "{:?} round-trips through its label",
                binding.key
            );
        }
    }
    #[test]
    fn adding_to_an_album_uses_the_grid_option_command_chord_without_changing_deselect() {
        assert_eq!(lookup(ch('a'), M::ALT_COMMAND, Grid), Some(ChooseAlbum));
        assert_eq!(lookup(ch('a'), M::SHIFT_COMMAND, Grid), Some(DeselectAll));
        for scope in [Viewer, Compare, Crop, Dialog] {
            assert_eq!(lookup(ch('a'), M::ALT_COMMAND, scope), None);
        }
        assert!(help().iter().any(|section| {
            section.scope == Grid
                && section.rows.iter().any(|row| {
                    row.action == ChooseAlbum && row.keys.contains(&(ch('a'), M::ALT_COMMAND))
                })
        }));
    }

    #[test]
    fn a_tip_names_the_action_and_its_first_key() {
        assert_eq!(tip(ToggleInfo), "Info or Edit panel (I)");
        assert_eq!(tip(Trash), "Move to Trash (Backspace)");
        assert_eq!(tip(Rate(3)), "Rate ★★★ (3)");
        let keys = chord(ch('s'), M::SHIFT);
        assert_eq!(tip(SwapCompare), format!("Swap left and right ({keys})"));
        assert_eq!(shortcut(SelectLeft), None);
        assert_eq!(tip(SelectLeft), "Select left item");
    }

    #[test]
    fn quitting_and_the_second_redo_key_work_where_people_try_them() {
        for scope in [Grid, Viewer, Compare, Crop, Dialog] {
            assert_eq!(lookup(ch('q'), M::COMMAND, scope), Some(Quit), "{scope:?}");
        }
        for scope in [Grid, Cull] {
            assert_eq!(lookup(ch('y'), M::COMMAND, scope), Some(RedoChange));
            assert_eq!(lookup(ch('z'), M::SHIFT_COMMAND, scope), Some(RedoChange));
        }
        for scope in [Viewer, Mask, Spots] {
            assert_eq!(lookup(ch('y'), M::COMMAND, scope), Some(Redo));
            assert_eq!(lookup(ch('z'), M::SHIFT_COMMAND, scope), Some(Redo));
        }
        for scope in [Compare, Dialog, People, Crop] {
            assert_eq!(lookup(ch('y'), M::COMMAND, scope), None);
            assert_eq!(lookup(ch('z'), M::SHIFT_COMMAND, scope), None);
        }
    }
}
