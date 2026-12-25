//! Curve and slider drags against undo, quitting, and the curve's own limits.

use crema_core::CurvePoint;

use super::*;
use crate::app::viewing::HISTORIES_KEPT;
use crate::crop::Preset;
use crate::panel::Knob;
use crate::viewer::{Drag, Zoom, ZoomTo};

const JPEG: &str = "IMG_4002.JPG";

fn rgb_points(h: &Harness) -> Vec<CurvePoint> {
    h.viewer()
        .history()
        .current()
        .curves
        .params
        .rgb
        .points
        .clone()
}

fn point(x: f32, y: f32) -> CurvePoint {
    CurvePoint { x, y }
}

/// Opens the JPEG with an RGB curve of (0, 0), (0.5, 0.2), (0.51, 0.2), (1, 1): two inner
/// points exactly the minimum gap apart, as dragging one into the other leaves them.
fn two_points_one_gap_apart() -> Harness {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.send(Message::CurvePressed([0.5, 0.2]));
    h.send(Message::CurveReleased);
    h.send(Message::CurvePressed([0.6, 0.2]));
    h.send(Message::CurveMoved([0.4, 0.2]));
    h.send(Message::CurveReleased);
    let points = rgb_points(&h);
    assert_eq!(points.len(), 4, "{points:?}");
    assert_eq!(points[1], point(0.5, 0.2));
    assert!((points[2].x - 0.51).abs() < 1e-6, "{points:?}");
    h
}

#[test]
fn a_press_between_two_points_one_gap_apart_adds_nothing() {
    let mut h = two_points_one_gap_apart();
    let before = rgb_points(&h);
    let entries = h.writes.len();
    h.send(Message::CurvePressed([0.505, 0.9]));
    assert_eq!(
        rgb_points(&h),
        before,
        "no room for a point, so none is added"
    );
    h.send(Message::CurveMoved([0.505, 0.95]));
    h.send(Message::CurveReleased);
    assert_eq!(rgb_points(&h), before, "and nothing is dragged");
    assert_eq!(h.writes.len(), entries, "nor saved");
}

#[test]
fn a_press_where_two_gaps_fit_adds_a_point_between_its_neighbors() {
    let mut h = two_points_one_gap_apart();
    h.send(Message::CurvePressed([0.75, 0.9]));
    h.send(Message::CurveReleased);
    let points = rgb_points(&h);
    assert_eq!(points.len(), 5, "{points:?}");
    assert_eq!(points[3], point(0.75, 0.9));
}

#[test]
fn a_press_at_the_right_edge_adds_an_inner_point_and_keeps_the_end_point() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.send(Message::CurvePressed([1.0, 0.3]));
    h.send(Message::CurveReleased);
    let points = rgb_points(&h);
    assert_eq!(points.len(), 3, "{points:?}");
    assert_eq!(points[0], point(0.0, 0.0));
    assert_eq!(points[1], point(0.99, 0.3), "kept one gap inside the end");
    assert_eq!(points[2], point(1.0, 1.0), "the end point is untouched");

    h.send(Message::CurvePressed([-0.2, 0.7]));
    h.send(Message::CurveReleased);
    let points = rgb_points(&h);
    assert_eq!(points.len(), 4, "{points:?}");
    assert_eq!(points[0], point(0.0, 0.0), "the start point is untouched");
    assert_eq!(points[1], point(0.01, 0.7));
}

#[test]
fn undo_mid_curve_drag_ends_the_drag() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.send(Message::CurvePressed([0.5, 0.5]));
    h.send(Message::CurveReleased);
    let committed = rgb_points(&h);
    assert_eq!(committed.len(), 3);
    h.send(Message::CurvePressed([0.3, 0.9]));
    assert_eq!(rgb_points(&h).len(), 4);
    h.key("cmd+z");
    assert_eq!(
        rgb_points(&h),
        committed,
        "undo reverted the inserted point"
    );
    assert_eq!(h.viewer().drag(), None);
    h.send(Message::CurveMoved([0.35, 0.95]));
    h.send(Message::CurveReleased);
    assert_eq!(
        rgb_points(&h),
        committed,
        "the button still down moves no point of the committed curve"
    );
    h.key("cmd+z");
    assert_eq!(rgb_points(&h).len(), 2, "and the history is what it was");
}

#[test]
fn undo_mid_drag_of_the_first_inner_point_leaves_the_end_point_alone() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.send(Message::CurvePressed([0.3, 0.9]));
    h.key("cmd+z");
    h.send(Message::CurveMoved([0.35, 0.95]));
    h.send(Message::CurveReleased);
    assert_eq!(rgb_points(&h), [point(0.0, 0.0), point(1.0, 1.0)]);
    assert!(h.writes.is_empty(), "nothing changed, so nothing is saved");
}

#[test]
fn paste_mid_curve_drag_ends_the_drag() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.key("shift+cmd+c");
    h.send(Message::CurvePressed([0.3, 0.9]));
    h.key("shift+cmd+v");
    assert_eq!(rgb_points(&h), [point(0.0, 0.0), point(1.0, 1.0)]);
    assert_eq!(h.viewer().drag(), None);
    h.send(Message::CurveMoved([0.35, 0.95]));
    h.send(Message::CurveReleased);
    assert_eq!(rgb_points(&h), [point(0.0, 0.0), point(1.0, 1.0)]);
}

#[test]
fn a_slider_drag_and_a_curve_drag_each_show_as_the_drag_in_progress() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.send(Message::Slide(Knob::Exposure, 1.0));
    assert_eq!(h.viewer().drag(), Some(Drag::Slider));
    h.send(Message::SlideReleased);
    assert_eq!(h.viewer().drag(), None);
    h.send(Message::CurvePressed([0.3, 0.9]));
    assert_eq!(h.viewer().drag(), Some(Drag::CurvePoint(1)));
    h.send(Message::CurveReleased);
    assert_eq!(h.viewer().drag(), None);
    assert_eq!(rgb_points(&h)[1], point(0.3, 0.9));
}

fn written_exposures(h: &Harness) -> Vec<f32> {
    h.writes
        .iter()
        .filter_map(|e| match e {
            Effect::Write { change, .. } => change.edits.as_ref(),
            _ => None,
        })
        .map(|edits| edits.tone.params.exposure_ev)
        .collect()
}

#[test]
fn closing_the_window_mid_slide_records_and_saves_the_slide() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.send(Message::Slide(Knob::Exposure, 1.0));
    assert!(h.writes.is_empty());
    h.send(Message::Closing);
    assert_eq!(written_exposures(&h), [1.0]);
    assert_eq!(h.meta(JPEG).edits.tone.params.exposure_ev, 1.0);
    assert_eq!(h.viewer().drag(), None);
    assert!(h.viewer().history().can_undo(), "the slide is an entry");
}

#[test]
fn losing_window_focus_mid_slide_records_and_saves_the_slide() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.send(Message::Slide(Knob::Exposure, 0.5));
    h.send(Message::Slide(Knob::Exposure, 0.75));
    h.send(Message::WindowUnfocused);
    assert_eq!(written_exposures(&h), [0.75]);
    assert_eq!(h.viewer().drag(), None);
    h.send(Message::WindowUnfocused);
    assert_eq!(written_exposures(&h), [0.75], "nothing more to record");
}

#[test]
fn losing_window_focus_brings_the_edits_back_into_view() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("\\");
    assert_eq!(h.viewer().shown_edits(), EditParams::default());
    h.send(Message::WindowUnfocused);
    assert_eq!(h.viewer().shown_edits().tone.params.exposure_ev, 1.0);
}

#[test]
fn a_slide_released_at_once_is_one_entry_per_step() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    for ev in [0.05, 0.1] {
        h.send(Message::Slide(Knob::Exposure, ev));
        h.send(Message::SlideReleased);
    }
    assert_eq!(written_exposures(&h), [0.05, 0.1]);
    h.key("cmd+z");
    assert_eq!(
        h.viewer().history().current().tone.params.exposure_ev,
        0.05,
        "undo takes back one step, not every step"
    );
}

/// Where the frame point `at` (a fraction of the frame on screen) is, in logical pixels of
/// the image area.
fn cursor_at(h: &Harness, at: [f32; 2]) -> (f32, f32) {
    let view = h.viewer().view(h.app.viewport()).unwrap();
    let k = h.app.scale_factor;
    (
        (view.offset.0 + at[0] * view.frame.0 as f32 - view.window.x as f32) / k,
        (view.offset.1 + at[1] * view.frame.1 as f32 - view.window.y as f32) / k,
    )
}

#[test]
fn the_color_picker_samples_the_last_pixel_at_the_bottom_and_right_edges() {
    let mut h = Harness::generated(&["card.jpg"]);
    h.view("card.jpg");
    h.render_all();
    let band = h.viewer().band_at([0.5, 0.5]).unwrap();
    for point in [[0.5, 1.0], [1.0, 0.5], [1.0, 1.0]] {
        assert_eq!(h.viewer().band_at(point), Some(band), "{point:?}");
    }
}

#[test]
fn the_eyedropper_samples_the_spot_clicked_while_the_original_shows() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    h.send(Message::Crop(CropEdit::Preset(Preset::Ratio(1, 1))));
    h.key("Enter");
    assert!(
        h.viewer()
            .history()
            .current()
            .geometry
            .params
            .crop
            .is_some()
    );
    h.send(Message::Before(true));
    let spot = [0.85, 0.85];
    let expected = disk::sample_white(
        h.viewer().pyramid().unwrap(),
        &EditParams::default(),
        Some(spot),
    );
    let cropped = disk::sample_white(
        h.viewer().pyramid().unwrap(),
        h.viewer().history().current(),
        Some(spot),
    );
    assert_ne!(
        expected, cropped,
        "the crop moves what sits at that fraction"
    );
    h.send(Message::Pick(Picker::WhiteBalance));
    let (x, y) = cursor_at(&h, spot);
    h.send(Message::Pointer(Pointer::Pressed(x, y)));
    assert_eq!(
        h.viewer().history().current().white_balance.params,
        expected,
        "the uncropped original is on screen, so its pixel is the one sampled"
    );
}

fn exposure(h: &Harness) -> f32 {
    h.viewer().history().current().tone.params.exposure_ev
}

#[test]
fn undo_still_works_after_leaving_the_picture_and_coming_back() {
    let mut h = Harness::fixtures();
    h.send(Message::CellPressed(h.id(JPEG)));
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Exposure, 0.5));
    h.send(Message::SetKnob(Knob::Exposure, 0.7));
    h.key("Right");
    assert_ne!(h.viewing().as_deref(), Some(JPEG));
    h.key("Left");
    assert_eq!(h.viewing().as_deref(), Some(JPEG));
    assert_eq!(exposure(&h), 0.7);
    h.key("cmd+z");
    assert_eq!(exposure(&h), 0.5);
    h.flush_writes();
    assert_eq!(
        xmp::read(h.app.library.asset(h.id(JPEG)).unwrap())
            .unwrap()
            .edits
            .unwrap()
            .tone
            .params
            .exposure_ev,
        0.5,
        "the undo saved"
    );
    h.key("shift+cmd+z");
    assert_eq!(exposure(&h), 0.7, "redo came along too");
}

#[test]
fn undo_survives_the_grid_and_compare() {
    let mut h = Harness::fixtures();
    h.send(Message::CellPressed(h.id(JPEG)));
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Exposure, 0.5));
    h.key("Escape");
    assert!(h.app.viewer().is_none());
    h.view(JPEG);
    h.key("cmd+z");
    assert_eq!(exposure(&h), 0.0, "through the grid");

    h.key("shift+cmd+z");
    let other = h.id("IMG_4095.DNG");
    h.send(Message::Modifiers(Mods::COMMAND));
    h.send(Message::CellPressed(other));
    h.send(Message::Modifiers(Mods::NONE));
    h.send(Message::Action(Action::ToggleCompare));
    assert!(h.app.compare().is_some());
    h.send(Message::Action(Action::ToggleCompare));
    h.send(Message::Action(Action::Close));
    h.view(JPEG);
    assert_eq!(exposure(&h), 0.5);
    h.key("cmd+z");
    assert_eq!(exposure(&h), 0.0, "through compare");
}

#[test]
fn a_change_made_elsewhere_while_away_is_one_more_step_to_undo() {
    let mut h = Harness::fixtures();
    h.send(Message::CellPressed(h.id(JPEG)));
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Exposure, 0.5));
    h.key("Escape");
    let id = h.id(JPEG);
    let mut pasted = h.app.library.meta(id).unwrap().edits.clone();
    pasted.tone.params.exposure_ev = 0.9;
    h.app.library.meta_mut(id).unwrap().edits = pasted;
    h.view(JPEG);
    assert_eq!(exposure(&h), 0.9, "what the library holds is what shows");
    h.key("cmd+z");
    assert_eq!(exposure(&h), 0.5);
}

#[test]
fn nothing_to_undo_says_so() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("cmd+z");
    assert_eq!(h.app.notice_words(), Some("Nothing to undo"));
    assert_eq!(h.app.notice.as_ref().unwrap().severity, Severity::Info);
    h.key("shift+cmd+z");
    assert_eq!(h.app.notice_words(), Some("Nothing to redo"));
    assert!(h.writes.is_empty());
}

#[test]
fn only_the_last_64_pictures_keep_their_undo() {
    let mut app = big_library(70);
    let ids: Vec<AssetId> = app.library.shown().to_vec();
    for &id in &ids {
        app.update(Message::CellOpened(id));
        app.viewer_mut().unwrap().record({
            let mut edits = EditParams::default();
            edits.tone.params.exposure_ev = 1.0;
            edits
        });
        app.update(Message::Action(Action::Close));
    }
    app.update(Message::CellOpened(ids[0]));
    assert!(
        !app.viewer().unwrap().history().can_undo(),
        "the oldest fell out"
    );
    app.update(Message::Action(Action::Close));
    app.update(Message::CellOpened(ids[69]));
    assert!(app.viewer().unwrap().history().can_undo());
    assert!(app.histories.0.len() <= HISTORIES_KEPT);
}

#[test]
fn a_trashed_picture_takes_its_undo_with_it() {
    for back_in_the_grid in [true, false] {
        let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
        h.view("a.jpg");
        h.send(Message::SetKnob(Knob::Exposure, 0.5));
        if back_in_the_grid {
            h.key("Escape");
        }
        let id = h.id("a.jpg");
        h.send(Message::Trashed(vec![(id, Ok(()))]));
        assert!(h.app.histories.0.is_empty());
    }
}

#[test]
fn the_zoom_and_the_clipping_overlay_carry_from_picture_to_picture() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.view("a.jpg");
    h.send(Message::Zoom(ZoomTo::Scale(2.0)));
    h.send(Message::ToggleClipping);
    let zoom = h.viewer().zoom;
    assert_ne!(zoom, Zoom::Fit);
    h.key("Right");
    assert_eq!(h.viewer().asset, h.id("b.jpg"));
    assert_eq!(h.viewer().zoom, zoom);
    assert!(h.viewer().clipping);
    h.key("Escape");
    h.view("a.jpg");
    assert_eq!(h.viewer().zoom, Zoom::Fit, "the grid opens a picture whole");
}

#[test]
fn escape_puts_the_eyedropper_away_before_it_closes_the_viewer() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.view("a.jpg");
    h.send(Message::Pick(Picker::WhiteBalance));
    h.key("Escape");
    assert_eq!(h.viewer().picker, None);
    h.key("Escape");
    assert!(h.app.viewer().is_none());
}
