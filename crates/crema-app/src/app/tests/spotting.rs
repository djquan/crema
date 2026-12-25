//! The spot tool through `update`: what a click, a drag, and a key do, and what each leaves
//! to undo, against real decodes and renders.

use crema_core::{CropRect, Rotation, Spot, Spots};
use crema_io::xmp::{self, SidecarChange};

use super::masking::{changed, drag, screen};
use super::*;
use crate::keymap::Scope;
use crate::spot::{self, Circles};
use crate::viewer::{Pointer, Quality};

const RAW: &str = "P8020007.ORF";
const JPEG: &str = "IMG_4002.JPG";

fn spots(h: &Harness) -> Vec<Spot> {
    h.viewer().history().current().spots.params.list.clone()
}

fn opened(name: &str) -> Harness {
    let mut h = Harness::fixtures();
    h.view(name);
    h.key("s");
    assert_eq!(h.app.scope(), Scope::Spots);
    h
}

fn click(h: &mut Harness, at: (f32, f32)) {
    h.send(Message::Pointer(Pointer::Pressed(at.0, at.1)));
    h.send(Message::Pointer(Pointer::Released));
}

/// A place on the stage, by its share of the stage's size.
fn stage(h: &Harness, x: f32, y: f32) -> (f32, f32) {
    let (width, height) = h.app.viewport_logical();
    (width * x, height * y)
}

fn circles(h: &Harness, index: usize) -> Circles {
    spot::circles(&spots(h)[index], &screen(h)).expect("a render uses it")
}

fn source(h: &Harness, index: usize) -> (f32, f32) {
    circles(h, index).source.expect("Crema has chosen one")
}

fn near(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).hypot(a.1 - b.1) < 0.2
}

/// A folder of one photo whose sidecar holds `list`.
pub(super) fn stored(list: Vec<Spot>) -> Harness {
    let dir = TempDir::new("spots");
    let path = dir.copy(JPEG);
    let mut edits = EditParams::default();
    edits.spots.enabled = true;
    edits.spots.params.list = list;
    let change = SidecarChange {
        edits: Some(edits),
        ..SidecarChange::default()
    };
    xmp::write(&crate::testing::asset_at(&path), &change).unwrap();
    let mut h = Harness::open(dir);
    h.view(JPEG);
    h
}

/// Spots a damaged sidecar can hold and no tool makes.
pub(super) fn damaged() -> Vec<Spot> {
    let good = Spot {
        at: [0.5, 0.5],
        from: Some([0.6, 0.5]),
        radius: 0.02,
    };
    [f32::NAN, f32::INFINITY, -1.0, 1e30]
        .into_iter()
        .flat_map(|bad| {
            [
                Spot {
                    at: [bad, 0.5],
                    ..good
                },
                Spot {
                    from: Some([0.5, bad]),
                    ..good
                },
                Spot {
                    radius: bad,
                    ..good
                },
            ]
        })
        .collect()
}

#[test]
fn a_click_takes_out_a_spot_in_one_step_and_it_reaches_the_sidecar() {
    let mut h = opened(JPEG);
    let at = stage(&h, 0.45, 0.4);
    click(&mut h, at);
    let [placed] = spots(&h)[..] else {
        panic!("one spot: {:?}", spots(&h));
    };
    assert!(near(circles(&h, 0).place, at));
    assert_ne!(placed.from.expect("it has a source"), placed.at);
    assert_eq!(h.viewer().selected_spot().unwrap().0, 0);
    assert!(h.viewer().history().current().spots.enabled);
    assert_eq!(h.renders.last().unwrap().quality, Quality::Full);
    h.flush_writes();
    let saved = xmp::read(h.app.library.asset(h.id(JPEG)).unwrap()).unwrap();
    assert_eq!(saved.edits.unwrap(), *h.viewer().history().current());
    h.key("cmd+z");
    assert!(spots(&h).is_empty());
    assert_eq!(h.viewer().selected_spot(), None);
    assert!(!h.viewer().history().can_undo());
    h.key("cmd+shift+z");
    assert_eq!(spots(&h), [placed]);
}

#[test]
fn a_press_dragged_before_letting_go_places_the_spot_where_it_ends() {
    let mut h = opened(JPEG);
    let (from, to) = (stage(&h, 0.4, 0.4), stage(&h, 0.5, 0.6));
    let quality = drag(&mut h, from, to);
    assert_eq!(quality.last(), Some(&Quality::Full));
    assert_eq!(spots(&h).len(), 1);
    assert!(near(circles(&h, 0).place, to));
    let picture = h.viewer().pyramid().unwrap();
    let held = spots(&h)[0];
    assert_eq!(held.from, Some(picture.source_for(held.at, held.radius)));
    h.key("cmd+z");
    assert!(spots(&h).is_empty(), "placing it was one step");
}

#[test]
fn dragging_the_spot_takes_its_source_along_and_dragging_the_source_does_not() {
    let mut h = opened(JPEG);
    let at = stage(&h, 0.45, 0.45);
    click(&mut h, at);
    let (before, covered) = (circles(&h, 0), source(&h, 0));
    let by = (37.0, -21.0);
    let moved = |p: (f32, f32)| (p.0 + by.0, p.1 + by.1);
    drag(&mut h, before.place, moved(before.place));
    let after = circles(&h, 0);
    assert!(near(after.place, moved(before.place)));
    assert!(near(source(&h, 0), moved(covered)));

    let covered = source(&h, 0);
    drag(&mut h, covered, moved(covered));
    assert!(near(circles(&h, 0).place, after.place));
    assert!(near(source(&h, 0), moved(covered)));
    h.key("cmd+z");
    assert!(near(source(&h, 0), covered));
    h.key("cmd+z");
    assert!(near(circles(&h, 0).place, before.place));
    assert_eq!(spots(&h).len(), 1);
}

#[test]
fn neither_circle_can_be_dragged_out_of_the_picture() {
    let mut h = opened(JPEG);
    let at = stage(&h, 0.45, 0.45);
    click(&mut h, at);
    let source = source(&h, 0);
    drag(&mut h, source, (-4000.0, 9000.0));
    let place = circles(&h, 0).place;
    drag(&mut h, place, (9000.0, -4000.0));
    assert!(spots(&h)[0].is_sound(), "{:?}", spots(&h)[0]);
}

#[test]
fn a_press_on_a_circle_selects_its_spot_instead_of_adding_one() {
    let mut h = opened(JPEG);
    let (a, b) = (stage(&h, 0.3, 0.3), stage(&h, 0.6, 0.6));
    click(&mut h, a);
    click(&mut h, b);
    assert_eq!(h.viewer().selected_spot().unwrap().0, 1);
    let held = spots(&h);
    click(&mut h, (a.0 + 2.0, a.1 - 2.0));
    assert_eq!(h.viewer().selected_spot().unwrap().0, 0);
    assert_eq!(spots(&h), held);
    h.key("cmd+z");
    assert_eq!(spots(&h).len(), 1, "a click on a circle is no step");
}

#[test]
fn the_size_keys_and_slider_change_the_selected_spot_and_the_next_one() {
    let mut h = opened(JPEG);
    let next = h.viewer().spot_tip.radius;
    h.key("]");
    let larger = h.viewer().spot_tip.radius;
    assert!(larger > next);
    assert!(!h.viewer().history().can_undo(), "there is nothing to undo");
    let at = stage(&h, 0.5, 0.5);
    click(&mut h, at);
    assert_eq!(spots(&h)[0].radius, larger);
    h.key("[");
    assert!(spots(&h)[0].radius < larger);
    h.key("cmd+z");
    assert_eq!(spots(&h)[0].radius, larger);

    for t in [0.5, 0.6, 0.7] {
        h.send(Message::Spot(SpotEdit::Size(spot::size_at(t))));
        assert_eq!(h.renders.last().unwrap().quality, Quality::Draft);
    }
    h.send(Message::SlideReleased);
    let wide = spots(&h)[0];
    assert_eq!(wide.radius, spot::size_at(0.7));
    assert_eq!(h.meta(JPEG).edits.spots.params.list, [wide]);
    let [place, source] = [circles(&h, 0).place, source(&h, 0)];
    let apart = (place.0 - source.0).hypot(place.1 - source.1);
    assert!(
        apart > 2.0 * circles(&h, 0).radius,
        "it is covered from beside it, not from itself"
    );
    h.key("cmd+z");
    assert_eq!(spots(&h)[0].radius, larger, "one drag is one step");
}

#[test]
fn a_source_put_by_hand_stays_through_a_change_of_size() {
    let mut h = opened(JPEG);
    let at = stage(&h, 0.5, 0.5);
    click(&mut h, at);
    let long = screen(&h).long_side();
    h.send(Message::Spot(SpotEdit::Size(20.0 / long)));
    h.send(Message::SlideReleased);
    let chosen = source(&h, 0);
    let by_hand = (at.0 - 60.0, at.1 - 80.0);
    drag(&mut h, chosen, by_hand);
    assert!(near(source(&h, 0), by_hand));
    h.key("[");
    assert!(near(source(&h, 0), by_hand), "a smaller one keeps it");
    h.key("cmd+z");

    // The slider goes too far, where the circles would touch, and comes back.
    for radius in [40.0, 90.0, 30.0] {
        h.send(Message::Spot(SpotEdit::Size(radius / long)));
        let (from, circle) = (source(&h, 0), circles(&h, 0));
        let away = (from.0 - at.0, from.1 - at.1);
        assert!(away.0.hypot(away.1) > 2.0 * circle.radius);
        let turn = (away.0 * -80.0 - away.1 * -60.0) / away.0.hypot(away.1) / 100.0;
        assert!(turn.abs() < 0.01, "it stays on its side of the spot");
    }
    h.send(Message::SlideReleased);
    assert!(near(source(&h, 0), by_hand));
}

#[test]
fn a_new_spot_whose_drag_is_cut_short_is_covered_as_if_let_go_there() {
    let mut h = opened(JPEG);
    let (from, to) = (stage(&h, 0.3, 0.3), stage(&h, 0.55, 0.6));
    h.send(Message::Pointer(Pointer::Pressed(from.0, from.1)));
    h.send(Message::Pointer(Pointer::Moved(to.0, to.1)));
    let held = spots(&h);
    h.key("]");
    assert_eq!(spots(&h), held, "a size key waits for the drag to end");
    h.key("Escape");
    h.send(Message::Pointer(Pointer::Released));
    let [placed] = h.meta(JPEG).edits.spots.params.list[..] else {
        panic!("one spot");
    };
    let picture = h.viewer().pyramid().unwrap();
    let best = picture.source_for(placed.at, placed.radius);
    assert_eq!(placed.from, Some(best));
}

#[test]
fn two_specks_beside_each_other_can_both_be_clicked() {
    let mut h = opened(JPEG);
    let long = screen(&h).long_side();
    h.send(Message::Spot(SpotEdit::Size(3.0 / long)));
    let at = stage(&h, 0.5, 0.5);
    // The automatic source can land on the next speck and intercept its click.
    for (i, x) in [at.0, at.0 + 7.0].into_iter().enumerate() {
        click(&mut h, (x, at.1));
        assert_eq!(spots(&h).len(), i + 1);
        let from = source(&h, i);
        drag(&mut h, from, (x, at.1 - 50.0));
        assert!(near(circles(&h, i).place, (x, at.1)));
    }
    click(&mut h, (at.0 + 1.0, at.1 + 1.0));
    assert_eq!(spots(&h).len(), 2);
    assert_eq!(h.viewer().selected_spot().unwrap().0, 0);
}

#[test]
fn the_middle_button_pans_whatever_tool_is_open() {
    for tool in ["", "s", "m"] {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        if !tool.is_empty() {
            h.key(tool);
        }
        h.key("cmd+1");
        h.render_all();
        let edits = h.viewer().history().current().clone();
        let before = h.viewer().view(h.app.viewport()).unwrap().window;
        let at = stage(&h, 0.5, 0.5);
        h.send(Message::Pointer(Pointer::Grabbed(at.0, at.1)));
        h.send(Message::Pointer(Pointer::Moved(at.0 - 50.0, at.1 - 30.0)));
        h.send(Message::Pointer(Pointer::Released));
        let after = h.viewer().view(h.app.viewport()).unwrap().window;
        assert!(
            after.x > before.x && after.y > before.y,
            "{tool:?}: {before:?} to {after:?}"
        );
        assert_eq!(*h.viewer().history().current(), edits, "{tool:?}");
        h.send(Message::Pointer(Pointer::Moved(at.0, at.1)));
        assert_eq!(h.viewer().view(h.app.viewport()).unwrap().window, after);
    }
}

#[test]
fn a_size_past_what_a_render_takes_is_brought_back() {
    let mut h = opened(JPEG);
    for _ in 0..60 {
        h.key("]");
    }
    assert_eq!(h.viewer().spot_tip.radius, Spot::RADII.1);
    let at = stage(&h, 0.5, 0.5);
    click(&mut h, at);
    assert!(spots(&h)[0].is_sound());
    h.send(Message::Spot(SpotEdit::Size(7.0)));
    h.send(Message::SlideReleased);
    assert!(spots(&h)[0].is_sound());
    for _ in 0..60 {
        h.key("[");
    }
    assert!(spots(&h)[0].is_sound());
}

#[test]
fn delete_takes_the_selected_spot_and_never_the_photo() {
    let mut h = opened(JPEG);
    let at = stage(&h, 0.5, 0.5);
    click(&mut h, at);
    h.key("Delete");
    assert!(spots(&h).is_empty());
    assert!(!h.viewer().history().current().spots.enabled);
    h.key("Delete");
    h.key("3");
    assert_eq!(h.app.scope(), Scope::Spots);
    assert!(h.trash.is_empty());
    assert_eq!(h.meta(JPEG).rating.stars(), 0);
    h.key("cmd+z");
    assert_eq!(spots(&h).len(), 1);
    h.key("Escape");
    assert_eq!(h.app.scope(), Scope::Viewer);
    assert_eq!(spots(&h).len(), 1, "the spot stays");
}

#[test]
fn a_press_beside_the_picture_adds_nothing() {
    let mut h = opened(JPEG);
    let edge = screen(&h).on_screen([0.0, 0.5]);
    assert!(edge.0 > 20.0, "there is room beside the picture");
    click(&mut h, (edge.0 - 15.0, edge.1));
    assert!(spots(&h).is_empty());
    assert_eq!(h.viewer().drag(), None);
}

#[test]
fn a_spot_past_the_most_a_picture_holds_is_refused_in_words() {
    let small = |i: usize| Spot {
        at: [0.01 + 0.0002 * i as f32, 0.02],
        from: Some([0.3, 0.3]),
        radius: 0.001,
    };
    let mut h = stored((0..Spots::MOST).map(small).collect());
    h.key("s");
    let at = stage(&h, 0.5, 0.5);
    click(&mut h, at);
    assert_eq!(spots(&h).len(), Spots::MOST);
    let words = h.app.notice_words().expect("it says why");
    assert!(words.contains("at most 200 spots"), "{words}");
}

#[test]
fn undo_while_a_new_spot_is_held_drops_it() {
    let mut h = opened(JPEG);
    let at = stage(&h, 0.5, 0.5);
    h.send(Message::Pointer(Pointer::Pressed(at.0, at.1)));
    h.key("cmd+z");
    assert!(spots(&h).is_empty());
    h.send(Message::Pointer(Pointer::Moved(at.0 + 20.0, at.1)));
    h.send(Message::Pointer(Pointer::Released));
    assert!(spots(&h).is_empty());
    assert_eq!(h.viewer().selected_spot(), None);
}

#[test]
fn letting_go_while_the_original_shows_keeps_the_spot() {
    let mut h = opened(JPEG);
    let at = stage(&h, 0.5, 0.5);
    h.send(Message::Pointer(Pointer::Pressed(at.0, at.1)));
    h.send(Message::Before(true));
    h.send(Message::Pointer(Pointer::Moved(at.0 + 30.0, at.1)));
    h.send(Message::Pointer(Pointer::Released));
    h.send(Message::Before(false));
    assert_eq!(h.viewer().drag(), None);
    assert_eq!(h.meta(JPEG).edits.spots.params.list, spots(&h));
    assert!(near(circles(&h, 0).place, at));
}

#[test]
fn leaving_mid_press_keeps_the_spot_and_the_next_picture_keeps_the_size() {
    let mut h = opened(JPEG);
    h.key("]");
    let tip = h.viewer().spot_tip;
    let at = stage(&h, 0.5, 0.5);
    h.send(Message::Pointer(Pointer::Pressed(at.0, at.1)));
    h.send(Message::FilmPressed(h.id(RAW)));
    assert_eq!(h.meta(JPEG).edits.spots.params.list.len(), 1);
    assert_eq!(h.app.scope(), Scope::Viewer, "the tool closed");
    assert_eq!(h.viewer().spot_tip, tip);
}

#[test]
fn only_one_tool_is_open_at_a_time() {
    let mut h = opened(JPEG);
    h.send(Message::Mask(MaskEdit::Panel(true)));
    assert_eq!(h.app.scope(), Scope::Mask);
    assert!(h.viewer().spotting.is_none());
    h.send(Message::Spot(SpotEdit::Panel(true)));
    assert_eq!(h.app.scope(), Scope::Spots);
    assert!(h.viewer().mask.is_none());
    h.send(Message::Action(Action::OpenCrop));
    assert_eq!(h.app.scope(), Scope::Crop);
    h.key("Escape");
    assert_eq!(h.app.scope(), Scope::Viewer);
}

#[test]
fn the_tool_stays_shut_until_the_picture_is_decoded_and_where_edits_are_locked() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    h.key("s");
    assert_eq!(h.app.scope(), Scope::Viewer);

    let mut h = stored(vec![damaged()[2]]);
    let sidecar = h.app.library.asset(h.id(JPEG)).unwrap().sidecar_path();
    let text = fs::read_to_string(&sidecar).unwrap();
    fs::write(&sidecar, text.replace("radius", "width")).unwrap();
    h.send(Message::WindowFocused);
    assert!(h.app.saves().edits_locked(h.id(JPEG)).is_some());
    h.key("s");
    assert_eq!(h.app.scope(), Scope::Viewer);
}

#[test]
fn spots_no_render_uses_do_not_stop_the_tool() {
    let mut h = stored(damaged());
    h.key("s");
    let at = stage(&h, 0.5, 0.5);
    click(&mut h, at);
    let held = spots(&h).len();
    assert_eq!(held, damaged().len() + 1);
    assert_eq!(h.viewer().selected_spot().unwrap().0, held - 1);
}

#[test]
fn a_spot_lands_under_the_pointer_on_a_turned_cropped_and_zoomed_picture() {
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
    h.key("s");
    for zoom in ["cmd+0", "cmd+1"] {
        h.key(zoom);
        h.render_all();
        h.send(Message::Spot(SpotEdit::Size(25.0 / screen(&h).long_side())));
        let at = stage(&h, 0.47, 0.56);
        h.send(Message::Pointer(Pointer::Pressed(at.0, at.1)));
        h.send(Message::Pointer(Pointer::Released));
        // Covered from far away, so that the whole disc changes.
        let source = source(&h, spots(&h).len() - 1);
        let far = stage(&h, 0.15, 0.2);
        drag(&mut h, source, far);
        let healed = h.renders.last().expect("the spot was rendered").clone();
        let mut plain = healed.clone();
        plain.edits.spots = Default::default();
        let got = changed(&h, &plain, &healed, 0);
        let off = (got.0 - at.0).hypot(got.1 - at.1);
        assert!(off < 2.0, "the change at {zoom} is {off} pixels off");
        h.key("Delete");
    }
}

#[test]
fn plain_paste_leaves_spots_and_paste_special_can_carry_them() {
    let mut h = opened(JPEG);
    let at = stage(&h, 0.5, 0.5);
    click(&mut h, at);
    let held = spots(&h);
    h.key("Escape");
    h.send(Message::SetKnob(Knob::Exposure, 0.5));
    h.key("shift+cmd+c");
    h.send(Message::FilmPressed(h.id(RAW)));
    h.key("shift+cmd+v");
    assert_eq!(h.meta(RAW).edits.tone.params.exposure_ev, 0.5);
    assert!(h.meta(RAW).edits.spots.params.list.is_empty());
    h.key("alt+shift+cmd+v");
    let sheet = h.app.paste_sheet().expect("Paste Special opens");
    assert!(!sheet.sections[Section::Spots as usize]);
    h.send(Message::PasteSection(Section::Spots));
    h.key("Enter");
    let open: Vec<Spot> = held
        .iter()
        .map(|spot| Spot {
            from: None,
            ..*spot
        })
        .collect();
    assert_eq!(h.meta(RAW).edits.spots.params.list, open);
}

/// The RAW's only spot pasted onto the JPEG, which is then opened.
fn pasted() -> (Harness, Spot) {
    let mut h = opened(RAW);
    let at = stage(&h, 0.5, 0.5);
    click(&mut h, at);
    let copied = spots(&h)[0];
    h.key("Escape");
    h.key("shift+cmd+c");
    h.key("g");
    let onto = h.app.library.position(h.id(JPEG)).unwrap();
    h.click(onto, Mods::NONE);
    h.key("alt+shift+cmd+v");
    h.send(Message::PasteSection(Section::Spots));
    h.key("Enter");
    h.flush_writes();
    h.view(JPEG);
    (h, copied)
}

#[test]
fn a_pasted_spot_is_covered_from_the_photo_it_lands_on() {
    let (mut h, copied) = pasted();
    let [shown] = spots(&h)[..] else {
        panic!("one spot");
    };
    assert_eq!((shown.at, shown.radius), (copied.at, copied.radius));
    let picture = h.viewer().pyramid().unwrap();
    let best = picture.source_for(copied.at, copied.radius);
    assert_eq!(shown.from, Some(best));
    assert_eq!(h.meta(JPEG).edits.spots.params.list[0].from, None);
    let full = crema_pipeline::OutputSpec::Full;
    let render = |edits| crema_pipeline::render(picture.top(), edits, full).rgba8;
    assert!(
        render(&h.meta(JPEG).edits) == render(h.viewer().history().current()),
        "an export holds what is shown"
    );

    h.send(Message::SetKnob(Knob::Exposure, 0.5));
    assert_eq!(h.meta(JPEG).edits.spots.params.list, [shown]);
    h.key("cmd+z");
    assert_eq!(spots(&h), [shown], "only the exposure is undone");
}

#[test]
fn looking_at_a_photo_with_pasted_spots_changes_nothing_in_it() {
    let (mut h, _) = pasted();
    h.send(Message::FilmPressed(h.id(RAW)));
    h.load();
    h.flush_writes();
    let saved = xmp::read(h.app.library.asset(h.id(JPEG)).unwrap()).unwrap();
    assert_eq!(saved.edits.unwrap().spots.params.list[0].from, None);
}

#[test]
fn a_source_chosen_for_a_pasted_spot_is_no_step_to_undo() {
    let (mut h, _) = pasted();
    h.send(Message::SetKnob(Knob::Exposure, 0.5));
    h.send(Message::FilmPressed(h.id(RAW)));
    // Changed in the grid while it is not open, which leaves the source open again.
    let open = h.meta(JPEG).edits.clone();
    let mut open = EditParams {
        spots: open.spots.clone(),
        ..EditParams::default()
    };
    open.spots.params = open.spots.params.unsourced();
    let id = h.id(JPEG);
    h.app.library.meta_mut(id).unwrap().edits = open;
    for _ in 0..3 {
        h.view(JPEG);
        assert!(spots(&h)[0].from.is_some());
        h.send(Message::FilmPressed(h.id(RAW)));
    }
    h.view(JPEG);
    h.key("cmd+z");
    let tone = &h.viewer().history().current().tone.params;
    assert_eq!(tone.exposure_ev, 0.5, "one step back is the exposure");
}
