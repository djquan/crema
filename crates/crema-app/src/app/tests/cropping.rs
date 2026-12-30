//! The crop tool through `update`: one history entry per session, cancel, the lock, and
//! drags on the stage, against real decodes and renders.

use crema_core::{Aspect, Geometry, Rotation};
use crema_pipeline::crop::{Field, Handle, Rect};

use super::*;
use crate::crop::{Guides, Preset};
use crate::keymap::Scope;
use crate::panel::Knob;
use crate::viewer::{Pointer, Quality};

const JPEG: &str = "IMG_4002.JPG";

fn session(h: &Harness) -> &crate::crop::CropSession {
    h.viewer().crop.as_ref().expect("the crop tool is open")
}

fn geometry(h: &Harness) -> Geometry {
    h.viewer().history().current().geometry.params.clone()
}

/// Where canvas point `p` is on the stage, in logical pixels.
fn screen(h: &Harness, p: (f64, f64)) -> (f32, f32) {
    h.viewer()
        .crop_mapping(h.app.viewport(), h.app.scale_factor)
        .unwrap()
        .on_screen(p)
}

/// Presses at canvas point `from`, moves through `to` in `steps`, and lets go, returning
/// the renders asked for along the way.
fn drag(h: &mut Harness, from: (f64, f64), to: (f64, f64), steps: u32) -> Vec<Quality> {
    let start = screen(h, from);
    let end = screen(h, to);
    h.renders.clear();
    h.send(Message::Pointer(Pointer::Pressed(start.0, start.1)));
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        h.send(Message::Pointer(Pointer::Moved(
            start.0 + (end.0 - start.0) * t,
            start.1 + (end.1 - start.1) * t,
        )));
    }
    h.send(Message::Pointer(Pointer::Released));
    h.renders.iter().map(|job| job.quality).collect()
}

fn near(a: Rect, b: Rect, slack: f64) -> bool {
    (a.x - b.x).abs() < slack
        && (a.y - b.y).abs() < slack
        && (a.width - b.width).abs() < slack
        && (a.height - b.height).abs() < slack
}

#[test]
fn a_crop_session_is_one_history_entry_and_one_save() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Exposure, 0.5));
    h.flush_writes();
    let before = h.viewer().history().current().clone();
    h.key("c");
    assert_eq!(h.app.scope(), Scope::Crop);
    h.render_all();
    let canvas = session(&h).canvas();
    assert_eq!(
        h.viewer().full(),
        Some((canvas.bounds().width as u32, canvas.bounds().height as u32)),
        "the stage shows the whole picture"
    );
    let full = session(&h).rect();
    let quality = drag(
        &mut h,
        Handle::BottomRight.point(full),
        (full.right() - 1000.0, full.bottom() - 800.0),
        12,
    );
    assert!(
        quality.is_empty(),
        "a handle drag draws over the picture: {quality:?}"
    );
    h.send(Message::Crop(CropEdit::Preset(Preset::Ratio(1, 1))));
    let r = session(&h).rect();
    let quality = drag(&mut h, r.center(), (r.center().0 - 200.0, r.center().1), 6);
    assert!(quality.is_empty());
    h.key("]");
    h.send(Message::Crop(CropEdit::Guides(Guides::Grid)));
    assert_eq!(
        geometry(&h),
        before.geometry.params,
        "nothing is recorded yet"
    );
    assert!(h.writes.is_empty(), "nor saved");

    h.key("Enter");
    assert_eq!(h.app.scope(), Scope::Viewer);
    assert!(h.viewer().crop.is_none());
    let g = geometry(&h);
    assert_eq!(g.rotation, Rotation::Deg90);
    assert_eq!(
        g.aspect,
        Aspect::Fixed {
            width: 1,
            height: 1
        }
    );
    let shown = h.viewer().full().unwrap();
    assert!(shown.0.abs_diff(shown.1) <= 1, "a square crop: {shown:?}");
    assert_eq!(h.writes.len(), 1, "one save for the whole session");
    assert_eq!(h.meta(JPEG).edits.geometry.params, g);

    h.key("cmd+z");
    assert_eq!(
        h.viewer().history().current(),
        &before,
        "one undo takes the whole session back"
    );
    h.key("shift+cmd+z");
    assert_eq!(geometry(&h), g);
}

#[test]
fn escape_cancels_and_keeps_the_edits_as_they_were() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    let before = h.viewer().history().current().clone();
    h.key("c");
    h.send(Message::Crop(CropEdit::Preset(Preset::Ratio(16, 9))));
    h.key("x");
    h.send(Message::Crop(CropEdit::Angle(7.0)));
    h.key("Escape");
    assert!(h.viewer().crop.is_none());
    assert_eq!(h.app.scope(), Scope::Viewer, "still in the viewer");
    assert_eq!(h.viewer().history().current(), &before);
    assert!(!h.viewer().history().can_undo());
    assert!(h.writes.is_empty());
    h.render_all();
    assert_eq!(
        h.viewer().full(),
        Some((3024, 4032)),
        "the picture as it was"
    );
}

#[test]
fn done_without_a_change_records_nothing() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    h.send(Message::Crop(CropEdit::Guides(Guides::None)));
    h.key("c");
    assert!(h.viewer().crop.is_none(), "C again finishes");
    assert!(!h.viewer().history().can_undo());
    assert!(h.writes.is_empty());
}

#[test]
fn the_lock_holds_through_a_drag_on_the_stage() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    h.send(Message::Crop(CropEdit::Preset(Preset::Ratio(3, 2))));
    let r = session(&h).rect();
    assert!(
        (r.height / r.width - 1.5).abs() < 1e-3,
        "portrait picture, 2:3: {r:?}"
    );
    drag(
        &mut h,
        Handle::Left.point(r),
        (r.x + 600.0, r.center().1 + 300.0),
        8,
    );
    let after = session(&h).rect();
    assert!((after.height / after.width - 1.5).abs() < 1e-3, "{after:?}");
    assert!(
        (after.right() - r.right()).abs() < 1.0,
        "the right edge stays"
    );
    assert!(after.width < r.width - 500.0);
    h.key("Enter");
    let shown = h.viewer().full().unwrap();
    let ratio = f64::from(shown.1) / f64::from(shown.0);
    assert!((ratio - 1.5).abs() < 2e-3, "{shown:?}");
}

#[test]
fn dragging_outside_the_crop_straightens_with_drafts_then_one_full_render() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    h.render_all();
    let r = session(&h).rect();
    let c = r.center();
    let radius = 2000.0;
    let quality = drag(
        &mut h,
        (c.0 + radius, c.1),
        (c.0 + radius, c.1 + radius * 8f64.to_radians().tan()),
        10,
    );
    let drafts = quality.iter().filter(|q| **q == Quality::Draft).count();
    assert!(drafts >= 5, "turning renders drafts: {quality:?}");
    assert_eq!(
        quality.last(),
        Some(&Quality::Full),
        "and a full render on release"
    );
    let angle = session(&h).geometry.straighten_deg;
    assert!((angle - 8.0).abs() < 0.15, "{angle}");
    let canvas = session(&h).canvas();
    assert!(canvas.fits(session(&h).rect()), "no empty corners");
    h.render_all();
    h.key("Enter");
    let g = geometry(&h);
    assert!((g.straighten_deg - angle).abs() < 1e-6);
    let shown = h.viewer().full().unwrap();
    assert!(shown.0 < 3024 && shown.1 < 4032, "{shown:?}");
}

#[test]
fn a_stepped_angle_renders_at_full_quality_and_settles() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    h.render_all();
    for degrees in [0.1, 0.2, -1.0] {
        h.renders.clear();
        h.send(Message::Crop(CropEdit::Angle(degrees)));
        let quality: Vec<Quality> = h.renders.iter().map(|j| j.quality).collect();
        assert_eq!(quality, [Quality::Full], "{degrees}");
        h.render_all();
        assert!(h.viewer().settled(), "{degrees}: nothing more to wait for");
    }
    h.renders.clear();
    for degrees in [2.0, 3.0] {
        h.send(Message::Crop(CropEdit::AngleSlid(degrees)));
    }
    h.send(Message::Crop(CropEdit::AngleReleased));
    let quality: Vec<Quality> = h.renders.iter().map(|j| j.quality).collect();
    assert_eq!(
        quality,
        [Quality::Draft, Quality::Draft, Quality::Full],
        "the slider drafts until it lets go"
    );
}

#[test]
fn turning_back_to_level_restores_the_crop() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    h.send(Message::Crop(CropEdit::Preset(Preset::Ratio(4, 3))));
    let start = session(&h).rect();
    for degrees in [3.0, 9.5, 20.0, 9.5] {
        h.send(Message::Crop(CropEdit::AngleSlid(degrees)));
        assert!(session(&h).canvas().fits(session(&h).rect()), "{degrees}");
    }
    h.send(Message::Crop(CropEdit::AngleSlid(0.0)));
    h.send(Message::Crop(CropEdit::AngleReleased));
    assert!(near(session(&h).rect(), start, 0.01));
    assert_eq!(h.renders.last().map(|j| j.quality), Some(Quality::Full));
}

#[test]
fn typed_numbers_set_the_crop_in_pixels() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    h.send(Message::TextFocus(true));
    h.send(Message::Crop(CropEdit::Type(Field::Width, "1200".into())));
    h.key("Enter");
    assert!(h.viewer().crop.is_some(), "Enter in a field is the field's");
    h.send(Message::Crop(CropEdit::Submit(Field::Width)));
    h.send(Message::Crop(CropEdit::Type(Field::X, "500".into())));
    h.send(Message::Crop(CropEdit::Submit(Field::X)));
    assert_eq!(
        session(&h).fields,
        ["500", "0", "1200", "4032"].map(String::from)
    );
    h.send(Message::TextFocus(false));
    h.key("Enter");
    h.render_all();
    assert_eq!(h.viewer().full(), Some((1200, 4032)));
}

#[test]
fn a_quarter_turn_outside_the_tool_keeps_the_crop_as_one_entry() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    let full = session(&h).rect();
    drag(
        &mut h,
        Handle::TopLeft.point(full),
        (full.x + 1000.0, full.y + 500.0),
        4,
    );
    h.key("Enter");
    let cropped = h.viewer().full().unwrap();
    h.key("]");
    assert_eq!(h.viewer().full(), Some((cropped.1, cropped.0)));
    assert_eq!(geometry(&h).rotation, Rotation::Deg90);
    h.key("[");
    h.key("[");
    assert_eq!(geometry(&h).rotation, Rotation::Deg270);
    assert_eq!(h.viewer().full(), Some((cropped.1, cropped.0)));
    h.key("cmd+z");
    h.key("cmd+z");
    h.key("cmd+z");
    assert_eq!(h.viewer().full(), Some(cropped), "each turn was one entry");
}

/// Crops `JPEG` to a tilted, off-center rectangle, closes the viewer, and opens it again
/// without decoding. Returns the stored crop.
fn reopened_cropped(h: &mut Harness) -> Geometry {
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Straighten, 6.0));
    h.key("c");
    let full = session(h).rect();
    drag(
        h,
        Handle::TopLeft.point(full),
        (full.x + 900.0, full.y + 400.0),
        4,
    );
    h.key("Enter");
    let stored = geometry(h);
    assert!(stored.crop.is_some());
    h.send(Message::Action(Action::Close));
    h.send(Message::CellOpened(h.id(JPEG)));
    assert!(h.viewer().source_size().is_none(), "still decoding");
    stored
}

#[test]
fn a_quarter_turn_before_the_decode_turns_the_crop_with_the_picture() {
    let mut h = Harness::fixtures();
    let stored = reopened_cropped(&mut h);
    h.key("]");
    let turned = geometry(&h);
    assert_eq!(turned.rotation, Rotation::Deg90);
    h.load();
    h.render_all();
    let (w, hh) = h.viewer().source_size().unwrap();
    let canvas = |g: &Geometry| crema_pipeline::crop::Canvas::new(w, hh, g);
    let before = canvas(&stored).rect(stored.crop);
    let want = Rect {
        x: -before.bottom(),
        y: before.x,
        width: before.height,
        height: before.width,
    };
    assert!(
        near(canvas(&turned).rect(turned.crop), want, 0.05),
        "the same pixels, turned: {turned:?} from {stored:?}"
    );
    h.key("[");
    let back = geometry(&h);
    assert_eq!(back.rotation, Rotation::Deg0);
    assert!(
        near(
            canvas(&back).rect(back.crop),
            canvas(&stored).rect(stored.crop),
            0.05
        ),
        "and back: {back:?} from {stored:?}"
    );
}

#[test]
fn straightening_waits_for_the_decode_and_leaves_the_crop_alone() {
    let mut h = Harness::fixtures();
    let stored = reopened_cropped(&mut h);
    h.send(Message::SetKnob(Knob::Straighten, 20.0));
    h.send(Message::Slide(Knob::Straighten, 30.0));
    h.send(Message::SlideReleased);
    h.send(Message::Nudge(Knob::Straighten, 1));
    assert_eq!(geometry(&h), stored, "nothing to fit the crop to yet");
    h.load();
    h.render_all();
    h.send(Message::SetKnob(Knob::Straighten, 20.0));
    let after = geometry(&h);
    assert_eq!(after.straighten_deg, 20.0);
    h.key("c");
    let s = session(&h);
    assert!(s.canvas().fits(s.rect()), "refit once the size is known");
}

#[test]
fn the_straighten_slider_shrinks_a_crop_in_place_and_sliding_back_restores_it() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    let full = session(&h).rect();
    drag(
        &mut h,
        Handle::BottomRight.point(full),
        (full.right() - 400.0, full.bottom() - 300.0),
        3,
    );
    h.key("Enter");
    let cropped = h.viewer().full().unwrap();
    for degrees in [2.0, 6.0, 12.0, 6.0, 0.0] {
        h.send(Message::Slide(Knob::Straighten, degrees));
    }
    assert_eq!(
        h.viewer().full(),
        Some(cropped),
        "back at level, the crop is whole"
    );
    h.send(Message::SlideReleased);
    h.send(Message::SetKnob(Knob::Straighten, 12.0));
    let tilted = h.viewer().full().unwrap();
    assert!(tilted.0 < cropped.0 && tilted.1 < cropped.1);
    h.key("c");
    let s = session(&h);
    assert!(
        s.canvas().fits(s.rect()),
        "the stored crop has no empty corners"
    );
}

#[test]
fn leaving_the_viewer_with_the_tool_open_keeps_the_crop() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    h.send(Message::Crop(CropEdit::Preset(Preset::Ratio(1, 1))));
    h.send(Message::Action(Action::Close));
    assert!(h.app.viewer().is_none());
    let crop = h.meta(JPEG).edits.geometry.params.crop;
    assert!(crop.is_some(), "saved on the way out");
    assert_eq!(h.writes.len(), 1);
}

#[test]
fn the_tool_waits_for_the_decode_and_keeps_the_keys_to_itself() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.key("c");
    assert!(
        h.viewer().crop.is_none(),
        "nothing to crop before the decode"
    );
    h.load();
    h.render_all();
    h.key("c");
    assert!(h.viewer().crop.is_some());
    h.key("3");
    h.key("Right");
    h.key("cmd+z");
    assert_eq!(h.meta(JPEG).rating.stars(), 0, "ratings wait for Done");
    assert_eq!(h.viewing().as_deref(), Some(JPEG), "so does moving on");
    h.key("Escape");
    h.key("3");
    assert_eq!(h.meta(JPEG).rating.stars(), 3);
}

#[test]
fn a_pairs_jpeg_side_cannot_be_cropped() {
    let mut h = Harness::fixtures();
    h.view("P8050110.ORF");
    h.send(Message::ToggleSide);
    h.load();
    h.render_all();
    h.key("c");
    assert!(h.viewer().crop.is_none());
}

#[test]
fn turning_a_grid_selection_preserves_each_crop_and_undo_restores_disabled_settings() {
    use crema_core::CropRect;

    let h = Harness::generated(&["a.jpg", "b.jpg", "other.jpg"]);
    let mut before = EditParams::default();
    before.geometry.enabled = true;
    before.geometry.params.rotation = Rotation::Deg90;
    before.geometry.params.straighten_deg = 2.5;
    before.geometry.params.crop = Some(CropRect {
        x: 0.125,
        y: 0.25,
        width: 0.5,
        height: 0.375,
    });
    let mut disabled = before.clone();
    disabled.geometry.enabled = false;
    for (name, edits) in [("a.jpg", &before), ("b.jpg", &disabled)] {
        xmp::write(
            h.app.library.asset(h.id(name)).unwrap(),
            &SidecarChange {
                edits: Some(edits.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    }
    let mut h = Harness::open(h.dir);
    h.click(0, Mods::NONE);
    h.click(1, Mods::COMMAND);
    h.key("]");
    h.flush_writes();
    let saved = |h: &Harness, name| {
        xmp::read(h.app.library.asset(h.id(name)).unwrap())
            .unwrap()
            .edits
            .unwrap()
    };
    let mut turned = before.clone();
    turned.geometry.params.rotation = Rotation::Deg180;
    turned.geometry.params.crop = Some(CropRect {
        x: 0.375,
        y: 0.125,
        width: 0.375,
        height: 0.5,
    });
    assert_eq!(saved(&h, "a.jpg"), turned);
    assert_eq!(
        saved(&h, "b.jpg").geometry.params,
        Geometry {
            rotation: Rotation::Deg90,
            ..Default::default()
        }
    );
    h.click(2, Mods::NONE);
    h.key("cmd+z");
    assert_eq!(h.app.notice_words(), Some("Rotation undone on 2 pictures"));
    h.flush_writes();
    assert_eq!(saved(&h, "a.jpg"), before);
    assert_eq!(saved(&h, "b.jpg"), disabled);
    h.key("shift+cmd+z");
    h.flush_writes();
    assert_eq!(saved(&h, "a.jpg"), turned);
    assert_eq!(saved(&h, "b.jpg").geometry.params.rotation, Rotation::Deg90);
    assert!(
        !h.app
            .library
            .asset(h.id("other.jpg"))
            .unwrap()
            .sidecar_path()
            .exists()
    );
}

#[test]
fn undoing_a_batch_rotation_keeps_later_exposure_and_skips_a_newer_crop() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("cmd+a");
    h.key("[");
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("Escape");
    h.view("b.jpg");
    h.key("[");
    h.key("Escape");
    h.key("cmd+z");
    assert_eq!(h.meta("a.jpg").edits.geometry, Default::default());
    assert_eq!(h.meta("a.jpg").edits.tone.params.exposure_ev, 1.0);
    assert_eq!(
        h.meta("b.jpg").edits.geometry.params.rotation,
        Rotation::Deg180
    );
    assert!(h.app.notice_words().unwrap().contains("1 edited since"));
    h.key("cmd+y");
    h.flush_writes();
    for (name, rotation) in [("a.jpg", Rotation::Deg270), ("b.jpg", Rotation::Deg180)] {
        let saved = xmp::read(h.app.library.asset(h.id(name)).unwrap())
            .unwrap()
            .edits
            .unwrap();
        assert_eq!(saved.geometry.params.rotation, rotation);
        assert_eq!(saved, h.meta(name).edits);
    }
}

#[test]
fn rotation_leaves_protected_and_unreadable_sidecars_alone_even_after_redo() {
    let h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    let sidecars = [("a.jpg", saving::NEWER_EDITS), ("b.jpg", "<broken>")].map(|(name, text)| {
        let path = h.app.library.asset(h.id(name)).unwrap().sidecar_path();
        fs::write(&path, text).unwrap();
        (path, text)
    });
    let mut h = Harness::open(h.dir);
    h.key("cmd+a");
    h.key("[");
    let note = h.app.notice_words().unwrap();
    assert!(
        note.contains("Could not rotate 2 pictures: a.jpg") && note.contains("Rotated 1 picture"),
        "{note}"
    );
    assert_eq!(h.writes.len(), 1);
    h.flush_writes();
    h.key("cmd+z");
    h.flush_writes();
    h.click(0, Mods::NONE);
    h.key("]");
    assert!(h.writes.is_empty());
    h.key("cmd+y");
    h.flush_writes();
    assert_eq!(
        h.meta("c.jpg").edits.geometry.params.rotation,
        Rotation::Deg270
    );
    for (path, text) in sidecars {
        assert_eq!(fs::read_to_string(path).unwrap(), text);
    }
}

#[test]
fn a_rotation_can_be_undone_and_redone_after_it_clears_the_unedited_grid() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.send(Message::FilterEdits(EditChoice(Some(false))));
    h.key("cmd+a");
    h.key("]");
    assert!(h.names().is_empty());
    h.key("cmd+z");
    assert_eq!(h.names(), ["a.jpg", "b.jpg"]);
    h.key("cmd+y");
    h.flush_writes();
    assert!(h.names().is_empty());
}
