//! `CREMA_SCRIPT`: a short sequence of steps the app plays on its own and then screenshots,
//! so the UI can be checked without a person at the keyboard.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crema_io::Dpi;
use crema_library::{
    ActiveSource, AfterExport, AlbumKind, BorderWidth, ExportKind, MetadataPolicy, PeopleModel,
};

use crema_pipeline::crop::Handle;

use crema_core::cull::Verdict;
use crema_core::{Flag, KeywordPath};

use crate::app::{
    AlbumEdit, App, Ask, CropEdit, KeywordEdit, MaskEdit, Message, Naming, PresetEdit, Route,
    RuleFlag, RuleRating, SpotEdit, Thumb, Who,
};
use crate::compare::Pane;
use crate::crop::{Grip, Guides, Mapping, Preset};
use crate::export::{BorderColor, FormEdit, Phase};
use crate::keymap::{self, Action, KeySpec, Mods};
use crate::mask::Kind;
use crate::panel::{Knob, Section};
use crate::viewer::{Channel, Panel, Picker, Pointer, Quality, Source, Viewer, ZoomTo};

/// How long a step may wait for a result.
const TIMEOUT: Duration = Duration::from_secs(180);
/// A gesture keeps a timing sample and sometimes a pointer position per frame.
const MAX_FRAMES: u32 = 180_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Organization(String, String),
    OrganizationDump(PathBuf),
    People(String, String),
    /// Writes everyone named, everyone not, and the animals, with how many photos each is in.
    PeopleDump(PathBuf),
    /// Waits until a download has ended and every photo has been looked at.
    WaitRecognize,
    /// Waits until the faces on the People page have arrived.
    WaitFaces,
    /// Waits until the Bursts page has measured every photo it was asked about.
    WaitBursts,
    /// Waits until the look for moved album photos, and the recording after it, is over.
    WaitRelocate,
    /// Writes each burst on the page: its frames, the suggested one, and their flags.
    BurstsDump(PathBuf),
    WaitScan,
    WaitThumbs,
    WaitWrites,
    Wait(Duration),
    Key(KeySpec, Mods),
    /// Clicks the shown asset at this index.
    Click(usize),
    /// Opens the photo menu on the shown asset at this index, mid-window.
    Menu(usize),
    Scroll(f32),
    /// Scrolls the help overlay to this offset.
    ScrollHelp(f32),
    /// Scrolls from the top to the end at this many pixels a frame, logging frame times.
    Sweep(f32),
    Focus,
    Shot(PathBuf),
    /// Writes `name rating flag` per shown asset, then its keywords as `A|B,C` if any.
    Dump(PathBuf),
    /// Opens the focused asset in the viewer, or the shown asset at this index.
    Open(Option<usize>),
    /// Waits until the viewer shows its decoded image at full quality.
    WaitRender,
    Auto,
    WaitAuto,
    /// Sets a slider and records it.
    Edit(Knob, f32),
    /// Drags a slider from one value to another over this many frames, one move a frame,
    /// then releases it, waits for the full render, and logs render times and frame rate.
    Drag {
        knob: Knob,
        from: f32,
        to: f32,
        frames: u32,
    },
    Toggle(Toggle),
    Panel(Panel),
    Keyword(KeywordStep),
    Zoom(ZoomTo),
    Expand(Section),
    /// Flips the section's checkbox, as a click on it does.
    Section(Section),
    /// Scrolls the wheel this many lines over the middle of the image.
    Wheel(f32),
    /// Saves the focused asset's thumbnail as a PNG and logs its mean value.
    Thumb(PathBuf),
    Export(ExportStep),
    /// Waits until the export batch finishes, then logs each file written or failed.
    WaitExport,
    Crop(CropEdit),
    /// Drags a crop grip over this many frames, one move a frame, then lets go, waits for
    /// the full render, and logs the frame rate.
    CropDrag {
        grip: CropGrip,
        frames: u32,
    },
    Mask(MaskEdit),
    Spot(SpotEdit),
    /// Something done in the Presets sheet, which `key:shift+cmd+P` opens, or its Save,
    /// Rename, or Delete button.
    Preset(Option<PresetEdit>),
    /// Presses at one fraction of the picture on screen, moves to the other over this many
    /// frames, lets go, waits for the full render, and logs the frame rate.
    /// `word` is the step's name.
    ToolDrag {
        word: &'static str,
        from: (f32, f32),
        to: (f32, f32),
        frames: u32,
    },
    /// Drags one side of compare by this many logical pixels over this many frames, then
    /// lets go, waits for the full renders, and logs the frame rate.
    Pan {
        pane: Pane,
        by: (f32, f32),
        frames: u32,
    },
    /// Asks the window to close, as its close button does. The run goes on while the
    /// window stays open to save or to ask about unsaved changes.
    Quit,
    /// Shows the dialog listing the changes that could not be saved.
    Unsaved,
    /// Shows the list of files the scan could not read in full.
    ScanWarnings,
    Curve(CurveStep),
    /// Measures White Balance over the whole picture, as the Auto button does.
    AutoWhite,
    /// Arms the White Balance eyedropper or the HSL color picker.
    Pick(Picker),
    /// Presses and lets go at this fraction of the picture on screen.
    ClickImage(f32, f32),
    /// Sets a text field, as typing would; `Submit` also presses Return.
    Type(TextField, String),
    Submit(TextField),
}

/// The curve editor, in curve coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CurveStep {
    Channel(Channel),
    /// Presses, moves, and lets go, adding a point or moving the one under the press.
    Drag([f32; 2], [f32; 2]),
    Remove([f32; 2]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextField {
    Search,
    AddFolder,
}

impl TextField {
    fn typed(self, text: String) -> Message {
        match self {
            TextField::Search => Message::Search(text),
            TextField::AddFolder => Message::FolderInput(text),
        }
    }
}

/// What a scripted crop drag holds and how far it goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CropGrip {
    /// A handle or the crop itself, moved by this many canvas pixels.
    Pull(Grip, f64, f64),
    /// The picture outside the crop, turned by this many degrees.
    Turn(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExportStep {
    /// Opens the sheet over the selection, as cmd+E does.
    Open,
    Edit(Vec<FormEdit>),
    /// The preset by name, or none.
    Preset(Option<String>),
    ReviewFailed,
    /// Starts the batch; fails the run if the form is invalid.
    Start,
    /// Answers the question a quit during an export asks.
    Keep,
    StopAndQuit,
}

/// Text in a keyword step spells spaces as underscores.
#[derive(Clone, Debug, PartialEq)]
pub enum KeywordStep {
    /// Types into the Add field without pressing Enter.
    Type(String),
    /// Types into the Add field and presses Enter.
    Add(String),
    Filter(KeywordPath),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    Before,
    Clipping,
    Info,
    Side,
    Sync,
}

/// `wait-scan wait-thumbs key:3 key:shift+Right scroll:2000 sweep:40 shot:/tmp/a.png
/// open:0 wait-render edit:tone.exposure=1 drag:tone.exposure=0..2/90 toggle:before
/// panel:keywords keyword:Animals>Dog keyword-type:an keyword-filter:Beach zoom:100
/// expand:hsl wheel:3 thumb:/tmp/t.png`, separated by spaces, commas, or semicolons.
pub fn parse(text: &str) -> Result<Vec<Step>, String> {
    text.split([' ', ',', ';', '\n'])
        .filter(|word| !word.is_empty())
        .map(parse_step)
        .collect()
}

fn finite(word: &str, value: &str) -> Result<f32, String> {
    value
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("{word}: expected a finite number, got {value}"))
}

fn count<T: std::str::FromStr>(word: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("{word}: expected a nonnegative integer, got {value}"))
}

fn parse_step(word: &str) -> Result<Step, String> {
    let (name, arg) = word.split_once(':').unwrap_or((word, ""));
    let number = |arg: &str| finite(word, arg);
    let frame_count = |arg: &str| {
        let n = count::<u32>(word, arg)?;
        if n > MAX_FRAMES {
            return Err(format!("{word}: at most {MAX_FRAMES} frames"));
        }
        Ok(n.max(1))
    };
    Ok(match name {
        "organization-dump" if !arg.is_empty() => Step::OrganizationDump(arg.into()),
        "all-photos"
        | "refresh"
        | "album-new"
        | "album-from-selection"
        | "smart-new"
        | "album-open"
        | "album-add"
        | "album-edit"
        | "album-delete"
        | "album-remove"
        | "album-undo-remove"
        | "album-save"
        | "album-name"
        | "filter-rating"
        | "filter-flag"
        | "smart-rating"
        | "smart-flag"
        | "smart-type"
        | "filter-type"
        | "filter-edits"
        | "smart-edits"
        | "smart-prefix"
        | "smart-keyword"
        | "folder-open" => Step::Organization(name.into(), arg.replace('_', " ")),
        "people-dump" if !arg.is_empty() => Step::PeopleDump(arg.into()),
        "settings" | "recognize" | "people" | "people-type" | "people-name" | "people-open"
        | "people-show" | "people-confirm" | "people-rename" => {
            Step::People(name.into(), arg.replace('_', " "))
        }
        "wait-recognize" => Step::WaitRecognize,
        "wait-faces" => Step::WaitFaces,
        "wait-bursts" => Step::WaitBursts,
        "wait-relocate" => Step::WaitRelocate,
        "bursts-dump" if !arg.is_empty() => Step::BurstsDump(arg.into()),
        "wait-scan" => Step::WaitScan,
        "wait-thumbs" => Step::WaitThumbs,
        "wait-writes" => Step::WaitWrites,
        "wait" => Step::Wait(Duration::from_millis(count(word, arg)?)),
        "key" => {
            let (key, mods) = keymap::parse_chord(arg)?;
            Step::Key(key, mods)
        }
        "click" => Step::Click(count(word, arg)?),
        "menu" => Step::Menu(count(word, arg)?),
        "scroll" => Step::Scroll(number(arg)?),
        "scroll-help" => Step::ScrollHelp(number(arg)?),
        "sweep" => Step::Sweep(number(arg)?.max(1.0)),
        "focus" => Step::Focus,
        "shot" if !arg.is_empty() => Step::Shot(arg.into()),
        "dump" if !arg.is_empty() => Step::Dump(arg.into()),
        "thumb" if !arg.is_empty() => Step::Thumb(arg.into()),
        "open" if arg.is_empty() => Step::Open(None),
        "open" => Step::Open(Some(count(word, arg)?)),
        "wait-render" => Step::WaitRender,
        "auto" => Step::Auto,
        "wait-auto" => Step::WaitAuto,
        "edit" => {
            let (name, value) = arg
                .split_once('=')
                .ok_or_else(|| format!("{word}: expected KNOB=VALUE"))?;
            Step::Edit(knob(word, name)?, number(value)?)
        }
        "drag" => {
            let bad = || format!("{word}: expected KNOB=FROM..TO/FRAMES");
            let (name, rest) = arg.split_once('=').ok_or_else(bad)?;
            let (span, frames) = rest.split_once('/').ok_or_else(bad)?;
            let (from, to) = span.split_once("..").ok_or_else(bad)?;
            let (from, to) = (number(from)?, number(to)?);
            if !(to - from).is_finite() {
                return Err(format!("{word}: the drag range is too large"));
            }
            Step::Drag {
                knob: knob(word, name)?,
                from,
                to,
                frames: frame_count(frames)?,
            }
        }
        "toggle" => Step::Toggle(match arg {
            "before" => Toggle::Before,
            "clipping" => Toggle::Clipping,
            "info" => Toggle::Info,
            "side" => Toggle::Side,
            "sync" => Toggle::Sync,
            _ => {
                return Err(format!(
                    "{word}: toggle before, clipping, info, side, or sync"
                ));
            }
        }),
        "panel" => Step::Panel(match arg {
            "edit" => Panel::Edit,
            "info" => Panel::Info,
            "keywords" => Panel::Keywords,
            _ => return Err(format!("{word}: panel edit, info, or keywords")),
        }),
        "keyword" | "keyword-type" | "keyword-filter" => {
            let text = arg.replace('_', " ");
            Step::Keyword(match name {
                "keyword" => KeywordStep::Add(text),
                "keyword-type" => KeywordStep::Type(text),
                _ => KeywordStep::Filter(
                    KeywordPath::parse(&text).map_err(|e| format!("{word}: {e}"))?,
                ),
            })
        }
        "zoom" => Step::Zoom(match arg {
            "fit" => ZoomTo::Fit,
            "in" => ZoomTo::In,
            "out" => ZoomTo::Out,
            percent => ZoomTo::Scale(number(percent)? / 100.0),
        }),
        "expand" => {
            Step::Expand(Section::parse(arg).ok_or_else(|| format!("{word}: unknown section"))?)
        }
        "section" => {
            Step::Section(Section::parse(arg).ok_or_else(|| format!("{word}: unknown section"))?)
        }
        "wheel" => Step::Wheel(number(arg)?),
        "wait-export" => Step::WaitExport,
        "quit" => Step::Quit,
        "unsaved" => Step::Unsaved,
        "scan-warnings" => Step::ScanWarnings,
        "curve-channel" => Step::Curve(CurveStep::Channel(match arg {
            "rgb" => Channel::Rgb,
            "red" => Channel::Red,
            "green" => Channel::Green,
            "blue" => Channel::Blue,
            _ => return Err(format!("{word}: curve-channel rgb, red, green, or blue")),
        })),
        "curve" => {
            let bad = || format!("{word}: expected X:Y=X:Y");
            let (from, to) = arg.split_once('=').ok_or_else(bad)?;
            let point = |text: &str| {
                let (x, y) = text.split_once(':').ok_or_else(bad)?;
                Ok::<_, String>([number(x)?, number(y)?])
            };
            Step::Curve(CurveStep::Drag(point(from)?, point(to)?))
        }
        "curve-remove" => {
            let (x, y) = arg
                .split_once(':')
                .ok_or_else(|| format!("{word}: expected X:Y"))?;
            Step::Curve(CurveStep::Remove([number(x)?, number(y)?]))
        }
        "wb-auto" => Step::AutoWhite,
        "pick" => Step::Pick(match arg {
            "wb" => Picker::WhiteBalance,
            "hsl" => Picker::HslBand,
            _ => return Err(format!("{word}: pick wb or hsl")),
        }),
        "click-image" => {
            let (x, y) = arg
                .split_once(':')
                .ok_or_else(|| format!("{word}: expected X:Y"))?;
            Step::ClickImage(number(x)?, number(y)?)
        }
        "type-search" => Step::Type(TextField::Search, arg.to_owned()),
        "type-folder" => Step::Type(TextField::AddFolder, arg.to_owned()),
        "add-folder" => Step::Submit(TextField::AddFolder),
        "crop" => Step::Crop(crop_edit(word, arg)?),
        "pan" => {
            let bad = || format!("{word}: expected left|right=DX:DY/FRAMES");
            let (side, rest) = arg.split_once('=').ok_or_else(bad)?;
            let pane = match side {
                "left" => Pane::Left,
                "right" => Pane::Right,
                _ => return Err(bad()),
            };
            let (by, frames) = rest.split_once('/').ok_or_else(bad)?;
            let (dx, dy) = by.split_once(':').ok_or_else(bad)?;
            Step::Pan {
                pane,
                by: (number(dx)?, number(dy)?),
                frames: frame_count(frames)?,
            }
        }
        "mask" => Step::Mask(mask_edit(word, arg)?),
        "spot" => Step::Spot(spot_edit(word, arg)?),
        "preset" => Step::Preset(preset_edit(word, arg)?),
        "mask-drag" | "spot-drag" => {
            let bad = || format!("{word}: expected X:Y=X:Y/FRAMES");
            let (from, rest) = arg.split_once('=').ok_or_else(bad)?;
            let (to, frames) = rest.split_once('/').ok_or_else(bad)?;
            let point = |text: &str| {
                let (x, y) = text.split_once(':').ok_or_else(bad)?;
                Ok::<_, String>((number(x)?, number(y)?))
            };
            Step::ToolDrag {
                word: if name == "spot-drag" {
                    "spot-drag"
                } else {
                    "mask-drag"
                },
                from: point(from)?,
                to: point(to)?,
                frames: frame_count(frames)?,
            }
        }
        "crop-drag" => {
            let bad = || format!("{word}: expected GRIP=DX:DY/FRAMES or rotate=DEGREES/FRAMES");
            let (name, rest) = arg.split_once('=').ok_or_else(bad)?;
            let (amount, frames) = rest.split_once('/').ok_or_else(bad)?;
            let frames = frame_count(frames)?;
            let grip = if name == "rotate" {
                CropGrip::Turn(f64::from(number(amount)?))
            } else {
                let grip = match name {
                    "move" => Grip::Move,
                    handle => Grip::Handle(handle_named(handle).ok_or_else(bad)?),
                };
                let (dx, dy) = amount.split_once(':').ok_or_else(bad)?;
                CropGrip::Pull(grip, f64::from(number(dx)?), f64::from(number(dy)?))
            };
            Step::CropDrag { grip, frames }
        }
        "export" => Step::Export(export_step(word, arg)?),
        _ => return Err(format!("unknown step {word}")),
    })
}

/// `open`, `close`, `add=linear`, `add=radial`, `add=brush`, `add=subject`, `add=sky`, `show=on`, `show=off`, or
/// `select`, `toggle`, `invert`, or `remove` with a mask's number from 0.
fn mask_edit(word: &str, arg: &str) -> Result<MaskEdit, String> {
    let bad = || format!("{word}: unknown mask step");
    let (name, value) = arg.split_once('=').unwrap_or((arg, ""));
    let index = || value.parse::<usize>().map_err(|_| bad());
    Ok(match (name, value) {
        ("open", "") => MaskEdit::Panel(true),
        ("close", "") => MaskEdit::Panel(false),
        ("add", kind) => MaskEdit::Add(Kind::parse(kind).ok_or_else(bad)?),
        ("show", "on") => MaskEdit::Show(true),
        ("show", "off") => MaskEdit::Show(false),
        ("select", _) => MaskEdit::Select(index()?),
        ("toggle", _) => MaskEdit::Toggle(index()?),
        ("invert", _) => MaskEdit::Invert(index()?),
        ("remove", _) => MaskEdit::Remove(index()?),
        _ => return Err(bad()),
    })
}

/// `open`, `close`, `size=RADIUS` in percent of the long side, `circles=on`, `circles=off`,
/// or `remove` with a spot's number from 0.
fn spot_edit(word: &str, arg: &str) -> Result<SpotEdit, String> {
    let bad = || format!("{word}: unknown spot step");
    let (name, value) = arg.split_once('=').unwrap_or((arg, ""));
    Ok(match (name, value) {
        ("open", "") => SpotEdit::Panel(true),
        ("close", "") => SpotEdit::Panel(false),
        ("size", _) => SpotEdit::Size(finite(word, value)? / 100.0),
        ("circles", "on") => SpotEdit::Circles(true),
        ("circles", "off") => SpotEdit::Circles(false),
        ("remove", _) => SpotEdit::Remove(value.parse().map_err(|_| bad())?),
        _ => return Err(bad()),
    })
}

/// `new`, `confirm`, or `name`, `apply`, `rename`, or `delete` with a name whose spaces are
/// underscores.
fn preset_edit(word: &str, arg: &str) -> Result<Option<PresetEdit>, String> {
    let (step, name) = arg.split_once('=').unwrap_or((arg, ""));
    let name = name.replace('_', " ");
    Ok(Some(match step {
        "confirm" if name.is_empty() => return Ok(None),
        "new" if name.is_empty() => PresetEdit::New,
        "name" => PresetEdit::Name(name),
        "apply" => PresetEdit::Apply(name),
        "rename" => PresetEdit::Rename(name),
        "delete" => PresetEdit::Delete(name),
        _ => return Err(format!("{word}: unknown preset step")),
    }))
}

fn preset(app: &App, edit: Option<PresetEdit>) -> Vec<Op> {
    if app.preset_sheet().is_none() {
        return vec![Op::Fail("preset: the sheet is not open".into())];
    }
    let Some(edit) = edit else {
        return vec![Op::Dispatch(Message::Action(Action::Confirm))];
    };
    if let PresetEdit::Apply(name) | PresetEdit::Rename(name) | PresetEdit::Delete(name) = &edit
        && app.config.presets.get(name).is_none()
    {
        return vec![Op::Fail(format!("preset: there is no preset {name}"))];
    }
    vec![Op::Dispatch(Message::Preset(edit))]
}

/// `open`, `start`, `preset=NAME` (or none), or `FIELD=VALUE` for `format` (jpeg, png, tiff), `quality`, `size`
/// (none or pixels), `border` (none or a percent), `border-color` (black, white, gray, or
/// `#rrggbb`), `dpi`, `metadata` (keep, strip), `copyright` (one word; empty for none),
/// `folder`, `name`, and `after` (none, reveal).
fn export_step(word: &str, arg: &str) -> Result<ExportStep, String> {
    let bad = || format!("{word}: unknown export step");
    match arg {
        "open" => return Ok(ExportStep::Open),
        "start" => return Ok(ExportStep::Start),
        "review-failed" => return Ok(ExportStep::ReviewFailed),
        "keep" => return Ok(ExportStep::Keep),
        "stop-and-quit" => return Ok(ExportStep::StopAndQuit),
        _ => {}
    }
    let (field, value) = arg.split_once('=').ok_or_else(bad)?;
    let number = || {
        value
            .parse::<u32>()
            .map_err(|_| format!("{word}: {value} is not a whole number"))
    };
    let one = |edit| Ok(ExportStep::Edit(vec![edit]));
    match (field, value) {
        ("preset", "none") => Ok(ExportStep::Preset(None)),
        ("preset", _) => Ok(ExportStep::Preset(Some(value.replace('_', " ")))),
        ("format", "jpeg") => one(FormEdit::Kind(ExportKind::Jpeg)),
        ("format", "png") => one(FormEdit::Kind(ExportKind::Png)),
        ("format", "tiff") => one(FormEdit::Kind(ExportKind::Tiff16)),
        ("quality", _) => one(FormEdit::Quality(number()?.min(255) as u8)),
        ("size", "none") => one(FormEdit::Resize(false)),
        ("size", _) => {
            number()?;
            Ok(ExportStep::Edit(vec![
                FormEdit::Resize(true),
                FormEdit::LongEdge(value.into()),
            ]))
        }
        ("border", "none") => one(FormEdit::Bordered(false)),
        ("border", _) => {
            let width = BorderWidth::parse_percent(value)
                .ok_or_else(|| format!("{word}: {value} is not a percent from 0.5 to 10"))?;
            Ok(ExportStep::Edit(vec![
                FormEdit::Bordered(true),
                FormEdit::BorderWidth(width),
            ]))
        }
        ("border-color", "black") => one(FormEdit::BorderColor(BorderColor::Black)),
        ("border-color", "white") => one(FormEdit::BorderColor(BorderColor::White)),
        ("border-color", "gray") => one(FormEdit::BorderColor(BorderColor::Gray)),
        ("border-color", _) => Ok(ExportStep::Edit(vec![
            FormEdit::BorderColor(BorderColor::Custom),
            FormEdit::BorderHex(value.into()),
        ])),
        ("dpi", _) => {
            let dpi = Dpi::new(number()?.try_into().unwrap_or(0))
                .ok_or_else(|| format!("{word}: {value} is not a DPI from 1 to 65535"))?;
            one(FormEdit::Dpi(dpi))
        }
        ("copyright", _) => one(FormEdit::Copyright(value.into())),
        ("metadata", "no-gps") => one(FormEdit::Metadata(MetadataPolicy::WithoutGps)),
        ("metadata", "keep") => one(FormEdit::Metadata(MetadataPolicy::Keep)),
        ("metadata", "strip") => one(FormEdit::Metadata(MetadataPolicy::Strip)),
        ("folder", _) => one(FormEdit::Folder(value.into())),
        ("name", _) => one(FormEdit::Pattern(value.into())),
        ("after", "none") => one(FormEdit::After(AfterExport::Nothing)),
        ("after", "reveal") => one(FormEdit::After(AfterExport::Reveal)),
        _ => Err(bad()),
    }
}

/// `3:2`, `free`, `original`, `swap`, `guides=none|thirds|grid`, `angle=DEGREES`.
fn crop_edit(word: &str, arg: &str) -> Result<CropEdit, String> {
    let bad = || format!("{word}: unknown crop step");
    if arg == "swap" {
        return Ok(CropEdit::Swap);
    }
    if let Some(preset) = Preset::parse(arg) {
        return Ok(CropEdit::Preset(preset));
    }
    match arg.split_once('=').ok_or_else(bad)? {
        ("guides", name) => Guides::ALL
            .into_iter()
            .find(|g| g.label().eq_ignore_ascii_case(name))
            .map(CropEdit::Guides)
            .ok_or_else(bad),
        ("angle", value) => finite(word, value).map(CropEdit::Angle),
        _ => Err(bad()),
    }
}

/// `tl`, `t`, `tr`, `r`, `br`, `b`, `bl`, `l`.
fn handle_named(name: &str) -> Option<Handle> {
    let names = ["tl", "t", "tr", "r", "br", "b", "bl", "l"];
    names
        .iter()
        .position(|n| *n == name)
        .map(|i| Handle::ALL[i])
}

fn knob(word: &str, name: &str) -> Result<Knob, String> {
    Knob::parse(name).ok_or_else(|| format!("{word}: unknown slider {name}"))
}

/// What the shell does for the script on this frame.
#[derive(Debug)]
pub enum Op {
    Dispatch(Message),
    Screenshot(PathBuf),
    Dump(PathBuf, String),
    /// Save RGBA pixels as a PNG.
    Image(PathBuf, u32, u32, Vec<u8>),
    Log(String),
    Fail(String),
    Exit,
}

fn wait_state(app: &App) -> String {
    fn viewer(viewer: &Viewer) -> String {
        let source = match &viewer.source {
            Source::Loading => "loading".to_string(),
            Source::Ready(source) => format!("ready {:?}", source.size()),
            Source::Failed(reason) => format!("failed {reason}"),
        };
        let frame = viewer.frame.as_ref().map(|frame| {
            (
                frame.generation,
                frame.quality,
                (frame.width, frame.height),
                frame.placement,
                frame.allocation.is_some(),
            )
        });
        format!(
            "{} session={} source={} renders={:?} frame={:?} detail={:?} auto={:?}",
            viewer.path.display(),
            viewer.session,
            source,
            viewer.renders,
            frame,
            viewer.asked,
            viewer.auto_request
        )
    }
    match &app.route {
        Route::Grid => format!(
            "grid scanning={} writes={}",
            !app.scan_done(),
            app.writes_pending()
        ),
        Route::Viewer(v) => viewer(v),
        Route::People(_) => "people".into(),
        Route::Cull => "bursts".into(),
        Route::Compare(compare) => format!(
            "left [{}] right [{}]",
            viewer(&compare.left),
            viewer(&compare.right)
        ),
    }
}

pub struct Script {
    steps: VecDeque<Step>,
    finale: PathBuf,
    step_started: Option<Instant>,
    awaiting_shot: Option<Instant>,
    failure: Arc<OnceLock<String>>,
    done: bool,
    sweep: Option<SweepLog>,
    drag: Option<DragLog>,
    stage_drag: Option<StageDragLog>,
}

/// A drag on the stage in progress, and what the screen showed meanwhile.
#[derive(Default)]
struct StageDragLog {
    /// Where the pointer is on each move, in logical pixels; the first is the press.
    path: Vec<(f32, f32)>,
    sent: usize,
    released: Option<Instant>,
    /// When each frame was drawn while the pointer moved.
    ticks: Vec<Instant>,
    seen: Vec<(u64, Duration)>,
    /// Renders shown from the first move through release, excluding the final redraw.
    rendering: RenderStats,
}

#[derive(Default)]
struct RenderStats {
    shown: [usize; 2],
    total: Duration,
    longest: Duration,
}

impl StageDragLog {
    fn record(&mut self, frames: Vec<(u64, Duration)>) {
        if !self.ticks.is_empty() && self.released.is_none() {
            for (pane, (frame, seen)) in frames.iter().zip(&self.seen).enumerate() {
                if frame.0 != seen.0 {
                    self.rendering.shown[pane] += 1;
                    self.rendering.total += frame.1;
                    self.rendering.longest = self.rendering.longest.max(frame.1);
                }
            }
        }
        self.seen = frames;
    }
}

struct DragLog {
    sent: u32,
    started: Instant,
    released: Option<Instant>,
    /// The generation of the frame on screen when last looked at.
    seen: u64,
    drafts: Vec<Duration>,
    /// Rendering time and delay until the final frame appeared.
    full: Option<(Duration, Duration)>,
}

impl DragLog {
    fn record(&mut self, now: Instant, elapsed: Duration, quality: Quality) {
        match (self.released, quality) {
            (None, Quality::Draft) => self.drafts.push(elapsed),
            (Some(released), Quality::Full) => self.full = Some((elapsed, now - released)),
            _ => {}
        }
    }
}

struct SweepLog {
    y: f32,
    last_frame: Option<Instant>,
    intervals: Vec<Duration>,
    views: Vec<Duration>,
}

impl Script {
    pub fn new(steps: Vec<Step>, finale: PathBuf) -> Script {
        Script {
            steps: steps.into(),
            finale,
            step_started: None,
            awaiting_shot: None,
            failure: Arc::default(),
            done: false,
            sweep: None,
            drag: None,
            stage_drag: None,
        }
    }

    /// The first failure, retained for the caller after the window has closed.
    pub fn failure(&self) -> Arc<OnceLock<String>> {
        Arc::clone(&self.failure)
    }

    pub(crate) fn fail(&self, reason: String) {
        let _ = self.failure.set(reason);
    }

    pub fn shot_saved(&mut self) {
        self.awaiting_shot = None;
    }

    /// Called once per frame with how long the last `view` took.
    pub fn tick(&mut self, app: &App, now: Instant, view_time: Duration) -> Vec<Op> {
        if self.failure.get().is_some() {
            return vec![Op::Exit];
        }
        if let Some(started) = self.awaiting_shot {
            return if now - started > TIMEOUT {
                vec![Op::Fail("timed out saving a screenshot".into())]
            } else {
                Vec::new()
            };
        }
        if self.done {
            return vec![Op::Exit];
        }
        let Some(step) = self.steps.front().cloned() else {
            self.awaiting_shot = Some(now);
            self.done = true;
            return vec![Op::Screenshot(self.finale.clone())];
        };
        let started = *self.step_started.get_or_insert(now);
        let waited = now - started;
        let ready = match &step {
            Step::WaitScan => app.scan_done(),
            Step::WaitThumbs => app.scan_done() && app.visible_thumbs_settled(),
            Step::WaitWrites => app.writes_pending() == 0,
            Step::WaitRender | Step::WaitAuto => {
                if let Some(reason) = app.render_failure() {
                    return vec![Op::Fail(reason.to_owned())];
                }
                app.settled()
            }
            Step::WaitExport => app
                .export_sheet()
                .is_some_and(|s| matches!(s.phase, Phase::Finished { .. })),
            Step::WaitRecognize => app.recognition.settled(&app.config.recognition),
            Step::WaitFaces => app.recognition.faces_settled(),
            Step::WaitBursts => app.bursts_settled(),
            Step::WaitRelocate => app.relocation.settled(),
            Step::Wait(duration) => waited >= *duration,
            _ => true,
        };
        if !ready {
            return if waited > TIMEOUT {
                vec![Op::Fail(format!(
                    "timed out on {step:?}; {}",
                    wait_state(app)
                ))]
            } else {
                Vec::new()
            };
        }
        let ops = match step {
            Step::Organization(command, arg) => organization_step(app, &command, &arg),
            Step::OrganizationDump(path) => vec![Op::Dump(path, organization_dump(app))],
            Step::People(command, arg) => people_step(app, &command, &arg),
            Step::PeopleDump(path) => vec![Op::Dump(path, people_dump(app))],
            Step::BurstsDump(path) => vec![Op::Dump(path, bursts_dump(app))],
            Step::Key(key, mods) => vec![Op::Dispatch(Message::Key(key, mods))],
            Step::Click(index) => match app.library.shown().get(index) {
                Some(&id) => vec![Op::Dispatch(Message::CellPressed(id))],
                None => vec![Op::Fail(format!("no asset at {index}"))],
            },
            Step::Menu(index) => match app.library.shown().get(index) {
                Some(&asset) => vec![Op::Dispatch(Message::PhotoContext {
                    asset,
                    at: iced::Point::new(app.window.width / 2.0, app.window.height / 2.0),
                })],
                None => vec![Op::Fail(format!("no asset at {index}"))],
            },
            Step::Scroll(y) => vec![Op::Dispatch(Message::ScrollTo(y))],
            Step::ScrollHelp(y) => vec![Op::Dispatch(Message::ScrollHelp(y))],
            Step::Focus => vec![Op::Dispatch(Message::WindowFocused)],
            Step::Quit => vec![Op::Dispatch(Message::Closing)],
            Step::Unsaved => vec![Op::Dispatch(Message::ShowUnsaved)],
            Step::ScanWarnings => vec![Op::Dispatch(Message::ShowScanWarnings)],
            Step::Curve(CurveStep::Channel(channel)) => {
                vec![Op::Dispatch(Message::CurveChannel(channel))]
            }
            Step::Curve(CurveStep::Drag(from, to)) => vec![
                Op::Dispatch(Message::CurvePressed(from)),
                Op::Dispatch(Message::CurveMoved(to)),
                Op::Dispatch(Message::CurveReleased),
            ],
            Step::Curve(CurveStep::Remove(at)) => vec![Op::Dispatch(Message::CurveRemove(at))],
            Step::Auto => vec![Op::Dispatch(Message::Auto)],
            Step::AutoWhite => vec![Op::Dispatch(Message::AutoWhiteBalance)],
            Step::Pick(picker) => vec![Op::Dispatch(Message::Pick(picker))],
            Step::ClickImage(x, y) => click_image(app, x, y),
            Step::Type(field, text) => vec![Op::Dispatch(field.typed(text))],
            Step::Submit(TextField::AddFolder) => vec![Op::Dispatch(Message::AddFolder)],
            Step::Submit(TextField::Search) => Vec::new(),
            Step::Shot(path) => {
                self.awaiting_shot = Some(now);
                vec![Op::Screenshot(path)]
            }
            Step::Dump(path) => vec![Op::Dump(path, dump(app))],
            Step::Sweep(speed) => return self.sweep(app, now, view_time, speed),
            Step::Open(None) => vec![Op::Dispatch(Message::Action(Action::Open))],
            Step::Open(Some(index)) => match app.library.shown().get(index) {
                Some(&id) => vec![Op::Dispatch(Message::CellOpened(id))],
                None => vec![Op::Fail(format!("no asset at {index}"))],
            },
            Step::Edit(knob, value) => vec![Op::Dispatch(Message::SetKnob(knob, value))],
            Step::Drag {
                knob,
                from,
                to,
                frames,
            } => return self.drag(app, now, knob, from, to, frames),
            Step::Toggle(toggle) => {
                let message = match toggle {
                    Toggle::Before => Message::Before(!app.viewer().is_some_and(|v| v.before)),
                    Toggle::Clipping => Message::ToggleClipping,
                    Toggle::Side => Message::ToggleSide,
                    Toggle::Sync => Message::Action(Action::SyncPan),
                    Toggle::Info => Message::Panel(match app.viewer().map(|v| v.panel) {
                        Some(Panel::Info) => Panel::Edit,
                        _ => Panel::Info,
                    }),
                };
                vec![Op::Dispatch(message)]
            }
            Step::Panel(panel) => vec![Op::Dispatch(Message::Panel(panel))],
            Step::Keyword(step) => match step {
                KeywordStep::Type(text) => {
                    vec![Op::Dispatch(Message::Keyword(KeywordEdit::Type(text)))]
                }
                KeywordStep::Add(text) => vec![
                    Op::Dispatch(Message::Keyword(KeywordEdit::Type(text))),
                    Op::Dispatch(Message::Keyword(KeywordEdit::Submit)),
                ],
                KeywordStep::Filter(path) => {
                    vec![Op::Dispatch(Message::Keyword(KeywordEdit::Filter(path)))]
                }
            },
            Step::Zoom(to) => vec![Op::Dispatch(Message::Zoom(to))],
            Step::Expand(section) => vec![Op::Dispatch(Message::Expand(section))],
            Step::Section(section) => vec![Op::Dispatch(Message::ToggleSection(section))],
            Step::Wheel(lines) => {
                let (w, h) = app.viewport_logical();
                vec![Op::Dispatch(Message::Pointer(Pointer::Wheel(
                    lines,
                    w / 2.0,
                    h / 2.0,
                )))]
            }
            Step::Thumb(path) => thumb(app, path),
            Step::Export(step) => export(app, step),
            Step::WaitExport => exported(app),
            Step::Crop(edit) => vec![Op::Dispatch(Message::Crop(edit))],
            Step::CropDrag { grip, frames } => return self.crop_drag(app, now, grip, frames),
            Step::Mask(edit) => vec![Op::Dispatch(Message::Mask(edit))],
            Step::Spot(edit) => vec![Op::Dispatch(Message::Spot(edit))],
            Step::Preset(edit) => preset(app, edit),
            Step::ToolDrag {
                word,
                from,
                to,
                frames,
            } => {
                return self.tool_drag(app, now, word, from, to, frames);
            }
            Step::Pan { pane, by, frames } => return self.pan(app, now, pane, by, frames),
            Step::WaitScan
            | Step::WaitThumbs
            | Step::WaitWrites
            | Step::WaitRender
            | Step::WaitAuto
            | Step::WaitRecognize
            | Step::WaitFaces
            | Step::WaitBursts
            | Step::WaitRelocate
            | Step::Wait(_) => Vec::new(),
        };
        self.advance();
        ops
    }

    fn advance(&mut self) {
        self.steps.pop_front();
        self.step_started = None;
    }

    fn sweep(&mut self, app: &App, now: Instant, view_time: Duration, speed: f32) -> Vec<Op> {
        let log = self.sweep.get_or_insert(SweepLog {
            y: 0.0,
            last_frame: None,
            intervals: Vec::new(),
            views: Vec::new(),
        });
        if let Some(last) = log.last_frame {
            log.intervals.push(now - last);
            log.views.push(view_time);
        }
        log.last_frame = Some(now);
        let count = app.library.shown().len();
        let end = (app.layout().content_height(count) - app.grid_size.height).max(0.0);
        if log.y >= end && log.last_frame.is_some() && !log.intervals.is_empty() {
            let report = report(log, count, app.layout().columns);
            self.sweep = None;
            self.advance();
            return vec![Op::Log(report), Op::Dispatch(Message::ScrollTo(0.0))];
        }
        let next = (log.y + speed).min(end);
        if log.intervals.len() >= MAX_FRAMES as usize || (next == log.y && log.y < end) {
            return vec![Op::Fail(
                "sweep: too many frames, increase the scroll speed".into(),
            )];
        }
        log.y = next;
        vec![Op::Dispatch(Message::ScrollTo(log.y))]
    }
}

impl Script {
    fn drag(
        &mut self,
        app: &App,
        now: Instant,
        knob: Knob,
        from: f32,
        to: f32,
        frames: u32,
    ) -> Vec<Op> {
        let Some(viewer) = app.viewer() else {
            return vec![Op::Fail("drag: no viewer is open".into())];
        };
        let log = self.drag.get_or_insert(DragLog {
            sent: 0,
            started: now,
            released: None,
            seen: viewer.frame.as_ref().map_or(0, |f| f.generation),
            drafts: Vec::new(),
            full: None,
        });
        if let Some(frame) = &viewer.frame
            && frame.generation != log.seen
        {
            log.seen = frame.generation;
            log.record(now, frame.elapsed, frame.quality);
        }
        if log.sent < frames {
            log.sent += 1;
            let t = log.sent as f32 / frames as f32;
            return vec![Op::Dispatch(Message::Slide(knob, from + (to - from) * t))];
        }
        let Some(released) = log.released else {
            log.released = Some(now);
            return vec![Op::Dispatch(Message::SlideReleased)];
        };
        if let Some(reason) = viewer.render_failure() {
            return vec![Op::Fail(reason.to_owned())];
        }
        if !viewer.settled() {
            return if now - released > TIMEOUT {
                vec![Op::Fail("drag: the final render never arrived".into())]
            } else {
                Vec::new()
            };
        }
        let report = drag_report(log, knob, frames, released);
        self.drag = None;
        self.advance();
        vec![Op::Log(report)]
    }
}

impl Script {
    fn crop_drag(&mut self, app: &App, now: Instant, grip: CropGrip, frames: u32) -> Vec<Op> {
        let Some(viewer) = app.viewer() else {
            return vec![Op::Fail("crop-drag: no viewer is open".into())];
        };
        let (Some(session), Some(mapping)) = (
            viewer.crop.as_ref(),
            viewer.crop_mapping(app.viewport(), app.scale_factor),
        ) else {
            return vec![Op::Fail("crop-drag: the crop tool is not open".into())];
        };
        let log = self.stage_drag.get_or_insert_with(|| StageDragLog {
            path: crop_path(&mapping, session.rect(), grip, frames),
            seen: on_screen(app),
            ..Default::default()
        });
        let (ops, done) = stage_drag(
            log,
            app,
            now,
            Message::Pointer,
            &format!("crop-drag {grip:?}"),
        );
        if done {
            self.stage_drag = None;
            self.advance();
        }
        ops
    }
}

impl Script {
    fn tool_drag(
        &mut self,
        app: &App,
        now: Instant,
        word: &'static str,
        from: (f32, f32),
        to: (f32, f32),
        frames: u32,
    ) -> Vec<Op> {
        let Some(rect) = app
            .viewer()
            .filter(|v| match word {
                "spot-drag" => v.spotting.is_some(),
                _ => v.selected_mask().is_some(),
            })
            .and_then(|v| v.frame_rect(app.viewport()))
        else {
            return vec![Op::Fail(format!("{word}: the tool has nothing to drag"))];
        };
        let k = app.scale_factor;
        let log = self.stage_drag.get_or_insert_with(|| StageDragLog {
            path: (0..=frames)
                .map(|i| {
                    let t = i as f32 / frames as f32;
                    let x = from.0 + (to.0 - from.0) * t;
                    let y = from.1 + (to.1 - from.1) * t;
                    (
                        (rect.x + rect.width * x) / k,
                        (rect.y + rect.height * y) / k,
                    )
                })
                .collect(),
            seen: on_screen(app),
            ..Default::default()
        });
        let (ops, done) = stage_drag(log, app, now, Message::Pointer, word);
        if done {
            self.stage_drag = None;
            self.advance();
        }
        ops
    }

    fn pan(&mut self, app: &App, now: Instant, pane: Pane, by: (f32, f32), frames: u32) -> Vec<Op> {
        if app.compare().is_none() {
            return vec![Op::Fail("pan: compare is not open".into())];
        }
        let (w, h) = app.pane_viewport_logical();
        let log = self.stage_drag.get_or_insert_with(|| StageDragLog {
            path: (0..=frames)
                .map(|i| {
                    let t = i as f32 / frames as f32;
                    (w / 2.0 + by.0 * t, h / 2.0 + by.1 * t)
                })
                .collect(),
            seen: on_screen(app),
            ..Default::default()
        });
        let message = move |pointer| Message::PanePointer(pane, pointer);
        let (ops, done) = stage_drag(log, app, now, message, &format!("pan {pane:?}"));
        if done {
            self.stage_drag = None;
            self.advance();
        }
        ops
    }
}

/// The generations of the frames on screen: the viewer's, or each side's in compare.
fn on_screen(app: &App) -> Vec<(u64, Duration)> {
    let generation = |v: &Viewer| {
        v.frame
            .as_ref()
            .map_or((0, Duration::ZERO), |f| (f.generation, f.elapsed))
    };
    match (app.viewer(), app.compare()) {
        (Some(viewer), _) => vec![generation(viewer)],
        (None, Some(compare)) => vec![generation(&compare.left), generation(&compare.right)],
        (None, None) => Vec::new(),
    }
}

/// The pointer's path for a crop drag: the press, then one point a frame.
fn crop_path(
    mapping: &Mapping,
    rect: crema_pipeline::crop::Rect,
    grip: CropGrip,
    frames: u32,
) -> Vec<(f32, f32)> {
    let steps = (0..=frames).map(|i| f64::from(i) / f64::from(frames));
    match grip {
        CropGrip::Pull(grip, dx, dy) => {
            let from = match grip {
                Grip::Handle(handle) => handle.point(rect),
                _ => rect.center(),
            };
            steps
                .map(|t| mapping.on_screen((from.0 + dx * t, from.1 + dy * t)))
                .collect()
        }
        CropGrip::Turn(degrees) => {
            let c = rect.center();
            let radius = rect.width.max(rect.height) * 0.75;
            steps
                .map(|t| {
                    let a = (degrees * t).to_radians();
                    mapping.on_screen((c.0 + radius * a.cos(), c.1 + radius * a.sin()))
                })
                .collect()
        }
    }
}

/// One frame of a drag on the stage: the press, a move, the release, or, once the last
/// render is on screen, the report. Returns the ops and whether the drag is over.
fn stage_drag(
    log: &mut StageDragLog,
    app: &App,
    now: Instant,
    message: impl Fn(Pointer) -> Message,
    name: &str,
) -> (Vec<Op>, bool) {
    log.record(on_screen(app));
    let pointer = |p: (f32, f32), first: bool| {
        Op::Dispatch(message(if first {
            Pointer::Pressed(p.0, p.1)
        } else {
            Pointer::Moved(p.0, p.1)
        }))
    };
    if log.sent < log.path.len() {
        let (x, y) = log.path[log.sent];
        if !x.is_finite() || !y.is_finite() {
            return (
                vec![Op::Fail(format!("{name}: pointer out of range"))],
                true,
            );
        }
        if log.sent > 0 {
            log.ticks.push(now);
        }
        let op = pointer(log.path[log.sent], log.sent == 0);
        log.sent += 1;
        return (vec![op], false);
    }
    let Some(released) = log.released else {
        log.ticks.push(now);
        log.released = Some(now);
        return (vec![Op::Dispatch(message(Pointer::Released))], false);
    };
    if let Some(reason) = app.render_failure() {
        return (vec![Op::Fail(reason.to_owned())], true);
    }
    if !app.settled() {
        if now - released > TIMEOUT {
            return (
                vec![Op::Fail(format!("{name}: the final render never arrived"))],
                true,
            );
        }
        return (Vec::new(), false);
    }
    (vec![Op::Log(stage_report(log, name))], true)
}

fn frames_per_second(frames: usize, span_ms: f64) -> f64 {
    if span_ms > 0.0 {
        frames as f64 * 1000.0 / span_ms
    } else {
        0.0
    }
}

fn plural_suffix(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn stage_report(log: &StageDragLog, name: &str) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let mut intervals: Vec<f64> = log.ticks.windows(2).map(|w| ms(w[1] - w[0])).collect();
    let span = log
        .ticks
        .first()
        .zip(log.ticks.last())
        .map_or(0.0, |(a, b)| ms(*b - *a));
    let fps = frames_per_second(intervals.len(), span);
    intervals.sort_by(f64::total_cmp);
    let at = |q: f64| {
        intervals
            .get(((intervals.len().max(1) - 1) as f64 * q).round() as usize)
            .copied()
            .unwrap_or(f64::NAN)
    };
    let renders = log.rendering.shown.iter().sum::<usize>();
    // The faster pane must not hide a stalled one.
    let slowest = log.rendering.shown[..log.seen.len()]
        .iter()
        .min()
        .copied()
        .unwrap_or(0);
    let moves = log.path.len() - 1;
    format!(
        "{name}: {moves} move{} over {span:.0} ms ({fps:.1} fps), frame interval ms p50 {:.1} \
         p95 {:.1} max {:.1}; {renders} render{} shown while moving ({:.1} fps a side), \
         render ms mean {:.1} max {:.1}",
        plural_suffix(moves),
        at(0.5),
        at(0.95),
        at(1.0),
        plural_suffix(renders),
        frames_per_second(slowest, span),
        ms(log.rendering.total) / renders.max(1) as f64,
        ms(log.rendering.longest),
    )
}

fn drag_report(log: &mut DragLog, knob: Knob, frames: u32, released: Instant) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let span = ms(released - log.started);
    let drafts = &mut log.drafts;
    let count = drafts.len();
    let fps = frames_per_second(count, span);
    let suffix = plural_suffix(count);
    let mut out = format!(
        "drag {}: {frames} move{} over {span:.0} ms, {count} frame{suffix} shown ({fps:.1} fps)\n  ",
        knob.name(),
        plural_suffix(frames as usize)
    );
    if drafts.is_empty() {
        out.push_str("no drafts shown while moving");
    } else {
        drafts.sort_unstable();
        let at = |q: f64| ms(drafts[((count - 1) as f64 * q).round() as usize]);
        let mean = drafts.iter().copied().map(ms).sum::<f64>() / count as f64;
        let _ = write!(
            out,
            "draft render ms: mean {mean:.1} p50 {:.1} p95 {:.1} max {:.1} ({count} draft{suffix})",
            at(0.5),
            at(0.95),
            at(1.0)
        );
    }
    if let Some((elapsed, settle)) = log.full {
        let _ = write!(
            out,
            "\n  full render on release: {:.1} ms, on screen {:.0} ms after release",
            ms(elapsed),
            ms(settle)
        );
    } else {
        out.push_str("\n  no full render shown after release");
    }
    out
}

/// A press and release at a fraction of the picture on screen.
fn click_image(app: &App, x: f32, y: f32) -> Vec<Op> {
    let Some(rect) = app.viewer().and_then(|v| v.frame_rect(app.viewport())) else {
        return vec![Op::Fail("click-image: no picture is on screen".into())];
    };
    let k = app.scale_factor;
    let at = (
        (rect.x + rect.width * x) / k,
        (rect.y + rect.height * y) / k,
    );
    vec![
        Op::Dispatch(Message::Pointer(Pointer::Pressed(at.0, at.1))),
        Op::Dispatch(Message::Pointer(Pointer::Released)),
    ]
}

fn export(app: &App, step: ExportStep) -> Vec<Op> {
    let sheet = app.export_sheet();
    match step {
        ExportStep::Open => {
            let mut ops = vec![Op::Dispatch(Message::Action(Action::Export))];
            if app.selection.len() == 0 {
                ops.push(Op::Fail("export:open: nothing is selected".into()));
            }
            ops
        }
        ExportStep::ReviewFailed => match sheet.map(|s| &s.phase) {
            Some(Phase::Finished { progress, .. }) if !progress.failed.is_empty() => {
                vec![Op::Dispatch(Message::ExportReport {
                    batch: progress.batch,
                    action: crate::export::ReportAction::ReviewFailed,
                })]
            }
            _ => vec![Op::Fail(
                "export:review-failed: there are no failed exports to review".into(),
            )],
        },
        ExportStep::Keep => vec![Op::Dispatch(Message::KeepExporting)],
        ExportStep::StopAndQuit => vec![Op::Dispatch(Message::StopExportAndQuit)],
        ExportStep::Edit(_) | ExportStep::Preset(_) | ExportStep::Start if sheet.is_none() => {
            vec![Op::Fail("export: the sheet is not open".into())]
        }
        ExportStep::Edit(edits) => edits
            .into_iter()
            .map(|edit| Op::Dispatch(Message::ExportForm(edit)))
            .collect(),
        ExportStep::Preset(name) => match name.as_deref().map(|n| app.config.presets.get(n)) {
            Some(None) => vec![Op::Fail("export:preset: there is no such preset".into())],
            _ => vec![Op::Dispatch(Message::ExportPreset(name))],
        },
        ExportStep::Start => match sheet.map(|s| s.form.validate()) {
            Some(Err(e)) => vec![Op::Fail(format!("export:start: {e}"))],
            _ => vec![Op::Dispatch(Message::Action(Action::Confirm))],
        },
    }
}

/// `export: 3 written, 1 failed` and a line per file.
fn exported(app: &App) -> Vec<Op> {
    let Some(Phase::Finished {
        progress,
        cancelled,
    }) = app.export_sheet().map(|s| &s.phase)
    else {
        return Vec::new();
    };
    let mut ops = vec![Op::Log(format!(
        "export: {} written, {} failed{}",
        progress.written.len(),
        progress.failed.len(),
        if *cancelled { ", cancelled" } else { "" }
    ))];
    ops.extend(
        progress
            .written
            .iter()
            .map(|path| Op::Log(format!("export wrote {}", path.display()))),
    );
    ops.extend(
        progress
            .failed
            .iter()
            .map(|failure| Op::Log(format!("export failed {}", failure.reason))),
    );
    ops
}

/// The focused asset's thumbnail as the grid shows it.
fn thumb(app: &App, path: PathBuf) -> Vec<Op> {
    let Some(id) = app.selection.focus() else {
        return vec![Op::Fail("thumb: nothing is focused".into())];
    };
    let Some(Thumb::Ready(picture)) = app.thumbs.get(&id) else {
        return vec![Op::Fail("thumb: the focused thumbnail is not ready".into())];
    };
    let iced::widget::image::Handle::Rgba {
        width,
        height,
        pixels,
        ..
    } = &picture.handle
    else {
        return vec![Op::Fail("thumb: not an RGBA thumbnail".into())];
    };
    let mean = pixels
        .chunks(4)
        .map(|p| f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2]))
        .sum::<f64>()
        / (pixels.len() / 4 * 3).max(1) as f64;
    vec![
        Op::Log(format!(
            "thumb {}: {width}x{height}, mean {mean:.2}",
            path.display()
        )),
        Op::Image(path, *width, *height, pixels.to_vec()),
    ]
}

fn report(log: &SweepLog, count: usize, columns: usize) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let stats = |values: &[Duration]| {
        let mut sorted: Vec<f64> = values.iter().copied().map(ms).collect();
        sorted.sort_by(f64::total_cmp);
        let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q).round() as usize];
        let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
        (mean, at(0.5), at(0.95), at(0.99), sorted[sorted.len() - 1])
    };
    let (mean, p50, p95, p99, max) = stats(&log.intervals);
    let (vmean, v50, v95, v99, vmax) = stats(&log.views);
    let slow = log
        .intervals
        .iter()
        .filter(|d| ms(**d) > 1000.0 / 60.0 + 1.0)
        .count();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "sweep: {count} assets, {columns} columns, {} frames to y={:.0}",
        log.intervals.len(),
        log.y
    );
    let _ = writeln!(
        out,
        "  frame interval ms: mean {mean:.2} p50 {p50:.2} p95 {p95:.2} p99 {p99:.2} max {max:.2}; {slow} frames over 17.7 ms ({:.1} fps mean)",
        frames_per_second(1, mean)
    );
    let _ = write!(
        out,
        "  view() ms:         mean {vmean:.3} p50 {v50:.3} p95 {v95:.3} p99 {v99:.3} max {vmax:.3}"
    );
    out
}

fn dump(app: &App) -> String {
    let mut out = String::new();
    for &id in app.library.shown() {
        let (Some(asset), Some(meta)) = (app.library.asset(id), app.library.meta(id)) else {
            continue;
        };
        let _ = write!(
            out,
            "{} {} {:?}",
            asset.primary().name().to_string_lossy(),
            meta.rating.stars(),
            meta.flag
        );
        if !meta.keywords.is_empty() {
            let keywords: Vec<String> = meta.keywords.iter().map(KeywordPath::lightroom).collect();
            let _ = write!(out, " {}", keywords.join(","));
        }
        out.push('\n');
    }
    out
}

fn organization_step(app: &App, command: &str, arg: &str) -> Vec<Op> {
    let album = || {
        app.config
            .organization
            .albums
            .iter()
            .find(|a| a.name == arg)
            .map(|a| a.id)
    };
    let messages = match command {
        "all-photos" => vec![Message::SelectSource(ActiveSource::AllPhotos)],
        "refresh" => vec![Message::Refresh],
        "folder-open" => match arg.parse::<usize>() {
            Ok(index) => vec![Message::SelectFolder(index)],
            Err(_) => return vec![Op::Fail("folder-open needs a numeric index".into())],
        },
        "album-new" | "album-from-selection" | "smart-new" => vec![
            Message::NewAlbum {
                smart: command == "smart-new",
                from_selection: command == "album-from-selection",
            },
            Message::AlbumEdit(AlbumEdit::Name(arg.into())),
        ],
        "album-save" => vec![Message::Action(Action::Confirm)],
        "album-name" => vec![Message::AlbumEdit(AlbumEdit::Name(arg.into()))],
        "album-remove" => vec![Message::RemoveFromAlbum],
        "album-undo-remove" => vec![Message::UndoAlbumChange],
        "album-open" | "album-add" | "album-edit" | "album-delete" => {
            let Some(id) = album() else {
                return vec![Op::Fail(format!("No album named {arg}"))];
            };
            vec![match command {
                "album-open" => Message::SelectSource(ActiveSource::Album(id)),
                "album-add" => Message::AddToAlbum(id),
                "album-edit" => Message::EditAlbum(id),
                _ => Message::DeleteAlbum(id),
            }]
        }
        "smart-rating" | "filter-rating" => {
            let rating = match arg {
                "any" => RuleRating::Any,
                "unrated" => RuleRating::Unrated,
                _ => {
                    let exact = arg.strip_prefix("exact-");
                    let Some(stars) = exact
                        .unwrap_or(arg)
                        .parse::<u8>()
                        .ok()
                        .and_then(crema_core::Rating::new)
                    else {
                        return vec![Op::Fail(format!("Unknown rating {arg}"))];
                    };
                    if exact.is_some() {
                        RuleRating::Exactly(stars)
                    } else {
                        RuleRating::AtLeast(stars)
                    }
                }
            };
            vec![if command == "smart-rating" {
                Message::AlbumEdit(AlbumEdit::Rating(rating))
            } else {
                Message::FilterRating(rating)
            }]
        }
        "smart-edits" | "filter-edits" => {
            let choice = crate::app::EditChoice(match arg {
                "any" => None,
                "edited" => Some(true),
                "unedited" => Some(false),
                _ => return vec![Op::Fail(format!("Unknown edit status {arg}"))],
            });
            vec![if command == "smart-edits" {
                Message::AlbumEdit(AlbumEdit::Edits(choice))
            } else {
                Message::FilterEdits(choice)
            }]
        }
        "smart-type" | "filter-type" => {
            use crema_core::PhotoType;
            let choice = crate::app::TypeChoice(match arg {
                "any" => None,
                "raw" => Some(PhotoType::Raw),
                "raw-jpeg" => Some(PhotoType::RawJpeg),
                "jpeg" => Some(PhotoType::Jpeg),
                "heic" => Some(PhotoType::Heic),
                "png" => Some(PhotoType::Png),
                "tiff" => Some(PhotoType::Tiff),
                _ => return vec![Op::Fail(format!("Unknown file type {arg}"))],
            });
            vec![if command == "smart-type" {
                Message::AlbumEdit(AlbumEdit::FileType(choice))
            } else {
                Message::FileType(choice)
            }]
        }
        "smart-flag" | "filter-flag" => {
            let flag = match arg {
                "any" => RuleFlag::Any,
                "picked" => RuleFlag::Picked,
                "rejected" => RuleFlag::Rejected,
                "none" => RuleFlag::Unflagged,
                _ => return vec![Op::Fail(format!("Unknown flag {arg}"))],
            };
            vec![if command == "smart-flag" {
                Message::AlbumEdit(AlbumEdit::Flag(flag))
            } else {
                Message::FilterFlag(flag)
            }]
        }
        "smart-prefix" => vec![Message::AlbumEdit(AlbumEdit::Prefix(arg.into()))],
        "smart-keyword" => {
            let Some(crate::app::Dialog::Album(sheet)) = &app.dialog else {
                return vec![Op::Fail("Open a smart album sheet first".into())];
            };
            vec![
                Message::AlbumEdit(AlbumEdit::AddKeyword),
                Message::AlbumEdit(AlbumEdit::Keywords(sheet.keywords.len(), arg.into())),
            ]
        }
        _ => return vec![Op::Fail(format!("Unknown organization command {command}"))],
    };
    messages.into_iter().map(Op::Dispatch).collect()
}

fn people_step(app: &App, command: &str, arg: &str) -> Vec<Op> {
    let recognition = &app.recognition;
    let called = |name: &str| {
        let person = recognition.people.all().iter().find(|p| p.name == name);
        person.map(|person| person.id)
    };
    let stranger = |at: &str| {
        let stranger = recognition.cast.strangers.get(at.parse::<usize>().ok()?)?;
        stranger.spots.first().copied()
    };
    let asks = match command {
        "settings" => vec![Ask::OpenSettings],
        "recognize" => match arg {
            "people=small" => vec![Ask::People(Some(PeopleModel::Small))],
            "people=large" => vec![Ask::People(Some(PeopleModel::Large))],
            "people=off" => vec![Ask::People(None)],
            "pets=on" => vec![Ask::Pets(true)],
            "pets=off" => vec![Ask::Pets(false)],
            "subjects=on" => vec![Ask::Subjects(true)],
            "subjects=off" => vec![Ask::Subjects(false)],
            "download" => vec![Ask::Download],
            "delete" => vec![Ask::DeleteData],
            _ => return vec![Op::Fail(format!("unknown recognize:{arg}"))],
        },
        "people" => vec![Ask::OpenPage],
        "people-type" | "people-name" => {
            let Some((spot, name)) = arg
                .split_once('=')
                .and_then(|(at, name)| Some((stranger(at)?, name)))
            else {
                return vec![Op::Fail(format!("no stranger for {command}:{arg}"))];
            };
            let named = Naming::Stranger(spot);
            let mut asks = vec![Ask::Draft(named, name.into())];
            if command == "people-name" {
                asks.push(Ask::Submit(named));
            }
            asks
        }
        "people-rename" => {
            let open = app.people_page().and_then(|page| page.open);
            let Some(id) = open else {
                return vec![Op::Fail("open someone to rename first".into())];
            };
            let named = Naming::Person(id);
            vec![Ask::Draft(named, arg.into()), Ask::Submit(named)]
        }
        _ => {
            let Some(id) = called(arg) else {
                return vec![Op::Fail(format!("nobody named {arg}"))];
            };
            match command {
                "people-open" => vec![Ask::OpenPerson(id)],
                "people-show" => vec![Ask::Show(Some(Who::Person(id)))],
                _ => {
                    let alike = recognition.known(id).map(|known| known.alike.clone());
                    vec![Ask::Confirm(id, alike.unwrap_or_default())]
                }
            }
        }
    };
    asks.into_iter()
        .map(|ask| Op::Dispatch(Message::Recognize(ask)))
        .collect()
}

fn people_dump(app: &App) -> String {
    let recognition = &app.recognition;
    let mut out = String::new();
    for person in recognition.people.all() {
        let (confirmed, alike) = recognition
            .known(person.id)
            .map_or((0, 0), |known| (known.confirmed.len(), known.alike.len()));
        let photos = recognition.photo_count(Who::Person(person.id));
        let _ = writeln!(
            out,
            "{:?} {} confirmed={confirmed} alike={alike} photos={photos}",
            person.being, person.name
        );
    }
    for stranger in &recognition.cast.strangers {
        let _ = writeln!(
            out,
            "stranger {:?} {}",
            stranger.being,
            stranger.spots.len()
        );
    }
    for species in recognition.species() {
        let photos = recognition.photo_count(Who::Species(species));
        let _ = writeln!(out, "{species:?} photos={photos}");
    }
    let _ = writeln!(out, "progress {:?}", recognition.progress);
    out
}

fn bursts_dump(app: &App) -> String {
    let name = |id| {
        app.library
            .asset(id)
            .map(|asset| asset.primary().name().to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let flag = |id| app.library.meta(id).map_or(Flag::None, |meta| meta.flag);
    let mut out = String::new();
    for (at, group) in app.culling.groups.iter().enumerate() {
        let verdict = match &group.ranking.verdict {
            Verdict::Suggest(best) => format!("suggested={}", name(group.frames[*best])),
            Verdict::Tie(_) => "tie".into(),
            Verdict::Differs(_) => "focus-differs".into(),
            Verdict::Unjudged => "unjudged".into(),
            Verdict::Gone => "gone".into(),
        };
        let _ = writeln!(
            out,
            "burst {} {verdict} basis={:?}",
            at + 1,
            group.ranking.basis
        );
        for (frame, mark) in group.frames.iter().zip(&group.ranking.marks) {
            let _ = writeln!(out, "  {} {mark:?} {:?}", name(*frame), flag(*frame));
        }
    }
    let _ = writeln!(out, "pass {:?}", app.culling.pass);
    out
}

fn organization_dump(app: &App) -> String {
    let mut out = format!("source {:?}\n", app.source);
    for root in &app.config.roots {
        let _ = writeln!(
            out,
            "folder {} recursive={}",
            root.path.display(),
            root.subfolders
        );
    }
    for album in &app.config.organization.albums {
        let _ = writeln!(out, "album {} {}", album.id.0, album.name);
        match &album.kind {
            AlbumKind::Manual { members } => {
                for member in members {
                    let _ = writeln!(out, "member {}", member.display());
                }
            }
            AlbumKind::Smart { rules } => {
                let _ = writeln!(out, "rules {rules:?}");
            }
        }
    }
    for warning in &app.scan_warnings {
        let _ = writeln!(out, "warning {} {}", warning.path.display(), warning.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use crema_core::AreaKind;

    use super::*;
    use crate::panel::MaskPart;
    use iced::keyboard::key::Named;

    #[test]
    fn a_section_step_flips_that_sections_checkbox() {
        assert_eq!(
            parse("section:lens").unwrap(),
            [Step::Section(Section::Lens)]
        );
    }

    #[test]
    fn parses_every_step() {
        let steps = parse(
            "wait-scan, wait-thumbs; wait-writes wait:250 key:3 key:shift+Right key:cmd+a \
             click:4 menu:1 scroll:2000 sweep:40 focus shot:/tmp/a.png dump:/tmp/d.txt",
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                Step::WaitScan,
                Step::WaitThumbs,
                Step::WaitWrites,
                Step::Wait(Duration::from_millis(250)),
                Step::Key(KeySpec::Char('3'), Mods::NONE),
                Step::Key(KeySpec::Named(Named::ArrowRight), Mods::SHIFT),
                Step::Key(KeySpec::Char('a'), Mods::COMMAND),
                Step::Click(4),
                Step::Menu(1),
                Step::Scroll(2000.0),
                Step::Sweep(40.0),
                Step::Focus,
                Step::Shot("/tmp/a.png".into()),
                Step::Dump("/tmp/d.txt".into()),
            ]
        );
    }

    #[test]
    fn parses_auto_and_waits_for_its_full_render() {
        assert_eq!(
            parse("auto wait-auto").unwrap(),
            [Step::Auto, Step::WaitAuto]
        );
    }

    #[test]
    fn parses_people_steps() {
        let people = |command: &str, arg: &str| Step::People(command.into(), arg.into());
        assert_eq!(
            parse(
                "settings recognize:people=small wait-recognize people wait-faces \
                 people-name:0=Ana_Li people-show:Ana_Li people-dump:/tmp/my_people.txt",
            )
            .unwrap(),
            [
                people("settings", ""),
                people("recognize", "people=small"),
                Step::WaitRecognize,
                people("people", ""),
                Step::WaitFaces,
                people("people-name", "0=Ana Li"),
                people("people-show", "Ana Li"),
                Step::PeopleDump("/tmp/my_people.txt".into()),
            ]
        );
        assert!(parse("people-dump").is_err());
    }

    #[test]
    fn parses_bursts_steps() {
        assert_eq!(
            parse("key:g wait-bursts bursts-dump:/tmp/b.txt key:a key:cmd+z").unwrap(),
            [
                Step::Key(KeySpec::parse("g").unwrap(), Mods::NONE),
                Step::WaitBursts,
                Step::BurstsDump("/tmp/b.txt".into()),
                Step::Key(KeySpec::parse("a").unwrap(), Mods::NONE),
                Step::Key(
                    KeySpec::parse("z").unwrap(),
                    Mods {
                        command: true,
                        ..Mods::NONE
                    }
                ),
            ]
        );
        assert!(parse("bursts-dump").is_err());
    }

    #[test]
    fn parses_viewer_steps() {
        let steps = parse(
            "open open:3 wait-render edit:tone.exposure=1.5 drag:wb.temperature=4000..8000/60 \
             toggle:before toggle:clipping toggle:info toggle:side zoom:fit zoom:100 zoom:in \
             expand:hsl wheel:-2 thumb:/tmp/t.png key:shift+cmd+z",
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                Step::Open(None),
                Step::Open(Some(3)),
                Step::WaitRender,
                Step::Edit(Knob::Exposure, 1.5),
                Step::Drag {
                    knob: Knob::Temperature,
                    from: 4000.0,
                    to: 8000.0,
                    frames: 60
                },
                Step::Toggle(Toggle::Before),
                Step::Toggle(Toggle::Clipping),
                Step::Toggle(Toggle::Info),
                Step::Toggle(Toggle::Side),
                Step::Zoom(ZoomTo::Fit),
                Step::Zoom(ZoomTo::Scale(1.0)),
                Step::Zoom(ZoomTo::In),
                Step::Expand(Section::Hsl),
                Step::Wheel(-2.0),
                Step::Thumb("/tmp/t.png".into()),
                Step::Key(KeySpec::Char('z'), Mods::SHIFT_COMMAND),
            ]
        );
    }

    #[test]
    fn parses_export_steps() {
        let steps = parse(
            "export:open export:format=png export:format=tiff export:format=jpeg \
             export:quality=85 export:size=none export:size=2048 export:metadata=strip \
             export:metadata=no-gps export:metadata=keep export:folder=/tmp/out export:name={name}-{n} \
             export:after=reveal export:after=none export:border=2.5 export:border=none \
             export:border-color=black export:border-color=white export:border-color=gray \
             export:border-color=#1a2b3c export:dpi=240 export:copyright=©Dan \
             export:copyright= export:start wait-export export:keep export:stop-and-quit",
        )
        .unwrap();
        let edit = |e| Step::Export(ExportStep::Edit(vec![e]));
        assert_eq!(
            steps,
            [
                Step::Export(ExportStep::Open),
                edit(FormEdit::Kind(ExportKind::Png)),
                edit(FormEdit::Kind(ExportKind::Tiff16)),
                edit(FormEdit::Kind(ExportKind::Jpeg)),
                edit(FormEdit::Quality(85)),
                edit(FormEdit::Resize(false)),
                Step::Export(ExportStep::Edit(vec![
                    FormEdit::Resize(true),
                    FormEdit::LongEdge("2048".into())
                ])),
                edit(FormEdit::Metadata(MetadataPolicy::Strip)),
                edit(FormEdit::Metadata(MetadataPolicy::WithoutGps)),
                edit(FormEdit::Metadata(MetadataPolicy::Keep)),
                edit(FormEdit::Folder("/tmp/out".into())),
                edit(FormEdit::Pattern("{name}-{n}".into())),
                edit(FormEdit::After(AfterExport::Reveal)),
                edit(FormEdit::After(AfterExport::Nothing)),
                Step::Export(ExportStep::Edit(vec![
                    FormEdit::Bordered(true),
                    FormEdit::BorderWidth(BorderWidth::new(25).unwrap())
                ])),
                edit(FormEdit::Bordered(false)),
                edit(FormEdit::BorderColor(BorderColor::Black)),
                edit(FormEdit::BorderColor(BorderColor::White)),
                edit(FormEdit::BorderColor(BorderColor::Gray)),
                Step::Export(ExportStep::Edit(vec![
                    FormEdit::BorderColor(BorderColor::Custom),
                    FormEdit::BorderHex("#1a2b3c".into())
                ])),
                edit(FormEdit::Dpi(Dpi::new(240).unwrap())),
                edit(FormEdit::Copyright("©Dan".into())),
                edit(FormEdit::Copyright(String::new())),
                Step::Export(ExportStep::Start),
                Step::WaitExport,
                Step::Export(ExportStep::Keep),
                Step::Export(ExportStep::StopAndQuit),
            ]
        );
    }

    #[test]
    fn parses_crop_steps() {
        let steps = parse(
            "crop:3:2 crop:free crop:swap crop:guides=grid crop:angle=-2.5 \
             crop-drag:br=-800:-600/90 crop-drag:move=10:0/2 crop-drag:rotate=8/60 \
             pan:left=-300:40/90 toggle:sync",
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                Step::Crop(CropEdit::Preset(Preset::Ratio(3, 2))),
                Step::Crop(CropEdit::Preset(Preset::Free)),
                Step::Crop(CropEdit::Swap),
                Step::Crop(CropEdit::Guides(Guides::Grid)),
                Step::Crop(CropEdit::Angle(-2.5)),
                Step::CropDrag {
                    grip: CropGrip::Pull(Grip::Handle(Handle::BottomRight), -800.0, -600.0),
                    frames: 90
                },
                Step::CropDrag {
                    grip: CropGrip::Pull(Grip::Move, 10.0, 0.0),
                    frames: 2
                },
                Step::CropDrag {
                    grip: CropGrip::Turn(8.0),
                    frames: 60
                },
                Step::Pan {
                    pane: Pane::Left,
                    by: (-300.0, 40.0),
                    frames: 90
                },
                Step::Toggle(Toggle::Sync),
            ]
        );
        for bad in [
            "crop:2:1",
            "crop:guides=dense",
            "crop:angle=steep",
            "crop-drag:corner=1:1/3",
            "crop-drag:br=1/3",
            "crop-drag:rotate=8",
            "pan:middle=1:1/3",
            "pan:left=1/3",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_preset_steps() {
        assert_eq!(
            parse("preset:new preset:name=Warm_film preset:confirm preset:apply=Warm_film export:preset=A_b export:preset=none")
                .unwrap(),
            [
                Step::Preset(Some(PresetEdit::New)),
                Step::Preset(Some(PresetEdit::Name("Warm film".into()))),
                Step::Preset(None),
                Step::Preset(Some(PresetEdit::Apply("Warm film".into()))),
                Step::Export(ExportStep::Preset(Some("A b".into()))),
                Step::Export(ExportStep::Preset(None)),
            ]
        );
    }

    #[test]
    fn parses_spot_steps() {
        assert_eq!(
            parse("spot:open spot:size=2.5 spot:circles=off spot:remove=1 spot:close spot-drag:0.1:0.2=0.3:0.4/9")
                .unwrap(),
            [
                Step::Spot(SpotEdit::Panel(true)),
                Step::Spot(SpotEdit::Size(0.025)),
                Step::Spot(SpotEdit::Circles(false)),
                Step::Spot(SpotEdit::Remove(1)),
                Step::Spot(SpotEdit::Panel(false)),
                Step::ToolDrag {
                    word: "spot-drag",
                    from: (0.1, 0.2),
                    to: (0.3, 0.4),
                    frames: 9,
                },
            ]
        );
    }

    #[test]
    fn parses_mask_steps() {
        assert_eq!(
            parse("mask:open mask:add=radial mask:add=sky mask:invert=2 mask:show=off mask:close edit:masks.0.exposure=-1 mask-drag:0.1:0.2=0.3:0.4/30")
                .unwrap(),
            [
                Step::Mask(MaskEdit::Panel(true)),
                Step::Mask(MaskEdit::Add(Kind::Radial)),
                Step::Mask(MaskEdit::Add(Kind::Area(AreaKind::Sky))),
                Step::Mask(MaskEdit::Invert(2)),
                Step::Mask(MaskEdit::Show(false)),
                Step::Mask(MaskEdit::Panel(false)),
                Step::Edit(Knob::Mask(0, MaskPart::Exposure), -1.0),
                Step::ToolDrag {
                    word: "mask-drag",
                    from: (0.1, 0.2),
                    to: (0.3, 0.4),
                    frames: 30
                },
            ]
        );
        for bad in [
            "spot:add",
            "preset:open",
            "spot:size=big",
            "spot-drag:0.1:0.2/3",
            "mask:add=lasso",
            "mask:select",
            "mask:show=maybe",
            "mask:open=1",
            "mask-drag:0.1:0.2=0.3:0.4",
            "edit:masks.16.exposure=1",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_keyword_steps() {
        assert_eq!(
            parse("panel:keywords panel:info keyword:Animals_>_Dog keyword-type:an keyword-filter:Places|Rome key:alt+cmd+v").unwrap(),
            [
                Step::Panel(Panel::Keywords),
                Step::Panel(Panel::Info),
                Step::Keyword(KeywordStep::Add("Animals > Dog".into())),
                Step::Keyword(KeywordStep::Type("an".into())),
                Step::Keyword(KeywordStep::Filter(
                    KeywordPath::parse("Places > Rome").unwrap()
                )),
                Step::Key(KeySpec::Char('v'), Mods::ALT_COMMAND),
            ]
        );
    }

    #[test]
    fn parses_editor_and_text_steps() {
        assert_eq!(
            parse(
                "curve-channel:red curve:0.25:0.25=0.25:0.4 curve-remove:0.25:0.4 wb-auto \
                 pick:wb pick:hsl click-image:0.5:0.25 type-search:DSC_0 \
                 type-folder:~/My_Photos add-folder scan-warnings"
            )
            .unwrap(),
            [
                Step::Curve(CurveStep::Channel(Channel::Red)),
                Step::Curve(CurveStep::Drag([0.25, 0.25], [0.25, 0.4])),
                Step::Curve(CurveStep::Remove([0.25, 0.4])),
                Step::AutoWhite,
                Step::Pick(Picker::WhiteBalance),
                Step::Pick(Picker::HslBand),
                Step::ClickImage(0.5, 0.25),
                Step::Type(TextField::Search, "DSC_0".into()),
                Step::Type(TextField::AddFolder, "~/My_Photos".into()),
                Step::Submit(TextField::AddFolder),
                Step::ScanWarnings,
            ]
        );
        for bad in [
            "curve-channel:alpha",
            "curve:0.5",
            "curve:0.5:0.5=0.5",
            "curve-remove:0.5",
            "pick:lasso",
            "click-image:0.5",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn key_plus_and_minus_parse() {
        assert_eq!(
            parse("key:cmd+= key:cmd+-").unwrap(),
            [
                Step::Key(KeySpec::Char('='), Mods::COMMAND),
                Step::Key(KeySpec::Char('-'), Mods::COMMAND)
            ]
        );
    }

    #[test]
    fn scripts_reject_invalid_numbers_before_any_edit_runs() {
        for bad in [
            "click:-1",
            "menu:0.5",
            "open:NaN",
            "wait:inf",
            "wait:-5",
            "edit:tone.exposure=NaN",
            "drag:tone.exposure=0..1/1.5",
            "drag:tone.exposure=-3e38..3e38/30",
            "drag:tone.exposure=0..1/4294967295",
            "pan:left=1:1/4294967295",
            "crop-drag:move=1:1/4294967295",
            "spot-drag:0:0=1:1/4294967295",
            "mask-drag:0:0=1:1/4294967295",
            "scroll:1e100",
            "crop:angle=NaN",
            "spot:size=-inf",
            "zoom:inf",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_drag_without_drafts_does_not_report_an_earlier_render_as_its_result() {
        let started = Instant::now();
        let ms = Duration::from_millis;
        let mut log = DragLog {
            sent: 2,
            started,
            released: None,
            seen: 1,
            drafts: Vec::new(),
            full: None,
        };
        let released = started + ms(10);
        log.record(started + ms(4), ms(3), Quality::Full);
        log.released = Some(released);
        let report = drag_report(&mut log, Knob::Exposure, 2, released);
        assert!(report.contains("0 frames shown (0.0 fps)"), "{report}");
        assert!(report.contains("no drafts"), "{report}");
        assert!(report.contains("no full render"), "{report}");
        assert!(!report.contains("NaN"));

        log.released = None;
        log.record(started + ms(5), ms(2), Quality::Draft);
        log.record(released, ms(2), Quality::Draft);
        log.released = Some(released);
        log.record(released, ms(9), Quality::Draft);
        log.record(started + ms(25), ms(7), Quality::Full);
        let report = drag_report(&mut log, Knob::Exposure, 2, released);
        assert!(report.contains("2 frames shown (200.0 fps)"), "{report}");
        assert!(
            report.contains("mean 2.0 p50 2.0 p95 2.0 max 2.0"),
            "{report}"
        );
        assert!(report.contains("7.0 ms, on screen 15 ms after release"));
    }

    #[test]
    fn a_pan_measures_only_changed_frames_while_the_pointer_moves() {
        let now = Instant::now();
        let ms = Duration::from_millis;
        let mut log = StageDragLog {
            path: vec![(0.0, 0.0), (1.0, 1.0)],
            seen: vec![(1, ms(9)), (1, ms(9))],
            ..Default::default()
        };
        log.record(vec![(2, ms(8)), (2, ms(8))]);
        log.ticks.push(now);
        log.record(vec![(2, ms(8)), (3, ms(2))]);
        log.ticks.push(now + ms(10));
        log.released = log.ticks.last().copied();
        log.record(vec![(3, ms(19)), (4, ms(21))]);
        let report = stage_report(&log, "pan");
        assert!(report.contains("1 move over 10 ms"), "{report}");
        assert!(report.contains("1 render shown"), "{report}");
        assert!(report.contains("(0.0 fps a side)"), "{report}");
        assert!(report.contains("render ms mean 2.0 max 2.0"), "{report}");
        log.released = None;
        log.record(vec![(4, ms(6)), (5, ms(4))]);
        log.ticks.push(now + ms(20));
        let report = stage_report(&log, "pan");
        assert!(report.contains("3 renders shown"), "{report}");
        assert!(report.contains("(50.0 fps a side)"), "{report}");
        assert!(report.contains("render ms mean 4.0 max 6.0"), "{report}");
        assert_eq!(frames_per_second(1, 0.0), 0.0);
    }

    #[test]
    fn an_unanswered_screenshot_times_out_without_playing_the_next_edit() {
        let (app, _) = App::new(Default::default(), vec![], iced::Size::new(640.0, 400.0));
        for steps in ["shot:middle.png key:5", ""] {
            let mut script = Script::new(parse(steps).unwrap(), "final.png".into());
            let now = Instant::now();
            let mut tick = |at| script.tick(&app, at, Duration::ZERO);
            assert!(matches!(tick(now).as_slice(), [Op::Screenshot(_)]));
            assert!(tick(now + TIMEOUT).is_empty());
            assert!(matches!(
                tick(now + TIMEOUT + Duration::from_secs(1)).as_slice(),
                [Op::Fail(_)]
            ));
        }
    }

    #[test]
    fn rejects_unknown_steps() {
        for bad in [
            "jump",
            "key:Nope",
            "key:meta+3",
            "panel:exif",
            "keyword-filter:a,b",
            "keyword-filter:_",
            "scroll:far",
            "shot:",
            "wait:soon",
            "edit:tone.exposure",
            "edit:tone.nope=1",
            "drag:tone.exposure=0..1",
            "toggle:sideways",
            "zoom:lots",
            "expand:nowhere",
            "section:nowhere",
            "export",
            "export:go",
            "export:format=gif",
            "export:quality=high",
            "export:size=big",
            "export:metadata=some",
            "export:after=later",
            "export:border=11",
            "export:border=wide",
            "export:dpi=0",
            "export:dpi=70000",
            "export:dpi=high",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
