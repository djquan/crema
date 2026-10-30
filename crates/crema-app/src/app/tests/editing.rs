//! Curve and slider drags against undo, quitting, and the curve's own limits.

use crema_core::CurvePoint;

use super::*;
use crate::panel::Knob;
use crate::viewer::Drag;

const JPEG: &str = "IMG_4002.JPG";

fn rgb_points(h: &Harness) -> Vec<CurvePoint> {
    h.viewer().history().current().curves.params.rgb.points.clone()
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
    assert_eq!(rgb_points(&h), before, "no room for a point, so none is added");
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
    assert_eq!(rgb_points(&h), committed, "undo reverted the inserted point");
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
