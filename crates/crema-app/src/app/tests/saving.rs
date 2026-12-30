//! Saving through `update`: failed writes stay unsaved and on screen, retry with backoff,
//! survive a missing folder, and keep the window open at quit until they land or the user
//! drops them. Writes go through the real writer onto real files.

use crema_library::ActiveSource;

use super::*;
use crate::writer::Written;

const A: &str = "IMG_4002.JPG";
const B: &str = "IMG_4095.DNG";

fn sidecar(h: &Harness, name: &str) -> PathBuf {
    h.app.library.asset(h.id(name)).unwrap().sidecar_path()
}

/// Makes `name`'s sidecar unwritable: a directory stands where the file would go.
fn block(h: &Harness, name: &str) {
    let path = sidecar(h, name);
    let _ = fs::remove_file(&path);
    fs::create_dir(&path).unwrap();
}

fn unblock(h: &Harness, name: &str) {
    fs::remove_dir(sidecar(h, name)).unwrap();
}

fn rating_on_disk(h: &Harness, name: &str) -> u8 {
    xmp::read(h.app.library.asset(h.id(name)).unwrap())
        .unwrap()
        .rating
        .stars()
}

fn rate(h: &mut Harness, names: &[&str], key: &str) {
    h.send(Message::CellPressed(h.id(names[0])));
    for name in &names[1..] {
        h.send(Message::Modifiers(Mods::COMMAND));
        h.send(Message::CellPressed(h.id(name)));
        h.send(Message::Modifiers(Mods::NONE));
    }
    h.key(key);
}

#[test]
fn failed_writes_stay_unsaved_on_screen_with_one_notice_for_all() {
    let mut h = Harness::fixtures();
    block(&h, A);
    block(&h, B);
    rate(&mut h, &[A, B], "4");
    h.flush_writes();

    for name in [A, B] {
        assert_eq!(
            h.meta(name).rating.stars(),
            4,
            "{name} shows what was asked"
        );
        let failure = h.app.saves().failure(h.id(name)).map(str::to_owned);
        assert!(failure.is_some(), "{name} is marked unsaved");
    }
    assert_eq!(h.app.saves().len(), 2);
    assert_eq!(h.app.writes_pending(), 0, "nothing is on its way");
    let notice = h.app.unsaved_notice().expect("the status bar says so");
    assert!(
        notice.starts_with("2 changes not saved: not a regular file"),
        "one cause, named once, without a path: {notice}"
    );
    assert_eq!(h.app.saves().reasons().len(), 1);
    assert_eq!(h.app.notice, None, "no one-file, last-wins notice");
    assert_eq!(
        h.retries,
        [(0, Duration::from_secs(1))],
        "one retry, armed once"
    );

    h.send(Message::WindowFocused);
    assert_eq!(
        h.meta(A).rating.stars(),
        4,
        "a focus recheck does not read an unsaved asset back"
    );
}

#[test]
fn a_retry_saves_once_the_cause_is_gone() {
    let mut h = Harness::fixtures();
    block(&h, A);
    rate(&mut h, &[A], "3");
    h.flush_writes();
    assert!(h.app.saves().failure(h.id(A)).is_some());

    h.send(Message::RetryWrites(7));
    assert!(
        h.writes.is_empty(),
        "a timer from another round does nothing"
    );
    h.send(Message::RetryWrites(0));
    h.flush_writes();
    assert_eq!(
        h.retries.last(),
        Some(&(1, Duration::from_secs(2))),
        "backs off"
    );

    unblock(&h, A);
    h.send(Message::RetryWrites(1));
    h.flush_writes();
    assert!(h.app.saves().is_empty(), "saved");
    assert_eq!(h.app.unsaved_notice(), None);
    assert_eq!(rating_on_disk(&h, A), 3);
    assert_eq!(h.retries.len(), 2, "no retry after it saved");
}

#[test]
fn retries_back_off_to_a_minute() {
    let delays: Vec<u64> = (0..9)
        .map(|round| crate::app::saving::backoff(round).as_secs())
        .collect();
    assert_eq!(delays, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
}

#[test]
fn a_newer_write_carries_what_an_older_failed_one_held() {
    let mut h = Harness::fixtures();
    block(&h, A);
    rate(&mut h, &[A], "5");
    h.flush_writes();
    unblock(&h, A);
    h.key("p");
    h.flush_writes();
    assert!(h.app.saves().is_empty());
    let sidecar = xmp::read(h.app.library.asset(h.id(A)).unwrap()).unwrap();
    assert_eq!(sidecar.rating.stars(), 5, "the failed rating rode along");
    assert_eq!(sidecar.flag, Flag::Picked);
}

#[test]
fn a_success_for_an_older_request_leaves_the_newer_one_unsaved() {
    let mut h = Harness::fixtures();
    rate(&mut h, &[A], "2");
    let first = std::mem::take(&mut h.writes);
    h.key("3");
    let Effect::Write { id, seq, .. } = first[0] else {
        panic!("a write");
    };
    h.send(Message::Written(Written {
        id,
        seq,
        file: h.app.library.file(id).unwrap(),
        result: Ok((Box::default(), None)),
    }));
    assert!(
        h.app.saves().contains(id),
        "the 3-star write is still on its way"
    );
    h.flush_writes();
    assert!(h.app.saves().is_empty());
    assert_eq!(rating_on_disk(&h, A), 3);
}

#[test]
fn quitting_waits_for_pending_writes_then_exits() {
    let mut h = Harness::fixtures();
    rate(&mut h, &[A], "4");
    h.send(Message::Closing);
    assert_eq!(h.app.quit(), Some(Quit::Saving));
    assert_eq!(h.exits, 0, "the window stays open while a write is pending");
    assert_eq!(h.flushes, 1, "the debounce is skipped");
    assert_eq!(h.app.writes_pending(), 1);
    h.flush_writes();
    assert_eq!(h.exits, 1);
    assert_eq!(rating_on_disk(&h, A), 4);
}

#[test]
fn quitting_with_nothing_unsaved_exits_at_once() {
    let mut h = Harness::fixtures();
    h.send(Message::Closing);
    assert_eq!(h.exits, 1);
    assert_eq!(
        h.app.quit(),
        Some(Quit::Settings),
        "the saving overlay stays until settings flush"
    );
}

#[test]
fn dont_quit_stays_reachable_above_a_long_list_of_failed_saves() {
    let names: Vec<_> = (0..12)
        .map(|i| format!("view-{i}-{}.jpg", "overlook".repeat(18)))
        .collect();
    let mut h = Harness::generated(&names.iter().map(String::as_str).collect::<Vec<_>>());
    h.send(Message::WindowResized(Size::new(640.0, 400.0)));
    for name in &names {
        block(&h, name);
    }
    h.key("cmd+a");
    h.key("2");
    h.send(Message::Closing);
    h.flush_writes();
    assert_eq!(h.app.quit(), Some(Quit::Asking));
    let mut screen = screen::Screen::new(h.app);
    let sent = screen.click("Don't Quit");
    assert!(
        matches!(sent[..], [Message::Action(Action::Cancel)]),
        "{sent:?}"
    );
    let app = screen.into_app();
    assert_eq!(app.quit(), None);
    assert_eq!(app.saves().len(), names.len());
}

#[test]
fn quitting_with_a_failed_write_asks_instead_of_exiting() {
    let mut h = Harness::fixtures();
    block(&h, A);
    rate(&mut h, &[A], "2");
    h.send(Message::Closing);
    h.flush_writes();
    assert_eq!(h.exits, 0, "never a silent quit");
    assert_eq!(h.app.quit(), Some(Quit::Asking));
    assert_eq!(h.app.dialog, Some(Dialog::Unsaved));
    assert_eq!(h.app.scope(), Scope::Dialog);

    h.key("Enter");
    assert_eq!(h.app.quit(), Some(Quit::Saving), "Retry tries again");
    assert_eq!(h.app.dialog, None);
    h.flush_writes();
    assert_eq!(h.app.dialog, Some(Dialog::Unsaved), "and asks again");

    h.key("Escape");
    assert_eq!(h.app.quit(), None, "Don't Quit keeps the window");
    assert_eq!(h.app.dialog, None);
    assert_eq!(h.exits, 0);
    assert!(h.app.saves().failure(h.id(A)).is_some());

    h.send(Message::Closing);
    h.flush_writes();
    h.key("cmd+d");
    assert_eq!(h.exits, 1, "Quit Anyway");
}

#[test]
fn quitting_retries_only_the_failed_photo_and_waits_for_the_newer_rating_too() {
    let mut h = Harness::fixtures();
    block(&h, A);
    block(&h, B);
    rate(&mut h, &[A, B], "2");
    h.flush_writes();
    assert_eq!(h.app.writes_pending(), 0);

    unblock(&h, A);
    rate(&mut h, &[A], "5");
    let replies = h.write_replies();
    assert_eq!(replies.len(), 1);
    assert_eq!(h.app.writes_pending(), 1);
    assert!(h.app.saves().failure(h.id(A)).is_none());
    assert!(h.app.saves().failure(h.id(B)).is_some());

    h.send(Message::Closing);
    assert_eq!(h.writes.len(), 1);
    assert!(matches!(h.writes[0], Effect::Write { id, .. } if id == h.id(B)));
    assert_eq!(h.app.writes_pending(), 2);
    assert_eq!(h.app.unsaved_notice(), None);
    h.flush_writes();
    assert_eq!(h.app.writes_pending(), 1);
    assert_eq!(h.app.quit(), Some(Quit::Saving));
    for reply in replies {
        h.send(reply);
    }
    assert_eq!(h.app.quit(), Some(Quit::Asking));
    assert_eq!(h.app.writes_pending(), 0);
    assert!(
        h.app
            .unsaved_notice()
            .unwrap()
            .starts_with("1 change not saved")
    );

    unblock(&h, B);
    h.send(Message::Retry);
    h.flush_writes();
    assert_eq!(h.exits, 1);
    assert_eq!(h.app.unsaved_notice(), None);
    assert_eq!(rating_on_disk(&h, A), 5);
    assert_eq!(rating_on_disk(&h, B), 2);
}

#[test]
fn a_retry_during_quit_that_saves_exits() {
    let mut h = Harness::fixtures();
    block(&h, A);
    rate(&mut h, &[A], "1");
    h.send(Message::Closing);
    h.flush_writes();
    unblock(&h, A);
    h.send(Message::Retry);
    h.flush_writes();
    assert_eq!(h.exits, 1);
    assert_eq!(rating_on_disk(&h, A), 1);
}

#[test]
fn a_vanished_folder_holds_changes_until_it_returns() {
    let mut h = Harness::fixtures();
    let root = h.dir.path().to_path_buf();
    let away = root.with_extension("ejected");
    rate(&mut h, &[A], "4");
    fs::rename(&root, &away).unwrap();
    h.flush_writes();
    let notice = h.app.unsaved_notice().unwrap();
    assert!(
        notice.starts_with(&format!("{} is unavailable", root.display())),
        "{notice}"
    );

    rate(&mut h, &[B], "5");
    assert!(h.writes.is_empty(), "no writes into a missing folder");
    assert!(
        h.app.saves().failure(h.id(B)).is_some(),
        "B waits, marked unsaved"
    );

    fs::rename(&away, &root).unwrap();
    h.send(Message::RetryWrites(0));
    h.flush_writes();
    assert!(h.app.saves().is_empty(), "{:?}", h.app.unsaved_notice());
    assert_eq!(rating_on_disk(&h, A), 4);
    assert_eq!(rating_on_disk(&h, B), 5);
}

#[test]
fn the_unsaved_dialog_opens_from_the_status_bar_and_closes() {
    let mut h = Harness::fixtures();
    h.send(Message::ShowUnsaved);
    assert_eq!(h.app.dialog, None, "nothing to show");
    block(&h, A);
    rate(&mut h, &[A], "2");
    h.flush_writes();
    h.send(Message::ShowUnsaved);
    assert_eq!(h.app.dialog, Some(Dialog::Unsaved));
    h.key("Escape");
    assert_eq!(h.app.dialog, None);
    assert_eq!(h.exits, 0);
    h.key("cmd+d");
    assert_eq!(h.exits, 0, "Quit Anyway does nothing outside a quit");
}

#[test]
fn trashing_an_unsaved_asset_forgets_its_changes() {
    let mut h = Harness::fixtures();
    block(&h, A);
    rate(&mut h, &[A], "2");
    h.flush_writes();
    let id = h.id(A);
    h.key("Delete");
    h.key("Enter");
    h.send(Message::Trashed(vec![(id, Ok(()))]));
    assert!(h.app.saves().is_empty());
    assert_eq!(h.app.unsaved_notice(), None);
}

#[test]
fn a_pending_rating_keeps_its_value_without_hiding_an_external_flag_or_keyword() {
    let mut h = Harness::generated(&["a.jpg"]);
    rate(&mut h, &["a.jpg"], "4");
    let id = h.id("a.jpg");
    let asset = h.app.library.asset(id).unwrap().clone();
    let keyword = KeywordPath::parse("Outside").unwrap();
    xmp::write(
        &asset,
        &SidecarChange {
            rating: Rating::new(1),
            flag: Some(Flag::Picked),
            keywords: xmp::KeywordChange {
                add: [keyword.clone()].into(),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    h.send(Message::WindowFocused);
    let meta = h.meta("a.jpg");
    assert_eq!(meta.rating.stars(), 4);
    assert_eq!(meta.flag, Flag::Picked);
    assert!(meta.keywords.contains(&keyword));
    assert!(h.app.saves().contains(id));
    assert_eq!(xmp::read(&asset).unwrap().rating.stars(), 1);
    h.flush_writes();
    let saved = xmp::read(&asset).unwrap();
    assert_eq!(saved.rating.stars(), 4);
    assert_eq!(saved.flag, Flag::Picked);
    assert!(saved.keywords.contains(&keyword));
    assert!(h.app.saves().is_empty());
}

#[test]
fn a_late_scan_cannot_unlock_edits_protected_by_a_more_recent_save() {
    let mut h = Harness::generated(&["a.jpg"]);
    let id = h.id("a.jpg");
    let mut arrivals = Vec::new();
    crema_library::scan(&h.app.config.roots, |batch| {
        arrivals.extend(disk::arrivals(batch).0);
        ControlFlow::Continue(())
    });
    fs::write(sidecar(&h, "a.jpg"), NEWER_EDITS).unwrap();
    rate(&mut h, &["a.jpg"], "4");
    h.flush_writes();
    assert!(h.app.saves().edits_locked(id).is_some());
    h.send(Message::Scanned {
        generation: h.app.scan.generation,
        arrivals,
        warnings: Vec::new(),
    });
    assert_eq!(h.meta("a.jpg").rating.stars(), 4);
    assert!(h.app.saves().edits_locked(id).is_some());
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    assert_eq!(edit_writes(&h, "a.jpg"), 0);
}

#[test]
fn after_a_write_the_grid_shows_what_another_app_merged_in() {
    let mut h = Harness::fixtures();
    rate(&mut h, &[A], "2");
    let asset = h.app.library.asset(h.id(A)).unwrap().clone();
    xmp::write(
        &asset,
        &SidecarChange {
            flag: Some(Flag::Rejected),
            keywords: xmp::KeywordChange {
                add: [KeywordPath::parse("Cat").unwrap()].into(),
                remove: Default::default(),
            },
            ..SidecarChange::default()
        },
    )
    .unwrap();
    h.flush_writes();
    let meta = h.meta(A);
    assert_eq!(meta.rating.stars(), 2, "ours");
    assert_eq!(meta.flag, Flag::Rejected, "theirs, shown without a rescan");
    let keywords: Vec<String> = meta.keywords.iter().map(ToString::to_string).collect();
    assert_eq!(keywords, ["Cat"]);
}

#[test]
fn a_late_write_reply_keeps_the_pending_rating_and_the_refreshed_flag() {
    let mut h = Harness::generated(&["a.jpg"]);
    rate(&mut h, &["a.jpg"], "2");
    let first = h.write_replies().pop().unwrap();
    assert_eq!(rating_on_disk(&h, "a.jpg"), 2);
    h.key("4");
    let asset = h.app.library.asset(h.id("a.jpg")).unwrap().clone();
    xmp::write(
        &asset,
        &SidecarChange {
            flag: Some(Flag::Picked),
            ..Default::default()
        },
    )
    .unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.meta("a.jpg").flag, Flag::Picked);
    h.send(first);
    assert_eq!(h.meta("a.jpg").rating.stars(), 4);
    assert_eq!(h.meta("a.jpg").flag, Flag::Picked);
    h.flush_writes();
    let saved = xmp::read(&asset).unwrap();
    assert_eq!(saved.rating.stars(), 4);
    assert_eq!(saved.flag, Flag::Picked);
}

/// A sidecar a newer Crema wrote: its edits can only be read.
pub(super) const NEWER_EDITS: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crema="https://crema.photo/ns/1.0/" xmp:Rating="1" crema:Version="4" crema:Edits="{}"/></rdf:RDF></x:xmpmeta>"#;

#[test]
fn edits_a_newer_crema_wrote_lock_while_the_rating_still_saves() {
    let mut h = Harness::fixtures();
    fs::write(sidecar(&h, A), NEWER_EDITS).unwrap();
    h.view(A);
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("3");
    h.flush_writes();
    let id = h.id(A);
    let locked = h.app.saves().edits_locked(id).map(str::to_owned);
    assert!(
        locked
            .as_deref()
            .is_some_and(|r| r.contains("newer Crema (version 4)")),
        "{locked:?}"
    );
    h.flush_writes();
    assert!(h.app.saves().is_empty(), "{:?}", h.app.unsaved_notice());
    let text = fs::read_to_string(sidecar(&h, A)).unwrap();
    assert!(
        text.contains(r#"crema:Edits="{}""#),
        "the newer edits stay: {text}"
    );
    assert!(text.contains(r#"crema:Version="4""#), "{text}");
    assert_eq!(
        rating_on_disk(&h, A),
        3,
        "the rating rode on without the edits"
    );

    h.send(Message::SetKnob(Knob::Exposure, -1.0));
    assert!(h.writes.is_empty(), "a locked asset takes no more edits");
}

/// The fixtures, scanned with `name`'s sidecar holding `doc`.
pub(super) fn scanned_with(name: &str, doc: &str) -> Harness {
    let h = Harness::fixtures();
    fs::write(sidecar(&h, name), doc).unwrap();
    Harness::open(h.dir)
}

fn edit_writes(h: &Harness, name: &str) -> usize {
    h.writes
        .iter()
        .filter(|w| matches!(w, Effect::Write { id, change, .. } if *id == h.id(name) && change.edits.is_some()))
        .count()
}

#[test]
fn edits_a_newer_crema_wrote_are_locked_from_the_scan() {
    let mut h = scanned_with(A, NEWER_EDITS);
    let locked = h.app.saves().edits_locked(h.id(A)).map(str::to_owned);
    assert!(
        locked
            .as_deref()
            .is_some_and(|r| r.contains("newer Crema (version 4)")),
        "known before any write: {locked:?}"
    );
    assert_eq!(h.app.saves().edits_locked(h.id(B)), None);

    h.view(A);
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("3");
    h.key("Escape");
    assert_eq!(
        edit_writes(&h, A),
        0,
        "no edit is made, so none fails to save"
    );
    h.flush_writes();
    assert_eq!(rating_on_disk(&h, A), 3, "the rating still saves");
    assert!(h.app.saves().is_empty());

    h.view(B);
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("Escape");
    h.flush_writes();
    h.send(Message::CellPressed(h.id(A)));
    h.key("shift+cmd+r");
    assert_eq!(edit_writes(&h, A), 0, "a paste leaves it alone too");
    let text = fs::read_to_string(sidecar(&h, A)).unwrap();
    assert!(text.contains(r#"crema:Edits="{}""#), "{text}");
}

#[test]
fn edits_this_version_cannot_read_are_locked_from_the_scan() {
    let broken = NEWER_EDITS
        .replace(r#"crema:Version="4""#, r#"crema:Version="1""#)
        .replace(r#"crema:Edits="{}""#, r#"crema:Edits="= broken""#);
    let mut h = scanned_with(A, &broken);
    let locked = h.app.saves().edits_locked(h.id(A)).map(str::to_owned);
    assert!(
        locked
            .as_deref()
            .is_some_and(|r| r.contains("cannot be changed by this version")),
        "{locked:?}"
    );
    h.view(A);
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("Escape");
    assert_eq!(edit_writes(&h, A), 0);
}

#[test]
fn a_locked_sidecar_another_app_rewrites_readable_unlocks_on_focus() {
    let mut h = scanned_with(A, NEWER_EDITS);
    assert!(h.app.saves().edits_locked(h.id(A)).is_some());
    let readable = NEWER_EDITS
        .replace(r#"crema:Version="4""#, r#"crema:Version="1""#)
        .replace(r#"crema:Edits="{}""#, r#"crema:Edits="""#);
    let path = sidecar(&h, A);
    fs::write(&path, readable).unwrap();
    let later = SystemTime::now() + Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(later)
        .unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.app.saves().edits_locked(h.id(A)), None);
    h.view(A);
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("Escape");
    assert_eq!(edit_writes(&h, A), 1, "its edits save again");
    h.flush_writes();

    fs::write(&path, NEWER_EDITS).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(later + Duration::from_secs(5))
        .unwrap();
    h.send(Message::WindowFocused);
    assert!(
        h.app.saves().edits_locked(h.id(A)).is_some(),
        "and lock again"
    );
}

/// Moves the folder away, as ejecting its volume would, and back.
fn eject(h: &Harness) -> PathBuf {
    let away = h.dir.path().with_extension("ejected");
    fs::rename(h.dir.path(), &away).unwrap();
    away
}

#[test]
fn a_folder_that_vanishes_shows_unavailable_on_focus_and_recovers_on_the_timer() {
    let mut h = Harness::fixtures();
    rate(&mut h, &[A], "4");
    h.flush_writes();
    assert!(
        !h.root_timers.is_empty(),
        "the open folder is checked on a timer"
    );
    let away = eject(&h);

    h.send(Message::WindowFocused);
    let notice = h.app.unavailable_notice().unwrap_or_default();
    assert!(
        notice.contains("is unavailable"),
        "known without a write: {notice:?}"
    );
    assert_eq!(h.meta(A).rating.stars(), 4, "nothing is read back as empty");

    rate(&mut h, &[A], "2");
    assert!(h.writes.is_empty(), "the change waits for the folder");
    assert_eq!(h.meta(A).rating.stars(), 2);

    fs::rename(&away, h.dir.path()).unwrap();
    h.tick_root();
    assert!(!h.root_timers.is_empty(), "the timer keeps checking");
    h.flush_writes();
    assert!(h.app.saves().is_empty(), "{:?}", h.app.unsaved_notice());
    assert_eq!(h.app.unavailable_notice(), None);
    assert_eq!(rating_on_disk(&h, A), 2, "the waiting change saved");
}

#[test]
fn the_timer_alone_finds_a_vanished_folder() {
    let mut h = Harness::fixtures();
    let away = eject(&h);
    h.tick_root();
    let notice = h.app.unavailable_notice().unwrap_or_default();
    assert!(notice.contains("is unavailable"), "{notice:?}");
    fs::rename(&away, h.dir.path()).unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.app.unavailable_notice(), None, "focus finds it back too");
}

#[test]
fn a_thumbnail_that_failed_while_the_folder_was_away_is_asked_for_when_it_returns() {
    let mut h = Harness::fixtures();
    let id = h.id(A);
    let ticket = h.ticket(id);
    h.send(Message::Thumb {
        ticket,
        id,
        result: Err("No such file or directory (os error 2)".into()),
    });
    assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Failed { .. })));
    let away = eject(&h);
    h.tick_root();
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Failed { .. })),
        "nothing is asked for while the folder is gone"
    );
    fs::rename(&away, h.dir.path()).unwrap();
    h.thumbs.clear();
    h.tick_root();
    assert!(h.app.saves.missing_folders.is_empty());
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Pending { .. })),
        "{:?}",
        h.app.thumbs.get(&id)
    );
    assert!(
        h.thumbs.iter().any(|e| matches!(
            e,
            Effect::Thumbs { requests, .. } if requests.iter().any(|r| r.id == id)
        )),
        "the tile is asked for again"
    );
}

#[test]
fn a_subfolder_that_returns_is_noticed_by_the_timer_and_lands_its_changes() {
    let dir = TempDir::new("sub-away");
    let sub = dir.path().join("card");
    fs::create_dir(&sub).unwrap();
    fs::copy(crate::testing::fixture(A), sub.join(A)).unwrap();
    dir.copy(B);
    let mut h = Harness::open(dir);
    let away = h.dir.path().join("card-away");
    fs::rename(&sub, &away).unwrap();
    rate(&mut h, &[A], "3");
    h.flush_writes();
    assert_eq!(h.app.saves.missing_folders.first(), Some(&sub));
    h.writes.clear();
    h.tick_root();
    assert!(h.writes.is_empty(), "the subfolder is still gone");
    assert_eq!(
        h.app.saves.missing_folders.first(),
        Some(&sub),
        "the root being there says nothing about the subfolder"
    );
    fs::rename(&away, &sub).unwrap();
    h.tick_root();
    assert!(h.app.saves.missing_folders.is_empty());
    h.flush_writes();
    assert_eq!(rating_on_disk(&h, A), 3);
    assert_eq!(h.app.saves.len(), 0);
}

#[test]
fn one_change_waiting_for_a_folder_reads_right() {
    let mut h = Harness::fixtures();
    let root = h.dir.path().to_path_buf();
    let away = eject(&h);
    h.tick_root();
    rate(&mut h, &[A], "4");
    assert_eq!(
        h.app.unsaved_notice().unwrap(),
        format!(
            "{} is unavailable; 1 change waits to be saved",
            root.display()
        )
    );
    rate(&mut h, &[B], "5");
    assert_eq!(
        h.app.unsaved_notice().unwrap(),
        format!(
            "{} is unavailable; 2 changes wait to be saved",
            root.display()
        )
    );
    fs::rename(&away, &root).unwrap();
}

#[test]
fn pasting_onto_a_locked_picture_says_why() {
    let mut h = scanned_with(A, NEWER_EDITS);
    let (a, b) = (h.id(A), h.id(B));
    let mut brighter = EditParams::default();
    brighter.tone.enabled = true;
    brighter.tone.params.exposure_ev = 1.0;
    h.app.library.meta_mut(b).unwrap().edits = brighter.clone();
    h.send(Message::CellPressed(b));
    h.key("shift+cmd+c");
    h.send(Message::CellPressed(a));
    h.writes.clear();
    h.key("shift+cmd+v");
    assert!(h.writes.is_empty());
    assert_ne!(h.app.library.meta(a).unwrap().edits, brighter);
    let notice = h.app.notice.clone().expect("the refusal is explained");
    assert_eq!(notice.severity, Severity::Warning);
    assert!(
        notice
            .words
            .starts_with("Edits not pasted onto 1 picture: ")
            && notice.words.contains("newer Crema"),
        "{}",
        notice.words
    );
}

#[test]
fn the_viewer_says_why_a_locked_picture_cannot_be_edited() {
    let mut h = scanned_with(A, NEWER_EDITS);
    h.view(A);
    let why = h.app.edit_block(h.viewer()).expect("edits are refused");
    assert!(
        why.starts_with("Edits locked: ") && why.contains("newer Crema"),
        "{why}"
    );
    h.send(Message::Slide(Knob::Exposure, 1.0));
    h.send(Message::SlideReleased);
    assert!(h.writes.is_empty());
}

#[test]
fn the_viewer_says_why_each_other_picture_cannot_be_edited() {
    let mut h = Harness::fixtures();
    h.view("IMG_3324.HEIC");
    assert_eq!(h.app.edit_block(h.viewer()), None, "a HEIC edits");
    h.view(A);
    assert_eq!(
        h.app.edit_block(h.viewer()),
        None,
        "an ordinary picture edits"
    );
    h.view("P8050110.ORF");
    assert_eq!(h.app.edit_block(h.viewer()), None, "a pair's RAW edits");
    h.send(Message::ToggleSide);
    h.load();
    let why = h.app.edit_block(h.viewer()).expect("its JPEG does not");
    assert!(why.contains("press R"), "{why}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_failed_trash_keeps_the_photos_pending_changes() {
    let dir = TempDir::new("trash-locked");
    let path = dir.path().join(A);
    image::RgbImage::new(8, 8).save(&path).unwrap();
    let chflags = |flag: &str| {
        let status = std::process::Command::new("chflags")
            .arg(flag)
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
    };
    // Lock before scanning because chflags changes the photo's status time.
    chflags("uchg");
    let mut h = Harness::open(dir);
    rate(&mut h, &[A], "4");
    let id = h.id(A);
    h.key("Delete");
    h.key("Enter");
    assert!(
        h.app.saves().contains(id),
        "a move does not discard pending changes"
    );
    assert!(h.trash.is_empty(), "the move waits for the writer");
    h.flush_writes();
    assert_eq!(rating_on_disk(&h, A), 4);
    h.send(Message::Closing);
    assert_eq!(h.exits, 0);
    assert_eq!(h.trash.len(), 1);
    let result = disk::trash(h.trash.pop().unwrap());
    chflags("nouchg");
    assert_eq!(
        result,
        [(
            id,
            Err(TrashFailure {
                reason: format!("{} is locked", path.display()),
                rescan: false,
            })
        )]
    );
    h.send(Message::Trashed(result));
    assert!(path.is_file());
    assert_eq!(h.exits, 0, "a failed move cancels the pending quit");
    assert_eq!(h.meta(A).rating.stars(), 4);
    assert_eq!(
        rating_on_disk(&h, A),
        4,
        "the retained photo keeps its saved changes"
    );
    assert!(h.app.trash_progress().is_none());
}

#[test]
fn a_failed_save_cancels_the_trash_and_keeps_the_change_for_retry() {
    let mut h = Harness::fixtures();
    block(&h, A);
    rate(&mut h, &[A], "4");
    let id = h.id(A);
    h.key("Delete");
    h.key("Enter");
    h.flush_writes();
    assert!(h.trash.is_empty());
    assert!(h.app.trash_progress().is_none());
    assert!(h.app.saves().contains(id));
    assert!(h.app.notice_words().unwrap().contains("could not be saved"));
    unblock(&h, A);
    h.send(Message::RetryWrites(0));
    h.flush_writes();
    assert_eq!(rating_on_disk(&h, A), 4);
}

#[test]
fn trash_waits_for_writes_and_blocks_new_changes_until_it_finishes() {
    let mut h = trash_harness();
    rate(&mut h, &[A], "4");
    h.key("Delete");
    h.key("Enter");
    assert!(h.app.trash_progress().unwrap().starts_with("Saving"));
    h.key("5");
    h.send(Message::Refresh);
    assert_eq!(h.meta(A).rating.stars(), 4);
    h.flush_writes();
    assert!(h.app.trash_progress().unwrap().starts_with("Moving"));
    assert_eq!(h.trash.len(), 1);
    h.key("2");
    h.key("Delete");
    h.key("Enter");
    assert!(h.writes.is_empty());
    assert_eq!(h.trash.len(), 1);
    for assets in std::mem::take(&mut h.trash) {
        let results = disk::trash(assets);
        assert!(results.iter().all(|(_, r)| r.is_ok()), "{results:?}");
        h.send(Message::Trashed(results));
    }
    assert!(h.app.trash_progress().is_none());
    assert!(h.writes.is_empty());
}

#[test]
fn closing_during_trash_waits_for_the_move_and_quits_after_success() {
    let by_button = |h: &mut Harness| h.send(Message::Closing);
    let by_key = |h: &mut Harness| h.key("cmd+q");
    for ask in [by_button as fn(&mut Harness), by_key] {
        let mut h = trash_harness();
        rate(&mut h, &[A], "4");
        h.key("Delete");
        h.key("Enter");
        ask(&mut h);
        assert_eq!(h.exits, 0);
        h.flush_writes();
        assert_eq!(h.exits, 0, "the writer finishing does not finish the move");
        let path = h.path(A);
        let sidecar = sidecar(&h, A);
        let batches = std::mem::take(&mut h.trash);
        assert_eq!(batches.len(), 1);
        for assets in batches {
            let results = disk::trash(assets);
            assert!(results.iter().all(|(_, r)| r.is_ok()), "{results:?}");
            h.send(Message::Trashed(results));
        }
        assert_eq!(h.exits, 1);
        assert!(!path.exists());
        assert!(
            !sidecar.exists(),
            "the writer cannot recreate the sidecar after the move"
        );
        h.flush_writes();
        assert!(!sidecar.exists());
    }
}

fn trash_harness() -> Harness {
    Harness::generated(&[A])
}

#[test]
fn cancelling_trash_while_saving_keeps_the_pending_change() {
    let mut h = trash_harness();
    rate(&mut h, &[A], "4");
    h.key("Delete");
    h.key("Enter");
    h.send(Message::Closing);
    h.key("Escape");
    assert!(h.app.trash_progress().is_none());
    assert_eq!(h.exits, 0);
    h.flush_writes();
    assert!(h.trash.is_empty());
    assert_eq!(h.exits, 0);
    assert_eq!(rating_on_disk(&h, A), 4);
}

#[test]
fn an_analysis_that_ends_during_the_move_edits_nothing() {
    let mut h = trash_harness();
    h.view(A);
    h.send(Message::Auto);
    assert_eq!(h.auto.len(), 1);
    h.key("Delete");
    h.key("Enter");
    h.run_auto();
    assert!(h.writes.is_empty());
    assert_eq!(h.trash.len(), 1);
}

/// Runs the moves asked for, on the real files.
fn move_to_trash(h: &mut Harness) {
    for assets in std::mem::take(&mut h.trash) {
        let results = disk::trash(assets);
        assert!(results.iter().all(|(_, r)| r.is_ok()), "{results:?}");
        h.send(Message::Trashed(results));
    }
}

#[test]
fn trashing_in_the_viewer_goes_on_to_the_next_picture() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.view("b.jpg");
    h.key("Delete");
    h.key("Enter");
    assert!(h.app.viewer().is_some(), "the picture stays while it moves");
    move_to_trash(&mut h);
    assert_eq!(h.viewer().asset, h.id("c.jpg"));
    h.key("Delete");
    h.key("Enter");
    move_to_trash(&mut h);
    assert_eq!(h.viewer().asset, h.id("a.jpg"));
    h.key("Delete");
    h.key("Enter");
    move_to_trash(&mut h);
    assert!(h.app.viewer().is_none(), "nothing is left to view");
}

#[test]
fn a_failed_move_leaves_the_viewer_on_its_picture() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.view("a.jpg");
    h.key("Delete");
    h.key("Enter");
    h.trash.clear();
    let id = h.id("a.jpg");
    let failure = TrashFailure {
        reason: "no trash here".into(),
        rescan: false,
    };
    h.send(Message::Trashed(vec![(id, Err(failure))]));
    assert_eq!(h.viewer().asset, id);
}

#[test]
fn a_folder_picker_completion_is_not_lost_while_trash_runs() {
    let mut h = trash_harness();
    h.send(Message::CellPressed(h.id(A)));
    h.key("Delete");
    h.key("Enter");
    h.app.picking_folder = true;
    h.send(Message::FolderPicked(Ok(None)));
    assert!(!h.app.picking_folder);
}

#[test]
fn a_delayed_sidecar_reread_cannot_undo_newer_saved_edits() {
    let mut h = trash_harness();
    h.view(A);
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.flush_writes();
    let asset = h.app.library.asset(h.id(A)).unwrap().clone();
    let mut external = xmp::read(&asset).unwrap().edits.unwrap();
    external.tone.params.exposure_ev = 2.0;
    next_mtime();
    xmp::write(
        &asset,
        &SidecarChange {
            edits: Some(external),
            ..Default::default()
        },
    )
    .unwrap();
    let effects = h.app.recheck();
    let (generation, read) = effects
        .into_iter()
        .find_map(|effect| match effect {
            Effect::Recheck {
                generation,
                entries,
                ..
            } => Some((generation, disk::recheck(entries))),
            _ => None,
        })
        .unwrap();
    assert_eq!(read.rereads.len(), 1);
    h.send(Message::SetKnob(Knob::Exposure, 3.0));
    h.flush_writes();
    assert_eq!(
        xmp::read(&asset)
            .unwrap()
            .edits
            .unwrap()
            .tone
            .params
            .exposure_ev,
        3.0
    );
    h.send(Message::Reread {
        generation,
        read: Ok(read),
    });
    h.send(Message::SetKnob(Knob::Contrast, 0.2));
    h.flush_writes();
    assert_eq!(
        xmp::read(&asset)
            .unwrap()
            .edits
            .unwrap()
            .tone
            .params
            .exposure_ev,
        3.0,
        "the next edit must retain the newer saved exposure"
    );
}

#[test]
fn a_current_external_reread_is_accepted_even_when_its_mtime_goes_backwards() {
    let mut h = trash_harness();
    rate(&mut h, &[A], "1");
    h.flush_writes();
    let asset = h.app.library.asset(h.id(A)).unwrap().clone();
    xmp::write(
        &asset,
        &SidecarChange {
            rating: Rating::new(2),
            ..Default::default()
        },
    )
    .unwrap();
    fs::File::options()
        .write(true)
        .open(asset.sidecar_path())
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(100))
        .unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.meta(A).rating.stars(), 2);
}

#[test]
fn a_delayed_failed_reread_cannot_hide_a_later_successful_save() {
    let mut h = trash_harness();
    rate(&mut h, &[A], "1");
    h.flush_writes();
    let id = h.id(A);
    let path = sidecar(&h, A);
    let valid = fs::read(&path).unwrap();
    fs::write(&path, b"<broken").unwrap();
    let (generation, read) = h
        .app
        .recheck()
        .into_iter()
        .find_map(|effect| match effect {
            Effect::Recheck {
                generation,
                entries,
                ..
            } => Some((generation, disk::recheck(entries))),
            _ => None,
        })
        .unwrap();
    assert_eq!(read.failures.len(), 1);
    fs::write(&path, valid).unwrap();
    rate(&mut h, &[A], "4");
    h.flush_writes();
    h.send(Message::Reread {
        generation,
        read: Ok(read),
    });
    assert!(!h.app.unknown_metadata.contains(&id));
    assert!(!h.app.warned.contains_key(&id));
    assert_eq!(h.meta(A).rating.stars(), 4);
}

#[test]
fn a_panicked_trash_cancels_quit_and_releases_the_library() {
    let mut h = trash_harness();
    let id = h.id(A);
    h.send(Message::CellPressed(id));
    h.key("Delete");
    h.key("Enter");
    h.send(Message::Closing);
    assert_eq!(h.exits, 0);
    let panic = crema_library::caught(|| panic!("the file operation panicked"));
    h.send(crate::shell::trash_end(vec![id], panic));
    assert!(h.app.trash_progress().is_none());
    assert_eq!(h.exits, 0);
    assert!(h.path(A).is_file());
    assert!(
        h.app
            .notice_words()
            .unwrap()
            .contains("the file operation panicked")
    );
    rate(&mut h, &[A], "4");
    h.flush_writes();
    assert_eq!(rating_on_disk(&h, A), 4);
}

#[test]
fn a_long_settings_error_leaves_the_choice_to_stay_open_in_view() {
    let mut h = trash_harness();
    h.send(Message::WindowResized(Size::new(640.0, 400.0)));
    h.send(Message::Closing);
    h.send(Message::ExitFailed(format!(
        "{}/config.toml is read-only",
        "/photos".repeat(160)
    )));
    assert_eq!(h.app.quit(), Some(Quit::AskingSettings));
    let mut screen = screen::Screen::new(h.app);
    let sent = screen.click("Don't Quit");
    assert!(
        matches!(sent[..], [Message::Action(Action::Cancel)]),
        "{sent:?}"
    );
    let app = screen.into_app();
    assert_eq!((app.quit(), app.dialog), (None, None));
}

#[test]
fn a_quit_that_cannot_save_the_settings_asks_and_can_still_quit() {
    let mut h = trash_harness();
    h.send(Message::Closing);
    assert_eq!(h.exits, 1);
    h.send(Message::ExitFailed("No space left on device".into()));
    assert_eq!(h.app.dialog, Some(Dialog::SettingsUnsaved));
    assert_eq!(h.app.quit(), Some(Quit::AskingSettings));

    h.key("Enter");
    assert_eq!(h.exits, 2, "Retry writes them again");
    assert_eq!(h.app.dialog, None);
    h.send(Message::ExitFailed("No space left on device".into()));

    h.key("Escape");
    assert_eq!((h.app.quit(), &h.app.dialog), (None, &None));
    assert_eq!(h.exits_now, 0, "Don't Quit keeps the window");

    h.send(Message::Closing);
    h.send(Message::ExitFailed("No space left on device".into()));
    h.key("cmd+d");
    assert_eq!(h.exits_now, 1, "Quit Anyway waits for nothing");
}

#[test]
fn a_settings_save_that_fails_in_the_background_does_not_cancel_a_quit() {
    let mut h = trash_harness();
    rate(&mut h, &[A], "4");
    h.send(Message::Closing);
    h.send(Message::SettingsSaved(
        Err("No space left on device".into()),
    ));
    assert_eq!(h.app.quit(), Some(Quit::Saving));
    h.flush_writes();
    assert_eq!(h.exits, 1);
}

#[test]
fn a_quit_waiting_for_a_write_that_never_ends_can_be_called_off_or_forced() {
    let mut h = trash_harness();
    rate(&mut h, &[A], "4");
    h.send(Message::Closing);
    assert_eq!(h.app.quit(), Some(Quit::Saving));
    h.key("2");
    assert_eq!(h.meta(A).rating.stars(), 4, "the card has the keyboard");

    h.key("Escape");
    assert_eq!(h.app.quit(), None);
    assert_eq!(h.app.writes_pending(), 1, "the write goes on");

    h.send(Message::Closing);
    h.key("cmd+d");
    assert_eq!(h.exits, 1, "the changes are left, the settings still save");
    h.key("cmd+d");
    assert_eq!(h.exits_now, 1, "and those can be left too");
}

/// The app with the folder of `h` and another one, `other`, that stays.
fn with_another_folder(h: &mut Harness) -> TempDir {
    let other = TempDir::new("other");
    h.send(Message::FolderProbed {
        path: other.path().to_path_buf(),
        is_folder: true,
    });
    h.send(Message::SelectFolder(0));
    other
}

#[test]
fn an_ejected_folder_is_forgotten_with_its_source_unless_a_change_waits_for_it() {
    let mut h = trash_harness();
    let _other = with_another_folder(&mut h);
    let away = eject(&h);
    h.tick_root();
    assert!(h.app.unavailable_notice().is_some());
    h.send(Message::SelectFolder(1));
    assert_eq!(h.app.unavailable_notice(), None);

    fs::rename(&away, h.dir.path()).unwrap();
    h.send(Message::SelectFolder(0));
    let away = eject(&h);
    h.tick_root();
    rate(&mut h, &[A], "4");
    h.send(Message::SelectFolder(1));
    assert!(h.app.unsaved_notice().unwrap().contains("is unavailable"));

    fs::rename(&away, h.dir.path()).unwrap();
    h.tick_root();
    h.flush_writes();
    assert!(h.app.saves().is_empty());
    assert_eq!(h.app.unavailable_notice(), None);
}

#[test]
fn coming_back_to_the_window_reads_a_library_of_many_folders_once() {
    let mut h = trash_harness();
    let folders: Vec<TempDir> = ["b.jpg", "c.jpg", "d.jpg"]
        .into_iter()
        .map(|name| {
            let dir = TempDir::new("one-of-many");
            let pixel = image::Rgb([80, 90, 100]);
            image::RgbImage::from_pixel(8, 8, pixel)
                .save(dir.path().join(name))
                .unwrap();
            h.send(Message::FolderProbed {
                path: dir.path().to_path_buf(),
                is_folder: true,
            });
            dir
        })
        .collect();
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    assert_eq!(h.names().len(), 4);

    h.rechecks.clear();
    h.send(Message::WindowFocused);
    assert_eq!(h.rechecks, [4]);

    let ejected: Vec<(PathBuf, PathBuf)> = folders
        .iter()
        .map(|dir| {
            (
                dir.path().to_path_buf(),
                dir.path().with_extension("ejected"),
            )
        })
        .collect();
    for (here, away) in &ejected {
        fs::rename(here, away).unwrap();
    }
    h.tick_root();
    assert_eq!(h.app.saves.missing_folders.len(), 3);
    for (here, away) in &ejected {
        fs::rename(away, here).unwrap();
    }
    h.rechecks.clear();
    h.tick_root();
    assert_eq!(h.rechecks, [4], "all three came back in one check");
    assert_eq!(h.root_timers.len(), 1, "one timer for all of them");
}

#[test]
fn a_folder_picked_behind_a_dialog_opens_once_the_dialog_closes() {
    let mut h = trash_harness();
    let first = h.dir.path().to_path_buf();
    let picked = TempDir::new("picked");
    let path = picked.path().to_path_buf();
    h.send(Message::PickFolder);
    h.key("shift+?");
    h.send(Message::FolderPicked(Ok(Some(path.clone()))));
    assert_eq!(h.app.dialog, Some(Dialog::Help));
    assert_eq!(h.app.source, Some(ActiveSource::Folder(first)));
    h.key("Escape");
    assert_eq!(h.app.source, Some(ActiveSource::Folder(path)));
}

#[test]
fn a_failed_folder_timer_still_finds_a_drive_that_disconnects() {
    let mut h = Harness::generated(&["a.jpg"]);
    let (generation, _) = h.root_timers.pop().unwrap();
    assert_eq!(generation, h.app.scan.generation);
    h.send(Message::RootsChecked {
        generation,
        by: RootCheck::Timer,
        folders: Err("checking the folders crashed: boom".into()),
    });
    assert_eq!(
        h.app.notice_words(),
        Some("checking the folders crashed: boom")
    );
    assert_eq!(h.root_timers.len(), 1, "the folder timer must run again");
    let root = h.dir.path().to_owned();
    let away = TempDir::new("disconnected");
    let moved = away.path().join("drive");
    fs::rename(&root, &moved).unwrap();
    h.tick_root();
    assert!(h.app.saves.missing_folders.contains(&root));
    fs::rename(&moved, &root).unwrap();
    h.tick_root();
    assert!(h.app.saves.missing_folders.is_empty());
}

#[test]
fn a_failed_focus_check_does_not_turn_an_unchanged_rating_into_a_write() {
    let mut h = Harness::generated(&["a.jpg"]);
    rate(&mut h, &["a.jpg"], "4");
    h.flush_writes();
    let check = h.app.update(Message::WindowFocused);
    assert!(check.iter().any(|e| matches!(
        e,
        Effect::CheckRoots {
            by: RootCheck::Focus,
            ..
        }
    )));
    h.send(Message::RootsChecked {
        generation: h.app.scan.generation,
        by: RootCheck::Focus,
        folders: Err("checking the folders crashed: boom".into()),
    });
    h.key("4");
    assert!(
        h.writes.is_empty(),
        "there is no longer a focus check in flight"
    );
}

#[test]
fn a_failed_metadata_refresh_preserves_the_photo_and_finishes_the_read() {
    let mut h = Harness::generated(&["a.jpg"]);
    rate(&mut h, &["a.jpg"], "4");
    h.flush_writes();
    let read = h.app.recheck();
    assert!(matches!(&read[..], [Effect::Recheck { .. }]));
    h.send(Message::Reread {
        generation: h.app.scan.generation,
        read: Err("rereading sidecars crashed: boom".into()),
    });
    assert_eq!(h.meta("a.jpg").rating.stars(), 4);
    h.key("4");
    assert!(
        h.writes.is_empty(),
        "there is no longer a sidecar read in flight"
    );
}

#[test]
fn late_failures_from_a_closed_folder_leave_the_current_checks_alone() {
    let mut h = Harness::generated(&["a.jpg"]);
    let generation = h.app.scan.generation;
    let _other = with_another_folder(&mut h);
    assert_ne!(generation, h.app.scan.generation);
    rate(&mut h, &["a.jpg"], "4");
    h.flush_writes();
    let current = h.app.recheck();
    let previous = h.app.notice_words().map(str::to_owned);
    let timers = h.root_timers.len();
    h.send(Message::RootsChecked {
        generation,
        by: RootCheck::Timer,
        folders: Err("old timer".into()),
    });
    h.send(Message::RootsChecked {
        generation,
        by: RootCheck::Focus,
        folders: Err("old focus".into()),
    });
    h.send(Message::Reread {
        generation,
        read: Err("old metadata".into()),
    });
    assert_eq!(h.app.notice_words(), previous.as_deref());
    assert_eq!(h.root_timers.len(), timers);
    h.key("4");
    assert_eq!(
        h.writes.len(),
        1,
        "the newer reread can still change the rating"
    );
    h.perform(current);
    h.flush_writes();
    assert_eq!(rating_on_disk(&h, "a.jpg"), 4);
}

#[test]
fn a_key_released_while_saving_for_trash_does_not_leave_the_original_on_screen() {
    let mut h = trash_harness();
    h.view(A);
    h.send(Message::SetKnob(Knob::Exposure, -1.0));
    h.key("\\");
    h.render_all();
    assert!(h.viewer().before);
    h.key("Delete");
    h.key("Enter");
    assert!(h.app.can_cancel_trash());
    h.send(Message::KeyReleased(KeySpec::Char('\\')));
    h.key("Escape");
    h.flush_writes();
    h.render_all();
    assert!(h.app.trash_progress().is_none());
    assert!(!h.viewer().before);
    assert_eq!(h.meta(A).edits.tone.params.exposure_ev, -1.0);
    assert!(h.trash.is_empty());
}
