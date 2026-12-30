use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};

use crema_core::cull::{Basis, Mark, Ranking, Skip, Verdict};
use crema_library::{Burst, Dirs, PeopleModel, PhotoKeys, Progress, Sightings, Subject};
use crema_vision::{Kind, Rect, Sighting};
use image::{Rgb, RgbImage, imageops};

use super::*;
use crate::culler::Cull;

mod asking;

const NAMES: [&str; 6] = ["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg", "f.jpg"];

pub(super) fn burst(frames: &[usize], verdict: Verdict) -> Burst {
    let marks = (0..frames.len())
        .map(|at| match verdict {
            Verdict::Suggest(best) if best == at => Mark::Sharpest,
            Verdict::Tie(_) => Mark::Tied,
            _ => Mark::Fine,
        })
        .collect();
    Burst {
        sources: Vec::new(),
        frames: frames.to_vec(),
        ranking: Ranking {
            basis: Basis::Regions,
            verdict,
            marks,
        },
    }
}

/// The turn of the pass the app last asked for.
fn turn(h: &Harness) -> u64 {
    h.culls
        .iter()
        .rev()
        .find_map(|order| match order {
            culler::Order::Measure { turn, .. } => Some(*turn),
            culler::Order::Stop => None,
        })
        .expect("a pass was asked for")
}

fn tell(h: &mut Harness, bursts: Vec<Burst>) {
    let turn = turn(h);
    h.send(Message::Culled(culler::Heard::Bursts { turn, bursts }));
}

/// Six generated photos with the page open, and the bursts a pass found told to the app.
fn bursting(bursts: Vec<Burst>) -> Harness {
    let mut h = Harness::generated(&NAMES);
    h.key("g");
    tell(&mut h, bursts);
    h
}

fn two_bursts() -> Vec<Burst> {
    vec![
        burst(&[0, 1, 2], Verdict::Suggest(1)),
        burst(&[3, 4], Verdict::Tie(vec![0, 1])),
    ]
}

fn focused(h: &Harness) -> &str {
    let id = h.app.selection.focus().expect("a frame is focused");
    let asset = h.app.library.asset(id).unwrap();
    asset.primary().name().to_str().unwrap()
}

fn flags(h: &Harness) -> Vec<Flag> {
    NAMES.iter().map(|name| h.meta(name).flag).collect()
}

#[test]
fn the_bursts_key_opens_the_page_and_asks_for_the_whole_folder_to_be_measured() {
    let mut h = Harness::generated(&NAMES);
    h.key("g");
    assert!(matches!(h.app.route, Route::Cull));
    let Some(culler::Order::Measure { photos, .. }) = h.culls.last() else {
        panic!("no pass was asked for: {:?}", h.culls);
    };
    let asked: Vec<_> = photos
        .iter()
        .map(|asset| asset.primary().name().to_str().unwrap().to_owned())
        .collect();
    assert_eq!(asked, NAMES);
    assert_eq!(h.app.title(), "Bursts");
}

#[test]
fn with_photos_selected_only_those_are_looked_at() {
    let mut h = Harness::generated(&NAMES);
    h.click(1, Mods::NONE);
    h.click(3, Mods::COMMAND);
    h.key("g");
    let Some(culler::Order::Measure { photos, .. }) = h.culls.last() else {
        panic!("no pass was asked for");
    };
    let asked: Vec<_> = photos
        .iter()
        .map(|asset| asset.primary().name().to_str().unwrap().to_owned())
        .collect();
    assert_eq!(asked, ["b.jpg", "d.jpg"]);
}

#[test]
fn opening_the_page_changes_nothing_on_the_photos() {
    let h = bursting(two_bursts());
    assert!(h.writes.is_empty(), "nothing was written");
    assert_eq!(flags(&h), [Flag::None; 6]);
    assert_eq!(h.app.culling.groups.len(), 2);
}

#[test]
fn the_groups_come_in_the_order_the_photos_are_in_the_grid_and_hold_their_frames_by_id() {
    let h = bursting(vec![
        burst(&[4, 5], Verdict::Suggest(0)),
        burst(&[0, 1], Verdict::Suggest(1)),
    ]);
    let names: Vec<Vec<&str>> = h
        .app
        .culling
        .groups
        .iter()
        .map(|group| {
            group
                .frames
                .iter()
                .map(|&id| {
                    h.app
                        .library
                        .asset(id)
                        .unwrap()
                        .primary()
                        .name()
                        .to_str()
                        .unwrap()
                })
                .collect()
        })
        .collect();
    assert_eq!(names, [vec!["a.jpg", "b.jpg"], vec!["e.jpg", "f.jpg"]]);
}

#[test]
fn word_from_an_earlier_pass_is_ignored() {
    let mut h = Harness::generated(&NAMES);
    h.key("g");
    let earlier = turn(&h);
    h.key("Escape");
    h.key("g");
    assert_ne!(turn(&h), earlier);
    h.send(Message::Culled(culler::Heard::Bursts {
        turn: earlier,
        bursts: two_bursts(),
    }));
    assert!(h.app.culling.groups.is_empty());
}

#[test]
fn the_first_frame_of_the_first_burst_has_the_keyboard_and_arrows_walk_the_frames() {
    let mut h = bursting(two_bursts());
    assert_eq!(focused(&h), "a.jpg");
    h.key("Right");
    assert_eq!(focused(&h), "b.jpg");
    h.key("Right");
    h.key("Right");
    assert_eq!(focused(&h), "d.jpg", "the walk goes on into the next burst");
    h.key("Left");
    assert_eq!(focused(&h), "c.jpg");
    h.key("End");
    assert_eq!(focused(&h), "e.jpg");
    h.key("Right");
    assert_eq!(focused(&h), "e.jpg", "the last frame is the end");
    h.key("Home");
    assert_eq!(focused(&h), "a.jpg");
    h.key("Left");
    assert_eq!(focused(&h), "a.jpg");
}

#[test]
fn up_and_down_go_to_the_same_frame_of_the_burst_before_and_after() {
    let mut h = bursting(two_bursts());
    h.key("Right");
    h.key("Down");
    assert_eq!(focused(&h), "e.jpg");
    h.key("Down");
    assert_eq!(focused(&h), "e.jpg", "no burst after the last");
    h.key("Up");
    assert_eq!(focused(&h), "b.jpg");
    h.key("Right");
    h.key("Down");
    assert_eq!(focused(&h), "e.jpg", "a shorter burst gives its last frame");
}

#[test]
fn a_picks_and_rejects_and_ratings_cover_the_frame_with_the_keyboard_only() {
    let mut h = bursting(two_bursts());
    h.key("Right");
    h.key("p");
    h.key("Right");
    h.key("x");
    h.key("Down");
    h.key("4");
    assert_eq!(
        flags(&h),
        [
            Flag::None,
            Flag::Picked,
            Flag::Rejected,
            Flag::None,
            Flag::None,
            Flag::None
        ]
    );
    assert_eq!(
        h.meta("e.jpg").rating.stars(),
        4,
        "Down kept the place in the burst"
    );
}

#[test]
fn the_suggested_frame_is_picked_and_the_rest_rejected_with_one_key_and_one_undo() {
    let mut h = bursting(two_bursts());
    h.key("a");
    assert_eq!(
        flags(&h),
        [
            Flag::Rejected,
            Flag::Picked,
            Flag::Rejected,
            Flag::None,
            Flag::None,
            Flag::None
        ]
    );
    h.key("cmd+z");
    assert_eq!(flags(&h), [Flag::None; 6], "one step takes all three back");
    assert!(!h.app.can_undo_here());
}

#[test]
fn a_frame_already_picked_is_not_written_again_and_comes_back_as_it_was() {
    let mut h = bursting(two_bursts());
    h.key("Right");
    h.key("p");
    let written = h.writes.len();
    h.key("a");
    assert_eq!(h.writes.len(), written + 2, "only the two rejects are new");
    assert_eq!(h.app.notice_words(), Some("Rejected 2"));
    h.key("cmd+z");
    assert_eq!(
        h.meta("b.jpg").flag,
        Flag::Picked,
        "the pick before it stays"
    );
    assert_eq!(flags(&h)[0], Flag::None);
    h.key("cmd+z");
    assert_eq!(h.meta("b.jpg").flag, Flag::None);
}

#[test]
fn undo_goes_back_one_step_at_a_time_in_the_order_they_were_taken() {
    let mut h = bursting(two_bursts());
    h.key("p");
    h.key("Right");
    h.key("x");
    h.key("cmd+z");
    assert_eq!(h.meta("b.jpg").flag, Flag::None);
    assert_eq!(h.meta("a.jpg").flag, Flag::Picked);
    h.key("cmd+z");
    assert_eq!(h.meta("a.jpg").flag, Flag::None);
    let written = h.writes.len();
    h.key("cmd+z");
    assert_eq!(h.writes.len(), written, "nothing left to undo");
}

#[test]
fn undo_leaves_a_rating_given_later_and_a_flag_changed_since() {
    let mut h = bursting(two_bursts());
    h.key("Right");
    h.key("a");
    h.key("Enter");
    h.key("5");
    h.key("Escape");
    h.key("Left");
    h.key("Enter");
    h.key("p");
    h.key("Escape");
    h.key("cmd+z");
    assert_eq!(h.meta("b.jpg").flag, Flag::None);
    assert_eq!(h.meta("b.jpg").rating.stars(), 5, "given in the viewer");
    assert_eq!(h.meta("a.jpg").flag, Flag::Picked, "picked in the viewer");
    assert_eq!(h.meta("c.jpg").flag, Flag::None);
    assert_eq!(
        h.app.notice_words(),
        Some("Flag undone on 2 pictures; 1 edited since left alone")
    );
    h.flush_writes();
    let id = h.id("b.jpg");
    let saved = xmp::read(h.app.library.asset(id).unwrap()).unwrap();
    assert_eq!(saved.rating.stars(), 5);
    assert_eq!(saved.flag, Flag::None);
}

#[test]
fn undoing_a_rating_does_not_touch_the_flag_given_after_it() {
    let mut h = bursting(two_bursts());
    h.key("3");
    h.key("Enter");
    h.key("p");
    h.key("Escape");
    h.key("cmd+z");
    assert_eq!(h.meta("a.jpg").rating.stars(), 0);
    assert_eq!(h.meta("a.jpg").flag, Flag::Picked);
    assert_eq!(h.app.notice_words(), Some("Rating undone on 1 picture"));
}

#[test]
fn what_was_done_on_the_page_can_be_undone_from_the_grid_in_order_with_a_paste() {
    let mut h = Harness::generated(&NAMES);
    h.view("f.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("shift+cmd+c");
    h.key("Escape");
    h.key("cmd+d");
    h.key("g");
    tell(&mut h, two_bursts());
    h.key("a");
    h.key("Down");
    h.key("p");
    h.key("Escape");
    assert!(matches!(h.app.route, Route::Grid));
    h.click(0, Mods::NONE);
    h.key("shift+cmd+v");
    let exposure = |h: &Harness| h.meta("a.jpg").edits.tone.params.exposure_ev;
    assert_eq!(exposure(&h), 1.0);

    h.key("cmd+z");
    assert_eq!(exposure(&h), 0.0, "the paste came last");
    assert_eq!(h.app.notice_words(), Some("Paste undone on 1 picture"));
    assert_eq!(h.meta("d.jpg").flag, Flag::Picked);
    h.key("cmd+z");
    assert_eq!(h.meta("d.jpg").flag, Flag::None);
    assert_eq!(h.meta("b.jpg").flag, Flag::Picked);
    h.key("cmd+z");
    assert_eq!(flags(&h), [Flag::None; 6]);
    assert_eq!(h.app.notice_words(), Some("Flag undone on 3 pictures"));
    h.key("cmd+z");
    assert_eq!(h.app.notice_words(), Some("Nothing to undo"));
}

#[test]
fn undo_from_the_grid_reaches_a_photo_its_filter_hides() {
    let mut h = bursting_among_picks(two_bursts());
    h.key("x");
    h.key("Escape");
    let id = h.id("a.jpg");
    assert_eq!(h.app.library.position(id), None, "the grid shows picks");
    h.key("cmd+z");
    assert_eq!(h.meta("a.jpg").flag, Flag::Picked);
    assert!(h.app.library.position(id).is_some());
}

#[test]
fn undo_on_the_page_does_not_reach_a_paste_made_in_the_grid() {
    let mut h = Harness::generated(&NAMES);
    h.view("f.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("shift+cmd+c");
    h.key("Escape");
    h.click(0, Mods::NONE);
    h.key("shift+cmd+v");
    h.key("cmd+d");
    h.key("g");
    tell(&mut h, two_bursts());
    h.key("cmd+z");
    assert_eq!(h.meta("a.jpg").edits.tone.params.exposure_ev, 1.0);
    let words = h.app.notice_words().unwrap();
    assert!(words.contains("Undo it in the grid"), "{words}");
    h.key("Escape");
    h.key("cmd+z");
    assert_eq!(h.meta("a.jpg").edits.tone.params.exposure_ev, 0.0);
}

#[test]
fn undo_after_a_frame_of_the_step_went_to_the_trash_puts_the_others_back() {
    let mut h = bursting(two_bursts());
    h.key("a");
    trash(&mut h);
    h.key("cmd+z");
    assert_eq!(
        h.app.notice_words(),
        Some("Flag undone on 2 pictures"),
        "a trashed photo does not wait for its folder"
    );
    assert_eq!(h.meta("b.jpg").flag, Flag::None);
    assert_eq!(h.meta("c.jpg").flag, Flag::None);
}

/// Nothing on the page has the keyboard, and no key changes, opens, or trashes a photo.
fn assert_keys_do_nothing(h: &mut Harness) {
    let before: Vec<_> = NAMES.iter().map(|name| h.meta(name).clone()).collect();
    let written = h.writes.len();
    for key in ["x", "p", "5", "a", "Enter", "cmd+Backspace"] {
        h.key(key);
    }
    h.send(Message::Action(Action::Trash));
    let after: Vec<_> = NAMES.iter().map(|name| h.meta(name).clone()).collect();
    assert_eq!(before, after);
    assert_eq!(h.writes.len(), written);
    assert!(h.app.dialog.is_none(), "{:?}", h.app.dialog);
    assert!(matches!(h.app.route, Route::Cull));
}

#[test]
fn keys_and_trash_do_nothing_until_a_burst_is_on_the_page() {
    let mut h = Harness::generated(&NAMES);
    h.click(4, Mods::NONE);
    h.key("g");
    assert_keys_do_nothing(&mut h);
    tell(&mut h, vec![]);
    let measured = culler::Heard::Measured {
        turn: turn(&h),
        result: Ok(Progress::default()),
    };
    h.send(Message::Culled(measured));
    assert_keys_do_nothing(&mut h);
    h.key("Escape");
    assert_eq!(focused(&h), "e.jpg", "the grid has its selection back");
}

/// All six photos picked, the grid showing picks only, and the page open over them.
fn bursting_among_picks(bursts: Vec<Burst>) -> Harness {
    let mut h = Harness::generated(&NAMES);
    h.key("cmd+a");
    h.key("p");
    h.send(Message::FilterFlag(RuleFlag::Picked));
    h.key("g");
    tell(&mut h, bursts);
    h
}

#[test]
fn a_frame_the_grid_filter_leaves_out_stays_on_the_page_with_the_keyboard_on_it() {
    let mut h = bursting_among_picks(vec![
        burst(&[0, 1, 2], Verdict::Suggest(0)),
        burst(&[4, 5], Verdict::Suggest(0)),
    ]);
    h.key("Right");
    h.key("Right");
    h.key("x");
    assert_eq!(focused(&h), "c.jpg");
    h.key("x");
    assert_eq!(h.meta("d.jpg").flag, Flag::Picked, "d is in no burst");
    assert_eq!(h.meta("c.jpg").flag, Flag::Rejected);
    h.key("Enter");
    assert_eq!(h.viewing(), Some("c.jpg".into()));
    h.key("Escape");
    assert_eq!(focused(&h), "c.jpg");
    h.key("Escape");
    assert_eq!(
        h.names(),
        ["a.jpg", "b.jpg", "d.jpg", "e.jpg", "f.jpg"],
        "the grid shows what its filter says again"
    );
}

#[test]
fn every_tile_of_a_burst_keeps_its_picture_after_the_filter_leaves_it_out() {
    let mut h = bursting_among_picks(two_bursts());
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        let id = h.id(name);
        h.send(Message::CellPressed(id));
        h.key("x");
    }
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        let id = h.id(name);
        assert!(h.app.thumbs.get(&id).is_some(), "{name} has no thumbnail");
        assert!(h.app.library.position(id).is_some(), "{name}");
    }
}

#[test]
fn a_frame_rated_under_the_unrated_filter_keeps_the_keyboard() {
    let mut h = Harness::generated(&NAMES);
    h.send(Message::FilterRating(RuleRating::Unrated));
    h.key("g");
    tell(&mut h, two_bursts());
    h.key("Right");
    h.key("Right");
    h.key("5");
    h.key("x");
    assert_eq!(focused(&h), "c.jpg");
    assert_eq!(h.meta("c.jpg").flag, Flag::Rejected);
    assert_eq!(flags(&h).iter().filter(|f| **f != Flag::None).count(), 1);
}

#[test]
fn a_picture_opened_from_the_page_walks_through_frames_the_filter_leaves_out() {
    let mut h = bursting_among_picks(two_bursts());
    h.key("Right");
    h.key("Enter");
    h.key("x");
    assert_eq!(h.viewing(), Some("b.jpg".into()), "it stays open");
    h.key("Right");
    h.key("Left");
    assert_eq!(h.viewing(), Some("b.jpg".into()));
}

/// Moves the photo the window is about to the Trash, as the disk would.
fn trash(h: &mut Harness) {
    h.send(Message::Action(Action::Trash));
    h.key("Enter");
    h.flush_writes();
    for batch in std::mem::take(&mut h.trash) {
        let mut results = Vec::new();
        for Doomed { id, asset, .. } in batch {
            fs::remove_file(asset.primary().path()).unwrap();
            results.push((id, Ok(())));
        }
        h.send(Message::Trashed(results));
    }
}

/// The names of the frames of each burst on the page.
fn page(h: &Harness) -> Vec<Vec<String>> {
    let frames = |group: &crate::app::culling::Group| {
        group.frames.iter().map(|&id| name(&h.app, id)).collect()
    };
    h.app.culling.groups.iter().map(frames).collect()
}

#[test]
fn a_burst_whose_suggested_frame_went_to_the_trash_changes_nothing_when_asked_to_pick_it() {
    let mut h = bursting(two_bursts());
    h.key("Right");
    h.key("Enter");
    trash(&mut h);
    h.key("Escape");
    assert_eq!(page(&h), [vec!["a.jpg", "c.jpg"], vec!["d.jpg", "e.jpg"]]);
    h.key("Home");
    h.key("a");
    for name in ["a.jpg", "c.jpg"] {
        assert_eq!(h.meta(name).flag, Flag::None);
    }
    let words = h.app.notice_words().unwrap();
    assert!(words.contains("gone, so nothing was changed"), "{words}");
    let header = verdict_words(&h.app.culling.groups[0].ranking);
    assert_eq!(header, "The frame that led is gone, nothing suggested");
}

#[test]
fn a_burst_left_with_one_frame_leaves_the_page_and_the_keyboard_goes_to_the_next() {
    let mut h = bursting(two_bursts());
    h.key("End");
    h.key("Left");
    assert_eq!(focused(&h), "d.jpg");
    trash(&mut h);
    assert_eq!(page(&h), [["a.jpg", "b.jpg", "c.jpg"]]);
    assert_eq!(
        focused(&h),
        "c.jpg",
        "nothing comes after, so the one before"
    );
    h.key("Left");
    h.key("Left");
    trash(&mut h);
    assert_eq!(page(&h), [["b.jpg", "c.jpg"]]);
    assert_eq!(focused(&h), "b.jpg", "the next frame");
    assert_eq!(
        h.app.culling.groups[0].ranking.verdict,
        Verdict::Suggest(0),
        "the suggestion is still for b"
    );
    h.key("a");
    assert_eq!(h.meta("b.jpg").flag, Flag::Picked);
    assert_eq!(h.meta("c.jpg").flag, Flag::Rejected);
}

#[test]
fn a_frame_trashed_while_the_pass_runs_does_not_come_back_with_its_next_word() {
    let mut h = bursting(two_bursts());
    trash(&mut h);
    tell(&mut h, two_bursts());
    assert_eq!(page(&h), [vec!["b.jpg", "c.jpg"], vec!["d.jpg", "e.jpg"]]);
}

/// `a` on the first burst changed nothing, on the page or on the disk, and said why.
fn assert_refused(h: &mut Harness, why: &str) {
    h.key("a");
    assert_eq!(flags(h)[0], Flag::None);
    assert_eq!(flags(h)[2], Flag::None);
    assert!(h.writes.is_empty(), "{:?}", h.writes);
    let words = h.app.notice_words().unwrap();
    assert!(words.starts_with("Nothing was changed"), "{words}");
    assert!(words.contains(why), "{words}");
    assert!(!h.app.can_undo_here());
}

#[test]
fn a_suggested_frame_that_is_no_longer_on_the_disk_gets_nothing_rejected_for_it() {
    let mut h = bursting(two_bursts());
    fs::remove_file(h.path("b.jpg")).unwrap();
    assert_refused(&mut h, "b.jpg");
}

#[cfg(unix)]
#[test]
fn a_suggested_frame_whose_sidecar_cannot_be_written_gets_nothing_rejected_for_it() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = Harness::generated(&NAMES);
    h.click(1, Mods::NONE);
    h.key("3");
    h.flush_writes();
    h.writes.clear();
    let id = h.id("b.jpg");
    let sidecar = h.app.library.asset(id).unwrap().sidecar_path();
    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o444)).unwrap();
    h.key("g");
    tell(&mut h, two_bursts());
    assert_refused(&mut h, "b.jpg.xmp");
}

#[cfg(unix)]
#[test]
fn a_suggested_frame_whose_last_change_was_not_saved_gets_nothing_rejected_for_it() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = Harness::generated(&NAMES);
    h.click(1, Mods::NONE);
    h.key("3");
    h.flush_writes();
    let sidecar = h.app.library.asset(h.id("b.jpg")).unwrap().sidecar_path();
    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o444)).unwrap();
    h.key("4");
    h.flush_writes();
    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o644)).unwrap();
    h.key("g");
    tell(&mut h, two_bursts());
    assert_refused(&mut h, "is not saved");
}

#[test]
fn a_suggested_frame_rejected_by_hand_is_not_picked_and_nothing_is_rejected_for_it() {
    let mut h = bursting(two_bursts());
    h.key("Right");
    h.key("x");
    h.key("a");
    assert_eq!(
        flags(&h)[..3],
        [Flag::None, Flag::Rejected, Flag::None],
        "as they were"
    );
    let words = h.app.notice_words().unwrap();
    assert!(
        words.contains("You rejected the suggested frame"),
        "{words}"
    );
}

#[test]
fn frames_marked_by_hand_keep_their_marks_when_the_suggestion_is_picked() {
    let mut h = Harness::generated(&NAMES);
    h.click(2, Mods::NONE);
    h.key("p");
    h.click(3, Mods::NONE);
    h.key("4");
    h.key("g");
    tell(&mut h, vec![burst(&[0, 1, 2, 3, 4], Verdict::Suggest(1))]);
    h.key("a");
    assert_eq!(
        flags(&h)[..5],
        [
            Flag::Rejected,
            Flag::Picked,
            Flag::Picked,
            Flag::None,
            Flag::Rejected
        ]
    );
    assert_eq!(h.meta("d.jpg").rating.stars(), 4);
    assert_eq!(
        h.app.notice_words(),
        Some("Picked 1, rejected 2; left alone 2 you marked")
    );
    h.key("cmd+z");
    assert_eq!(h.meta("c.jpg").flag, Flag::Picked);
    h.key("a");
    h.key("a");
    assert_eq!(
        h.app.notice_words(),
        Some("Nothing left to change; left alone 4 you marked")
    );
}

#[test]
fn frames_that_could_not_be_judged_are_left_when_the_suggestion_is_picked() {
    let mut by_faces = burst(&[0, 1, 2, 3], Verdict::Suggest(0));
    by_faces.ranking.basis = Basis::Faces;
    by_faces.ranking.marks = vec![
        Mark::Sharpest,
        Mark::Soft,
        Mark::Left(Skip::NoFace),
        Mark::Left(Skip::TooSmall),
    ];
    let mut h = bursting(vec![by_faces]);
    h.key("a");
    assert_eq!(
        flags(&h)[..4],
        [Flag::Picked, Flag::Rejected, Flag::None, Flag::None]
    );
    assert_eq!(
        h.app.notice_words(),
        Some("Picked 1, rejected 1; left alone 2 not judged")
    );
}

#[test]
fn a_burst_too_close_to_call_suggests_nothing_and_says_so_when_asked_to_pick_it() {
    let mut h = bursting(two_bursts());
    h.key("Down");
    assert_eq!(focused(&h), "d.jpg");
    h.key("a");
    assert_eq!(flags(&h), [Flag::None; 6]);
    assert!(h.writes.is_empty());
    assert!(
        h.app
            .notice_words()
            .unwrap()
            .contains("Nothing is suggested"),
        "{:?}",
        h.app.notice_words()
    );
}

#[test]
fn the_button_of_a_burst_picks_its_suggestion_wherever_the_keyboard_is() {
    let mut h = bursting(vec![
        burst(&[0, 1], Verdict::Suggest(0)),
        burst(&[3, 4], Verdict::Suggest(1)),
    ]);
    assert_eq!(focused(&h), "a.jpg");
    let suggested = h.id("e.jpg");
    h.send(Message::PickSuggested(suggested));
    assert_eq!(h.meta("d.jpg").flag, Flag::Rejected);
    assert_eq!(h.meta("e.jpg").flag, Flag::Picked);
    assert_eq!(h.meta("a.jpg").flag, Flag::None);
    h.key("cmd+z");
    assert_eq!(h.meta("e.jpg").flag, Flag::None);
}

#[test]
fn escape_goes_back_to_the_grid_as_it_was_and_stops_measuring() {
    let mut h = Harness::generated(&NAMES);
    h.click(2, Mods::NONE);
    h.key("g");
    tell(&mut h, two_bursts());
    h.key("Down");
    h.key("Escape");
    assert!(matches!(h.app.route, Route::Grid));
    assert_eq!(focused(&h), "c.jpg", "the grid selection is the one it was");
    assert!(matches!(h.culls.last(), Some(culler::Order::Stop)));
    assert_eq!(h.app.culling.pass, Pass::Idle);
}

#[test]
fn a_picture_opened_from_the_page_returns_to_the_page_on_the_same_frame() {
    let mut h = bursting(two_bursts());
    h.key("Right");
    h.key("Enter");
    assert!(h.app.viewer().is_some());
    assert_eq!(focused(&h), "b.jpg");
    assert!(
        !matches!(h.culls.last(), Some(culler::Order::Stop)),
        "the pass goes on behind the picture"
    );
    h.key("Escape");
    assert!(matches!(h.app.route, Route::Cull));
    assert_eq!(focused(&h), "b.jpg");
    h.key("Escape");
    assert!(matches!(h.app.route, Route::Grid));
}

#[test]
fn moving_through_pictures_opened_from_the_page_keeps_measuring_and_the_way_back() {
    let mut h = bursting(two_bursts());
    h.key("Enter");
    h.key("Right");
    assert!(h.app.viewer().is_some());
    assert!(
        !matches!(h.culls.last(), Some(culler::Order::Stop)),
        "the pass goes on"
    );
    h.key("Escape");
    assert!(matches!(h.app.route, Route::Cull), "back on the page");
}

#[test]
fn what_the_pass_finds_while_a_picture_is_open_waits_for_the_page_and_moves_nothing() {
    let mut h = bursting(vec![burst(&[0, 1], Verdict::Suggest(0))]);
    h.key("Enter");
    let open = h.app.selection.clone();
    tell(&mut h, two_bursts());
    assert_eq!(h.app.selection, open);
    assert!(h.app.viewer().is_some());
    assert_eq!(
        h.app.culling.groups.len(),
        2,
        "kept for when the page is back"
    );
}

#[test]
fn going_from_a_picture_opened_on_the_page_to_the_people_page_stops_the_pass() {
    let mut h = bursting(two_bursts());
    h.key("Enter");
    h.send(Message::Recognize(Ask::OpenPage));
    assert!(matches!(h.culls.last(), Some(culler::Order::Stop)));
    assert!(!h.app.culling.from_bursts);
}

#[test]
fn a_folder_of_more_photos_than_a_pass_takes_is_looked_at_in_part_and_says_so() {
    let mut app = big_library(10_050);
    let effects = app.update(Message::Action(Action::ShowBursts));
    let Some(Effect::Cull(culler::Order::Measure { photos, .. })) = effects
        .iter()
        .find(|effect| matches!(effect, Effect::Cull(_)))
    else {
        panic!("no pass was asked for");
    };
    assert_eq!(photos.len(), super::super::culling::MOST_PHOTOS);
    let words = app.notice_words().unwrap();
    assert!(words.contains("Looking at 10,000 of 10,050"), "{words}");
}

#[test]
fn the_pick_keys_work_in_the_picture_opened_from_the_page() {
    let mut h = bursting(two_bursts());
    h.key("Enter");
    h.key("p");
    h.key("Escape");
    assert_eq!(h.meta("a.jpg").flag, Flag::Picked);
}

#[test]
fn double_clicking_a_frame_opens_it_and_a_click_moves_the_keyboard_to_it() {
    let mut h = bursting(two_bursts());
    let id = h.id("e.jpg");
    h.send(Message::CellPressed(id));
    assert_eq!(focused(&h), "e.jpg");
    h.send(Message::CellOpened(h.id("c.jpg")));
    assert!(h.app.viewer().is_some());
    h.key("Escape");
    assert!(matches!(h.app.route, Route::Cull));
    assert_eq!(focused(&h), "c.jpg");
}

#[test]
fn leaving_for_another_folder_closes_the_page() {
    let mut h = bursting(two_bursts());
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    assert!(matches!(h.app.route, Route::Grid));
}

#[test]
fn the_page_asks_for_the_thumbnails_of_the_bursts_and_not_of_the_photos_that_are_alone() {
    let mut h = Harness::generated(&NAMES);
    h.key("g");
    let before = h.thumbs.len();
    tell(&mut h, vec![burst(&[1, 2], Verdict::Suggest(0))]);
    let asked: BTreeSet<AssetId> = h.thumbs[before..]
        .iter()
        .filter_map(|effect| match effect {
            Effect::Thumbs { requests, .. } => Some(requests.iter().map(|r| r.id)),
            _ => None,
        })
        .flatten()
        .collect();
    let burst: BTreeSet<AssetId> = [h.id("b.jpg"), h.id("c.jpg")].into();
    assert!(burst.is_subset(&asked));
    assert!(!asked.contains(&h.id("e.jpg")), "{asked:?}");
}

#[test]
fn waiting_for_burst_thumbnails_ignores_photos_between_the_groups() {
    let mut h = bursting(vec![
        burst(&[0, 1], Verdict::Suggest(0)),
        burst(&[4, 5], Verdict::Suggest(1)),
    ]);
    assert!(!h.app.visible_thumbs_settled());
    for name in ["a.jpg", "b.jpg", "e.jpg", "f.jpg"] {
        let id = h.id(name);
        h.send(Message::Thumb {
            ticket: ticket(&h.app, id),
            id,
            result: Ok(picture(0)),
        });
    }
    assert!(h.app.visible_thumbs_settled());
}

#[test]
fn the_pass_tells_how_far_it_is_and_how_it_ended() {
    let mut h = Harness::generated(&NAMES);
    h.key("g");
    let turn = turn(&h);
    let at = Progress {
        done: 2,
        total: 6,
        failed: 0,
    };
    h.send(Message::Culled(culler::Heard::Measuring {
        turn,
        progress: at,
    }));
    assert_eq!(h.app.culling.pass, Pass::Measuring(at));
    assert_eq!(
        h.app.measuring_words().as_deref(),
        Some("Measuring… 2 of 6")
    );
    let end = Progress { done: 6, ..at };
    h.send(Message::Culled(culler::Heard::Measured {
        turn,
        result: Ok(end),
    }));
    assert_eq!(h.app.culling.pass, Pass::Done(end));
    assert_eq!(h.app.measuring_words(), None);
    h.send(Message::Culled(culler::Heard::Measured {
        turn,
        result: Err("no room".into()),
    }));
    assert_eq!(h.app.culling.pass, Pass::Failed(end, "no room".into()));
}

#[test]
fn a_page_with_bursts_says_how_many_photos_could_not_be_measured() {
    let mut h = bursting(two_bursts());
    let turn = turn(&h);
    let mut at = Progress {
        done: 3,
        total: 6,
        failed: 1,
    };
    h.send(Message::Culled(culler::Heard::Measuring {
        turn,
        progress: at,
    }));
    assert_eq!(
        h.app.measuring_words().as_deref(),
        Some("Measuring… 3 of 6; 1 photo could not be measured")
    );
    (at.done, at.failed) = (6, 2);
    h.send(Message::Culled(culler::Heard::Measured {
        turn,
        result: Ok(at),
    }));
    assert_eq!(
        h.app.measuring_words().as_deref(),
        Some("2 photos could not be measured")
    );
    h.key("Escape");
    assert_eq!(h.app.measuring_words(), None, "the grid is not about them");
}

#[test]
fn a_pass_that_fails_partway_keeps_the_bursts_found_and_says_that_it_stopped() {
    let mut h = bursting(two_bursts());
    let turn = turn(&h);
    let progress = Progress {
        done: 3,
        total: 6,
        failed: 0,
    };
    h.send(Message::Culled(culler::Heard::Measuring { turn, progress }));
    h.send(Message::Culled(culler::Heard::Measured {
        turn,
        result: Err("no space left".into()),
    }));
    assert_eq!(h.app.culling.groups.len(), 2);
    assert_eq!(
        h.app.measuring_words().as_deref(),
        Some("Measuring stopped at 3 of 6")
    );
    let words = h.app.notice_words().unwrap();
    assert!(
        words.contains("some may be missing: no space left"),
        "{words}"
    );
}

#[test]
fn a_burst_found_above_leaves_the_one_being_read_where_it_was() {
    let mut h = Harness::generated(&NAMES);
    h.send(Message::Scrolled {
        offset_y: 0.0,
        viewport: Size::new(700.0, 200.0),
    });
    h.key("g");
    tell(&mut h, vec![burst(&[3, 4, 5], Verdict::Suggest(1))]);
    assert!(h.app.shelf().rows(0) > 1, "scroll within a multi-row burst");
    let on_screen = |h: &Harness| {
        let (group, _) = h.app.culling.place(h.id("d.jpg")).unwrap();
        h.app.shelf().top(group) - h.app.scroll_y
    };
    h.send(Message::ScrollTo(60.0));
    let was = on_screen(&h);
    assert!(was < 0.0, "scrolled into it: {was}");
    let mut found = vec![burst(&[0, 1, 2], Verdict::Suggest(1))];
    found.push(burst(&[3, 4, 5], Verdict::Suggest(1)));
    tell(&mut h, found);
    assert_eq!(h.app.culling.groups.len(), 2);
    assert_eq!(on_screen(&h), was);
    assert_eq!(focused(&h), "d.jpg");
}

#[test]
fn every_kind_of_mark_has_words_and_a_frame_that_is_fine_has_none() {
    for basis in [Basis::Faces, Basis::Regions] {
        assert_eq!(caption(Mark::Fine, basis), None);
        for mark in [
            Mark::Sharpest,
            Mark::Tied,
            Mark::Soft,
            Mark::Differs,
            Mark::Left(Skip::TooSmall),
            Mark::Left(Skip::NoEdges),
            Mark::Left(Skip::NoFace),
        ] {
            assert!(caption(mark, basis).is_some(), "{mark:?}");
        }
    }
    let words = |basis| caption(Mark::Sharpest, basis).unwrap().0;
    assert_eq!(words(Basis::Faces), "Suggested: sharpest face");
    assert_eq!(words(Basis::Regions), "Suggested: sharpest");
}

#[test]
fn only_a_burst_judged_by_its_faces_is_told_that_a_frame_missed_focus() {
    let soft = |basis| caption(Mark::Soft, basis).unwrap().0;
    assert_eq!(soft(Basis::Faces), "Soft: missed focus");
    assert_eq!(soft(Basis::Regions), "Soft: less detail");
}

#[test]
fn a_burst_whose_focus_moved_says_so_and_suggests_nothing() {
    let mut moved = burst(&[0, 1, 2], Verdict::Differs(vec![0, 1]));
    moved.ranking.marks = vec![Mark::Differs, Mark::Differs, Mark::Soft];
    let words = verdict_words(&moved.ranking);
    assert_eq!(words, "Focus differs between frames, nothing suggested");
    let mut h = bursting(vec![moved]);
    h.key("a");
    assert_eq!(flags(&h), [Flag::None; 6]);
    assert!(h.writes.is_empty());
    let notice = h.app.notice_words().unwrap();
    assert!(notice.contains("Nothing is suggested"), "{notice}");
}

mod shoot {
    use super::*;

    /// A scene that is the same for the same `seed` and unlike any other.
    pub fn scene(seed: u64) -> RgbImage {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as u32
        };
        let (width, height) = (1000, 700);
        let mut picture = RgbImage::from_pixel(width, height, Rgb([128; 3]));
        for _ in 0..80 {
            let (w, h) = (next() % 260 + 30, next() % 200 + 30);
            let (x, y) = (next() % (width - w), next() % (height - h));
            let color = Rgb([next() as u8, next() as u8, next() as u8]);
            for row in y..y + h {
                for column in x..x + w {
                    picture.put_pixel(column, row, color);
                }
            }
        }
        picture
    }

    /// The JPEG of `picture` that a camera made at `date` and `subsec` thousandths.
    pub fn jpeg(picture: &RgbImage, date: &str, subsec: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 92)
            .encode_image(picture)
            .unwrap();
        let tiff = tiff(date, subsec);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(tiff);
        let mut out = bytes[..2].to_vec();
        out.extend([0xff, 0xe1]);
        out.extend((app1.len() as u16 + 2).to_be_bytes());
        out.extend(app1);
        out.extend(&bytes[2..]);
        out
    }

    /// A little-endian TIFF with a pointer to an EXIF IFD that has the date and its fraction.
    fn tiff(date: &str, subsec: &str) -> Vec<u8> {
        const IFD0: u32 = 8;
        const EXIF_IFD: u32 = IFD0 + 2 + 12 + 4;
        const DATA: u32 = EXIF_IFD + 2 + 2 * 12 + 4;
        let mut data = Vec::new();
        let mut entry = |tag: u16, text: &str| {
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(0);
            let count = bytes.len() as u32;
            let value = if count <= 4 {
                bytes.resize(4, 0);
                u32::from_le_bytes(bytes.try_into().unwrap())
            } else {
                let at = DATA + data.len() as u32;
                data.extend(bytes);
                at
            };
            let mut out = tag.to_le_bytes().to_vec();
            out.extend(2u16.to_le_bytes());
            out.extend(count.to_le_bytes());
            out.extend(value.to_le_bytes());
            out
        };
        let date = entry(0x9003, date);
        let subsec = entry(0x9291, subsec);
        let mut out = b"II*\0".to_vec();
        out.extend(IFD0.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(0x8769u16.to_le_bytes());
        out.extend(4u16.to_le_bytes());
        out.extend(1u32.to_le_bytes());
        out.extend(EXIF_IFD.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(date);
        out.extend(subsec);
        out.extend(0u32.to_le_bytes());
        out.extend(data);
        out
    }
}

/// The app with the culling pass it runs with, over a folder of real generated JPEGs.
struct Shoot {
    h: Harness,
    cull: Cull,
    heard: Receiver<culler::Heard>,
    dirs: Dirs,
    _data: TempDir,
}

impl Shoot {
    /// A folder with these `(name, picture, time)`, the time as `2026:10:04 08:04:58.3`.
    fn new(photos: &[(&str, RgbImage, &str)]) -> Shoot {
        let dir = TempDir::new("shoot");
        for (name, picture, at) in photos {
            let (date, subsec) = at.split_once('.').unwrap();
            fs::write(dir.path().join(name), shoot::jpeg(picture, date, subsec)).unwrap();
        }
        Shoot::over(Harness::open(dir))
    }

    fn over(h: Harness) -> Shoot {
        let data = TempDir::new("shoot-data");
        let dirs = Dirs {
            config: data.path().join("config"),
            cache: data.path().join("cache"),
            data: data.path().join("data"),
        };
        let (tell, heard) = mpsc::channel();
        let cull = Cull::new(&dirs, move |word| {
            let _ = tell.send(word);
        });
        Shoot {
            h,
            cull,
            heard,
            dirs,
            _data: data,
        }
    }

    /// Carries out what the app ordered, and hands it the answers until the pass is over.
    fn measure(&mut self) {
        for order in std::mem::take(&mut self.h.culls) {
            self.cull.run(order);
        }
        loop {
            match self.heard.recv_timeout(Duration::from_secs(60)) {
                Ok(word) => {
                    let over = matches!(word, culler::Heard::Measured { .. });
                    self.h.send(Message::Culled(word));
                    if over {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => panic!("the pass never ended"),
                Err(RecvTimeoutError::Disconnected) => panic!("the pass is gone"),
            }
        }
    }

    fn suggested(&self) -> Vec<Option<&str>> {
        let app = &self.h.app;
        app.culling
            .groups
            .iter()
            .map(|group| match group.ranking.verdict {
                Verdict::Suggest(at) => app
                    .library
                    .asset(group.frames[at])
                    .unwrap()
                    .primary()
                    .name()
                    .to_str(),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_shoot_shows_its_burst_with_the_sharpest_frame_suggested_and_the_lone_shot_left_out() {
    let sharp = shoot::scene(1);
    let mut s = Shoot::new(&[
        (
            "1-soft.jpg",
            imageops::blur(&sharp, 3.0),
            "2026:10:04 08:04:58.1",
        ),
        ("2-sharp.jpg", sharp.clone(), "2026:10:04 08:04:58.3"),
        (
            "3-soft.jpg",
            imageops::blur(&sharp, 2.0),
            "2026:10:04 08:04:58.5",
        ),
        ("4-lone.jpg", shoot::scene(2), "2026:10:04 09:30:00.0"),
    ]);
    s.h.key("g");
    s.measure();
    assert_eq!(s.suggested(), [Some("2-sharp.jpg")]);
    assert_eq!(s.h.app.culling.groups[0].frames.len(), 3);
    assert!(matches!(s.h.app.culling.pass, Pass::Done(at) if at.done == 4 && at.failed == 0));
    assert_eq!(flags_in(&s.h), [Flag::None; 4], "Crema only suggested");
    assert!(s.h.writes.is_empty());
}

fn flags_in(h: &Harness) -> Vec<Flag> {
    h.app
        .library
        .shown()
        .iter()
        .map(|&id| h.app.library.meta(id).unwrap().flag)
        .collect()
}

#[test]
fn picking_the_suggestion_of_a_real_shoot_flags_the_files_and_one_undo_clears_them() {
    let sharp = shoot::scene(3);
    let mut s = Shoot::new(&[
        (
            "1.jpg",
            imageops::blur(&sharp, 3.0),
            "2026:10:04 08:04:58.1",
        ),
        ("2.jpg", sharp.clone(), "2026:10:04 08:04:58.3"),
    ]);
    s.h.key("g");
    s.measure();
    s.h.key("a");
    assert_eq!(s.h.meta("1.jpg").flag, Flag::Rejected);
    assert_eq!(s.h.meta("2.jpg").flag, Flag::Picked);
    s.h.key("cmd+z");
    assert_eq!(flags_in(&s.h), [Flag::None; 2]);
}

#[test]
fn a_folder_without_bursts_says_so_once_it_has_looked() {
    let mut s = Shoot::new(&[
        ("1.jpg", shoot::scene(4), "2026:10:04 08:04:58.1"),
        ("2.jpg", shoot::scene(5), "2026:10:04 12:00:00.0"),
    ]);
    s.h.key("g");
    assert!(s.h.app.culling.groups.is_empty());
    s.measure();
    assert!(s.h.app.culling.groups.is_empty());
    assert!(matches!(s.h.app.culling.pass, Pass::Done(at) if at.done == 2));
}

#[test]
fn photos_that_arrive_while_the_page_is_open_join_the_pass() {
    let sharp = shoot::scene(1);
    let photo = |s: &Shoot, name: &str, picture: &RgbImage, subsec: &str| {
        let bytes = shoot::jpeg(picture, "2026:10:04 08:04:58", subsec);
        fs::write(s.h.path(name), bytes).unwrap();
    };
    let mut s = Shoot::new(&[
        ("1.jpg", sharp.clone(), "2026:10:04 08:04:58.1"),
        (
            "2.jpg",
            imageops::blur(&sharp, 2.0),
            "2026:10:04 08:04:58.2",
        ),
    ]);
    s.h.key("g");
    photo(&s, "0.jpg", &imageops::blur(&sharp, 3.0), "0");
    s.h.rescan();
    assert_eq!(s.h.culls.len(), 1, "a running pass is not started over");
    s.measure();
    assert_eq!(s.suggested(), [Some("1.jpg")]);
    assert_eq!(s.h.culls.len(), 1, "it ended, so the next one starts");
    assert!(!s.h.app.bursts_settled());
    s.measure();
    let frames = |s: &Shoot| page(&s.h);
    assert_eq!(frames(&s), [["0.jpg", "1.jpg", "2.jpg"]]);
    assert_eq!(s.suggested(), [Some("1.jpg")]);
    assert!(s.h.culls.is_empty(), "nothing else arrived");
    assert!(s.h.app.bursts_settled());

    photo(&s, "3.jpg", &sharp, "3");
    s.h.rescan();
    assert_eq!(s.h.culls.len(), 1, "with no pass running it starts at once");
    assert_eq!(frames(&s), [["0.jpg", "1.jpg", "2.jpg"]], "until told more");
    s.measure();
    assert_eq!(frames(&s), [["0.jpg", "1.jpg", "2.jpg", "3.jpg"]]);
}

#[test]
fn a_picture_opened_from_the_page_goes_back_to_where_the_page_was() {
    let mut h = Harness::generated(&NAMES);
    h.send(Message::Scrolled {
        offset_y: 0.0,
        viewport: Size::new(1000.0, 500.0),
    });
    h.key("g");
    let bursts = [[0, 1], [2, 3], [4, 5]].map(|frames| burst(&frames, Verdict::Suggest(0)));
    tell(&mut h, bursts.to_vec());
    h.key("Down");
    let was = h.app.scroll_y + 20.0;
    assert!(was > 20.0, "the second burst is below the first screen");
    h.send(Message::ScrollTo(was));
    assert_eq!(h.app.scroll_y, was);
    h.key("Enter");
    h.key("Escape");
    assert!(matches!(h.app.route, Route::Cull));
    assert_eq!(h.app.scroll_y, was);
}

#[test]
fn the_faces_people_recognition_found_decide_a_shoot() {
    let sharp = shoot::scene(3);
    let soft = imageops::blur(&sharp, 3.0);
    let (x, y, w, h) = (600, 35, 300, 210);
    let with_face = |face: &RgbImage, ground: &RgbImage| {
        let mut picture = ground.clone();
        let face = imageops::crop_imm(face, x, y, w, h).to_image();
        imageops::replace(&mut picture, &face, x.into(), y.into());
        picture
    };
    let mut s = Shoot::new(&[
        ("1.jpg", with_face(&soft, &sharp), "2026:10:04 08:04:58.1"),
        ("2.jpg", with_face(&sharp, &soft), "2026:10:04 08:04:58.3"),
    ]);
    let sightings = s.dirs.sightings();
    let mut keys = PhotoKeys::open(&sightings).unwrap();
    let mut seen = Sightings::open(&sightings, Subject::People(PeopleModel::Small)).unwrap();
    for name in ["1.jpg", "2.jpg"] {
        let face = Sighting {
            kind: Kind::Person,
            rect: Rect {
                x: 0.6,
                y: 0.05,
                width: 0.3,
                height: 0.3,
            },
            score: 0.9,
            embedding: None,
        };
        let key = keys.key(&s.h.path(name)).unwrap();
        seen.insert(key, vec![face]).unwrap();
    }
    s.h.key("g");
    s.measure();
    assert_eq!(s.h.app.culling.groups[0].ranking.basis, Basis::Regions);
    s.h.key("Escape");
    s.h.app.config.recognition.people = Some(PeopleModel::Small);
    s.h.key("g");
    s.measure();
    assert_eq!(s.h.app.culling.groups[0].ranking.basis, Basis::Faces);
    assert_eq!(s.suggested(), [Some("2.jpg")]);
}

#[test]
fn photos_that_could_not_be_measured_are_counted_over_the_whole_pass() {
    let names: Vec<String> = (0..140).map(|i| format!("{i:03}.jpg")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut s = Shoot::over(Harness::generated(&names));
    for damaged in ["003.jpg", "070.jpg", "071.jpg"] {
        fs::write(s.h.path(damaged), format!("not a picture: {damaged}")).unwrap();
    }
    s.h.key("g");
    s.measure();
    let end = Progress {
        done: 140,
        total: 140,
        failed: 3,
    };
    assert_eq!(s.h.app.culling.pass, Pass::Done(end));
}

#[test]
fn a_pass_told_to_stop_ends_without_another_word() {
    let scene = shoot::scene(4);
    let names: Vec<String> = (0..48).map(|i| format!("{i:02}.jpg")).collect();
    let mut s = Shoot::over(Harness::generated(&[]));
    for (i, name) in names.iter().enumerate() {
        let bytes = shoot::jpeg(&scene, "2026:10:04 08:04:58", &i.to_string());
        fs::write(s.h.path(name), bytes).unwrap();
    }
    let photos = group_into_assets(names.iter().map(|name| s.h.path(name)).collect::<Vec<_>>());
    let order = |turn, photos| culler::Order::Measure {
        turn,
        photos,
        recognition: Default::default(),
    };
    let lone = vec![photos[0].clone()];
    s.cull.run(order(1, photos));
    let first = s.heard.recv_timeout(Duration::from_secs(60)).unwrap();
    assert!(matches!(first, culler::Heard::Measuring { turn: 1, .. }));
    s.cull.run(culler::Order::Stop);
    // The thread takes the next order once it has left this one.
    s.cull.run(order(2, lone));
    let mut most = 0;
    loop {
        match s.heard.recv_timeout(Duration::from_secs(60)).unwrap() {
            culler::Heard::Measuring { turn: 1, progress } => most = progress.done,
            culler::Heard::Measuring { .. } | culler::Heard::Bursts { turn: 2, .. } => {}
            culler::Heard::Measured { turn: 2, .. } => break,
            word => panic!("the stopped pass went on: {word:?}"),
        }
    }
    assert!(most < 48, "it measured all {most}");
}

#[test]
fn a_page_over_selected_photos_does_not_take_in_those_that_arrive() {
    let mut h = Harness::generated(&NAMES);
    h.key("cmd+a");
    h.key("g");
    let total = 6;
    let turn = turn(&h);
    let end = Progress {
        done: total,
        total,
        failed: 0,
    };
    h.send(Message::Culled(culler::Heard::Measured {
        turn,
        result: Ok(end),
    }));
    fs::copy(h.path("a.jpg"), h.path("g.jpg")).unwrap();
    h.rescan();
    assert_eq!(h.app.library.total(), 7);
    assert_eq!(h.culls.len(), 1);
}

#[test]
fn a_damaged_file_does_not_stop_the_burst_around_it_and_is_counted() {
    let sharp = shoot::scene(6);
    let mut s = Shoot::new(&[
        (
            "1.jpg",
            imageops::blur(&sharp, 3.0),
            "2026:10:04 08:04:58.1",
        ),
        ("2.jpg", sharp.clone(), "2026:10:04 08:04:58.3"),
    ]);
    fs::write(s.h.path("3.jpg"), b"not a picture at all").unwrap();
    s.h.send(Message::Refresh);
    s.h.key("g");
    s.measure();
    assert_eq!(s.suggested(), [Some("2.jpg")]);
    assert!(matches!(s.h.app.culling.pass, Pass::Done(at) if at.failed == 1));
}

#[test]
fn leaving_the_page_stops_the_pass_and_what_it_says_afterwards_is_not_shown() {
    let sharp = shoot::scene(7);
    let mut s = Shoot::new(&[
        (
            "1.jpg",
            imageops::blur(&sharp, 3.0),
            "2026:10:04 08:04:58.1",
        ),
        ("2.jpg", sharp.clone(), "2026:10:04 08:04:58.3"),
    ]);
    s.h.key("g");
    for order in std::mem::take(&mut s.h.culls) {
        s.cull.run(order);
    }
    s.h.key("Escape");
    for order in std::mem::take(&mut s.h.culls) {
        s.cull.run(order);
    }
    while let Ok(word) = s.heard.recv_timeout(Duration::from_millis(500)) {
        s.h.send(Message::Culled(word));
    }
    assert!(s.h.app.culling.groups.is_empty());
    assert!(matches!(s.h.app.route, Route::Grid));
}

#[test]
fn a_pass_that_ends_while_photos_go_to_the_trash_is_heard() {
    let mut h = bursting(two_bursts());
    let turn = turn(&h);
    h.send(Message::Action(Action::Trash));
    h.key("Enter");
    assert!(h.app.trashing.is_some());
    tell(&mut h, vec![burst(&[3, 4, 5], Verdict::Suggest(1))]);
    let end = Progress {
        done: 6,
        total: 6,
        failed: 0,
    };
    h.send(Message::Culled(culler::Heard::Measured {
        turn,
        result: Ok(end),
    }));
    assert_eq!(page(&h), [["d.jpg", "e.jpg", "f.jpg"]]);
    assert!(h.app.bursts_settled());
}

#[test]
fn a_frame_that_leaves_its_burst_takes_the_keyboard_with_it_until_an_arrow_key() {
    let pairs = [[0, 1], [2, 3], [4, 5]].map(|pair| burst(&pair, Verdict::Suggest(1)));
    let mut h = bursting(pairs.to_vec());
    for _ in 0..3 {
        h.key("Right");
    }
    assert_eq!(focused(&h), "d.jpg");
    let [first, _, last] = pairs;
    tell(&mut h, vec![first.clone(), last.clone()]);
    for key in ["x", "p", "3", "a"] {
        h.key(key);
    }
    assert_eq!(flags(&h), [Flag::None; 6], "no key marks another photo");
    assert!(h.writes.is_empty(), "{:?}", h.writes);
    tell(&mut h, vec![first, last]);
    assert_eq!(h.app.selection.focus(), None, "nor after the next word");
    h.key("Right");
    assert_eq!(focused(&h), "e.jpg", "on from where it was");
}

/// The 48th frame of a run has the keyboard, and one that arrives earlier in the run cuts it
/// off its burst.
#[test]
fn a_frame_cut_off_its_burst_by_a_photo_that_arrives_gives_no_other_the_next_key() {
    let (one, two) = (shoot::scene(1), shoot::scene(2));
    let names: Vec<String> = (1..49).map(|i| format!("b{i:02}.jpg")).collect();
    let times: Vec<String> = (1..49)
        .map(|i| format!("2026:10:04 09:00:{i:02}.5"))
        .collect();
    let mut photos = vec![
        ("a1.jpg", one.clone(), "2026:10:04 08:00:00.1"),
        ("a2.jpg", one, "2026:10:04 08:00:00.3"),
    ];
    photos.extend(
        names
            .iter()
            .zip(&times)
            .map(|(name, at)| (name.as_str(), two.clone(), at.as_str())),
    );
    let mut s = Shoot::new(&photos);
    s.h.key("g");
    s.measure();
    s.h.key("End");
    assert_eq!(focused(&s.h), "b48.jpg");
    let early = shoot::jpeg(&two, "2026:10:04 09:00:00", "5");
    fs::write(s.h.path("b00.jpg"), early).unwrap();
    s.h.rescan();
    s.measure();
    s.h.key("x");
    assert!(s.h.writes.is_empty(), "{:?}", s.h.writes);
    s.h.key("Left");
    assert_eq!(focused(&s.h), "b47.jpg");
}

#[test]
fn photos_past_what_a_pass_takes_do_not_start_another() {
    let mut app = big_library(10_050);
    let mut effects = app.update(Message::Action(Action::ShowBursts));
    effects.extend(app.update(Message::Culled(culler::Heard::Measured {
        turn: app.culling.turn,
        result: Ok(Progress::default()),
    })));
    let passes = effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Cull(culler::Order::Measure { .. })));
    assert_eq!(passes.count(), 1);
}

#[test]
fn a_suggested_frame_that_is_gone_gets_nothing_rejected_though_its_sidecar_is_there() {
    let mut h = Harness::generated(&NAMES);
    h.click(1, Mods::NONE);
    h.key("3");
    h.flush_writes();
    h.writes.clear();
    h.key("g");
    tell(&mut h, two_bursts());
    fs::remove_file(h.path("b.jpg")).unwrap();
    assert_refused(&mut h, "b.jpg");
}

#[test]
fn a_frame_whose_sidecar_cannot_be_read_is_left_when_the_suggestion_is_picked() {
    let mut h = Harness::generated(&NAMES);
    let sidecar = h.app.library.asset(h.id("a.jpg")).unwrap().sidecar_path();
    fs::write(&sidecar, "<x").unwrap();
    h.send(Message::Refresh);
    h.key("g");
    tell(&mut h, two_bursts());
    h.key("a");
    assert_eq!(flags(&h)[..3], [Flag::None, Flag::Picked, Flag::Rejected]);
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), "<x");
}

#[test]
fn a_step_waits_for_its_folder_to_be_undone() {
    let mut h = bursting(two_bursts());
    h.key("a");
    h.flush_writes();
    h.writes.clear();
    let first = h.dir.path().to_path_buf();
    let other = TempDir::new("elsewhere");
    RgbImage::new(8, 8)
        .save(other.path().join("z.jpg"))
        .unwrap();
    h.send(Message::FolderPicked(Ok(Some(other.path().to_path_buf()))));
    h.key("cmd+z");
    assert!(h.writes.is_empty(), "{:?}", h.writes);
    let words = h.app.notice_words().unwrap();
    assert!(words.contains("3 not in this folder"), "{words}");
    h.send(Message::FolderPicked(Ok(Some(first))));
    assert_eq!(flags(&h)[1], Flag::Picked);
    h.key("cmd+z");
    assert_eq!(flags(&h), [Flag::None; 6]);
}

fn paired_shoot() -> Shoot {
    let dir = TempDir::new("changed-burst");
    let sharp = shoot::scene(3);
    for (i, picture) in [imageops::blur(&sharp, 3.0), sharp.clone()]
        .iter()
        .enumerate()
    {
        let name = i + 1;
        fs::write(
            dir.path().join(format!("{name}.jpg")),
            shoot::jpeg(picture, "2026:10:04 08:04:58", &name.to_string()),
        )
        .unwrap();
        fs::write(
            dir.path().join(format!("{name}.dng")),
            dng::with_preview(dng::Photometric::Linear, 1),
        )
        .unwrap();
    }
    let mut s = Shoot::over(Harness::open(dir));
    s.h.key("g");
    s.measure();
    assert_eq!(s.suggested(), [Some("2.dng")]);
    s
}

#[test]
fn a_suggestion_is_refused_when_the_jpeg_that_won_has_changed() {
    let mut s = paired_shoot();
    let jpeg = s.h.path("2.jpg");
    shoot::scene(12).save(&jpeg).unwrap();
    s.h.key("a");
    assert_eq!(flags_in(&s.h), [Flag::None; 2]);
    assert!(s.h.writes.is_empty());
}

#[test]
fn a_jpeg_separated_from_its_raw_can_no_longer_decide_the_pick() {
    let mut s = paired_shoot();
    fs::write(s.h.path("2.jpg.xmp"), b"<x:xmpmeta/>").unwrap();
    s.h.key("a");
    assert_eq!(flags_in(&s.h), [Flag::None; 2]);
    assert!(s.h.writes.is_empty());
}

#[test]
fn undo_on_bursts_never_changes_another_photo_in_a_grid_selection() {
    let mut h = Harness::generated(&NAMES);
    h.key("cmd+a");
    h.key("p");
    h.key("cmd+d");
    h.key("g");
    tell(&mut h, two_bursts());
    assert!(!h.app.can_undo_here());
    h.key("cmd+z");
    assert_eq!(flags(&h), [Flag::Picked; 6]);
    h.key("Escape");
    h.key("cmd+z");
    assert_eq!(flags(&h), [Flag::None; 6]);
}

#[test]
fn redo_on_bursts_restores_a_suggestion_except_for_a_trashed_photo() {
    let mut h = bursting(two_bursts());
    h.key("a");
    h.key("cmd+z");
    trash(&mut h);
    h.key("shift+cmd+z");
    assert_eq!(h.app.notice_words(), Some("Flag redone on 2 pictures"));
    assert_eq!(h.meta("b.jpg").flag, Flag::Picked);
    assert_eq!(h.meta("c.jpg").flag, Flag::Rejected);
    h.key("Escape");
    h.key("cmd+z");
    assert_eq!(h.meta("b.jpg").flag, Flag::None);
    assert_eq!(h.meta("c.jpg").flag, Flag::None);
}

#[test]
fn redo_on_bursts_never_replays_a_grid_batch() {
    let mut h = Harness::generated(&NAMES);
    h.key("cmd+a");
    h.key("p");
    h.key("cmd+z");
    h.key("cmd+d");
    h.key("g");
    tell(&mut h, two_bursts());
    h.key("cmd+y");
    assert_eq!(flags(&h), [Flag::None; 6]);
    h.key("Escape");
    h.key("cmd+y");
    assert_eq!(flags(&h), [Flag::Picked; 6]);
}
