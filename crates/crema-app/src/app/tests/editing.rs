//! Curve and slider drags against undo, quitting, and the curve's own limits.

use crema_core::CurvePoint;

use super::*;

const JPEG: &str = "IMG_4002.JPG";

fn rgb_points(h: &Harness) -> Vec<CurvePoint> {
    h.viewer().history.current().curves.params.rgb.points.clone()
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
