//! Changes that a crash kept from reaching their sidecars, from the key press to the next
//! start, with a real journal and real sidecars.

use crema_core::KeywordPath;
use crema_io::xmp::{KeywordChange, SidecarChange};

use super::screen::Screen;
use super::*;
use crate::app::recovering::{Choice, Recorded};
use crema_library::Verdict;

const NAMES: [&str; 3] = ["a.jpg", "b.jpg", "c.jpg"];

fn rated(names: &[&str], key: &str) -> Harness {
    let mut h = Harness::generated(&NAMES);
    for name in names {
        h.send(Message::CellPressed(h.id(name)));
        h.key(key);
    }
    h
}

fn on_disk(h: &Harness, name: &str) -> xmp::Sidecar {
    let asset = crema_library::asset_of(&h.path(name)).unwrap().unwrap();
    xmp::read(&asset).unwrap()
}

/// What another app writes.
fn elsewhere(h: &Harness, name: &str, change: SidecarChange) {
    let asset = crema_library::asset_of(&h.path(name)).unwrap().unwrap();
    xmp::write(&asset, &change).unwrap();
}

fn stars(stars: u8) -> SidecarChange {
    SidecarChange {
        rating: Rating::new(stars),
        ..SidecarChange::default()
    }
}

fn exposure(h: &Harness, name: &str) -> f32 {
    h.meta(name).edits.tone.params.exposure_ev
}

/// The changes the journal still holds, as the next start would find them.
fn journaled(h: Harness) -> usize {
    let Harness { data, journal, .. } = h;
    drop(journal);
    Journal::open(data.path()).unwrap().found.len()
}

/// Puts the photo folder out of reach while `run` starts the app again.
fn without_folder(h: Harness, run: impl FnOnce(Harness) -> Harness) -> (Harness, PathBuf) {
    let home = h.dir.path().to_path_buf();
    let away = home.with_extension("away");
    fs::rename(&home, &away).unwrap();
    (run(h), away)
}

#[test]
fn a_rating_given_right_before_a_crash_is_there_after_the_next_start() {
    let h = rated(&["a.jpg", "b.jpg"], "4");
    assert_eq!(on_disk(&h, "a.jpg").rating, Rating::default());

    let mut h = h.crash();
    assert_eq!(
        h.meta("a.jpg").rating.stars(),
        4,
        "shown before it is written"
    );
    assert_eq!(h.app.notice, None, "not said before it is so");
    h.flush_writes();
    assert_eq!(
        h.app.notice_words(),
        Some("Recovered 2 changes not saved last time")
    );
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    assert_eq!(on_disk(&h, "b.jpg").rating.stars(), 4);
    assert_eq!(on_disk(&h, "c.jpg").rating.stars(), 0);
    assert!(h.app.recovering().is_empty());
    assert_eq!(h.app.dialog, None, "nothing to ask");
    assert_eq!(journaled(h), 0);
}

#[test]
fn edits_a_flag_and_keywords_come_back_together() {
    let mut h = Harness::generated(&NAMES);
    h.view("b.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.5));
    h.send(Message::SlideReleased);
    h.key("Escape");
    h.key("p");
    let dog = KeywordPath::parse("Animals > Dog").unwrap();
    h.send(Message::CellPressed(h.id("b.jpg")));
    h.send(Message::Keyword(KeywordEdit::Add(dog.clone())));

    let mut h = h.crash();
    assert_eq!(exposure(&h, "b.jpg"), 1.5);
    h.flush_writes();
    let saved = on_disk(&h, "b.jpg");
    assert_eq!(saved.edits.unwrap().tone.params.exposure_ev, 1.5);
    assert_eq!(saved.flag, Flag::Picked);
    assert!(saved.keywords.contains(&dog));
}

#[test]
fn a_crash_before_the_recovered_change_is_written_recovers_it_again() {
    let mut h = rated(&["a.jpg"], "4").crash().crash().crash();
    assert_eq!(h.meta("a.jpg").rating.stars(), 4);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    assert_eq!(journaled(h), 0);
}

#[test]
fn what_was_saved_is_not_brought_back_over_a_later_change_elsewhere() {
    let mut h = rated(&["a.jpg"], "4");
    h.flush_writes();
    elsewhere(&h, "a.jpg", stars(0));
    let h = h.crash();
    assert_eq!(h.meta("a.jpg").rating.stars(), 0);
    assert_eq!(h.app.notice, None);
    assert!(h.writes.is_empty());
}

#[test]
fn a_crash_between_the_sidecar_and_the_journal_says_nothing() {
    let h = rated(&["a.jpg"], "4");
    elsewhere(&h, "a.jpg", stars(4));
    let h = h.crash();
    assert!(h.app.recovering().is_empty());
    assert_eq!(h.app.notice, None);
    assert!(h.writes.is_empty());
    assert_eq!(journaled(h), 0);
}

#[test]
fn a_photo_changed_elsewhere_since_is_asked_about_and_left_alone_until_then() {
    let mut h = rated(&["a.jpg", "b.jpg", "c.jpg"], "4");
    for name in NAMES {
        elsewhere(&h, name, stars(2));
    }
    h = h.crash();
    assert_eq!(h.app.dialog, Some(Dialog::Recovered));
    assert!(h.writes.is_empty());
    assert_eq!(h.meta("a.jpg").rating.stars(), 2);
    let rows = h.app.recovering().rows();
    assert_eq!(rows.len(), 3);
    assert_eq!((rows[0].what.as_str(), rows[0].usable), ("Rating", true));

    h.key("Enter");
    assert_eq!(
        h.app.dialog,
        Some(Dialog::Recovered),
        "Enter chooses nothing"
    );
    h.key("Escape");
    assert_eq!(h.app.dialog, None);
    h.send(Message::WindowFocused);
    assert_eq!(
        h.app.dialog, None,
        "asked once, then only on the status bar"
    );
    assert_eq!(
        h.app.recovered_notice().as_deref(),
        Some("3 recovered changes need a choice")
    );

    h.send(Message::ShowRecovered);
    h.send(Message::Recovered(Choice::Discard(rows[0].id)));
    h.send(Message::Recovered(Choice::Use(rows[1].id)));
    assert_eq!(h.app.dialog, Some(Dialog::Recovered), "one is left");
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 2, "discarded");
    assert_eq!(on_disk(&h, "b.jpg").rating.stars(), 4, "used");
    assert_eq!(on_disk(&h, "c.jpg").rating.stars(), 2, "not chosen yet");

    let mut h = h.crash();
    assert_eq!(h.app.recovering().rows().len(), 1, "kept until chosen");
    h.send(Message::Recovered(Choice::UseAll));
    assert_eq!(h.app.dialog, None);
    h.flush_writes();
    assert_eq!(on_disk(&h, "c.jpg").rating.stars(), 4);
    assert_eq!(journaled(h), 0);
}

#[test]
fn a_change_waits_for_a_folder_that_is_away_and_is_saved_when_it_returns() {
    let (mut h, away) = without_folder(rated(&["a.jpg"], "4"), Harness::crash);
    assert_eq!(h.app.dialog, None);
    assert_eq!(
        h.app.recovered_notice().as_deref(),
        Some("1 recovered change cannot be saved yet")
    );
    let rows = h.app.recovering().rows();
    assert_eq!(rows[0].why, "Waiting: its folder is not there");
    h.send(Message::Recovered(Choice::Use(rows[0].id)));
    assert_eq!(h.app.recovering().rows().len(), 1, "it cannot be used yet");

    fs::rename(away, h.dir.path()).unwrap();
    h.send(Message::WindowFocused);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    assert_eq!(journaled(h), 0);
}

/// Rates a photo whose folder went away, and asks to quit.
fn quitting_with_a_change(answers: bool) -> (Harness, PathBuf) {
    let mut h = Harness::generated(&NAMES);
    h.answers = answers;
    let away = h.dir.path().with_extension("away");
    fs::rename(h.dir.path(), &away).unwrap();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    assert!(h.app.saves().failure(h.id("a.jpg")).is_some());
    h.key("cmd+q");
    h.flush_writes();
    assert_eq!(h.app.quit(), Some(Quit::Asking));
    (h, away)
}

fn words(h: &mut Harness) -> String {
    let app = std::mem::replace(&mut h.app, empty());
    let mut screen = Screen::new(app);
    let words = screen.texts().join("\n");
    h.app = screen.into_app();
    words
}

fn empty() -> App {
    App::new(Config::default(), Vec::new(), WINDOW).0
}

fn recording(result: Result<u64, &str>) -> Message {
    Message::Journal(journaler::Heard::Recording(result.map_err(str::to_owned)))
}

#[test]
fn a_change_made_while_the_folder_is_away_survives_quitting_anyway() {
    let (mut h, away) = quitting_with_a_change(true);
    let said = words(&mut h);
    assert!(said.contains("Crema has a record of them"), "{said}");
    h.send(Message::QuitAnyway);
    assert_eq!((h.app.quit(), h.exits), (Some(Quit::Settings), 1));

    fs::rename(&away, h.dir.path()).unwrap();
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
}

#[test]
fn quitting_anyway_waits_until_the_journal_has_the_change() {
    let (mut h, away) = quitting_with_a_change(false);
    let said = words(&mut h);
    assert!(said.contains("still writing down a record"), "{said}");
    h.send(Message::QuitAnyway);
    assert_eq!((h.app.quit(), h.exits), (Some(Quit::Recording), 0));
    let said = words(&mut h);
    assert!(said.contains("Keeping a record of 1 change"), "{said}");
    h.send(recording(Ok(h.noted - 1)));
    assert_eq!(h.exits, 0, "it does not have the newest yet");
    h.send(recording(Ok(h.noted)));
    assert_eq!((h.app.quit(), h.exits), (Some(Quit::Settings), 1));
    fs::rename(away, h.dir.path()).unwrap();
}

#[test]
fn a_change_the_journal_refuses_while_quitting_is_asked_about_again() {
    let (mut h, away) = quitting_with_a_change(false);
    h.send(Message::QuitAnyway);
    h.send(recording(Err("the disk is full")));
    assert_eq!((h.app.quit(), h.exits), (Some(Quit::Asking), 0));
    assert_eq!(h.app.dialog, Some(Dialog::Unsaved));
    let said = words(&mut h);
    assert!(said.contains("Quitting now loses them"), "{said}");
    assert!(said.contains("the disk is full"), "{said}");
    h.send(Message::QuitAnyway);
    assert_eq!(h.exits, 1, "the user knows what it costs");
    fs::rename(away, h.dir.path()).unwrap();
}

#[test]
fn a_quit_waiting_for_the_journal_can_be_called_off_or_forced() {
    let (mut h, away) = quitting_with_a_change(false);
    h.send(Message::QuitAnyway);
    h.key("Escape");
    assert_eq!((h.app.quit(), h.exits), (None, 0));
    h.key("cmd+q");
    h.flush_writes();
    h.send(Message::QuitAnyway);
    assert_eq!(h.app.quit(), Some(Quit::Recording));
    h.send(Message::QuitAnyway);
    assert_eq!((h.app.quit(), h.exits), (Some(Quit::Settings), 1));
    fs::rename(away, h.dir.path()).unwrap();
}

#[test]
fn a_quit_waiting_for_the_journal_ends_when_the_change_is_saved_after_all() {
    let mut h = Harness::generated(&NAMES);
    h.answers = false;
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.key("cmd+q");
    assert_eq!(h.app.quit(), Some(Quit::Saving));
    h.send(Message::QuitAnyway);
    assert_eq!(h.app.quit(), Some(Quit::Recording));
    h.flush_writes();
    assert_eq!((h.app.quit(), h.exits), (Some(Quit::Settings), 1));
}

#[test]
fn a_journal_that_works_again_is_no_longer_said_to_fail() {
    let mut h = Harness::generated(&NAMES);
    h.send(recording(Err("the disk is full")));
    assert_eq!(
        h.app.notice_words(),
        Some("A crash could lose changes not saved yet: the disk is full")
    );
    assert_eq!(
        h.app.recovering().recorded(),
        Recorded::No("the disk is full")
    );
    h.send(Message::DismissNotice);
    h.send(recording(Err("the disk is full")));
    assert_eq!(h.app.notice, None, "said once");
    h.send(recording(Ok(0)));
    assert_eq!(h.app.recovering().recorded(), Recorded::Yes);
}

#[test]
fn a_change_made_before_the_look_is_over_is_not_undone_by_the_recovered_one() {
    let mut h = rated(&["a.jpg", "b.jpg"], "4").crash_and_hold();
    assert_eq!(h.meta("a.jpg").rating.stars(), 0);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("1");
    h.look();
    assert_eq!(h.meta("a.jpg").rating.stars(), 1);
    assert_eq!(h.meta("b.jpg").rating.stars(), 4);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 1);
    assert_eq!(h.app.dialog, None, "the person has decided");
    assert!(h.app.recovering().is_empty());
    assert_eq!(journaled(h), 0);
}

#[test]
fn a_change_made_before_the_journal_was_read_is_not_undone_either() {
    let mut h = rated(&["a.jpg", "b.jpg"], "4").crash_and_hold();
    let kept = h.looks.take().unwrap().remove(0);
    let dir = std::mem::replace(&mut h.dir, TempDir::new("unused"));
    drop(h);
    let mut h = Harness::unread(dir);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("1");
    h.flush_writes();
    h.send(Message::Journal(journaler::Heard::Found(kept)));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 1);
    assert_eq!(on_disk(&h, "b.jpg").rating.stars(), 4);
    assert!(h.app.recovering().is_empty());
}

#[test]
fn a_quit_during_the_look_leaves_the_change_for_the_next_start() {
    let mut h = rated(&["a.jpg"], "4").crash_and_hold();
    h.key("cmd+q");
    assert_eq!(h.exits, 1);
    h.look();
    assert!(h.writes.is_empty(), "the quit does not wait for more");
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
}

#[test]
fn a_quit_called_off_goes_on_with_the_recovery() {
    let mut h = rated(&["a.jpg"], "4").crash_and_hold();
    h.send(Message::CellPressed(h.id("b.jpg")));
    h.key("2");
    h.key("cmd+q");
    assert_eq!(h.app.quit(), Some(Quit::Saving));
    h.look();
    assert_eq!(h.meta("a.jpg").rating.stars(), 0);
    h.key("Escape");
    assert_eq!(h.app.quit(), None);
    assert_eq!(h.meta("a.jpg").rating.stars(), 4);
}

#[test]
fn a_photo_put_in_the_trash_takes_its_recovered_change_with_it() {
    let mut h = rated(&["a.jpg"], "4");
    elsewhere(&h, "a.jpg", stars(2));
    h = h.crash();
    h.key("Escape");
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("cmd+Backspace");
    h.key("Enter");
    let id = h.id("a.jpg");
    h.send(Message::Trashed(vec![(id, Ok(()))]));
    assert!(h.app.recovering().is_empty());
    assert_eq!(h.app.recovered_notice(), None);
    assert_eq!(journaled(h), 0);
}

#[test]
fn recovered_edits_show_in_a_picture_already_open() {
    let mut h = Harness::generated(&NAMES);
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.send(Message::SlideReleased);
    let mut h = h.crash_and_hold();
    h.view("a.jpg");
    assert_eq!(h.viewer().history().current().tone.params.exposure_ev, 0.0);
    h.look();
    assert_eq!(h.viewer().history().current().tone.params.exposure_ev, 1.0);
}

#[test]
fn a_question_does_not_cover_an_open_picture() {
    let mut h = rated(&["a.jpg"], "4");
    elsewhere(&h, "a.jpg", stars(2));
    h = h.crash_and_hold();
    h.view("b.jpg");
    h.look();
    assert_eq!(h.app.dialog, None);
    h.key("Escape");
    assert_eq!(h.app.dialog, Some(Dialog::Recovered), "back in the grid");
}

#[test]
fn a_journal_that_cannot_be_read_in_full_is_named_and_the_rest_recovered() {
    let mut h = rated(&["a.jpg"], "4");
    h.key("Right");
    h.key("5");
    let log = h.data.path().join("recovery.log");
    let bytes = fs::read(&log).unwrap();
    fs::write(&log, &bytes[..bytes.len() - 3]).unwrap();
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(
        h.app.notice_words(),
        Some("Recovered 1 change not saved last time")
    );
    h.send(Message::DismissNotice);
    assert_eq!(
        h.app.recovered_notice().as_deref(),
        Some("Part of what was not saved last time cannot be read"),
        "no other word takes its place"
    );
    h.send(Message::ShowRecovered);
    let said = words(&mut h);
    assert!(said.contains("recovery-unread-1.log"), "{said}");
    h.key("Escape");
    assert_eq!(h.app.recovered_notice(), None, "read once");
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    assert_eq!(on_disk(&h, "b.jpg").rating.stars(), 0);
}

#[test]
fn edits_the_sidecar_refuses_wait_and_the_rating_does_not() {
    let mut h = Harness::generated(&NAMES);
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.send(Message::SlideReleased);
    h.key("4");
    let text = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:crema=\"CREMA\" crema:Version=\"99\" crema:Edits=\"\"/></rdf:RDF></x:xmpmeta>";
    let text = text.replace("CREMA", xmp::CREMA_NS);
    fs::write(h.dir.path().join("a.jpg.xmp"), text).unwrap();
    h.flush_writes();
    assert!(h.app.saves().edits_locked(h.id("a.jpg")).is_some());
    let mut h = h.crash();
    assert_eq!(what_waits(&h), ["Edits"], "the rating needs no question");
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    assert_eq!(journaled(h), 1);
}

#[test]
fn many_folders_are_looked_at_a_few_at_a_time_and_all_in_the_end() {
    let dir = TempDir::new("many-folders");
    for folder in 0..30 {
        fs::create_dir(dir.path().join(format!("f{folder}"))).unwrap();
        image::RgbImage::new(8, 8)
            .save(dir.path().join(format!("f{folder}/p{folder}.jpg")))
            .unwrap();
    }
    let mut h = Harness::open(dir);
    h.key("cmd+a");
    h.key("3");
    let mut h = h.crash_and_hold();
    assert_eq!(h.looks.as_ref().unwrap().len(), 8);
    h.look();
    assert!(h.app.recovering().is_empty());
    h.flush_writes();
    assert_eq!(
        h.app.notice_words(),
        Some("Recovered 30 changes not saved last time")
    );
    assert_eq!(journaled(h), 0);
}

#[test]
fn the_dialog_says_what_changed_and_its_buttons_work() {
    fn asked() -> Harness {
        let h = rated(&["a.jpg", "b.jpg"], "4");
        elsewhere(&h, "a.jpg", stars(2));
        elsewhere(&h, "b.jpg", stars(2));
        h.crash()
    }
    let h = asked();
    let rows = h.app.recovering().rows();
    let mut screen = Screen::new(h.app);
    let words = screen.texts();
    for wanted in [
        "Recovered changes",
        "a.jpg: Rating",
        "The photo was changed since",
    ] {
        assert!(words.iter().any(|w| w == wanted), "{wanted}: {words:?}");
    }
    let sent = screen.click("Use");
    assert!(
        matches!(sent[..], [Message::Recovered(Choice::Use(id))] if id == rows[1].id),
        "{sent:?}"
    );
    assert!(
        !screen.texts().iter().any(|w| w == "Use All"),
        "one is left"
    );
    let sent = screen.click("Discard");
    assert!(matches!(
        sent[..],
        [Message::Recovered(Choice::Discard(id))] if id == rows[0].id
    ));
    let sent = Screen::new(asked().app).click("Use All");
    assert!(matches!(sent[..], [Message::Recovered(Choice::UseAll)]));
    let sent = Screen::new(asked().app).click("Later");
    assert!(matches!(sent[..], [Message::Action(Action::Cancel)]));
}

#[test]
fn keywords_added_elsewhere_stay_when_recovered_ones_are_added() {
    let mut h = Harness::generated(&NAMES);
    let set = |text: &str| KeywordPath::parse(text).unwrap();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.send(Message::Keyword(KeywordEdit::Add(set("Dog"))));
    elsewhere(
        &h,
        "a.jpg",
        SidecarChange {
            keywords: KeywordChange {
                add: [set("Beach")].into(),
                remove: Default::default(),
            },
            ..SidecarChange::default()
        },
    );
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(
        on_disk(&h, "a.jpg").keywords,
        [set("Beach"), set("Dog")].into()
    );
}

#[test]
fn a_folder_found_again_by_the_timer_brings_its_change_back() {
    let (mut h, away) = without_folder(rated(&["a.jpg"], "4"), Harness::crash);
    h.send(Message::WindowFocused);
    fs::rename(away, h.dir.path()).unwrap();
    h.tick_root();
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
}

#[test]
fn opening_another_folder_looks_again_for_what_waits() {
    let (mut h, away) = without_folder(rated(&["a.jpg"], "4"), Harness::crash);
    let other = TempDir::new("other-folder");
    fs::rename(away, h.dir.path()).unwrap();
    h.send(Message::FolderPicked(Ok(Some(other.path().to_path_buf()))));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    assert!(h.app.recovering().is_empty());
}

fn exposed(ev: f32) -> SidecarChange {
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = ev;
    SidecarChange {
        edits: Some(edits),
        ..SidecarChange::default()
    }
}

fn edit(h: &mut Harness, name: &str, knob: Knob, value: f32) {
    h.view(name);
    h.send(Message::SetKnob(knob, value));
    h.send(Message::SlideReleased);
    h.key("Escape");
}

/// A photo rated 4 before a crash and 2 by another app, with the question put off.
fn put_off() -> Harness {
    let h = rated(&["a.jpg"], "4");
    elsewhere(&h, "a.jpg", stars(2));
    let mut h = h.crash();
    assert_eq!(h.app.dialog, Some(Dialog::Recovered));
    h.key("Escape");
    h
}

#[test]
fn a_rating_given_after_the_question_was_put_off_is_the_last_word() {
    let mut h = put_off();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("0");
    assert_eq!(h.app.recovered_notice(), None, "nothing is left to ask");
    h.flush_writes();
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
    assert_eq!(journaled(h), 0);
}

#[test]
fn a_rating_given_and_taken_back_before_the_look_is_the_last_word() {
    let mut h = rated(&["a.jpg"], "4").crash_and_hold();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("1");
    h.key("0");
    h.look();
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
}

#[test]
fn edits_made_after_the_crash_are_never_replaced_unasked_at_any_later_start() {
    let mut h = Harness::generated(&NAMES);
    edit(&mut h, "a.jpg", Knob::Exposure, 1.5);
    elsewhere(&h, "a.jpg", exposed(0.3));
    let mut h = h.crash();
    h.key("Escape");
    edit(&mut h, "a.jpg", Knob::Exposure, 0.0);
    h.flush_writes();
    // As another app that removes the edits leaves it: what it held before them all.
    elsewhere(
        &h,
        "a.jpg",
        SidecarChange {
            edits: Some(EditParams::default()),
            ..SidecarChange::default()
        },
    );
    for _ in 0..2 {
        h = h.crash();
        h.flush_writes();
        assert_eq!(on_disk(&h, "a.jpg").edits.unwrap(), EditParams::default());
        assert_eq!(h.app.recovering().rows().len(), 1, "still offered");
    }
    h.send(Message::Recovered(Choice::UseAll));
    h.flush_writes();
    let edits = on_disk(&h, "a.jpg").edits.unwrap();
    assert_eq!(edits.tone.params.exposure_ev, 1.5, "asked for");
}

#[test]
fn a_jpegs_edits_do_not_go_to_a_raw_that_joined_it() {
    let mut h = Harness::generated(&NAMES);
    edit(&mut h, "a.jpg", Knob::Exposure, 1.5);
    fs::write(h.path("a.arw"), b"not a real raw").unwrap();
    let mut h = h.crash();
    h.flush_writes();
    assert!(!h.path("a.xmp").exists());
    let rows = h.app.recovering().rows();
    assert!(rows[0].why.contains("RAW"), "{rows:?}");
    fs::remove_file(h.path("a.arw")).unwrap();
    h.send(Message::WindowFocused);
    h.flush_writes();
    assert_eq!(exposure_on_disk(&h), 1.5, "alone again");
}

fn exposure_on_disk(h: &Harness) -> f32 {
    let edits = on_disk(h, "a.jpg").edits.unwrap();
    edits.tone.params.exposure_ev
}

#[test]
fn a_pair_rated_now_is_not_overruled_by_the_old_rating_of_its_jpeg() {
    let h = rated(&["a.jpg"], "4");
    fs::write(h.path("a.arw"), b"not a real raw").unwrap();
    let mut h = h.crash_and_hold();
    h.send(Message::CellPressed(h.id("a.arw")));
    h.key("1");
    h.look();
    h.flush_writes();
    assert_eq!(h.meta("a.arw").rating.stars(), 1);
    assert!(h.app.recovering().is_empty());
}

/// `n` folders with a photo each, all rated.
fn folders(n: usize) -> Harness {
    let dir = TempDir::new("some-folders");
    for folder in 0..n {
        fs::create_dir(dir.path().join(format!("f{folder:02}"))).unwrap();
        image::RgbImage::new(8, 8)
            .save(dir.path().join(format!("f{folder:02}/p{folder:02}.jpg")))
            .unwrap();
    }
    let mut h = Harness::open(dir);
    h.key("cmd+a");
    h.key("3");
    h
}

#[test]
fn folders_that_never_answer_do_not_hold_up_the_others_and_are_named() {
    let mut h = folders(12).crash_and_hold();
    let hung = h.looks.replace(Vec::new()).unwrap();
    assert_eq!(hung.len(), 8);
    assert_eq!(h.app.recovered_notice(), None, "they may still answer");
    h.send(Message::LooksTimed);
    assert_eq!(
        h.app.recovered_notice().as_deref(),
        Some("8 recovered changes cannot be saved yet")
    );
    assert_eq!(
        h.app.recovering().rows()[0].why,
        "Waiting: its folder does not answer"
    );
    assert_eq!(
        h.looks.as_ref().unwrap().len(),
        4,
        "the rest have their turn"
    );
    h.look();
    h.flush_writes();
    assert_eq!(h.meta("p11.jpg").rating.stars(), 3);
    assert_eq!(
        h.app.notice_words(),
        Some("Recovered 4 changes not saved last time")
    );
    for _ in 0..3 {
        h.send(Message::WindowFocused);
    }
    for kept in hung {
        h.send(Message::KeptChecked(crema_library::check_kept(&kept)));
    }
    h.flush_writes();
    assert!(h.app.recovering().is_empty(), "late answers count too");
    assert_eq!(h.meta("p00.jpg").rating.stars(), 3);
}

#[test]
fn a_look_started_after_the_timer_gets_the_whole_time() {
    let mut h = folders(9).crash_and_hold();
    let first = h.looks.replace(Vec::new()).unwrap();
    h.send(Message::KeptChecked(crema_library::check_kept(&first[0])));
    assert_eq!(h.looks.as_ref().unwrap().len(), 1, "the ninth");
    h.send(Message::LooksTimed);
    assert_eq!(h.app.recovering().rows().len(), 7);
    h.send(Message::LooksTimed);
    assert_eq!(h.app.recovering().rows().len(), 8);
}

#[test]
fn a_slider_held_while_recovered_edits_arrive_does_not_wipe_them_out() {
    let mut h = Harness::generated(&NAMES);
    edit(&mut h, "a.jpg", Knob::Shadows, 0.5);
    let mut h = h.crash_and_hold();
    h.view("a.jpg");
    h.send(Message::Slide(Knob::Exposure, 0.5));
    h.look();
    h.send(Message::SlideReleased);
    h.flush_writes();
    h.key("Escape");
    assert_eq!(exposure_on_disk(&h), 0.5);
    assert_eq!(h.app.dialog, Some(Dialog::Recovered), "one or the other");
    h.send(Message::Recovered(Choice::UseAll));
    h.flush_writes();
    let tone = on_disk(&h, "a.jpg").edits.unwrap().tone.params;
    assert_eq!((tone.shadows, tone.exposure_ev), (0.5, 0.0));
}

#[test]
fn of_two_crashes_the_newer_value_shows_at_once() {
    let mut h = rated(&["a.jpg"], "4").crash_and_hold();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("p");
    h.key("1");
    let mut h = h.crash();
    assert_eq!(h.meta("a.jpg").rating.stars(), 1);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 1);
    assert_eq!(on_disk(&h, "a.jpg").flag, Flag::Picked);
}

#[test]
fn a_change_of_each_of_two_crashes_shows_at_once_and_is_saved() {
    let mut h = rated(&["a.jpg"], "4").crash_and_hold();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("p");
    let mut h = h.crash();
    let meta = h.meta("a.jpg");
    assert_eq!((meta.rating.stars(), meta.flag), (4, Flag::Picked));
    h.flush_writes();
    let saved = on_disk(&h, "a.jpg");
    assert_eq!((saved.rating.stars(), saved.flag), (4, Flag::Picked));
    assert_eq!(journaled(h), 0);
}

#[test]
fn use_keeps_the_edits_made_since_the_question_came_up() {
    let mut h = put_off();
    edit(&mut h, "a.jpg", Knob::Exposure, 1.5);
    h.flush_writes();
    edit(&mut h, "a.jpg", Knob::Shadows, 0.5);
    h.send(Message::ShowRecovered);
    h.send(Message::Recovered(Choice::UseAll));
    let meta = h.meta("a.jpg");
    assert_eq!(meta.rating.stars(), 4);
    let shown = meta.edits.tone.params;
    assert_eq!((shown.exposure_ev, shown.shadows), (1.5, 0.5));
    h.flush_writes();
    let tone = on_disk(&h, "a.jpg").edits.unwrap().tone.params;
    assert_eq!((tone.exposure_ev, tone.shadows), (1.5, 0.5));
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
}

#[test]
fn use_of_a_photo_that_went_away_waits_and_asks_again() {
    let (mut h, away) = without_folder(put_off(), |h| h);
    let id = h.app.recovering().rows()[0].id;
    h.send(Message::Recovered(Choice::Use(id)));
    let rows = h.app.recovering().rows();
    assert_eq!(rows[0].why, "Waiting: its folder is not there");
    fs::rename(away, h.dir.path()).unwrap();
    h.send(Message::WindowFocused);
    let rows = h.app.recovering().rows();
    assert!(rows[0].usable, "it may have been changed while away");
    assert!(h.writes.is_empty());
}

fn read_only(h: &Harness, on: bool) {
    let side = h.path("a.jpg.xmp");
    let mode = if on { 0o444 } else { 0o644 };
    fs::set_permissions(side, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
}

#[test]
fn nothing_is_called_recovered_until_its_sidecar_has_it() {
    let h = rated(&["a.jpg"], "4");
    elsewhere(
        &h,
        "a.jpg",
        SidecarChange {
            flag: Some(Flag::Picked),
            ..SidecarChange::default()
        },
    );
    read_only(&h, true);
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(h.app.notice, None);
    assert!(h.app.unsaved_notice().is_some());
    read_only(&h, false);
    let (round, _) = *h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
    assert_eq!(
        h.app.notice_words(),
        Some("Recovered 1 change not saved last time")
    );
}

#[test]
fn the_dialog_closes_when_its_last_line_settles_on_its_own() {
    let (mut h, away) = without_folder(rated(&["a.jpg"], "4"), Harness::crash);
    h.send(Message::ShowRecovered);
    assert_eq!(h.app.dialog, Some(Dialog::Recovered));
    h.send(Message::WindowFocused);
    assert_eq!(h.app.dialog, Some(Dialog::Recovered), "still away");
    fs::rename(away, h.dir.path()).unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.app.dialog, None);
}

#[test]
fn a_recovery_leaves_an_error_from_the_start_on_screen() {
    let mut h = rated(&["a.jpg"], "4").crash_and_hold();
    h.app.tell(Severity::Error, "The settings cannot be read");
    h.look();
    h.flush_writes();
    assert_eq!(h.app.notice_words(), Some("The settings cannot be read"));
    h.send(Message::DismissNotice);
    assert_eq!(
        h.app.notice_words(),
        Some("Recovered 1 change not saved last time")
    );
}

#[test]
fn a_damaged_sidecar_is_named_as_what_a_change_waits_for() {
    let h = rated(&["a.jpg"], "4");
    fs::write(h.path("a.jpg.xmp"), "<not xmp").unwrap();
    let h = h.crash();
    let rows = h.app.recovering().rows();
    assert!(
        rows[0].why.contains("its sidecar cannot be read"),
        "{rows:?}"
    );
}

#[test]
fn an_answer_during_a_move_to_the_trash_counts_once_that_is_over() {
    let mut h = rated(&["a.jpg", "b.jpg"], "4").crash_and_hold();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("cmd+Backspace");
    h.key("Enter");
    assert_eq!(h.trash.len(), 1);
    h.look();
    assert!(h.writes.is_empty(), "no sidecar is written on the way");
    let failure = TrashFailure {
        reason: "no Trash here".into(),
        partial: false,
    };
    h.send(Message::Trashed(vec![(h.id("a.jpg"), Err(failure))]));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    assert_eq!(on_disk(&h, "b.jpg").rating.stars(), 4);
}

#[test]
fn many_changes_of_one_folder_come_back_in_one_go() {
    const MANY: usize = 3000;
    let mut app = big_library(MANY);
    let photo = |n: usize| PathBuf::from(format!("/big/IMG_{n:05}.jpg"));
    let data = TempDir::new("many-kept");
    let mut journal = Journal::open(data.path()).unwrap().journal;
    let notes = (0..MANY).map(|n| {
        Note::Keep(Box::new(crema_library::Unsaved {
            photo: photo(n),
            file: FileStamp {
                modified: SystemTime::UNIX_EPOCH,
                size: 0,
            },
            past: Default::default(),
            was: stars(0),
            change: stars(4),
        }))
    });
    journal.note(notes.collect()).unwrap();
    drop(journal);
    let found = Journal::open(data.path()).unwrap().found;
    app.update(Message::Journal(journaler::Heard::Found(found.clone())));
    let assets = group_into_assets((0..MANY).map(photo));
    let checked = found.iter().zip(assets).map(|(kept, asset)| {
        let current = crema_library::Current {
            asset,
            file: FileStamp {
                modified: SystemTime::UNIX_EPOCH,
                size: 0,
            },
            sidecar: xmp::Sidecar::default(),
            sidecar_mtime: None,
        };
        (kept.id, Verdict::Ready(Box::new(current)))
    });
    let checked = checked.collect();
    let started = std::time::Instant::now();
    let effects = app.update(Message::KeptChecked(checked));
    let writes = effects.iter().filter(|e| matches!(e, Effect::Write { .. }));
    assert_eq!(writes.count(), MANY);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(3), "sorted once each: {took:?}");
}

/// A photo is on its way to the Trash.
fn trashing(h: &mut Harness, name: &str) {
    h.send(Message::CellPressed(h.id(name)));
    h.key("cmd+Backspace");
    h.key("Enter");
    assert_eq!(h.trash.len(), 1);
}

#[test]
fn what_the_journal_says_during_a_move_to_the_trash_is_heard() {
    let mut h = Harness::generated(&NAMES);
    trashing(&mut h, "b.jpg");
    h.send(recording(Err("the disk is full")));
    assert_eq!(
        h.app.recovering().recorded(),
        Recorded::No("the disk is full")
    );
}

#[test]
fn folders_that_do_not_answer_give_way_during_a_move_to_the_trash_too() {
    let mut h = folders(9).crash_and_hold();
    trashing(&mut h, "p00.jpg");
    h.send(Message::LooksTimed);
    assert_eq!(h.app.recovering().rows().len(), 8);
}

#[test]
fn the_status_bar_says_what_waits_and_opens_the_list() {
    let mut h = rated(&["a.jpg"], "4").crash_and_hold();
    elsewhere(&h, "a.jpg", stars(2));
    h.look();
    assert_eq!(h.app.dialog, Some(Dialog::Recovered));
    h.key("Escape");
    assert_eq!(h.app.dialog, None);
    let words = h.app.recovered_notice().unwrap();
    let mut screen = Screen::new(std::mem::replace(&mut h.app, empty()));
    assert!(screen.texts().contains(&words), "{:?}", screen.texts());
    screen.click(&words);
    h.app = screen.into_app();
    assert_eq!(h.app.dialog, Some(Dialog::Recovered));
}

#[test]
fn edits_made_during_the_look_stay_and_the_recovered_ones_are_offered() {
    let mut h = Harness::generated(&NAMES);
    edit(&mut h, "a.jpg", Knob::Exposure, 1.5);
    let mut h = h.crash_and_hold();
    edit(&mut h, "a.jpg", Knob::Exposure, 0.3);
    h.key("Escape");
    h.look();
    h.flush_writes();
    assert_eq!(exposure_on_disk(&h), 0.3);
    let rows = h.app.recovering().rows();
    assert!(rows.len() == 1 && rows[0].usable, "{rows:?}");
}

#[test]
fn a_crop_tool_open_while_a_recovered_crop_arrives_does_not_wipe_it_out() {
    let mut h = Harness::generated(&NAMES);
    let crop_tool = |h: &mut Harness| {
        h.view("a.jpg");
        h.key("c");
        assert!(h.viewer().crop.is_some());
    };
    crop_tool(&mut h);
    h.key("]");
    h.key("Enter");
    let turned = h.meta("a.jpg").edits.geometry.clone();
    assert_ne!(turned, EditParams::default().geometry);
    let mut h = h.crash_and_hold();
    crop_tool(&mut h);
    h.look();
    h.key("Enter");
    h.look();
    h.flush_writes();
    assert_eq!(h.meta("a.jpg").edits.geometry, turned);
    assert_eq!(on_disk(&h, "a.jpg").edits.unwrap().geometry, turned);
}

#[test]
fn the_rating_a_photo_shows_given_again_before_the_look_is_the_last_word() {
    let h = Harness::generated(&NAMES);
    elsewhere(&h, "a.jpg", stars(1));
    let mut h = h.crash();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    let mut h = h.crash_and_hold();
    assert_eq!(h.meta("a.jpg").rating.stars(), 1);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("1");
    h.look();
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 1);
    assert_eq!(journaled(h), 0);
}

#[test]
fn every_change_made_before_the_journal_was_read_counts_not_only_the_last() {
    let mut h = rated(&["a.jpg"], "4");
    h.key("p");
    let mut h = h.crash_and_hold();
    let kept = h.looks.take().unwrap().remove(0);
    let dir = std::mem::replace(&mut h.dir, TempDir::new("unused"));
    drop(h);
    let mut h = Harness::unread(dir);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("1");
    h.key("x");
    h.flush_writes();
    h.send(Message::Journal(journaler::Heard::Found(kept)));
    h.flush_writes();
    let saved = on_disk(&h, "a.jpg");
    assert_eq!((saved.rating.stars(), saved.flag), (1, Flag::Rejected));
    assert!(h.app.recovering().is_empty());
}

#[test]
fn use_during_a_look_waits_for_one_that_starts_after_it() {
    let mut h = put_off();
    h.looks = Some(Vec::new());
    h.send(Message::WindowFocused);
    let before = h.looks.replace(Vec::new()).unwrap().remove(0);
    let old = crema_library::check_kept(&before);
    elsewhere(&h, "a.jpg", exposed(0.7));
    h.send(Message::Recovered(Choice::UseAll));
    h.send(Message::KeptChecked(old));
    assert!(h.writes.is_empty(), "that one had not seen the edits");
    h.look();
    assert_eq!(h.meta("a.jpg").rating.stars(), 4);
    assert_eq!(exposure(&h, "a.jpg"), 0.7);
}

#[test]
fn an_offered_change_is_not_saved_unasked_when_the_photo_is_as_it_was_again() {
    let mut h = put_off();
    elsewhere(&h, "a.jpg", stars(0));
    h.send(Message::WindowFocused);
    assert!(h.writes.is_empty());
    assert_eq!(h.app.recovering().rows().len(), 1);
}

#[test]
fn edits_made_after_use_was_chosen_take_the_choice_back() {
    let mut h = Harness::generated(&NAMES);
    edit(&mut h, "a.jpg", Knob::Exposure, 1.5);
    elsewhere(&h, "a.jpg", exposed(0.3));
    let mut h = h.crash();
    h.looks = Some(Vec::new());
    h.send(Message::Recovered(Choice::UseAll));
    h.key("Escape");
    edit(&mut h, "a.jpg", Knob::Exposure, 0.9);
    h.look();
    h.send(Message::WindowFocused);
    assert_eq!(exposure(&h, "a.jpg"), 0.9);
    assert_eq!(h.app.recovering().rows().len(), 1, "still offered");
}

#[test]
fn a_journal_that_fails_is_named_as_long_as_changes_wait() {
    let mut h = rated(&["a.jpg"], "5");
    let away = h.dir.path().with_extension("away");
    fs::rename(h.dir.path(), &away).unwrap();
    h.answers = false;
    h.flush_writes();
    h.send(recording(Err("the disk is full")));
    let last = h.notice_timers.last().unwrap().0;
    h.send(Message::NoticeExpired(last));
    let said = words(&mut h);
    assert!(said.contains("A crash would lose"), "{said}");
    let whole = h.app.unsaved_notice().unwrap();
    assert!(whole.contains("the disk is full"), "{whole}");
    assert!(whole.contains("is unavailable"), "{whole}");
    h.send(recording(Ok(h.noted)));
    let whole = h.app.unsaved_notice().unwrap();
    assert!(!whole.contains("A crash would"), "{whole}");
    fs::rename(&away, h.dir.path()).unwrap();
}

#[test]
fn recovered_edits_that_a_newer_crema_locked_out_at_the_last_moment_are_told() {
    let mut h = Harness::generated(&NAMES);
    edit(&mut h, "a.jpg", Knob::Exposure, 0.5);
    let mut h = h.crash();
    elsewhere(&h, "a.jpg", exposed(0.2));
    let side = h.path("a.jpg.xmp");
    let text = fs::read_to_string(&side).unwrap();
    let newer = text.replace("crema:Version=\"3\"", "crema:Version=\"99\"");
    assert_ne!(newer, text);
    fs::write(&side, newer).unwrap();
    h.flush_writes();
    let said = h.app.notice_words().unwrap();
    assert!(said.contains("Edits of a.jpg were not saved"), "{said}");
    assert_eq!(what_waits(&h), ["Edits"], "and are not thrown away");
    let h = h.crash();
    assert_eq!(what_waits(&h), ["Edits"]);
}

/// What the dialog lists, by its changes.
fn what_waits(h: &Harness) -> Vec<String> {
    let rows = h.app.recovering().rows();
    rows.into_iter().map(|row| row.what).collect()
}

/// Leaves edits of a newer Crema beside `name`.
fn lock_edits(h: &Harness, name: &str) {
    elsewhere(h, name, exposed(0.2));
    let side = h.path(&format!("{name}.xmp"));
    let text = fs::read_to_string(&side).unwrap();
    let newer = text.replace("crema:Version=\"3\"", "crema:Version=\"99\"");
    assert_ne!(newer, text);
    fs::write(&side, newer).unwrap();
}

#[test]
fn edits_locked_out_while_their_folder_is_not_open_are_named_and_kept() {
    let mut h = Harness::generated(&["a.jpg"]);
    edit(&mut h, "a.jpg", Knob::Exposure, 0.5);
    h.key("Escape");
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("3");
    let away = h.dir.path().with_extension("away");
    fs::rename(h.dir.path(), &away).unwrap();
    h.flush_writes();
    let other = TempDir::new("other");
    let picked = other.path().to_path_buf();
    h.send(Message::FolderPicked(Ok(Some(picked))));
    fs::rename(&away, h.dir.path()).unwrap();
    lock_edits(&h, "a.jpg");
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
    h.flush_writes();
    let said = h.app.notice_words().unwrap();
    assert!(said.contains("Edits of a.jpg were not saved"), "{said}");
    assert!(h.app.saves().is_empty());
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 3, "the rest is saved");
    assert_eq!(what_waits(&h), ["Edits"]);
}

/// Rates a.jpg while its folder is away, and puts another picture of its name there.
fn rated_before_another_came() -> Harness {
    let mut h = Harness::generated(&["a.jpg"]);
    let away = h.dir.path().with_extension("away");
    fs::rename(h.dir.path(), &away).unwrap();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    assert!(h.app.saves().failure(h.id("a.jpg")).is_some());
    fs::create_dir(h.dir.path()).unwrap();
    let red = image::RgbImage::from_pixel(64, 64, image::Rgb([200, 0, 0]));
    red.save(h.path("a.jpg")).unwrap();
    fs::remove_dir_all(&away).unwrap();
    h
}

fn retry(h: &mut Harness) {
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
}

#[test]
fn a_rating_does_not_go_to_another_photo_that_took_the_name_meanwhile() {
    let mut h = rated_before_another_came();
    retry(&mut h);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
    assert_eq!(h.meta("a.jpg").rating.stars(), 0, "and does not look rated");
    assert!(h.app.saves().is_empty());
    assert_eq!(h.app.dialog, Some(Dialog::Recovered));
    assert_eq!(what_waits(&h), ["Rating"]);
    h.send(Message::Recovered(Choice::UseAll));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5, "it was asked for");
    assert_eq!(what_waits(&h), [""; 0]);
}

#[test]
fn another_photo_is_read_without_the_rating_that_waits_for_its_name() {
    let mut h = rated_before_another_came();
    h.send(Message::Refresh);
    assert_eq!(h.meta("a.jpg").rating.stars(), 0);
    assert_eq!(what_waits(&h), ["Rating"]);
    retry(&mut h);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
}

#[test]
fn a_rating_waits_for_its_own_photo_where_the_journal_cannot_take_it() {
    let mut h = rated_before_another_came();
    h.answers = false;
    h.send(recording(Err("the disk is full")));
    retry(&mut h);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
    let failure = h.app.saves().failure(h.id("a.jpg"));
    assert_eq!(failure, Some("another file has its name now"));
}

#[test]
fn a_rating_given_to_a_photo_that_was_written_again_is_saved() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    let red = image::RgbImage::from_pixel(64, 64, image::Rgb([200, 0, 0]));
    red.save(h.path("a.jpg")).unwrap();
    h.key("5");
    h.send(Message::Refresh);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5, "the person sees it");
    assert_eq!(what_waits(&h), [""; 0]);
}

#[test]
fn a_change_the_person_chose_to_use_is_not_asked_about_again() {
    let h = rated(&["a.jpg"], "4");
    image::RgbImage::new(9, 9).save(h.path("a.jpg")).unwrap();
    let mut h = h.crash();
    assert_eq!(h.app.dialog, Some(Dialog::Recovered));
    h.send(Message::Recovered(Choice::UseAll));
    assert_eq!(h.writes.len(), 1);
    let mut h = h.crash();
    assert_eq!(h.app.dialog, None);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
}

fn dog() -> KeywordPath {
    KeywordPath::parse("Dog").unwrap()
}

#[test]
fn a_keyword_the_photo_shows_given_again_before_the_look_is_the_last_word() {
    let h = Harness::generated(&["a.jpg"]);
    let mut tagged = SidecarChange::default();
    tagged.keywords.add.insert(dog());
    elsewhere(&h, "a.jpg", tagged);
    let mut h = h.crash();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.send(Message::Keyword(KeywordEdit::Remove(dog())));
    let mut h = h.crash_and_hold();
    assert!(h.meta("a.jpg").keywords.contains(&dog()));
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.send(Message::Keyword(KeywordEdit::Add(dog())));
    h.look();
    h.flush_writes();
    assert!(on_disk(&h, "a.jpg").keywords.contains(&dog()));
    let mut h = h.crash();
    h.flush_writes();
    assert!(on_disk(&h, "a.jpg").keywords.contains(&dog()));
}

#[test]
fn cancel_in_the_keyword_sheet_takes_back_only_what_was_done_in_it() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.send(Message::Keyword(KeywordEdit::Add(dog())));
    let mut h = h.crash_and_hold();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.send(Message::Action(Action::EditKeywords));
    h.look();
    let cat = KeywordPath::parse("Cat").unwrap();
    h.send(Message::Keyword(KeywordEdit::Add(cat)));
    h.key("Escape");
    h.flush_writes();
    assert_eq!(h.meta("a.jpg").keywords, [dog()].into());
    assert_eq!(on_disk(&h, "a.jpg").keywords, [dog()].into());
}
