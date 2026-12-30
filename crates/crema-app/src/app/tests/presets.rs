//! Presets through `update`: saving a look, putting it onto pictures, and exporting with it,
//! against real sidecars and a real settings file.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use crema_core::Module;
use crema_io::xmp;
use crema_library::Config;

use super::*;
use crate::keymap::Scope;

const RAW: &str = "P8020007.ORF";
const RAW2: &str = "DSC00294.ARW";
const JPEG: &str = "IMG_4002.JPG";

fn preset(h: &mut Harness, edit: PresetEdit) {
    h.send(Message::Preset(edit));
}

fn open(h: &mut Harness) {
    h.key("shift+cmd+p");
    assert_eq!(h.app.preset_sheet(), Some(&PresetSheet::List));
}

fn select(h: &mut Harness, names: &[&str]) {
    h.send(Message::CellPressed(h.id(names[0])));
    for name in &names[1..] {
        h.send(Message::Modifiers(Mods::COMMAND));
        h.send(Message::CellPressed(h.id(name)));
        h.send(Message::Modifiers(Mods::NONE));
    }
}

fn names(h: &Harness) -> Vec<String> {
    h.app
        .config
        .presets
        .iter()
        .map(|p| p.name.clone())
        .collect()
}

/// Gives the photo an exposure, a white balance, a crop, and nothing else.
fn edit(h: &mut Harness, name: &str) {
    h.view(name);
    h.send(Message::SetKnob(Knob::Exposure, 0.75));
    h.send(Message::SetKnob(Knob::Tint, 12.0));
    h.send(Message::SlideReleased);
    h.key("]");
    h.key("Escape");
}

fn save(h: &mut Harness, name: &str) {
    open(h);
    preset(h, PresetEdit::New);
    preset(h, PresetEdit::Name(name.into()));
    h.key("Enter");
    assert_eq!(h.app.preset_sheet(), Some(&PresetSheet::List));
}

fn error(h: &Harness) -> Option<String> {
    match h.app.preset_sheet() {
        Some(PresetSheet::Save { error, .. } | PresetSheet::Rename { error, .. }) => error.clone(),
        _ => None,
    }
}

#[test]
fn a_look_saved_from_one_picture_goes_onto_a_selection_and_undo_takes_it_back() {
    let mut h = Harness::fixtures();
    edit(&mut h, RAW);
    save(&mut h, "Warm film");
    h.key("Escape");
    assert_eq!(h.app.scope(), Scope::Grid);
    let look = h.meta(RAW).edits.clone();
    let before = [RAW2, JPEG].map(|name| h.meta(name).edits.clone());

    select(&mut h, &[RAW2, JPEG]);
    open(&mut h);
    preset(&mut h, PresetEdit::Apply("Warm film".into()));
    assert_eq!(h.app.dialog, None);
    let words = h.app.notice_words().unwrap();
    assert!(
        words.contains("“Warm film” applied to 2 pictures"),
        "{words}"
    );
    assert!(
        words.contains("came from a RAW, so it is left alone on 1 picture"),
        "{words}"
    );
    let raw = h.meta(RAW2).edits.clone();
    assert_eq!(raw.tone, look.tone);
    assert_eq!(raw.white_balance, look.white_balance);
    assert_eq!(raw.geometry, before[0].geometry, "the crop stays its own");
    let jpeg = h.meta(JPEG).edits.clone();
    assert_eq!(jpeg.tone, look.tone);
    assert_eq!(jpeg.white_balance, before[1].white_balance);

    h.key("cmd+z");
    for (name, before) in [RAW2, JPEG].into_iter().zip(before) {
        assert_eq!(h.meta(name).edits, before);
    }
}

#[test]
fn a_preset_changes_only_its_sections() {
    let mut h = Harness::fixtures();
    edit(&mut h, RAW);
    open(&mut h);
    preset(&mut h, PresetEdit::New);
    let Some(PresetSheet::Save { sections, .. }) = h.app.preset_sheet() else {
        panic!("naming the preset");
    };
    let on = |s: Section| sections[s as usize];
    assert!(on(Section::Tone) && on(Section::WhiteBalance));
    assert!(!on(Section::Crop), "a crop is each picture's own");
    assert!(!on(Section::Vignette), "it is off in the picture");
    preset(&mut h, PresetEdit::Section(Section::WhiteBalance));
    preset(&mut h, PresetEdit::Section(Section::Vignette));
    preset(&mut h, PresetEdit::Name("Bright, no vignette".into()));
    h.key("Enter");
    h.key("Escape");

    h.view(RAW2);
    h.send(Message::SetKnob(Knob::Amount, -0.5));
    h.send(Message::SetKnob(Knob::Clarity, 0.4));
    h.send(Message::SlideReleased);
    let before = h.viewer().history().current().clone();
    open(&mut h);
    preset(&mut h, PresetEdit::Apply("Bright, no vignette".into()));
    let after = h.viewer().history().current().clone();
    assert_eq!(after.tone.params.exposure_ev, 0.75);
    assert_eq!(after.vignette, Module::default());
    assert_eq!(after.detail, before.detail);
    assert_eq!(after.white_balance, before.white_balance);
    h.key("cmd+z");
    assert_eq!(*h.viewer().history().current(), before, "one step to undo");
}

#[test]
fn presets_are_in_the_settings_file_at_the_next_start() {
    let mut h = Harness::fixtures();
    edit(&mut h, RAW);
    save(&mut h, "Kept");
    let config = h.saved.last().expect("the settings were saved");
    let dir = TempDir::new("preset-config");
    let path = dir.path().join("config.toml");
    config.save(&path).unwrap();
    let read = Config::load(&path);
    assert_eq!(read.notice, None);
    let kept = read.config.presets.get("Kept").expect("it was saved");
    assert_eq!(kept.edits.tone, h.meta(RAW).edits.tone);
    assert!(kept.raw);
}

#[test]
fn a_name_in_use_is_replaced_when_saving_and_refused_when_renaming() {
    let mut h = Harness::fixtures();
    edit(&mut h, RAW);
    save(&mut h, "A");
    preset(&mut h, PresetEdit::New);
    h.key("Enter");
    assert_eq!(error(&h).as_deref(), Some("Enter a name"));
    preset(&mut h, PresetEdit::Name("B".into()));
    assert_eq!(error(&h), None, "typing clears it");
    h.key("Enter");
    preset(&mut h, PresetEdit::Rename("B".into()));
    preset(&mut h, PresetEdit::Name("A".into()));
    h.key("Enter");
    assert!(error(&h).unwrap().contains("Another preset"));
    preset(&mut h, PresetEdit::Name("C".into()));
    h.key("Enter");
    assert_eq!(names(&h), ["A", "C"]);
    h.key("Escape");
    save(&mut h, "A");
    assert_eq!(names(&h), ["A", "C"]);
}

#[test]
fn deleting_asks_first_and_escape_goes_back_a_step() {
    let mut h = Harness::fixtures();
    edit(&mut h, RAW);
    save(&mut h, "A");
    preset(&mut h, PresetEdit::Delete("A".into()));
    h.key("Escape");
    assert_eq!(names(&h), ["A"]);
    preset(&mut h, PresetEdit::Delete("A".into()));
    h.key("Enter");
    assert!(names(&h).is_empty());
    assert_eq!(h.app.preset_sheet(), Some(&PresetSheet::List));
    h.key("Enter");
    assert_eq!(
        h.app.preset_sheet(),
        Some(&PresetSheet::List),
        "Enter chooses nothing here"
    );
    h.key("Escape");
    assert_eq!(h.app.dialog, None);
    assert!(
        h.meta(RAW).edits.tone.enabled,
        "the picture keeps its edits"
    );
}

#[test]
fn a_picture_with_no_edits_saves_only_what_is_ticked() {
    let mut h = Harness::fixtures();
    select(&mut h, &[JPEG]);
    open(&mut h);
    preset(&mut h, PresetEdit::New);
    preset(&mut h, PresetEdit::Name("Plain".into()));
    h.key("Enter");
    assert!(error(&h).unwrap().contains("at least one section"));
    preset(&mut h, PresetEdit::Section(Section::Tone));
    h.key("Enter");
    assert_eq!(names(&h), ["Plain"]);
}

#[test]
fn a_picture_whose_edits_are_locked_is_left_alone_in_words() {
    let mut h = Harness::fixtures();
    edit(&mut h, RAW);
    save(&mut h, "A");
    h.key("Escape");
    h.flush_writes();
    let sidecar = h.app.library.asset(h.id(RAW)).unwrap().sidecar_path();
    let text = fs::read_to_string(&sidecar).unwrap();
    fs::write(&sidecar, text.replace("exposure_ev = ", "exposure_ev = x")).unwrap();
    h.send(Message::WindowFocused);
    assert!(h.app.saves().edits_locked(h.id(RAW)).is_some());
    let stored = fs::read_to_string(&sidecar).unwrap();
    select(&mut h, &[RAW, RAW2]);
    open(&mut h);
    preset(&mut h, PresetEdit::Apply("A".into()));
    let words = h.app.notice_words().unwrap();
    assert!(words.contains("“A” not applied to 1 picture"), "{words}");
    assert!(words.contains("“A” applied to 1 picture"), "{words}");
    h.flush_writes();
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), stored);
}

fn brightness(path: &Path) -> f64 {
    let picture = crema_io::decode(path).unwrap();
    let pixels = &picture.image.pixels;
    let sum: f64 = pixels.iter().flatten().map(|v| f64::from(*v)).sum();
    sum / pixels.len() as f64
}

/// Three photos drawn here, for what has to be tested without the private ones too.
fn drawn() -> Harness {
    let dir = TempDir::new("drawn");
    for name in ["a.png", "b.png", "c.png"] {
        image::RgbImage::from_fn(90, 60, |x, y| image::Rgb([60 + x as u8, 60 + y as u8, 90]))
            .save(dir.path().join(name))
            .unwrap();
    }
    Harness::open(dir)
}

#[test]
fn a_preset_goes_onto_drawn_photos_and_one_undo_takes_it_off_them() {
    let mut h = drawn();
    edit(&mut h, "a.png");
    save(&mut h, "Bright");
    h.key("Escape");
    let look = h.meta("a.png").edits.clone();
    select(&mut h, &["b.png", "c.png"]);
    open(&mut h);
    preset(&mut h, PresetEdit::Apply("Bright".into()));
    h.flush_writes();
    for name in ["b.png", "c.png"] {
        let saved = xmp::read(h.app.library.asset(h.id(name)).unwrap()).unwrap();
        let edits = saved.edits.unwrap();
        assert_eq!(edits.tone, look.tone);
        assert_eq!(edits.white_balance, look.white_balance);
        assert_eq!(edits.geometry, Module::default(), "no crop");
    }
    h.key("cmd+z");
    for name in ["b.png", "c.png"] {
        assert_eq!(h.meta(name).edits, EditParams::default());
    }
}

#[test]
fn an_export_can_carry_a_preset_that_no_sidecar_gets() {
    let mut h = drawn();
    edit(&mut h, "a.png");
    save(&mut h, "Bright");
    h.key("Escape");
    h.flush_writes();
    select(&mut h, &["b.png"]);
    let before = h.meta("b.png").edits.clone();
    let out = TempDir::new("preset-export");
    let mut written: Vec<PathBuf> = Vec::new();
    for (name, choice) in [("plain", None), ("bright", Some("Bright".to_owned()))] {
        h.key("cmd+e");
        assert_eq!(h.app.export_sheet().unwrap().preset, None, "never kept");
        h.send(Message::ExportPreset(choice));
        let folder = out.path().display().to_string();
        h.send(Message::ExportForm(FormEdit::Folder(folder)));
        h.send(Message::ExportForm(FormEdit::Pattern(name.into())));
        h.key("Enter");
        let (batch, items, settings) = h.exports.pop().expect("it started");
        crema_library::export_batch(&items, &settings, &AtomicBool::new(false), |_, result| {
            written.push(result.expect("the file is written"));
        });
        h.send(Message::ExportDone {
            batch,
            cancelled: false,
        });
        h.key("Escape");
    }
    assert!(brightness(&written[1]) > brightness(&written[0]) * 1.2);
    assert_eq!(h.meta("b.png").edits, before);
    h.flush_writes();
    let asset = h.app.library.asset(h.id("b.png")).unwrap();
    assert!(!asset.sidecar_path().exists());
}

#[test]
fn an_unreadable_photo_cannot_supply_the_settings_for_a_new_preset() {
    use super::screen::Screen;
    let h = Harness::generated(&["a.jpg"]);
    fs::write(h.path("a.jpg.xmp"), saving::NEWER_EDITS).unwrap();
    let mut h = Harness::open(h.dir);
    h.click(0, Mods::NONE);
    open(&mut h);
    preset(&mut h, PresetEdit::New);
    assert_eq!(h.app.preset_sheet(), Some(&PresetSheet::List));
    let mut screen = Screen::new(h.app);
    assert!(
        screen
            .texts()
            .iter()
            .any(|s| s.contains("a.jpg") && s.contains("newer Crema"))
    );
    assert!(screen.click("Save Current Edits…").is_empty());
    assert!(screen.into_app().config.presets.iter().next().is_none());
}
