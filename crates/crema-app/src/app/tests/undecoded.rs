//! A HEIC, which Crema lists but does not decode: ratings, flags, and keywords work, while
//! edits, paste, and export refuse it up front and say why, writing nothing.

use super::*;

const HEIC: &str = "IMG_3324.HEIC";
const JPEG: &str = "IMG_4002.JPG";

fn edits_on_disk(h: &Harness, name: &str) -> Option<String> {
    let sidecar = h.app.library.asset(h.id(name)).unwrap().sidecar_path();
    let text = fs::read_to_string(sidecar).ok()?;
    text.contains("crema:Edits").then_some(text)
}

#[test]
fn a_heic_in_the_viewer_takes_no_edits() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(HEIC)));
    h.load();
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("]");
    h.key("cmd+z");
    assert!(
        h.writes.is_empty(),
        "no edit is written for a file Crema cannot decode"
    );
    assert_eq!(h.meta(HEIC).edits, EditParams::default());
    h.key("3");
    assert_eq!(h.writes.len(), 1, "rating still works");
    h.flush_writes();
    assert_eq!(edits_on_disk(&h, HEIC), None);
}

#[test]
fn paste_skips_a_heic_and_says_so() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Exposure, 0.7));
    h.key("shift+cmd+c");
    h.key("Escape");
    h.flush_writes();
    h.send(Message::CellPressed(h.id(HEIC)));
    h.send(Message::Modifiers(Mods::COMMAND));
    h.send(Message::CellPressed(h.id("DSC00294.ARW")));
    h.send(Message::Modifiers(Mods::NONE));
    h.key("shift+cmd+v");
    let written: Vec<String> = h
        .writes
        .iter()
        .map(|w| match w {
            Effect::Write { id, .. } => name(&h.app, *id),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(written, ["DSC00294.ARW"]);
    assert_eq!(h.meta(HEIC).edits, EditParams::default());
    let notice = h.app.notice_words().unwrap_or_default().to_owned();
    assert!(
        notice.starts_with("Edits not pasted onto 1 HEIC"),
        "{notice}"
    );
    h.flush_writes();
    assert_eq!(edits_on_disk(&h, HEIC), None);
}

#[test]
fn export_leaves_out_a_heic_before_it_starts() {
    let mut h = Harness::fixtures();
    h.send(Message::CellPressed(h.id(HEIC)));
    h.key("cmd+e");
    assert_eq!(h.app.dialog, None, "nothing to export");
    let notice = h.app.notice_words().unwrap_or_default().to_owned();
    assert!(
        notice.starts_with("Nothing to export: Crema does not decode HEIC"),
        "{notice}"
    );

    h.send(Message::Modifiers(Mods::COMMAND));
    h.send(Message::CellPressed(h.id(JPEG)));
    h.send(Message::Modifiers(Mods::NONE));
    h.key("cmd+e");
    let sheet = h.app.export_sheet().expect("the JPEG exports");
    assert_eq!(sheet.ids, [h.id(JPEG)]);
    assert_eq!(sheet.skipped, 1);
}
