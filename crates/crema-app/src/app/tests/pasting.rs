//! Paste Special and Paste Most Recent Edit through `update`.

use super::*;

const RAW: &str = "DSC00294.ARW";
const JPEG: &str = "IMG_4002.JPG";
const DNG: &str = "IMG_4095.DNG";

fn select(h: &mut Harness, names: &[&str]) {
    h.send(Message::CellPressed(h.id(names[0])));
    for name in &names[1..] {
        h.send(Message::Modifiers(Mods::COMMAND));
        h.send(Message::CellPressed(h.id(name)));
        h.send(Message::Modifiers(Mods::NONE));
    }
}

/// Edits `name` in the viewer: a warm White Balance and +1 exposure, then back to the grid.
fn edit_warm(h: &mut Harness, name: &str) {
    h.view(name);
    h.send(Message::SetKnob(Knob::Temperature, 3000.0));
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("Escape");
}

#[test]
fn paste_special_leaves_white_balance_out_from_a_raw_onto_a_jpeg() {
    let mut h = Harness::fixtures();
    edit_warm(&mut h, RAW);
    h.key("shift+cmd+c");
    let copied = h.meta(RAW).edits.clone();
    assert!(copied.white_balance.enabled && copied.tone.enabled);
    let before = h.meta(JPEG).edits.clone();
    h.writes.clear();

    select(&mut h, &[JPEG, DNG]);
    h.key("alt+shift+cmd+v");
    let sheet = h.app.paste_sheet().expect("Paste Special opens");
    assert!(
        !sheet.sections[Section::WhiteBalance as usize],
        "unchecked for a JPEG target"
    );
    assert!(
        !sheet.sections[Section::Crop as usize],
        "crop stays each picture's"
    );
    assert!(sheet.sections[Section::Tone as usize]);
    assert!(sheet.note.is_some_and(|n| n.contains("RAW")));
    h.key("Enter");
    assert_eq!(h.app.dialog, None);

    for name in [JPEG, DNG] {
        let edits = &h.meta(name).edits;
        assert_eq!(edits.tone, copied.tone, "{name} gets the tone");
        assert_eq!(
            edits.white_balance, before.white_balance,
            "{name} keeps its own WB"
        );
    }
    let written: Vec<String> = h
        .writes
        .iter()
        .map(|w| match w {
            Effect::Write { id, .. } => name(&h.app, *id),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(written.len(), 2, "{written:?}");
}

#[test]
fn paste_special_pastes_what_is_checked_and_cancel_pastes_nothing() {
    let mut h = Harness::fixtures();
    edit_warm(&mut h, RAW);
    h.key("shift+cmd+c");
    let copied = h.meta(RAW).edits.clone();
    h.writes.clear();
    select(&mut h, &[JPEG]);

    h.key("alt+shift+cmd+v");
    h.key("Escape");
    assert_eq!(h.app.dialog, None);
    assert!(h.writes.is_empty(), "Cancel pastes nothing");

    h.key("alt+shift+cmd+v");
    h.send(Message::PasteSection(Section::WhiteBalance));
    h.send(Message::PasteSection(Section::Tone));
    h.key("Enter");
    let edits = &h.meta(JPEG).edits;
    assert_eq!(edits.white_balance, copied.white_balance, "checked by hand");
    assert_eq!(edits.tone, EditParams::default().tone, "unchecked by hand");
}

#[test]
fn paste_special_checks_white_balance_between_pictures_of_one_kind() {
    let mut h = Harness::fixtures();
    edit_warm(&mut h, RAW);
    h.key("shift+cmd+c");
    select(&mut h, &[DNG]);
    h.key("alt+shift+cmd+v");
    let sheet = h.app.paste_sheet().unwrap();
    assert!(sheet.sections[Section::WhiteBalance as usize]);
    assert_eq!(sheet.note, None);
}

#[test]
fn paste_most_recent_edit_needs_no_copy() {
    let mut h = Harness::fixtures();
    h.key("shift+cmd+r");
    assert!(h.writes.is_empty(), "nothing edited yet");
    edit_warm(&mut h, RAW);
    h.flush_writes();
    let source = h.meta(RAW).edits.clone();
    select(&mut h, &[RAW, JPEG, DNG]);
    h.key("shift+cmd+r");
    let written: Vec<String> = h
        .writes
        .iter()
        .map(|w| match w {
            Effect::Write { id, .. } => name(&h.app, *id),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(written, [JPEG, DNG], "the source is not written again");
    for name in [JPEG, DNG] {
        assert_eq!(h.meta(name).edits.tone, source.tone, "{name}");
        assert_eq!(
            h.meta(name).edits.white_balance,
            source.white_balance,
            "{name}"
        );
    }
}

#[test]
fn paste_special_ticks_only_what_the_copy_has_on() {
    let mut h = Harness::fixtures();
    h.view(RAW);
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("Escape");
    h.key("shift+cmd+c");
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Clarity, 0.5));
    h.key("Escape");
    let detail = h.meta(JPEG).edits.detail.clone();
    assert!(detail.enabled);

    select(&mut h, &[JPEG]);
    h.key("alt+shift+cmd+v");
    let sheet = h.app.paste_sheet().expect("Paste Special opens");
    for section in Section::ALL {
        assert_eq!(
            sheet.sections[section as usize],
            section == Section::Tone,
            "{section:?}: Lens is on in every unedited picture, and stays each picture's own"
        );
    }
    assert_eq!(sheet.note, None, "no White Balance to leave out");
    h.key("Enter");
    assert_eq!(h.meta(JPEG).edits.detail, detail, "Detail stays as it was");
    assert!(h.meta(JPEG).edits.tone.enabled);
}

/// Three generated pictures, `a.jpg` with +1 exposure copied from it.
fn exposure_copied() -> Harness {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("shift+cmd+c");
    h.key("Escape");
    h
}

fn exposure(h: &Harness, name: &str) -> f32 {
    h.meta(name).edits.tone.params.exposure_ev
}

#[test]
fn undo_in_the_grid_takes_back_a_whole_paste_and_saves_it() {
    let mut h = exposure_copied();
    h.view("c.jpg");
    h.send(Message::SetKnob(Knob::Exposure, -0.5));
    h.key("Escape");
    select(&mut h, &["b.jpg", "c.jpg"]);
    h.key("shift+cmd+v");
    assert_eq!((exposure(&h, "b.jpg"), exposure(&h, "c.jpg")), (1.0, 1.0));
    let words = h.app.notice_words().unwrap();
    assert!(words.starts_with("Edits pasted onto 2 pictures"), "{words}");
    h.flush_writes();

    h.key("cmd+z");
    assert_eq!((exposure(&h, "b.jpg"), exposure(&h, "c.jpg")), (0.0, -0.5));
    assert_eq!(h.app.notice_words(), Some("Paste undone on 2 pictures"));
    h.flush_writes();
    let saved = xmp::read(h.app.library.asset(h.id("c.jpg")).unwrap()).unwrap();
    assert_eq!(saved.edits.unwrap().tone.params.exposure_ev, -0.5);

    h.key("cmd+z");
    assert_eq!(h.app.notice_words(), Some("Nothing to undo"));
}

#[test]
fn undoing_a_paste_leaves_a_picture_edited_since_alone() {
    let mut h = exposure_copied();
    select(&mut h, &["b.jpg", "c.jpg"]);
    h.key("shift+cmd+v");
    h.view("c.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 2.0));
    h.key("Escape");
    h.key("cmd+z");
    assert_eq!((exposure(&h, "b.jpg"), exposure(&h, "c.jpg")), (0.0, 2.0));
    assert_eq!(
        h.app.notice_words(),
        Some("Paste undone on 1 picture; 1 edited since left alone")
    );
}

#[test]
fn undoing_a_paste_edited_since_everywhere_says_nothing_was_undone() {
    let mut h = exposure_copied();
    select(&mut h, &["b.jpg", "c.jpg"]);
    h.key("shift+cmd+v");
    for name in ["b.jpg", "c.jpg"] {
        h.view(name);
        h.send(Message::SetKnob(Knob::Exposure, 2.0));
        h.key("Escape");
    }
    h.key("cmd+z");
    assert_eq!((exposure(&h, "b.jpg"), exposure(&h, "c.jpg")), (2.0, 2.0));
    assert_eq!(
        h.app.notice_words(),
        Some("Nothing to undo; 2 edited since left alone")
    );
}

#[test]
fn a_paste_in_the_viewer_onto_its_picture_alone_keeps_the_earlier_batch_to_undo() {
    let mut h = exposure_copied();
    select(&mut h, &["b.jpg", "c.jpg"]);
    h.key("shift+cmd+v");
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 0.0));
    h.key("shift+cmd+v");
    assert_eq!(exposure(&h, "a.jpg"), 1.0);
    h.key("cmd+z");
    assert_eq!(exposure(&h, "a.jpg"), 0.0, "the viewer undoes its own");
    h.key("Escape");
    h.key("cmd+z");
    assert_eq!((exposure(&h, "b.jpg"), exposure(&h, "c.jpg")), (0.0, 0.0));
}

#[test]
fn redoing_a_paste_keeps_later_viewer_edits_and_restores_the_others_on_disk() {
    let mut h = exposure_copied();
    select(&mut h, &["b.jpg", "c.jpg"]);
    h.key("shift+cmd+v");
    h.key("cmd+z");
    h.flush_writes();
    h.view("c.jpg");
    h.send(Message::SetKnob(Knob::Exposure, -0.5));
    h.key("Escape");
    h.key("shift+cmd+z");
    assert_eq!(
        h.app.notice_words(),
        Some("Paste redone on 1 picture; 1 edited since left alone")
    );
    h.flush_writes();
    for (name, ev) in [("b.jpg", 1.0), ("c.jpg", -0.5)] {
        let asset = h.app.library.asset(h.id(name)).unwrap();
        assert_eq!(
            xmp::read(asset)
                .unwrap()
                .edits
                .unwrap()
                .tone
                .params
                .exposure_ev,
            ev
        );
    }
    h.key("cmd+z");
    assert_eq!((exposure(&h, "b.jpg"), exposure(&h, "c.jpg")), (0.0, -0.5));
}

#[test]
fn an_edit_filter_follows_a_paste_undo_and_redo_even_before_sidecars_land() {
    let mut h = exposure_copied();
    h.send(Message::FilterEdits(EditChoice(Some(false))));
    assert_eq!(h.names(), ["b.jpg", "c.jpg"]);
    h.key("cmd+a");
    h.key("shift+cmd+v");
    assert!(h.names().is_empty());
    h.key("cmd+z");
    assert_eq!(h.names(), ["b.jpg", "c.jpg"]);
    h.key("cmd+y");
    assert!(h.names().is_empty());
    h.flush_writes();
    h.send(Message::FilterEdits(EditChoice(Some(true))));
    assert_eq!(h.names(), ["a.jpg", "b.jpg", "c.jpg"]);
    for name in ["b.jpg", "c.jpg"] {
        let asset = h.app.library.asset(h.id(name)).unwrap();
        assert!(xmp::read(asset).unwrap().edits.unwrap().any_enabled());
    }
}

#[test]
fn repeated_turns_leave_a_batch_paste_in_its_place_in_history() {
    let mut h = exposure_copied();
    select(&mut h, &["b.jpg", "c.jpg"]);
    h.key("shift+cmd+v");
    h.key("]");
    h.key("]");
    for _ in 0..2 {
        h.key("cmd+z");
        assert_eq!(exposure(&h, "b.jpg"), 1.0);
    }
    h.key("cmd+z");
    assert_eq!(exposure(&h, "b.jpg"), 0.0);
    for _ in 0..3 {
        h.key("cmd+y");
    }
    h.flush_writes();
    for name in ["b.jpg", "c.jpg"] {
        let saved = xmp::read(h.app.library.asset(h.id(name)).unwrap())
            .unwrap()
            .edits
            .unwrap();
        assert_eq!(saved.tone.params.exposure_ev, 1.0);
        assert_eq!(saved.geometry.params.rotation, crema_core::Rotation::Deg180);
    }
}

#[test]
fn a_batch_paste_names_the_unreadable_sidecar_and_saves_only_the_other_photo() {
    let mut h = exposure_copied();
    h.flush_writes();
    let path = h.app.library.asset(h.id("b.jpg")).unwrap().sidecar_path();
    fs::write(&path, "<broken>").unwrap();
    h.send(Message::WindowFocused);
    select(&mut h, &["b.jpg", "c.jpg"]);
    h.key("shift+cmd+v");
    let words = h.app.notice_words().unwrap();
    assert!(
        words.contains("Edits not pasted onto 1 picture: b.jpg")
            && words.contains("Edits pasted onto 1 picture"),
        "{words}"
    );
    h.flush_writes();
    assert_eq!(exposure(&h, "b.jpg"), 0.0);
    assert_eq!(exposure(&h, "c.jpg"), 1.0);
    assert_eq!(fs::read_to_string(path).unwrap(), "<broken>");
    assert!(h.app.saves().is_empty());
}

#[test]
fn pasting_identical_settings_keeps_the_current_preview_and_redo_step() {
    let mut h = exposure_copied();
    h.flush_writes();
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 0.5));
    h.key("cmd+z");
    h.render_all();
    h.flush_writes();
    let current = h.viewer().history().current().clone();
    h.key("shift+cmd+v");
    assert!(h.renders.is_empty(), "the visible pixels are still current");
    assert!(h.writes.is_empty());
    assert_eq!(h.viewer().history().current(), &current);
    h.key("cmd+y");
    h.flush_writes();
    assert_eq!(exposure(&h, "a.jpg"), 0.5);
}

#[test]
fn pasting_the_visible_slider_value_leaves_the_drag_in_progress() {
    let mut h = exposure_copied();
    h.flush_writes();
    h.view("a.jpg");
    h.send(Message::Slide(Knob::Exposure, 1.75));
    assert!(h.viewer().drag().is_some());
    h.key("shift+cmd+c");
    h.key("shift+cmd+v");
    assert!(h.viewer().drag().is_some());
    h.send(Message::SlideReleased);
    h.flush_writes();
    let saved = xmp::read(h.app.library.asset(h.id("a.jpg")).unwrap()).unwrap();
    assert_eq!(saved.edits.unwrap().tone.params.exposure_ev, 1.75);
    h.key("cmd+z");
    assert_eq!(exposure(&h, "a.jpg"), 1.0);
}

#[test]
fn pasting_the_saved_value_replaces_a_different_slider_preview_without_a_write() {
    let mut h = exposure_copied();
    h.flush_writes();
    h.view("a.jpg");
    h.send(Message::Slide(Knob::Exposure, 1.75));
    h.key("shift+cmd+v");
    assert!(h.viewer().drag().is_none());
    assert_eq!(h.viewer().history().current().tone.params.exposure_ev, 1.0);
    h.send(Message::SlideReleased);
    assert!(h.writes.is_empty());
    h.key("Escape");
    h.key("cmd+z");
    assert_eq!(h.app.notice_words(), Some("Nothing to undo"));
}

#[test]
fn an_unchanged_pane_and_its_tiles_need_no_new_work_after_a_paste() {
    let mut h = exposure_copied();
    h.flush_writes();
    select(&mut h, &["a.jpg", "b.jpg"]);
    h.key("k");
    h.load();
    h.render_all();
    let (a, b) = (h.id("a.jpg"), h.id("b.jpg"));
    let effects = h.app.update(Message::Action(Action::PasteEdits));
    let mut writes = Vec::new();
    let mut renders = Vec::new();
    for effect in &effects {
        match effect {
            Effect::Write { id, .. } => writes.push(*id),
            Effect::Render(job) => renders.push(job.session),
            Effect::Thumbs { requests, .. } => assert!(requests.iter().all(|r| r.id != a)),
            _ => {}
        }
    }
    assert_eq!(writes, [b]);
    let expected = h.app.sessions_mut().find(|v| v.asset == b).unwrap().session;
    assert_eq!(renders, [expected]);
    h.perform(effects);
    h.render_all();
    h.flush_writes();
    h.key("shift+cmd+v");
    assert!(h.renders.is_empty() && h.writes.is_empty());
    h.key("k");
    h.key("cmd+z");
    assert_eq!((exposure(&h, "a.jpg"), exposure(&h, "b.jpg")), (1.0, 0.0));
}

#[test]
fn a_failed_copy_cannot_paste_defaults_or_leave_an_older_copy_armed() {
    for text in [saving::NEWER_EDITS, "<broken>"] {
        let mut h = exposure_copied();
        h.flush_writes();
        h.view("b.jpg");
        h.send(Message::SetKnob(Knob::Exposure, -0.5));
        h.key("Escape");
        h.flush_writes();
        let target = h.app.library.asset(h.id("b.jpg")).unwrap().sidecar_path();
        let original = fs::read(&target).unwrap();
        let bad = h.app.library.asset(h.id("c.jpg")).unwrap().sidecar_path();
        fs::write(&bad, text).unwrap();
        h.send(Message::WindowFocused);
        select(&mut h, &["c.jpg"]);
        h.key("shift+cmd+c");
        let message = h.app.notice_words().unwrap_or_default();
        assert!(
            message.contains("c.jpg") && message.contains("Could not copy"),
            "{message}"
        );
        select(&mut h, &["b.jpg"]);
        h.key("shift+cmd+v");
        h.key("alt+shift+cmd+v");
        assert!(h.app.paste_sheet().is_none());
        assert_eq!(exposure(&h, "b.jpg"), -0.5);
        assert!(h.writes.is_empty());
        assert_eq!(fs::read(&target).unwrap(), original);
        assert_eq!(fs::read_to_string(&bad).unwrap(), text);

        fs::remove_file(&bad).unwrap();
        h.send(Message::WindowFocused);
        select(&mut h, &["c.jpg"]);
        h.key("shift+cmd+c");
        select(&mut h, &["b.jpg"]);
        h.key("shift+cmd+v");
        h.flush_writes();
        assert!(
            !h.meta("b.jpg").edits.tone.enabled,
            "a verified blank copy can clear tone"
        );
    }
}

#[test]
fn paste_recent_refuses_a_source_that_has_become_unreadable() {
    let mut h = exposure_copied();
    h.flush_writes();
    let source = h.app.library.asset(h.id("a.jpg")).unwrap().sidecar_path();
    fs::write(&source, saving::NEWER_EDITS).unwrap();
    h.send(Message::WindowFocused);
    select(&mut h, &["c.jpg"]);
    h.key("shift+cmd+r");
    let message = h.app.notice_words().unwrap_or_default();
    assert!(
        message.contains("a.jpg") && message.contains("newer Crema"),
        "{message}"
    );
    assert!(h.writes.is_empty());
    assert!(
        !h.app
            .library
            .asset(h.id("c.jpg"))
            .unwrap()
            .sidecar_path()
            .exists()
    );
    assert_eq!(fs::read_to_string(source).unwrap(), saving::NEWER_EDITS);
    h.key("shift+cmd+v");
    h.flush_writes();
    assert_eq!(
        exposure(&h, "c.jpg"),
        1.0,
        "a deliberate copy is a snapshot"
    );
}
