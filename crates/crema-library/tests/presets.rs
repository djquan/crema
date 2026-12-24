//! Presets in the settings file: what is saved comes back, and what this version cannot read
//! is never lost.

mod common;

use std::fs;

use common::TempDir;
use crema_core::{CurvePoint, EditParams, Spot};
use crema_library::{Config, Preset, PresetError, PresetSections, Presets};

fn sections(names: &[&str]) -> PresetSections {
    let mut on = [false; EditParams::MODULE_KEYS.len()];
    for name in names {
        let at = EditParams::MODULE_KEYS.iter().position(|key| key == name);
        on[at.expect("a module")] = true;
    }
    on
}

fn look(name: &str, exposure: f32) -> Preset {
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = exposure;
    Preset {
        name: name.into(),
        sections: sections(&["tone", "vignette"]),
        edits,
        raw: true,
    }
}

fn names(presets: &Presets) -> Vec<&str> {
    presets.iter().map(|p| p.name.as_str()).collect()
}

/// Settings read from a file holding `text`, and the file.
fn loaded(text: &str) -> (Config, TempDir, std::path::PathBuf) {
    let dir = TempDir::new("presets");
    let path = dir.path().join("config.toml");
    fs::write(&path, text).unwrap();
    let read = Config::load(&path);
    assert_eq!(read.notice, None, "nothing was moved aside");
    (read.config, dir, path)
}

fn saved(config: &Config, path: &std::path::Path) -> toml::Table {
    config.save(path).unwrap();
    toml::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn a_preset_comes_back_as_it_was_saved() {
    let dir = TempDir::new("presets");
    let path = dir.path().join("config.toml");
    let mut config = Config::default();
    config.presets.save(look("Warm film", 0.7)).unwrap();
    config.presets.save(look("Faded", -0.3)).unwrap();
    config.save(&path).unwrap();
    let read = Config::load(&path);
    assert_eq!(read.notice, None);
    assert_eq!(read.config.presets, config.presets);
    assert_eq!(
        read.config.presets.get("Warm film"),
        Some(&look("Warm film", 0.7))
    );
}

#[test]
fn a_preset_stores_only_the_sections_it_sets() {
    let mut preset = look("Faded", 0.2);
    preset.edits.curves.enabled = true;
    preset.edits.curves.params.rgb.points =
        vec![CurvePoint { x: 0.0, y: 0.2 }, CurvePoint { x: 1.0, y: 1.0 }];
    let mut presets = Presets::default();
    presets.save(preset).unwrap();
    let kept = presets.get("Faded").unwrap();
    assert_eq!(kept.edits.curves, EditParams::default().curves);
    assert_eq!(kept.edits.tone.params.exposure_ev, 0.2);
}

#[test]
fn settings_without_presets_say_nothing_of_them() {
    let dir = TempDir::new("presets");
    let table = saved(&Config::default(), &dir.path().join("config.toml"));
    assert!(!table.contains_key("presets"));
}

#[test]
fn saving_under_a_name_in_use_replaces_that_preset_in_its_place() {
    let mut presets = Presets::default();
    presets.save(look("A", 0.1)).unwrap();
    presets.save(look("B", 0.2)).unwrap();
    presets.save(look("  A ", 0.9)).unwrap();
    assert_eq!(names(&presets), ["A", "B"]);
    assert_eq!(presets.get("A").unwrap().edits.tone.params.exposure_ev, 0.9);
}

#[test]
fn a_preset_needs_a_name_and_a_section() {
    let mut presets = Presets::default();
    assert_eq!(presets.save(look("  ", 0.1)), Err(PresetError::NoName));
    let nothing = Preset {
        sections: sections(&[]),
        ..look("A", 0.1)
    };
    assert_eq!(presets.save(nothing), Err(PresetError::NoSections));
    assert!(presets.is_empty());
}

#[test]
fn renaming_keeps_the_look_and_refuses_a_name_in_use() {
    let mut presets = Presets::default();
    presets.save(look("A", 0.1)).unwrap();
    presets.save(look("B", 0.2)).unwrap();
    assert_eq!(presets.rename("A", "B"), Err(PresetError::Taken));
    assert_eq!(presets.rename("A", " "), Err(PresetError::NoName));
    presets.rename("A", "A").unwrap();
    presets.rename("A", " C ").unwrap();
    assert_eq!(names(&presets), ["C", "B"]);
    assert_eq!(presets.get("C"), Some(&look("C", 0.1)));
    presets.remove("C");
    assert_eq!(names(&presets), ["B"]);
}

#[test]
fn presets_this_version_cannot_read_survive_every_change_to_the_others() {
    let text = r#"
[[presets]]
name = "From next year"
sections = ["tone", "glow"]
raw = true
[presets.edits.glow]
enabled = true

[[presets]]
name = "Mine"
sections = ["tone"]
raw = false
[presets.edits.tone]
enabled = true

[[presets]]
name = "Hidden module"
sections = ["tone"]
raw = true
[presets.edits.glow]
enabled = true

[[presets]]
name = "New setting"
sections = ["tone"]
raw = true
[presets.edits.tone]
enabled = true
[presets.edits.tone.params]
contrast = 0.2
haze = 0.4

[[presets]]
name = "New setting in a list"
sections = ["masks"]
raw = true
[presets.edits.masks]
enabled = true
[[presets.edits.masks.params.list]]
glow = 0.4
shape = { kind = "brush" }

[[presets]]
name = "New setting of its own"
sections = ["tone"]
raw = true
strength = 0.5

[[presets]]
name = 7

[[presets]]
name = "Broken"
sections = ["tone"]
raw = true
[presets.edits]
tone = "loud"
"#;
    let (mut config, _dir, path) = loaded(text);
    let before: toml::Table = toml::from_str(text).unwrap();
    assert_eq!(names(&config.presets), ["Mine"]);
    assert_eq!(config.presets.unreadable(), 7);
    let taken = config.presets.save(look("From next year", 0.1));
    assert_eq!(taken, Err(PresetError::Taken));
    config.presets.remove("Broken");
    config.presets.rename("Mine", "Ours").unwrap();
    config.presets.save(look("New", 0.4)).unwrap();
    config.presets.remove("Ours");

    let after = saved(&config, &path);
    let list = |table: &toml::Table| table["presets"].as_array().unwrap().clone();
    let (before, after) = (list(&before), list(&after));
    assert_eq!(after.len(), 8);
    for at in [0, 2, 3, 4, 5, 6, 7] {
        let now = if at == 0 { 0 } else { at - 1 };
        assert_eq!(after[now], before[at]);
    }
}

#[test]
fn a_preset_with_every_section_and_a_spot_without_a_source_is_read_back() {
    let mut full = look("Everything", 0.3);
    full.sections = [true; EditParams::MODULE_KEYS.len()];
    full.edits.spots.params.list = [None, Some([0.3, 0.4])]
        .map(|from| Spot {
            at: [0.1, 0.2],
            from,
            radius: 0.01,
        })
        .to_vec();
    let (mut config, _dir, path) = loaded("");
    config.presets.save(full.clone()).unwrap();
    saved(&config, &path);
    let read = Config::load(&path).config;
    assert_eq!(read.presets.get("Everything"), Some(&full));
}

#[test]
fn presets_that_are_no_list_are_kept_and_nothing_is_added() {
    let (mut config, _dir, path) = loaded("[presets]\nversion = 2\n");
    assert_eq!(config.presets.unreadable(), 1);
    let refused = config.presets.save(look("New", 0.4));
    assert_eq!(refused, Err(PresetError::Foreign));
    assert_eq!(
        saved(&config, &path)["presets"]["version"].as_integer(),
        Some(2)
    );
}
