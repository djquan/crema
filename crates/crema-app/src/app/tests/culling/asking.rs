//! Taking a suggestion asks the disk first. These tests hold its answer back, as a slow card
//! or a network share does, and do things meanwhile.

use super::*;

type Check = (u64, Asset, FileStamp, Vec<crema_library::BurstSource>);

/// Presses `chord`, and gives the questions to the disk back instead of answering them.
fn held(h: &mut Harness, chord: &str) -> Vec<Check> {
    let (key, mods) = keymap::parse_chord(chord).unwrap();
    let mut asked = Vec::new();
    let mut rest = Vec::new();
    for effect in h.app.update(Message::Key(key, mods)) {
        match effect {
            Effect::CheckPick {
                ticket,
                asset,
                file,
                sources,
            } => asked.push((ticket, asset, file, sources)),
            effect => rest.push(effect),
        }
    }
    h.perform(rest);
    asked
}

fn answer(h: &mut Harness, asked: &[Check]) {
    for (ticket, asset, file, sources) in asked {
        h.send(Message::PickChecked {
            ticket: *ticket,
            result: disk::check_pick(asset, *file, sources),
        });
    }
}

#[test]
fn undo_before_the_disk_answers_takes_back_the_suggestion_and_no_earlier_step() {
    let mut h = bursting(two_bursts());
    h.key("End");
    h.key("p");
    h.key("Home");
    let asked = held(&mut h, "a");
    assert_eq!(asked.len(), 1);
    assert_eq!(flags(&h)[..3], [Flag::None; 3], "nothing before the answer");
    h.key("cmd+z");
    assert_eq!(h.app.notice_words(), Some("Pick taken back"));
    answer(&mut h, &asked);
    let mut expected = [Flag::None; 6];
    expected[4] = Flag::Picked;
    assert_eq!(flags(&h), expected);
    h.key("cmd+z");
    assert_eq!(flags(&h), [Flag::None; 6], "then the earlier step");
}

#[test]
fn a_suggestion_taken_twice_is_asked_once_and_stays_undone() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    assert!(held(&mut h, "a").is_empty(), "asked already");
    answer(&mut h, &asked);
    assert_eq!(flags(&h)[1], Flag::Picked);
    h.key("cmd+z");
    answer(&mut h, &asked);
    assert_eq!(flags(&h), [Flag::None; 6]);
}

#[test]
fn frames_that_join_the_burst_after_the_suggestion_was_taken_are_not_rejected() {
    let mut h = bursting(vec![burst(&[0, 1], Verdict::Suggest(1))]);
    let asked = held(&mut h, "a");
    tell(&mut h, vec![burst(&[0, 1, 2, 3, 4], Verdict::Suggest(3))]);
    answer(&mut h, &asked);
    let mut expected = [Flag::None; 6];
    expected[..2].copy_from_slice(&[Flag::Rejected, Flag::Picked]);
    assert_eq!(flags(&h), expected, "what was suggested when asked");
}

#[test]
fn a_suggestion_keeps_its_place_in_the_history_when_the_disk_answers_late() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    h.key("End");
    h.key("x");
    answer(&mut h, &asked);
    h.key("cmd+z");
    assert_eq!(h.meta("e.jpg").flag, Flag::None, "the last thing done");
    assert_eq!(h.meta("b.jpg").flag, Flag::Picked);
    h.key("cmd+z");
    assert_eq!(flags(&h), [Flag::None; 6]);
}

#[test]
fn a_frame_marked_while_the_disk_is_asked_keeps_its_mark() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    h.key("p");
    h.key("Right");
    h.key("Right");
    h.key("4");
    answer(&mut h, &asked);
    assert_eq!(
        flags(&h)[..3],
        [Flag::Picked, Flag::Picked, Flag::None],
        "the first picked and the last rated by hand"
    );
    let words = h.app.notice_words().unwrap();
    assert!(words.contains("left alone 2 you marked"), "{words}");
}

#[test]
fn a_suggested_frame_rejected_while_the_disk_is_asked_stays_rejected_and_says_so() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    h.key("Right");
    h.key("x");
    answer(&mut h, &asked);
    assert_eq!(
        flags(&h)[..3],
        [Flag::None, Flag::Rejected, Flag::None],
        "nothing is rejected for it"
    );
    let words = h.app.notice_words().unwrap();
    assert!(words.contains("you rejected the suggested"), "{words}");
}

#[test]
fn a_suggestion_answered_after_the_page_closed_can_be_undone_in_the_grid() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    h.key("Escape");
    answer(&mut h, &asked);
    assert_eq!(h.meta("b.jpg").flag, Flag::Picked);
    h.key("cmd+z");
    assert_eq!(flags(&h), [Flag::None; 6]);
}

#[test]
fn a_suggestion_answered_in_another_folder_changes_nothing_and_says_so() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    let other = TempDir::new("another-folder");
    RgbImage::new(8, 8)
        .save(other.path().join("z.jpg"))
        .unwrap();
    h.send(Message::FolderPicked(Ok(Some(other.path().to_path_buf()))));
    answer(&mut h, &asked);
    assert!(h.writes.is_empty(), "{:?}", h.writes);
    let words = h.app.notice_words().unwrap();
    assert!(words.contains("not in this folder"), "{words}");
}

#[test]
fn moving_photos_to_the_trash_lets_go_of_a_suggestion_that_waits() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    h.key("End");
    trash(&mut h);
    answer(&mut h, &asked);
    assert!(h.writes.is_empty(), "{:?}", h.writes);
    assert_eq!(h.app.writes_pending(), 0);
    let asked = held(&mut h, "Home");
    assert!(asked.is_empty());
    h.key("a");
    assert_eq!(h.meta("b.jpg").flag, Flag::Picked, "it can be taken again");
}

#[test]
fn a_quit_waits_for_the_suggestion_just_taken() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    assert_eq!(h.app.writes_pending(), 1);
    h.key("cmd+q");
    assert_eq!(h.exits, 0);
    answer(&mut h, &asked);
    assert_eq!(h.exits, 0, "its flags are not on the disk yet");
    h.flush_writes();
    assert_eq!(h.exits, 1);
    let b = h.app.library.asset(h.id("b.jpg")).unwrap();
    assert_eq!(xmp::read(b).unwrap().flag, Flag::Picked);
}

#[test]
fn a_quit_goes_on_when_the_suggestion_it_waits_for_is_refused() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    h.key("cmd+q");
    fs::remove_file(h.path("b.jpg")).unwrap();
    answer(&mut h, &asked);
    assert_eq!(h.exits, 1);
    assert_eq!(flags(&h), [Flag::None; 6]);
}

#[test]
fn a_paste_in_the_grid_does_not_let_go_of_a_suggestion_that_waits() {
    let mut h = Harness::generated(&NAMES);
    h.view("f.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("shift+cmd+c");
    h.key("Escape");
    h.key("cmd+d");
    h.key("g");
    tell(&mut h, two_bursts());
    let asked = held(&mut h, "a");
    h.key("Escape");
    h.click(4, Mods::NONE);
    h.key("shift+cmd+v");
    assert!(h.meta("e.jpg").edits.any_enabled(), "pasted");
    answer(&mut h, &asked);
    assert_eq!(h.meta("b.jpg").flag, Flag::Picked);
}

/// Four hundred runs of forty steps, with the disk answering in any order.
#[test]
fn no_order_of_keys_and_answers_changes_a_mark_given_by_hand() {
    let mut seed = 0x1234_5678_9abc_def1_u64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 33) as usize % n
    };
    let mut answered = 0;
    for _ in 0..400 {
        let mut h = bursting(two_bursts());
        let mut asked: Vec<Check> = Vec::new();
        for _ in 0..40 {
            match next(16) {
                0 => h.key("p"),
                1 => h.key("x"),
                2 => h.key("u"),
                3 => h.key("4"),
                4 => h.key("Right"),
                5 => h.key("Down"),
                6 | 7 => asked.extend(held(&mut h, "a")),
                8 | 9 if !asked.is_empty() => {
                    let marks = NAMES.map(|n| (n, h.meta(n).rating, h.meta(n).flag));
                    let one = asked.remove(next(asked.len()));
                    answer(&mut h, &[one]);
                    answered += 1;
                    for (name, rating, flag) in marks {
                        assert_eq!(h.meta(name).rating, rating);
                        let now = h.meta(name).flag;
                        let by_hand = flag != Flag::None || rating != Rating::UNRATED;
                        assert!(
                            !by_hand || now == flag || now == Flag::Picked,
                            "{name} went from {flag:?} to {now:?}"
                        );
                    }
                }
                10 => h.key("cmd+z"),
                11 => h.key("Enter"),
                12 => h.key("Escape"),
                13 => h.key("g"),
                14 if h.app.bursts_page() || h.app.culling.from_bursts => {
                    let bursts = match next(4) {
                        0 => two_bursts(),
                        1 => vec![burst(&[0, 1, 2, 3, 4], Verdict::Suggest(2))],
                        2 => vec![burst(&[4, 5], Verdict::Suggest(1))],
                        _ => Vec::new(),
                    };
                    tell(&mut h, bursts);
                }
                _ => h.flush_writes(),
            }
        }
    }
    assert!(answered > 200, "{answered} answers");
}

#[test]
fn undo_then_accept_again_needs_the_second_disk_reply() {
    let mut s = paired_shoot();
    let first = held(&mut s.h, "a");
    assert_eq!(first.len(), 1);
    let (ticket, asset, file, sources) = &first[0];
    let result = disk::check_pick(asset, *file, sources);
    assert!(result.is_ok());
    s.h.key("cmd+z");
    assert_eq!(s.h.app.picks_asked(), 0);
    let jpeg = s.h.path("2.jpg");
    shoot::scene(12).save(&jpeg).unwrap();
    let second = held(&mut s.h, "a");
    assert_eq!(second.len(), 1);
    let (_, asset, file, sources) = &second[0];
    assert!(disk::check_pick(asset, *file, sources).is_err());
    s.h.send(Message::PickChecked {
        ticket: *ticket,
        result,
    });
    answer(&mut s.h, &second);
    let flags = flags_in(&s.h);
    s.h.flush_writes();
    for name in ["1.dng", "2.dng"] {
        let asset = crema_library::asset_of(&s.h.path(name)).unwrap().unwrap();
        assert_eq!(xmp::read(&asset).unwrap().flag, Flag::None);
    }
    assert_eq!(flags, [Flag::None; 2]);
}

#[test]
fn a_late_pick_answer_keeps_redo_for_a_later_flag() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    h.key("End");
    h.key("x");
    h.key("cmd+z");
    answer(&mut h, &asked);
    assert!(h.app.can_redo_here());
    h.key("cmd+y");
    assert_eq!(h.meta("e.jpg").flag, Flag::Rejected);
    assert_eq!(h.meta("b.jpg").flag, Flag::Picked);
    h.key("cmd+z");
    assert_eq!(h.meta("e.jpg").flag, Flag::None);
    assert_eq!(h.meta("b.jpg").flag, Flag::Picked);
}

#[test]
fn redo_cannot_approve_a_pick_cancelled_before_the_disk_check() {
    let mut h = bursting(two_bursts());
    let asked = held(&mut h, "a");
    h.key("cmd+z");
    h.key("cmd+y");
    answer(&mut h, &asked);
    assert_eq!(flags(&h), [Flag::None; 6]);
    assert!(h.writes.is_empty());
    assert!(!h.app.can_redo_here());
}
