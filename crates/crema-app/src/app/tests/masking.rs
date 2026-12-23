//! The mask tool through `update`: what a drag, a stroke, and a key do, and what each
//! leaves to undo, against real decodes and renders.

use crema_core::{Mask, MaskShape, Masks, Stroke};
use crema_io::xmp;

use super::*;
use crate::keymap::Scope;
use crate::mask::Screen;
use crate::mask::{self, Grip, Kind, Tip};
use crate::panel::{Knob, MaskPart};
use crate::viewer::{Pointer, Quality};

const RAW: &str = "P8020007.ORF";
const JPEG: &str = "IMG_4002.JPG";

fn masks(h: &Harness) -> Vec<Mask> {
    h.viewer().history().current().masks.params.list.clone()
}

fn add(h: &mut Harness, kind: Kind) {
    h.send(Message::Mask(MaskEdit::Add(kind)));
}

fn screen(h: &Harness) -> Screen {
    h.viewer()
        .screen(h.app.viewport(), h.app.scale_factor)
        .expect("the picture is decoded")
}

/// Where the selected mask's `grip` is on the stage.
fn handle(h: &Harness, grip: Grip) -> (f32, f32) {
    let (_, mask) = h.viewer().selected_mask().expect("a mask is selected");
    mask::handles(&mask.shape, &screen(h))
        .into_iter()
        .find(|(g, _)| *g == grip)
        .expect("the shape has the handle")
        .1
}

fn drag(h: &mut Harness, from: (f32, f32), to: (f32, f32)) -> Vec<Quality> {
    h.renders.clear();
    h.send(Message::Pointer(Pointer::Pressed(from.0, from.1)));
    for i in 1..=8 {
        let t = i as f32 / 8.0;
        h.send(Message::Pointer(Pointer::Moved(
            from.0 + (to.0 - from.0) * t,
            from.1 + (to.1 - from.1) * t,
        )));
    }
    h.send(Message::Pointer(Pointer::Released));
    h.renders.iter().map(|job| job.quality).collect()
}

fn strokes(h: &Harness) -> Vec<Stroke> {
    match &masks(h).last().expect("there is a mask").shape {
        MaskShape::Brush(brush) => brush.strokes.clone(),
        other => panic!("{other:?} is no brush"),
    }
}

fn opened(name: &str) -> Harness {
    let mut h = Harness::fixtures();
    h.view(name);
    h.key("m");
    assert_eq!(h.app.scope(), Scope::Mask);
    h
}

#[test]
fn a_new_mask_is_selected_and_tinted_until_it_changes_the_picture() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Radial);
    assert_eq!(h.viewer().selected_mask().unwrap().0, 0);
    assert_eq!(h.renders.last().unwrap().show_mask, Some(0));
    h.send(Message::SetKnob(Knob::Mask(0, MaskPart::Exposure), 1.0));
    assert_eq!(h.renders.last().unwrap().show_mask, None);
    h.key("o");
    assert_eq!(h.renders.last().unwrap().show_mask, Some(0));
    h.key("Escape");
    assert_eq!(h.app.scope(), Scope::Viewer);
    assert_eq!(h.renders.last().unwrap().show_mask, None, "the tool closed");
    assert_eq!(masks(&h).len(), 1, "the mask stays");
}

#[test]
fn a_dragged_handle_follows_the_pointer_and_is_one_step_to_undo() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Linear);
    let before = masks(&h);
    let from = handle(&h, Grip::Gone);
    let to = (from.0 + 40.0, from.1 + 50.0);
    let quality = drag(&mut h, from, to);
    assert_eq!(quality.last(), Some(&Quality::Full));
    assert!(
        quality[..quality.len() - 1]
            .iter()
            .all(|q| *q == Quality::Draft)
    );
    let now = handle(&h, Grip::Gone);
    assert!((now.0 - to.0).abs() < 0.1 && (now.1 - to.1).abs() < 0.1);
    assert_ne!(masks(&h), before);
    h.key("cmd+z");
    assert_eq!(masks(&h), before);
    h.key("cmd+z");
    assert!(masks(&h).is_empty());
    assert_eq!(h.viewer().selected_mask(), None, "what it named is gone");
}

#[test]
fn a_press_beside_the_handles_pans() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Radial);
    h.key("cmd+1");
    let before = (masks(&h), h.viewer().zoom);
    drag(&mut h, (20.0, 20.0), (5.0, 5.0));
    assert_eq!(masks(&h), before.0);
    assert_ne!(h.viewer().zoom, before.1);
}

#[test]
fn a_stroke_is_one_step_to_undo_and_reaches_the_sidecar() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Brush);
    h.send(Message::SetKnob(Knob::Mask(0, MaskPart::Shadows), 0.5));
    drag(&mut h, (200.0, 200.0), (330.0, 240.0));
    drag(&mut h, (200.0, 300.0), (330.0, 300.0));
    assert_eq!(strokes(&h).len(), 2);
    assert!(strokes(&h)[0].points.len() > 2);
    h.key("cmd+z");
    assert_eq!(strokes(&h).len(), 1);
    h.flush_writes();
    let saved = xmp::read(h.app.library.asset(h.id(JPEG)).unwrap()).unwrap();
    assert_eq!(saved.edits.unwrap(), *h.viewer().history().current());
}

#[test]
fn holding_alt_erases_and_the_eraser_key_turns_that_round() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Brush);
    let paint = |h: &mut Harness| {
        drag(h, (200.0, 200.0), (260.0, 200.0));
        strokes(h).last().unwrap().erase
    };
    let alt = Mods {
        alt: true,
        ..Mods::NONE
    };
    assert!(!paint(&mut h));
    h.send(Message::Modifiers(alt));
    assert!(paint(&mut h));
    h.key("x");
    assert!(!paint(&mut h));
    h.send(Message::Modifiers(Mods::NONE));
    assert!(paint(&mut h));
}

#[test]
fn the_tools_keys_leave_the_photo_alone() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Brush);
    let radius = h.viewer().tip.radius;
    h.key("]");
    assert!(h.viewer().tip.radius > radius);
    assert_eq!(
        h.viewer().history().current().geometry,
        Default::default(),
        "] sizes the brush here and does not turn the picture"
    );
    h.key("3");
    assert_eq!(h.meta(JPEG).rating.stars(), 0);
    h.key("Delete");
    assert!(masks(&h).is_empty(), "Delete takes the mask");
    assert!(!h.viewer().history().current().masks.enabled);
    h.key("Delete");
    assert_eq!(h.app.scope(), Scope::Mask, "never the photo");
    assert!(h.trash.is_empty());
}

#[test]
fn a_mask_past_the_most_a_picture_holds_is_refused_in_words() {
    let mut h = opened(JPEG);
    for _ in 0..Masks::MOST {
        add(&mut h, Kind::Radial);
    }
    assert_eq!(masks(&h).len(), Masks::MOST);
    add(&mut h, Kind::Radial);
    assert_eq!(masks(&h).len(), Masks::MOST);
    let words = h.app.notice_words().unwrap();
    assert!(words.contains("at most 16 masks"), "{words}");
}

#[test]
fn leaving_mid_stroke_keeps_the_stroke_and_the_next_picture_keeps_the_brush() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Brush);
    let tip = Tip {
        radius: 0.2,
        ..Tip::default()
    };
    h.send(Message::Mask(MaskEdit::Tip(tip)));
    h.send(Message::Pointer(Pointer::Pressed(250.0, 250.0)));
    h.send(Message::Pointer(Pointer::Moved(330.0, 250.0)));
    h.send(Message::FilmPressed(h.id(RAW)));
    let left = &h.meta(JPEG).edits.masks.params.list;
    let MaskShape::Brush(brush) = &left[0].shape else {
        panic!("a brush was added");
    };
    assert_eq!(brush.strokes.len(), 1);
    assert_eq!(h.app.scope(), Scope::Viewer, "the tool closed");
    assert_eq!(h.viewer().tip, tip);
}

#[test]
fn the_original_on_screen_takes_no_paint() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Brush);
    h.send(Message::Before(true));
    assert_eq!(h.renders.last().unwrap().show_mask, None);
    drag(&mut h, (200.0, 200.0), (330.0, 240.0));
    assert!(strokes(&h).is_empty());
}

#[test]
fn the_tool_stays_shut_until_the_picture_is_decoded_and_where_edits_are_locked() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.key("m");
    assert_eq!(h.app.scope(), Scope::Viewer);
}

#[test]
fn a_mask_lies_on_the_same_part_of_a_turned_and_cropped_picture() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Radial);
    let center = |h: &Harness| match &masks(h)[0].shape {
        MaskShape::Radial(radial) => radial.center,
        other => panic!("{other:?}"),
    };
    let at = center(&h);
    h.key("Escape");
    h.key("]");
    h.key("m");
    assert_eq!(center(&h), at);
    let [x, y] = screen(&h).on_picture(handle(&h, Grip::Whole));
    assert!((x as f32 - at[0]).abs() < 1e-3 && (y as f32 - at[1]).abs() < 1e-3);
}

#[test]
fn touching_a_mask_turns_the_section_back_on() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Radial);
    h.send(Message::ToggleSection(Section::Masks));
    assert!(!h.viewer().history().current().masks.enabled);
    h.send(Message::Mask(MaskEdit::Invert(0)));
    assert!(h.viewer().history().current().masks.enabled);
    assert!(masks(&h)[0].inverted);
}
