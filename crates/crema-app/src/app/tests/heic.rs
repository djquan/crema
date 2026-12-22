//! A HEIC is a picture like any other: the viewer shows it, and edits, paste, and export reach
//! it and its own sidecar.

use super::*;

const HEIC: &str = "IMG_3324.HEIC";
const JPEG: &str = "IMG_4002.JPG";

fn edits_on_disk(h: &Harness, name: &str) -> Option<String> {
    let sidecar = h.app.library.asset(h.id(name)).unwrap().sidecar_path();
    let text = fs::read_to_string(sidecar).ok()?;
    text.contains("crema:Edits").then_some(text)
}

#[test]
fn a_heic_in_the_viewer_takes_edits_into_its_own_sidecar() {
    let mut h = Harness::fixtures();
    h.view(HEIC);
    assert_eq!(h.app.edit_block(h.viewer()), None);
    h.send(Message::Slide(Knob::Exposure, 1.0));
    h.send(Message::SlideReleased);
    assert_eq!(h.meta(HEIC).edits.tone.params.exposure_ev, 1.0);
    h.key("Escape");
    h.flush_writes();
    assert!(edits_on_disk(&h, HEIC).is_some());
    assert!(h.path("IMG_3324.HEIC.xmp").exists());
}

#[test]
fn paste_reaches_a_heic_with_no_complaint() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::Slide(Knob::Exposure, 0.5));
    h.send(Message::SlideReleased);
    h.key("shift+cmd+c");
    h.key("Escape");
    h.send(Message::CellPressed(h.id(HEIC)));
    h.key("shift+cmd+v");
    assert_eq!(h.meta(HEIC).edits.tone, h.meta(JPEG).edits.tone);
    let said = h.app.notice_words().unwrap();
    assert!(
        said.starts_with("Edits pasted onto 1 picture. Press "),
        "{said}"
    );
}

#[test]
fn a_heic_exports_upright_as_a_jpeg() {
    let mut h = Harness::fixtures();
    let out = h.dir.path().join("out");
    let turned = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/heic/IMG_3139.HEIC");
    fs::copy(turned, h.path(HEIC)).unwrap();
    h.send(Message::CellPressed(h.id(HEIC)));
    h.key("cmd+e");
    h.send(Message::ExportForm(FormEdit::Folder(
        out.display().to_string(),
    )));
    h.key("Enter");
    h.run_exports();
    let written = fs::read_dir(&out).unwrap().next().unwrap().unwrap().path();
    let picture = image::open(&written).unwrap();
    assert_eq!((picture.width(), picture.height()), (3024, 4032));
    let exif = crema_io::read_exif(&written).unwrap();
    assert_eq!(exif.orientation, crema_core::Orientation::Normal);
}
