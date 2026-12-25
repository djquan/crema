//! The mask tool through `update`: what a drag, a stroke, and a key do, and what each
//! leaves to undo, against real decodes and renders.

use crema_core::{
    Area, AreaKind, Brush, CropRect, LinearGradient, Mask, MaskShape, Masks, RadialGradient,
    Rotation, Stroke,
};
use crema_io::xmp::{self, SidecarChange};
use iced::widget::image::Handle;

use super::*;
use crate::keymap::Scope;
use crate::mask::Screen;
use crate::mask::{self, Grip, Kind, Tip};
use crate::panel::{Knob, MaskPart};
use crate::recognizer::{Heard, Order};
use crate::viewer::{Pointer, Quality, RenderJob};

const RAW: &str = "P8020007.ORF";
const JPEG: &str = "IMG_4002.JPG";

fn masks(h: &Harness) -> Vec<Mask> {
    h.viewer().history().current().masks.params.list.clone()
}

fn add(h: &mut Harness, kind: Kind) {
    h.send(Message::Mask(MaskEdit::Add(kind)));
}

pub(super) fn screen(h: &Harness) -> Screen {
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

pub(super) fn drag(h: &mut Harness, from: (f32, f32), to: (f32, f32)) -> Vec<Quality> {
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

/// A folder of one photo whose sidecar holds `list`.
pub(super) fn stored(list: Vec<Mask>) -> Harness {
    let dir = TempDir::new("masks");
    let path = dir.copy(JPEG);
    let mut edits = EditParams::default();
    edits.masks.enabled = true;
    edits.masks.params.list = list;
    let change = SidecarChange {
        edits: Some(edits),
        ..SidecarChange::default()
    };
    xmp::write(&crate::testing::asset_at(&path), &change).unwrap();
    let mut h = Harness::open(dir);
    h.view(JPEG);
    h
}

fn gradient(x: f32) -> Mask {
    Mask::new(MaskShape::Linear(LinearGradient {
        full: [x, 0.2],
        none: [x, 0.8],
    }))
}

/// Shapes a damaged sidecar can hold and no picture could have.
pub(super) fn damaged() -> Vec<Mask> {
    let radial = RadialGradient {
        center: [0.5, 0.5],
        radius: [0.1, 0.1],
        angle_deg: 0.0,
        feather: 0.5,
    };
    let mut area = Area::new(AreaKind::Sky, 2, 2, &[0, 80, 160, 255]).unwrap();
    area.width = 9;
    [f32::NAN, f32::INFINITY, 1e38]
        .into_iter()
        .flat_map(|bad| {
            [
                MaskShape::Radial(RadialGradient {
                    center: [bad, 0.5],
                    ..radial
                }),
                MaskShape::Radial(RadialGradient {
                    radius: [bad, bad],
                    ..radial
                }),
                MaskShape::Radial(RadialGradient {
                    angle_deg: bad,
                    ..radial
                }),
                MaskShape::Linear(LinearGradient {
                    full: [bad, bad],
                    none: [0.5, 0.5],
                }),
            ]
        })
        .chain([MaskShape::Area(area)])
        .map(Mask::new)
        .collect()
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

const SKY: Kind = Kind::Area(AreaKind::Sky);

#[test]
fn the_sky_becomes_a_mask_that_is_one_step_to_undo_and_is_there_again_later() {
    let mut h = opened(JPEG);
    add(&mut h, SKY);
    assert!(!h.app.settled(), "the search is part of what is under way");
    assert!(masks(&h).is_empty());
    add(&mut h, SKY);
    assert_eq!(
        h.searches.len(),
        1,
        "a second click while it looks asks for nothing"
    );
    h.find_areas();
    let found = masks(&h);
    let MaskShape::Area(sky) = &found[0].shape else {
        panic!("{:?} is no area", found[0].shape);
    };
    let alpha = sky.alpha().unwrap();
    let (first, last) = (alpha[sky.width as usize * 9 / 10], alpha[alpha.len() - 1]);
    assert_eq!((first, last), (255, 0), "it is above and the grass is not");
    assert_eq!(h.renders.last().unwrap().show_mask, Some(0));

    h.send(Message::SetKnob(Knob::Mask(0, MaskPart::Exposure), -1.0));
    let darker = masks(&h);
    h.flush_writes();
    let saved = xmp::read(h.app.library.asset(h.id(JPEG)).unwrap()).unwrap();
    assert_eq!(saved.edits.unwrap().masks.params.list, darker);
    h.key("cmd+z");
    h.key("cmd+z");
    assert!(masks(&h).is_empty());
}

#[test]
fn a_sky_found_after_the_tool_or_the_picture_closed_is_dropped() {
    let mut h = opened(JPEG);
    add(&mut h, SKY);
    h.key("Escape");
    h.find_areas();
    assert!(masks(&h).is_empty());

    h.key("m");
    add(&mut h, SKY);
    h.send(Message::FilmPressed(h.id(RAW)));
    h.key("m");
    h.find_areas();
    assert!(masks(&h).is_empty());
    assert!(h.meta(JPEG).edits.masks.params.list.is_empty());
}

#[test]
fn the_sky_of_the_picture_left_does_not_land_on_the_one_looked_at_next() {
    let mut h = opened(JPEG);
    add(&mut h, SKY);
    h.send(Message::FilmPressed(h.id(RAW)));
    h.load();
    h.key("m");
    add(&mut h, SKY);
    let own = h.searches.pop().unwrap();
    assert_eq!(h.searches.len(), 1);
    h.find_areas();
    assert!(masks(&h).is_empty(), "that was the sky of the other one");
    assert!(!h.app.settled(), "its own is still looked for");
    h.searches.push(own);
    h.find_areas();
    assert!(h.app.viewer().unwrap().mask.unwrap().finding.is_none());
}

#[test]
fn a_mask_added_while_the_sky_is_looked_for_stays_beside_it() {
    let mut h = opened(JPEG);
    add(&mut h, SKY);
    add(&mut h, Kind::Brush);
    h.send(Message::Pointer(Pointer::Pressed(200.0, 200.0)));
    h.send(Message::Pointer(Pointer::Moved(260.0, 200.0)));
    h.send(Message::Before(true));
    h.find_areas();
    let kinds: Vec<Kind> = masks(&h).iter().map(|m| Kind::of(&m.shape)).collect();
    assert_eq!(kinds, [Kind::Brush, SKY]);
    let MaskShape::Brush(brush) = &masks(&h)[0].shape else {
        unreachable!()
    };
    assert_eq!(brush.strokes.len(), 1, "the stroke under way is kept");
    assert_eq!(h.viewer().selected_mask().unwrap().0, 1);
}

#[test]
fn a_picture_without_a_sky_says_so_and_changes_nothing() {
    let dir = TempDir::new("no-sky");
    image::RgbImage::from_pixel(64, 64, image::Rgb([60, 30, 10]))
        .save(dir.path().join("wood.png"))
        .unwrap();
    let mut h = Harness::open(dir);
    h.view("wood.png");
    h.key("m");
    add(&mut h, SKY);
    h.find_areas();
    assert!(masks(&h).is_empty() && h.writes.is_empty());
    let words = h.app.notice_words().unwrap();
    assert!(words.contains("No daytime sky was found"), "{words}");
    add(&mut h, SKY);
    assert_eq!(h.searches.len(), 1, "it can be asked again");
}

const SUBJECT: Kind = Kind::Area(AreaKind::Subject);

/// The mask tool on the JPEG, with the model for subjects turned on and taken for being here.
fn with_subjects() -> Harness {
    let mut h = opened(JPEG);
    h.send(Message::Recognize(Ask::Subjects(true)));
    h.send(Message::Heard(Heard::Models {
        here: vec![crema_library::SUBJECT],
        stored: true,
    }));
    h
}

fn answer(h: &mut Harness, found: Result<Option<Area>, String>) {
    let Effect::FindArea {
        session, request, ..
    } = h.searches.remove(0)
    else {
        unreachable!()
    };
    h.send(Message::AreaFound {
        session,
        request,
        of: AreaKind::Subject,
        found,
    });
}

#[test]
fn asking_for_the_subject_without_its_model_opens_the_settings() {
    let mut h = opened(JPEG);
    add(&mut h, SUBJECT);
    assert_eq!(h.app.dialog, Some(Dialog::Settings));
    assert!(h.searches.is_empty() && masks(&h).is_empty());
    assert!(!h.app.config.select_subject, "only the user turns it on");
    h.key("Escape");
    assert_eq!(h.app.scope(), Scope::Mask, "the tool is still open");

    h.send(Message::Recognize(Ask::Subjects(true)));
    add(&mut h, SUBJECT);
    assert_eq!(h.app.dialog, Some(Dialog::Settings), "not downloaded yet");
    h.key("Escape");
    h.send(Message::Heard(Heard::Models {
        here: vec![crema_library::SUBJECT],
        stored: true,
    }));
    h.send(Message::Recognize(Ask::Subjects(false)));
    add(&mut h, SUBJECT);
    assert_eq!(h.app.dialog, Some(Dialog::Settings), "switched off");
    h.key("Escape");
    assert!(h.searches.is_empty());
    h.send(Message::Recognize(Ask::Subjects(true)));
    add(&mut h, SUBJECT);
    assert_eq!(h.app.dialog, None);
    assert_eq!(h.searches.len(), 1);
}

#[test]
fn the_subject_becomes_a_mask_that_is_saved_and_one_step_to_undo() {
    let mut h = with_subjects();
    add(&mut h, SUBJECT);
    assert!(!h.app.settled(), "the search is part of what is under way");
    add(&mut h, SUBJECT);
    add(&mut h, SKY);
    assert_eq!(h.searches.len(), 1, "one search at a time");
    let area = Area::new(AreaKind::Subject, 2, 2, &[0, 80, 160, 255]).unwrap();
    answer(&mut h, Ok(Some(area.clone())));
    assert_eq!(masks(&h)[0].shape, MaskShape::Area(area));
    assert_eq!(Kind::of(&masks(&h)[0].shape).title(), "Subject");
    let added = masks(&h);
    h.flush_writes();
    let saved = xmp::read(h.app.library.asset(h.id(JPEG)).unwrap()).unwrap();
    assert_eq!(saved.edits.unwrap().masks.params.list, added);
    h.key("cmd+z");
    assert!(masks(&h).is_empty());
}

#[test]
fn a_picture_of_nothing_says_so_and_changes_nothing() {
    let mut h = with_subjects();
    add(&mut h, SUBJECT);
    answer(&mut h, Ok(None));
    assert!(masks(&h).is_empty() && h.writes.is_empty());
    let words = h.app.notice_words().unwrap();
    assert!(
        words.contains("Nothing in this picture stands out"),
        "{words}"
    );
    add(&mut h, SUBJECT);
    assert_eq!(h.searches.len(), 1, "it can be asked again");
}

#[test]
fn a_model_that_is_gone_after_all_says_why_and_is_looked_for_again() {
    let mut h = with_subjects();
    add(&mut h, SUBJECT);
    h.orders.clear();
    h.find_areas();
    assert!(masks(&h).is_empty());
    let words = h.app.notice_words().unwrap();
    assert!(words.contains("The subject was not looked for"), "{words}");
    assert!(matches!(h.orders.as_slice(), [Order::CheckModels]));
    h.send(Message::Heard(Heard::Models {
        here: Vec::new(),
        stored: false,
    }));
    add(&mut h, SUBJECT);
    assert_eq!(h.app.dialog, Some(Dialog::Settings));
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

    let mut h = stored(vec![gradient(0.5)]);
    let sidecar = h.app.library.asset(h.id(JPEG)).unwrap().sidecar_path();
    let text = fs::read_to_string(&sidecar).unwrap();
    fs::write(&sidecar, text.replace("shape.linear", "shape.subject")).unwrap();
    h.send(Message::WindowFocused);
    assert!(h.app.saves().edits_locked(h.id(JPEG)).is_some());
    h.key("m");
    assert_eq!(h.app.scope(), Scope::Viewer);
}

#[test]
fn turning_the_picture_leaves_a_mask_where_it_is_stored() {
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

#[test]
fn letting_go_while_the_original_shows_ends_the_drag() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Radial);
    let start = masks(&h);
    let from = handle(&h, Grip::Whole);
    h.send(Message::Pointer(Pointer::Pressed(from.0, from.1)));
    h.send(Message::Pointer(Pointer::Moved(from.0 + 60.0, from.1)));
    let moved = masks(&h);
    assert_ne!(moved, start);
    h.send(Message::Before(true));
    h.send(Message::Pointer(Pointer::Moved(from.0 + 90.0, from.1)));
    h.send(Message::Pointer(Pointer::Released));
    h.send(Message::Before(false));
    assert_eq!(h.viewer().drag(), None);
    assert_eq!(h.meta(JPEG).edits.masks.params.list, moved);

    add(&mut h, Kind::Brush);
    h.send(Message::Pointer(Pointer::Pressed(250.0, 250.0)));
    h.send(Message::Before(true));
    h.send(Message::Pointer(Pointer::Released));
    h.send(Message::Before(false));
    drag(&mut h, (250.0, 300.0), (330.0, 300.0));
    assert_eq!(strokes(&h).len(), 2);
    h.key("cmd+z");
    assert_eq!(strokes(&h).len(), 1, "each stroke is its own step");
}

#[test]
fn undo_brings_a_mask_back_without_moving_the_selection_to_it() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Linear);
    add(&mut h, Kind::Radial);
    h.send(Message::Mask(MaskEdit::Remove(0)));
    h.send(Message::Mask(MaskEdit::Select(0)));
    let selected = |h: &Harness| Kind::of(&h.viewer().selected_mask().unwrap().1.shape);
    assert_eq!(selected(&h), Kind::Radial);
    h.key("cmd+z");
    assert_eq!(masks(&h).len(), 2);
    assert_eq!(selected(&h), Kind::Radial);
    h.key("cmd+shift+z");
    assert_eq!(masks(&h).len(), 1);
    assert_eq!(selected(&h), Kind::Radial);
}

#[test]
fn only_masks_a_render_uses_can_be_selected() {
    let mut h = stored((0..300).map(|i| gradient(i as f32 / 300.0)).collect());
    h.key("m");
    let (index, _) = h.viewer().selected_mask().expect("a mask is selected");
    assert_eq!(index, Masks::MOST - 1);
    h.send(Message::Mask(MaskEdit::Select(256)));
    assert_eq!(h.viewer().selected_mask(), None);
}

#[test]
fn a_press_beside_the_picture_paints_only_within_the_brushs_reach() {
    let mut h = opened(JPEG);
    add(&mut h, Kind::Brush);
    let edge = screen(&h).on_screen([0.0, 0.5]);
    assert!(edge.0 > 20.0, "there is room beside the picture");
    let radius = |pixels: f32| Tip {
        radius: pixels / screen(&h).long_side(),
        ..Tip::default()
    };
    let (small, large) = (radius(5.0), radius(20.0));
    let at = (edge.0 - 10.0, edge.1);
    h.send(Message::Mask(MaskEdit::Tip(small)));
    drag(&mut h, at, at);
    assert!(strokes(&h).is_empty());
    h.send(Message::Mask(MaskEdit::Tip(large)));
    drag(&mut h, at, at);
    assert_eq!(strokes(&h).len(), 1);
}

#[test]
fn a_stroke_that_runs_out_of_room_ends_in_words() {
    let over = Stroke {
        erase: false,
        radius: 4.0,
        feather: 0.5,
        strength: 1.0,
        points: vec![[0.5, 0.5]; 998],
    };
    let mut h = stored(vec![Mask::new(MaskShape::Brush(Brush {
        strokes: vec![over],
    }))]);
    h.key("m");
    h.send(Message::Mask(MaskEdit::Tip(Tip {
        radius: 0.5,
        ..Tip::default()
    })));
    drag(&mut h, (200.0, 300.0), (600.0, 300.0));
    let held = strokes(&h);
    assert_eq!(held.len(), 2);
    assert!((2..8).contains(&held[1].points.len()), "{:?}", held[1]);
    assert_eq!(h.meta(JPEG).edits.masks.params.list, masks(&h));
    let words = h.app.notice_words().expect("it says why");
    assert!(words.contains("all the paint they can"), "{words}");
    drag(&mut h, (200.0, 300.0), (600.0, 300.0));
    assert_eq!(strokes(&h).len(), 2);
}

/// The middle, in logical pixels on the stage, of what differs by more than `levels`
/// between two renders of one view.
pub(super) fn changed(h: &Harness, a: &RenderJob, b: &RenderJob, levels: u8) -> (f32, f32) {
    let (a, b) = (a.run(), b.run());
    let bytes = |image: &Handle| match image {
        Handle::Rgba { pixels, .. } => pixels.to_vec(),
        other => panic!("{other:?} holds no pixels"),
    };
    let viewport = h.app.viewport();
    let view = h.viewer().view(viewport).unwrap();
    let on_stage = view.rect(b.placement, (b.width, b.height), viewport);
    let (mut x, mut y, mut n) = (0.0, 0.0, 0.0);
    let (a, b_bytes) = (bytes(&a.image), bytes(&b.image));
    assert_eq!(a.len(), b_bytes.len());
    for (i, (p, q)) in a.chunks(4).zip(b_bytes.chunks(4)).enumerate() {
        if (0..3).any(|c| p[c].abs_diff(q[c]) > levels) {
            x += (i as u32 % b.width) as f32 + 0.5;
            y += (i as u32 / b.width) as f32 + 0.5;
            n += 1.0;
        }
    }
    assert!(n > 0.0, "nothing changed");
    let k = h.app.scale_factor;
    (
        (on_stage.x + x / n * on_stage.width / b.width as f32) / k,
        (on_stage.y + y / n * on_stage.height / b.height as f32) / k,
    )
}

#[test]
fn paint_and_its_tint_land_under_the_pointer_on_a_turned_cropped_and_zoomed_picture() {
    let mut h = opened(JPEG);
    h.key("Escape");
    let turned = h.app.change(|e| {
        e.geometry.enabled = true;
        e.geometry.params.rotation = Rotation::Deg90;
        e.geometry.params.straighten_deg = 8.0;
        e.geometry.params.crop = Some(CropRect {
            x: 0.25,
            y: 0.2,
            width: 0.5,
            height: 0.55,
        });
    });
    h.perform(turned);
    h.key("m");
    for zoom in ["cmd+0", "cmd+1"] {
        h.key(zoom);
        h.render_all();
        add(&mut h, Kind::Brush);
        let index = masks(&h).len() - 1;
        let tip = Tip {
            radius: 20.0 / screen(&h).long_side(),
            ..Tip::default()
        };
        h.send(Message::Mask(MaskEdit::Tip(tip)));
        let (width, height) = h.app.viewport_logical();
        let at = (width * 0.47, height * 0.56);
        drag(&mut h, at, at);
        let tinted = h.renders.last().expect("the stroke was rendered").clone();
        assert_eq!(tinted.show_mask, Some(index));
        let plain = RenderJob {
            show_mask: None,
            ..tinted.clone()
        };
        h.send(Message::SetKnob(
            Knob::Mask(index as u8, MaskPart::Exposure),
            -5.0,
        ));
        h.send(Message::SlideReleased);
        let dark = h.renders.last().expect("the slider was rendered").clone();
        assert_eq!(dark.show_mask, None);
        for (what, job) in [("tint", &tinted), ("paint", &dark)] {
            let got = changed(&h, &plain, job, 8);
            let off = (got.0 - at.0).hypot(got.1 - at.1);
            assert!(off < 2.0, "{what} at {zoom} is {off} pixels off");
        }
    }
}

#[test]
fn reopening_sky_ignores_the_first_reply() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.view("a.jpg");
    h.key("m");
    add(&mut h, SKY);
    h.key("Escape");
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("m");
    add(&mut h, SKY);
    assert_eq!(h.searches.len(), 2);
    let second = h.searches.pop().unwrap();
    h.find_areas();
    assert_eq!(
        h.viewer().mask.unwrap().finding.map(|(of, _)| of),
        Some(AreaKind::Sky),
        "new request was cleared by the first reply"
    );
    h.searches.push(second);
    h.find_areas();
    assert!(h.viewer().mask.unwrap().finding.is_none());
}

#[test]
fn only_the_current_subject_search_adds_an_undo_step() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.view("a.jpg");
    h.send(Message::Recognize(Ask::Subjects(true)));
    h.send(Message::Heard(Heard::Models {
        here: vec![crema_library::SUBJECT],
        stored: true,
    }));
    for _ in 0..2 {
        h.key("m");
        add(&mut h, SUBJECT);
        if h.searches.len() == 1 {
            h.key("Escape");
        }
    }
    let first = Area::new(AreaKind::Subject, 1, 1, &[42]).unwrap();
    let second = Area::new(AreaKind::Subject, 1, 1, &[200]).unwrap();
    answer(&mut h, Ok(Some(first)));
    assert!(masks(&h).is_empty() && h.writes.is_empty());
    answer(&mut h, Ok(Some(second.clone())));
    assert_eq!(masks(&h)[0].shape, MaskShape::Area(second));
    h.key("cmd+z");
    assert!(masks(&h).is_empty());
}
