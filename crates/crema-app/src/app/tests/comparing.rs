//! Compare through `update`: entering and leaving, swap, the pinned side, synchronized
//! pan, ratings on the focused side, and renders kept apart per side, against real decodes.

use std::sync::Weak;

use super::*;
use crate::compare::{Back, Compare, Pane};
use crate::keymap::Scope;
use crate::viewer::{Pointer, Quality, Zoom};

const JPEG: &str = "IMG_4002.JPG";
const DNG: &str = "IMG_4095.DNG";
const OTHER: &str = "IMG_4103.DNG";

/// The fixtures with `JPEG` focused and `DNG` selected too, in the grid.
fn two_selected() -> Harness {
    let mut h = Harness::fixtures();
    let (a, b) = (h.position(DNG), h.position(JPEG));
    h.click(a, Mods::NONE);
    h.click(b, Mods::COMMAND);
    assert_eq!(h.focused().as_deref(), Some(JPEG));
    h
}

impl Harness {
    fn position(&self, name: &str) -> usize {
        self.app.library.position(self.id(name)).unwrap()
    }

    fn compare(&self) -> &Compare {
        self.app.compare().expect("compare is open")
    }

    /// The names on the left and right.
    fn sides(&self) -> (String, String) {
        let c = self.compare();
        (
            name(&self.app, c.left.asset),
            name(&self.app, c.right.asset),
        )
    }

    /// Opens compare on the selection and lets both sides decode and render.
    fn compare_loaded(&mut self) {
        self.key("k");
        self.load();
        self.render_all();
        assert!(self.app.settled(), "both sides are on screen");
    }
}

#[test]
fn compare_needs_two_selected() {
    let mut h = Harness::fixtures();
    h.click(h.position(JPEG), Mods::NONE);
    h.key("k");
    assert!(h.app.compare().is_none());
    assert!(h.app.notice_words().is_some_and(|n| n.contains("two")));
    assert!(h.opens.is_empty());
}

#[test]
fn compare_pins_the_focus_left_and_shows_the_other_right() {
    let mut h = two_selected();
    h.compare_loaded();
    assert_eq!(h.app.scope(), Scope::Compare);
    assert_eq!(h.sides(), (JPEG.to_string(), DNG.to_string()));
    assert_eq!(
        h.focused().as_deref(),
        Some(DNG),
        "the right side is the selection"
    );
    assert_eq!(h.selected().len(), 2, "and the selection is kept");
    assert_eq!(
        h.app.pinned(),
        Some(h.id(JPEG)),
        "the grid marks the pinned picture"
    );
    let c = h.compare();
    assert_eq!(
        h.app.live_sessions().collect::<Vec<_>>(),
        [c.left.session, c.right.session],
        "both sides' work is wanted"
    );
    let (vw, vh) = h.app.pane_viewport();
    for side in [&c.left, &c.right] {
        let frame = side.frame.as_ref().unwrap();
        assert!(
            frame.width as f32 <= vw + 1.0 && frame.height as f32 <= vh + 1.0,
            "each side renders for its own half: {}x{} in {vw}x{vh}",
            frame.width,
            frame.height
        );
    }
    let left_frame = c.left.frame.as_ref().unwrap().width;
    let right_frame = c.right.frame.as_ref().unwrap().width;
    assert_ne!(left_frame, 0);
    assert_ne!(right_frame, 0);
}

#[test]
fn entering_from_the_viewer_keeps_its_session_on_the_left() {
    let mut h = two_selected();
    h.send(Message::Action(Action::Open));
    h.load();
    h.render_all();
    let session = h.viewer().session;
    h.key("k");
    assert_eq!(
        h.compare().left.session,
        session,
        "no second decode of the left"
    );
    assert_eq!(h.opens.len(), 1, "only the right side opens");
    assert_eq!(h.compare().back, Back::Viewer);
    h.load();
    h.render_all();
    h.key("Escape");
    assert_eq!(
        h.viewing().as_deref(),
        Some(DNG),
        "back to the viewer on the selection"
    );
    assert_eq!(h.app.scope(), Scope::Viewer);
}

#[test]
fn escape_from_compare_entered_in_the_grid_goes_back_to_the_grid() {
    let mut h = two_selected();
    h.compare_loaded();
    h.key("Escape");
    assert!(h.app.compare().is_none() && h.app.viewer().is_none());
    assert_eq!(h.app.scope(), Scope::Grid);
    assert!(
        h.app.live_sessions().next().is_none(),
        "the workers let both sides go"
    );
    assert_eq!(h.app.pinned(), None);
    h.compare_loaded();
    h.key("k");
    assert_eq!(h.app.scope(), Scope::Grid, "K leaves too");
}

#[test]
fn swap_exchanges_the_sides_and_the_right_stays_the_selection() {
    let mut h = two_selected();
    h.compare_loaded();
    let (left, right) = (h.compare().left.session, h.compare().right.session);
    h.send(Message::Action(Action::SwapCompare));
    assert_eq!(h.sides(), (DNG.to_string(), JPEG.to_string()));
    assert_eq!(
        (h.compare().left.session, h.compare().right.session),
        (right, left),
        "the same sessions, exchanged"
    );
    assert_eq!(h.focused().as_deref(), Some(JPEG));
    assert!(h.opens.is_empty(), "nothing decodes again");
}

#[test]
fn select_left_item_leaves_for_the_viewer_on_the_pinned_picture() {
    let mut h = two_selected();
    h.compare_loaded();
    let left = h.compare().left.session;
    h.send(Message::Action(Action::SelectLeft));
    assert_eq!(h.viewing().as_deref(), Some(JPEG));
    assert_eq!(h.viewer().session, left);
    assert!(h.opens.is_empty(), "its picture is already decoded");
    assert!(
        h.viewer().frame.is_some(),
        "and on screen until the one-up render lands"
    );
    assert_eq!(h.selected(), [JPEG]);
}

#[test]
fn ratings_and_flags_go_to_the_focused_side() {
    let mut h = two_selected();
    h.compare_loaded();
    assert_eq!(h.compare().focus, Pane::Right);
    h.key("3");
    assert_eq!(h.meta(DNG).rating.stars(), 3);
    assert_eq!(h.meta(JPEG).rating.stars(), 0, "not the whole selection");
    h.send(Message::PanePointer(
        Pane::Left,
        Pointer::Pressed(10.0, 10.0),
    ));
    h.send(Message::PanePointer(Pane::Left, Pointer::Released));
    assert_eq!(h.compare().focus, Pane::Left, "a click focuses a side");
    h.key("5");
    h.key("p");
    assert_eq!(h.meta(JPEG).rating.stars(), 5);
    assert_eq!(h.meta(JPEG).flag, Flag::Picked);
    assert_eq!(h.meta(DNG).rating.stars(), 3);
    h.key("Tab");
    assert_eq!(h.compare().focus, Pane::Right);
    h.key("x");
    assert_eq!(h.meta(DNG).flag, Flag::Rejected);
    assert_eq!(h.meta(JPEG).flag, Flag::Picked);
    assert_eq!(h.writes.len(), 4, "one write per change");
}

#[test]
fn synchronized_pan_mirrors_zoom_and_pan_and_renders_both_sides() {
    let mut h = two_selected();
    h.compare_loaded();
    h.key("cmd+1");
    assert_ne!(h.compare().right.zoom, Zoom::Fit);
    assert_eq!(
        h.compare().left.zoom,
        Zoom::Fit,
        "unsynchronized, one side zooms"
    );
    h.render_all();
    h.key("s");
    assert!(h.compare().sync);
    assert_eq!(
        h.compare().left.zoom,
        h.compare().right.zoom,
        "turning it on matches the sides"
    );
    h.render_all();

    h.renders.clear();
    h.send(Message::PanePointer(
        Pane::Left,
        Pointer::Pressed(300.0, 300.0),
    ));
    h.send(Message::PanePointer(
        Pane::Left,
        Pointer::Moved(250.0, 280.0),
    ));
    let sessions: Vec<u64> = h.renders.iter().map(|j| j.session).collect();
    let c = h.compare();
    assert_eq!(
        sessions,
        [c.left.session, c.right.session],
        "both sides draft"
    );
    assert!(h.renders.iter().all(|j| j.quality == Quality::Draft));
    assert_eq!(c.left.zoom, c.right.zoom);
    h.send(Message::PanePointer(Pane::Left, Pointer::Released));
    assert!(
        h.renders
            .iter()
            .rev()
            .take(2)
            .all(|j| j.quality == Quality::Full)
    );
    h.render_all();
    assert!(h.app.settled());

    h.key("s");
    h.renders.clear();
    let right = h.compare().right.zoom;
    h.send(Message::PanePointer(
        Pane::Left,
        Pointer::Pressed(300.0, 300.0),
    ));
    h.send(Message::PanePointer(
        Pane::Left,
        Pointer::Moved(200.0, 300.0),
    ));
    assert_eq!(
        h.renders.len(),
        1,
        "unsynchronized, only the dragged side renders"
    );
    assert_eq!(h.compare().right.zoom, right);
}

#[test]
fn a_stale_render_for_one_side_is_dropped_without_touching_the_other() {
    let mut h = two_selected();
    h.compare_loaded();
    h.renders.clear();
    h.key("cmd+=");
    h.key("cmd+=");
    let (right, left) = (h.compare().right.session, h.compare().left.session);
    let jobs: Vec<RenderJob> = std::mem::take(&mut h.renders);
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|j| j.session == right));
    let newer = jobs[1].run();
    let older = jobs[0].run();
    h.send(Message::Rendered {
        session: right,
        generation: jobs[1].generation,
        result: Ok(newer),
    });
    h.send(Message::Rendered {
        session: right,
        generation: jobs[0].generation,
        result: Ok(older),
    });
    let shown = h.compare().right.frame.as_ref().unwrap().generation;
    assert_eq!(
        shown, jobs[1].generation,
        "the older render arriving late is dropped"
    );
    let left_frame = h.compare().left.frame.as_ref().unwrap().generation;
    assert!(
        left_frame > 0 && h.compare().left.settled(),
        "the left side is untouched"
    );
    assert_ne!(left, right);
}

#[test]
fn the_right_side_follows_navigation_and_only_two_pyramids_stay() {
    let mut h = two_selected();
    h.compare_loaded();
    let left = h.compare().left.session;
    let pyramid = |v: &Viewer| Arc::downgrade(v.pyramid().unwrap());
    let old_right: Weak<Pyramid> = pyramid(&h.compare().right);
    let old_session = h.compare().right.session;
    let viewport = h.app.pane_viewport();
    let stale = h
        .compare_mut()
        .right
        .render(Quality::Full, viewport)
        .unwrap()
        .job;

    h.key("Right");
    assert_eq!(h.sides(), (JPEG.to_string(), OTHER.to_string()));
    assert_eq!(h.compare().left.session, left, "the pinned side stays");
    assert!(h.app.live_sessions().all(|id| id != old_session));
    let frame = stale.run();
    drop(stale);
    h.send(Message::Rendered {
        session: old_session,
        generation: 99,
        result: Ok(frame),
    });
    assert_ne!(
        h.compare().right.frame.as_ref().map(|f| f.generation),
        Some(99),
        "a render for the side's old picture is dropped"
    );
    h.renders.clear();
    assert!(
        old_right.upgrade().is_none(),
        "the old right pyramid is gone"
    );
    h.load();
    h.render_all();
    assert_eq!(h.sides().1, OTHER);
    assert!(h.app.settled());
    assert!(h.compare().left.pyramid().is_some());

    h.send(Message::FilmPressed(h.id(DNG)));
    assert_eq!(
        h.sides(),
        (JPEG.to_string(), DNG.to_string()),
        "the filmstrip moves the right"
    );
    h.send(Message::FilmPressed(h.id(JPEG)));
    assert_eq!(
        h.sides(),
        (JPEG.to_string(), DNG.to_string()),
        "but not onto the pinned picture"
    );
    assert_eq!(h.selected(), [JPEG, DNG]);
}

#[test]
fn arrows_move_the_right_side_past_the_pinned_picture_and_keep_two_selected() {
    let mut h = two_selected();
    h.compare_loaded();
    assert_eq!(h.sides(), (JPEG.to_string(), DNG.to_string()));
    let names = h.names();
    let before = names[h.position(JPEG) - 1].clone();
    h.key("Left");
    assert_eq!(
        h.sides(),
        (JPEG.to_string(), before.clone()),
        "past the pinned"
    );
    assert_eq!(h.selected(), [before.clone(), JPEG.to_string()]);
    assert_eq!(h.focused(), Some(before));
    h.key("Right");
    assert_eq!(h.sides(), (JPEG.to_string(), DNG.to_string()));
    assert_eq!(h.selected(), [JPEG, DNG]);
    h.key("3");
    assert_eq!(h.meta(DNG).rating.stars(), 3, "the keys act on the right");
    assert_eq!(h.meta(JPEG).rating.stars(), 0);
}

#[test]
fn an_arrow_toward_a_pinned_picture_at_the_end_stays_put() {
    let mut h = Harness::fixtures();
    let (first, second) = (h.names()[0].clone(), h.names()[1].clone());
    h.click(1, Mods::NONE);
    h.click(0, Mods::COMMAND);
    h.compare_loaded();
    assert_eq!(h.sides(), (first.clone(), second.clone()));
    h.key("Left");
    assert_eq!(h.sides(), (first, second));
    assert_eq!(h.app.selection.len(), 2);
}

#[test]
fn compare_closes_when_the_pinned_picture_is_trashed() {
    let mut h = two_selected();
    h.compare_loaded();
    let jpeg = h.id(JPEG);
    h.send(Message::Trashed(vec![(jpeg, Ok(()))]));
    assert!(h.app.compare().is_none());
    assert_eq!(h.app.pinned(), None);
}

impl Harness {
    fn compare_mut(&mut self) -> &mut Compare {
        self.app.compare_mut().expect("compare is open")
    }
}

/// Flags these fixtures, filters to the flagged, and opens compare with `pinned` on the
/// left and `right` on the right.
fn flagged_compare(flagged: &[&str], pinned: &str, right: &str) -> Harness {
    let mut h = Harness::fixtures();
    for name in flagged {
        h.click(h.position(name), Mods::NONE);
        h.key("p");
    }
    h.send(Message::FilterFlag(RuleFlag::Picked));
    h.click(h.position(right), Mods::NONE);
    h.click(h.position(pinned), Mods::COMMAND);
    h.compare_loaded();
    assert_eq!(h.sides(), (pinned.to_string(), right.to_string()));
    h
}

#[test]
fn a_right_side_leaving_the_filter_moves_to_the_next_item_never_the_pinned_one() {
    let mut names = vec![JPEG, DNG, OTHER];
    let h = Harness::fixtures();
    names.sort_by_key(|n| h.position(n));
    let [first, second, third] = names[..] else {
        panic!("three names");
    };
    let mut h = flagged_compare(&names, first, second);
    h.key("x");
    assert_eq!(
        h.sides(),
        (first.to_string(), third.to_string()),
        "the next one in the filtered list"
    );
    assert_eq!(h.selected().len(), 2, "both sides stay selected");
    h.load();
    h.render_all();
    assert!(h.app.settled());

    let mut h = flagged_compare(&names, third, second);
    h.key("x");
    assert_eq!(
        h.sides(),
        (third.to_string(), first.to_string()),
        "past the pinned end, the one before it"
    );
}

#[test]
fn compare_closes_when_only_the_pinned_item_is_left() {
    let mut names = vec![JPEG, DNG];
    let h = Harness::fixtures();
    names.sort_by_key(|n| h.position(n));
    let mut h = flagged_compare(&names, names[0], names[1]);
    h.key("x");
    assert!(h.app.compare().is_none(), "nothing left to compare with");
    assert_eq!(h.focused().as_deref(), Some(names[0]));
}

#[test]
fn compare_decodes_nothing_ahead() {
    let mut h = two_selected();
    h.compare_loaded();
    assert_eq!(h.next, None, "entering guesses nothing");
    h.key("Right");
    assert_eq!(h.next, None, "following the focus guesses nothing");
}

#[test]
fn edits_pasted_in_compare_survive_the_next_change_in_the_viewer() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.view("c.jpg");
    h.send(Message::SetKnob(Knob::Clarity, 0.5));
    h.key("shift+cmd+c");
    h.key("Escape");
    h.click(0, Mods::NONE);
    h.click(1, Mods::COMMAND);
    h.compare_loaded();
    h.key("shift+cmd+v");
    let clarity = |e: &EditParams| e.detail.params.clarity;
    for side in [&h.compare().left, &h.compare().right] {
        assert_eq!(
            clarity(side.history().current()),
            0.5,
            "each side shows the paste at once"
        );
    }
    h.send(Message::Action(Action::SelectLeft));
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    let left = h.viewing().unwrap();
    assert_eq!(h.meta(&left).edits.tone.params.exposure_ev, 1.0);
    assert_eq!(clarity(&h.meta(&left).edits), 0.5);
}

#[test]
fn trash_and_copy_edits_act_on_the_focused_side() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Clarity, 0.5));
    h.key("Escape");
    h.click(1, Mods::NONE);
    h.click(0, Mods::COMMAND);
    h.compare_loaded();
    assert_eq!(h.sides(), ("a.jpg".into(), "b.jpg".into()));
    h.key("Tab");
    h.key("shift+cmd+c");
    let copied = h.app.clipboard.as_ref().unwrap();
    assert_eq!(copied.edits, h.meta("a.jpg").edits);

    h.key("Delete");
    assert_eq!(h.app.dialog, Some(Dialog::Trash(vec![h.id("a.jpg")])));
    h.key("Enter");
    h.flush_writes();
    let moved: Vec<AssetId> = h.trash[0].iter().map(|photo| photo.id).collect();
    assert_eq!(moved, [h.id("a.jpg")]);
}

#[test]
fn waiting_for_compare_names_the_broken_picture_even_when_the_other_side_renders() {
    use crate::script::{Op, Script, Step};
    use std::time::Instant;

    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    fs::write(h.path("b.jpg"), b"damaged").unwrap();
    h.click(0, Mods::NONE);
    h.click(1, Mods::COMMAND);
    h.key("k");
    h.load();
    h.render_all();
    assert!(h.compare().right.frame.is_some());
    for step in [Step::WaitRender, Step::WaitAuto] {
        let mut script = Script::new(vec![step], PathBuf::new());
        let ops = script.tick(&h.app, Instant::now(), Duration::ZERO);
        assert!(matches!(&ops[..], [Op::Fail(reason)] if reason.contains("b.jpg")));
    }
    h.key("Escape");
    assert!(h.app.render_failure().is_none());
}

#[test]
fn compare_only_renders_a_picture_when_it_changes() {
    let mut h = two_selected();
    h.key("k");
    h.load();
    let left = h.compare().left.session;
    let right = h.compare().right.session;
    assert_eq!(
        h.renders.iter().map(|job| job.session).collect::<Vec<_>>(),
        [left, right]
    );
    h.render_all();
    for event in [Pointer::Pressed(90., 80.), Pointer::Released] {
        h.send(Message::PanePointer(Pane::Left, event));
    }
    h.key("s");
    h.key("s");
    h.send(Message::Action(Action::SwapCompare));
    assert!(
        h.renders.is_empty(),
        "click, link equal zooms and swap keep the displayed frames"
    );
    assert!(h.app.settled());
    h.send(Message::FilmPressed(h.id(OTHER)));
    h.load();
    assert_eq!(h.renders.len(), 1);
    assert_eq!(h.renders[0].session, h.compare().right.session);
    assert_eq!(h.compare().left.session, right);
    h.send(Message::Action(Action::SwapCompare));
    assert_eq!(h.renders.len(), 1, "the pending frame follows its photo");
    h.render_all();
    assert!(h.app.settled());
    assert_eq!(h.sides(), (OTHER.to_owned(), DNG.to_owned()));
}

#[test]
fn leaving_compare_twice_cannot_reopen_it_or_drop_the_viewer() {
    let mut h = two_selected();
    h.send(Message::Action(Action::Open));
    h.load();
    h.render_all();
    let first = h.viewer().session;
    for action in [Action::LeaveCompare, Action::SelectLeft] {
        h.send(Message::Action(action));
        assert_eq!(h.viewer().session, first);
    }
    assert!(h.opens.is_empty());
    assert!(h.renders.is_empty());
    h.send(Message::Before(true));
    h.compare_loaded();
    assert!(
        !h.compare().left.before,
        "a held key must not leave a pane showing the original"
    );
    h.send(Message::Action(Action::SelectLeft));
    h.send(Message::Action(Action::SelectLeft));
    assert_eq!(h.viewer().session, first);
    assert!(!h.viewer().before);
}

#[test]
fn swapping_during_a_pan_finishes_the_draft_on_its_own_photo() {
    let mut h = two_selected();
    h.compare_loaded();
    h.key("cmd+1");
    h.render_all();
    for event in [Pointer::Pressed(210., 220.), Pointer::Moved(160., 180.)] {
        h.send(Message::PanePointer(Pane::Right, event));
    }
    let moving = h.compare().right.session;
    assert_eq!(h.renders.len(), 1);
    assert_eq!(h.renders[0].quality, Quality::Draft);
    h.send(Message::Action(Action::SwapCompare));
    assert_eq!(h.renders.len(), 2);
    assert_eq!(h.renders[1].session, moving);
    assert_eq!(h.renders[1].quality, Quality::Full);
    h.send(Message::PanePointer(Pane::Right, Pointer::Released));
    h.render_all();
    assert!(h.app.settled());
    let zoom = h.compare().left.zoom;
    h.send(Message::PanePointer(Pane::Left, Pointer::Moved(210., 260.)));
    assert!(h.renders.is_empty());
    assert_eq!(h.compare().left.zoom, zoom);
}

#[test]
fn changing_the_other_picture_mid_pan_still_finishes_the_pinned_frame() {
    let mut h = two_selected();
    h.compare_loaded();
    h.key("s");
    h.key("cmd+1");
    h.render_all();
    for event in [Pointer::Pressed(300., 280.), Pointer::Moved(220., 190.)] {
        h.send(Message::PanePointer(Pane::Right, event));
    }
    h.render_all();
    assert!(!h.app.settled());
    h.send(Message::FilmPressed(h.id(OTHER)));
    h.send(Message::PanePointer(Pane::Right, Pointer::Released));
    h.load();
    h.render_all();
    assert!(h.app.settled());
    assert_eq!(h.compare().left.zoom, h.compare().right.zoom);
}

fn clipping_pair() -> Harness {
    let dir = TempDir::new("compare-clipping");
    for (name, value) in [("a.png", 255), ("b.png", 0), ("c.png", 255)] {
        image::RgbImage::from_pixel(120, 90, image::Rgb([value; 3]))
            .save(dir.path().join(name))
            .unwrap();
    }
    let mut h = Harness::open(dir);
    h.click(1, Mods::NONE);
    h.click(0, Mods::COMMAND);
    h
}

fn pixel(viewer: &Viewer) -> [u8; 3] {
    let Handle::Rgba { pixels, .. } = &viewer.frame.as_ref().unwrap().image else {
        panic!("an RGBA picture");
    };
    pixels[..3].try_into().unwrap()
}

#[test]
fn clipping_warnings_follow_both_photos_without_changing_them() {
    let mut h = clipping_pair();
    h.compare_loaded();
    let plain = (pixel(&h.compare().left), pixel(&h.compare().right));
    assert_eq!(plain, ([255; 3], [0; 3]));
    h.key("j");
    assert_eq!(h.renders.len(), 2);
    assert!(h.renders.iter().all(|job| job.clipping));
    h.render_all();
    let red = pixel(&h.compare().left);
    let blue = pixel(&h.compare().right);
    assert!(red[0] > 200 && red[1] < 100 && red[2] < 100, "{red:?}");
    assert!(blue[0] < 100 && blue[1] < 100 && blue[2] >= 200, "{blue:?}");
    h.key("shift+s");
    assert_eq!(h.sides(), ("b.png".into(), "a.png".into()));
    assert!(h.renders.is_empty());
    assert_eq!(
        (pixel(&h.compare().left), pixel(&h.compare().right)),
        (blue, red)
    );
    h.send(Message::FilmPressed(h.id("c.png")));
    h.load();
    h.render_all();
    assert_eq!(pixel(&h.compare().right), red);
    h.key("Tab");
    h.key("j");
    h.render_all();
    assert_eq!(
        (pixel(&h.compare().left), pixel(&h.compare().right)),
        (plain.1, plain.0)
    );
    h.key("Escape");
    assert!(h.writes.is_empty());
    assert!(!h.path("a.png.xmp").exists());
}

#[test]
fn both_sides_inherit_the_viewers_clipping_warning_even_while_loading() {
    let mut h = clipping_pair();
    h.send(Message::Action(Action::Open));
    h.key("j");
    h.key("k");
    h.load();
    h.render_all();
    let c = h.compare();
    assert!(c.left.clipping && c.right.clipping);
    assert!(h.app.settled());
    h.key("Escape");
    h.render_all();
    assert!(h.viewer().clipping);
    assert!(pixel(h.viewer())[2] >= 200);
    h.key("k");
    h.key("j");
    h.load();
    h.render_all();
    assert!(!h.compare().left.clipping && !h.compare().right.clipping);
    h.send(Message::Action(Action::SelectLeft));
    assert!(!h.viewer().clipping);
    assert!(h.writes.is_empty());
}

#[test]
fn returning_after_a_swap_keeps_the_grid_selection_in_the_filter() {
    for action in [Action::LeaveCompare, Action::Close] {
        let mut h = clipping_pair();
        h.key("p");
        h.send(Message::FilterFlag(RuleFlag::Picked));
        h.compare_loaded();
        h.key("Tab");
        h.key("x");
        assert_eq!(h.app.library.shown(), &[h.id("b.png")]);
        h.send(Message::Action(Action::SwapCompare));
        assert_eq!(h.sides(), ("b.png".into(), "a.png".into()));
        h.key("Right");
        assert_eq!(h.sides(), ("b.png".into(), "a.png".into()));
        h.send(Message::Action(action));
        assert!(h.app.compare().is_none());
        assert_eq!(h.app.selection.len(), 1);
        assert_eq!(h.focused().as_deref(), Some("b.png"));
    }
}

#[test]
fn a_replaced_photo_inherits_the_comparison_settings_but_gets_new_pixels() {
    let mut h = clipping_pair();
    h.compare_loaded();
    h.key("j");
    h.key("s");
    h.key("cmd+2");
    h.render_all();
    let old = h.compare().right.session;
    let blue = pixel(&h.compare().right);
    let replacement = h.path("replacement.png");
    image::RgbImage::from_pixel(128, 92, image::Rgb([255; 3]))
        .save(&replacement)
        .unwrap();
    fs::rename(replacement, h.path("b.png")).unwrap();
    h.send(Message::WindowFocused);
    assert_ne!(h.compare().right.session, old);
    h.load();
    h.render_all();
    let c = h.compare();
    assert!(c.left.clipping && c.right.clipping && c.sync);
    assert_eq!(c.left.zoom, c.right.zoom);
    assert_ne!(pixel(&c.right), blue);
    assert_eq!(pixel(&c.right), pixel(&c.left));
    assert!(h.writes.is_empty());
}

fn edited_comparison() -> Harness {
    let dir = TempDir::new("compare-before");
    for (file, grey) in [("a.png", 140), ("b.png", 95), ("c.png", 180)] {
        image::RgbImage::from_pixel(120, 90, image::Rgb([grey; 3]))
            .save(dir.path().join(file))
            .unwrap();
    }
    let mut h = Harness::open(dir);
    for name in ["a.png", "b.png", "c.png"] {
        h.view(name);
        h.send(Message::SetKnob(Knob::Exposure, -2.0));
        h.render_all();
        h.flush_writes();
        h.key("Escape");
    }
    h.click(1, Mods::NONE);
    h.click(0, Mods::COMMAND);
    h.compare_loaded();
    h
}

#[test]
fn holding_backslash_shows_both_originals_through_a_swap_and_navigation() {
    let mut h = edited_comparison();
    let (left, right) = (pixel(&h.compare().left), pixel(&h.compare().right));
    assert!(left[0] < 120 && right[0] < 80);
    h.key("\\");
    assert_eq!(h.renders.len(), 2);
    h.render_all();
    h.key("\\");
    assert!(h.renders.is_empty(), "holding the key does not redraw");
    assert_eq!(pixel(&h.compare().left), [140; 3]);
    assert_eq!(pixel(&h.compare().right), [95; 3]);
    h.key("shift+s");
    h.send(Message::KeyReleased(KeySpec::Char('s')));
    assert_eq!(pixel(&h.compare().left), [95; 3]);
    h.send(Message::FilmPressed(h.id("c.png")));
    h.load();
    h.render_all();
    assert_eq!(pixel(&h.compare().right), [180; 3]);
    h.send(Message::KeyReleased(KeySpec::Char('\\')));
    h.render_all();
    assert_eq!(pixel(&h.compare().left), right);
    assert!(pixel(&h.compare().right)[0] < 150);
    assert!(h.writes.is_empty());
}

#[test]
fn leaving_compare_or_losing_focus_ends_the_original_preview() {
    let mut h = edited_comparison();
    let edited = (pixel(&h.compare().left), pixel(&h.compare().right));
    h.key("\\");
    h.render_all();
    assert!(h.compare().left.before && h.compare().right.before);
    h.send(Message::WindowUnfocused);
    h.render_all();
    assert_eq!(
        (pixel(&h.compare().left), pixel(&h.compare().right)),
        edited
    );
    h.key("\\");
    h.send(Message::Action(Action::SelectLeft));
    h.render_all();
    assert!(!h.viewer().before);
    assert_eq!(pixel(h.viewer()), edited.0);
    h.key("Escape");
    h.click(1, Mods::NONE);
    h.click(0, Mods::COMMAND);
    h.send(Message::Action(Action::Open));
    h.load();
    h.render_all();
    h.compare_loaded();
    h.key("\\");
    h.render_all();
    h.key("Escape");
    h.render_all();
    assert!(!h.viewer().before);
    assert_eq!(pixel(h.viewer()), edited.1);
    assert!(h.writes.is_empty());
}

#[test]
fn a_hold_applies_to_both_decodes_and_a_replaced_file_until_the_key_is_released() {
    let mut h = clipping_pair();
    h.key("k");
    h.key("\\");
    h.load();
    h.render_all();
    assert!(h.compare().left.before && h.compare().right.before);
    let replacement = h.path("fresh.png");
    image::RgbImage::from_pixel(128, 92, image::Rgb([170; 3]))
        .save(&replacement)
        .unwrap();
    fs::rename(replacement, h.path("b.png")).unwrap();
    h.send(Message::WindowFocused);
    h.load();
    h.render_all();
    assert!(h.compare().left.before && h.compare().right.before);
    assert_eq!(pixel(&h.compare().right), [170; 3]);
    h.send(Message::KeyReleased(KeySpec::Char('\\')));
    assert!(!h.compare().left.before && !h.compare().right.before);
    assert!(h.writes.is_empty());
}
