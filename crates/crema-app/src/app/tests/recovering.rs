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
fn recovery_after_a_lost_write_reply_keeps_another_editors_metadata() {
    let mut h = rated(&["a.jpg"], "4");
    let photo = h.path("a.jpg");
    let pixels = fs::read(&photo).unwrap();
    let replies = h.write_replies();
    assert_eq!(replies.len(), 1);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);

    let sidecar = h.path("a.jpg.xmp");
    let original = fs::read_to_string(&sidecar).unwrap();
    let extra = r#"xmlns:external="urn:external" external:key="café &amp; tea""#;
    let edited = original.replace(r#"rdf:about="""#, &format!(r#"rdf:about="" {extra}"#));
    assert_ne!(original, edited);
    fs::write(&sidecar, &edited).unwrap();
    drop(replies);
    let mut h = h.crash().crash();
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), edited);
    assert!(h.writes.is_empty());
    assert!(h.app.recovering().is_empty());

    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
    assert!(fs::read_to_string(sidecar).unwrap().contains(extra));
    assert_eq!(fs::read(photo).unwrap(), pixels);
    assert_eq!(journaled(h), 0);
}

#[test]
fn a_recovered_rating_waits_when_another_editor_changes_it_after_replay_starts() {
    let mut h = rated(&["a.jpg"], "4").crash();
    assert_eq!(h.writes.len(), 1);
    elsewhere(&h, "a.jpg", stars(2));
    let external = fs::read(h.path("a.jpg.xmp")).unwrap();
    h.flush_writes();
    assert_eq!(fs::read(h.path("a.jpg.xmp")).unwrap(), external);
    let mut h = h.crash();
    assert_eq!(what_waits(&h), ["Rating"]);
    assert!(h.writes.is_empty());
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 2);
    h.send(Message::Recovered(Choice::UseAll));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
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
fn later_keeps_every_conflict_pending_when_the_recovery_list_overflows_a_small_window() {
    let names: Vec<_> = (0..30).map(|i| format!("frame-{i}.jpg")).collect();
    let mut h = Harness::generated(&names.iter().map(String::as_str).collect::<Vec<_>>());
    h.key("cmd+a");
    h.key("4");
    for name in &names {
        elsewhere(&h, name, stars(2));
    }
    let mut h = h.crash();
    assert_eq!(h.app.recovering().rows().len(), names.len());
    h.send(Message::WindowResized(Size::new(640.0, 400.0)));
    let mut screen = Screen::new(h.app);
    let sent = screen.click("Later");
    assert!(
        matches!(sent[..], [Message::Action(Action::Cancel)]),
        "{sent:?}"
    );
    let app = screen.into_app();
    assert!(app.dialog.is_none());
    assert_eq!(app.recovering().rows().len(), names.len());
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
fn a_pair_rated_now_is_not_overruled_by_a_rating_that_waits_for_a_jpeg_of_its_name() {
    let h = rated(&["a.jpg"], "4");
    fs::write(h.path("a.arw"), b"not a real raw").unwrap();
    let mut h = h.crash_and_hold();
    h.send(Message::CellPressed(h.id("a.arw")));
    h.key("1");
    h.look();
    h.flush_writes();
    assert_eq!(h.meta("a.arw").rating.stars(), 1);
    // Nothing says whether the JPEG of the pair is the one that was rated.
    let rows = h.app.recovering().rows();
    assert!(rows.len() == 1 && rows[0].usable, "{rows:?}");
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
        rescan: false,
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
    let notes = (1..).zip(0..MANY).map(|(id, n)| {
        let mut kept = Kept::new(id, photo(n));
        kept.add(&stars(0), stars(4));
        Note::Keep(Box::new(kept))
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
                device: 0,
                inode: 0,
                changed: (0, 0),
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
    assert_eq!(what_waits(&h), ["Rating"]);
    h.send(Message::Closing);
    h.send(recording(Err("the disk is full")));
    assert_eq!(h.exits, 0, "it is nowhere but in memory");
    assert_eq!(h.app.dialog, Some(Dialog::Unsaved));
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

#[test]
fn older_edits_the_person_chose_over_newer_ones_are_not_asked_about_again() {
    let mut h = Harness::generated(&["a.jpg"]);
    edit(&mut h, "a.jpg", Knob::Exposure, 0.5);
    let mut h = h.crash_and_hold();
    edit(&mut h, "a.jpg", Knob::Exposure, 0.9);
    h.flush_writes();
    h.look();
    assert_eq!(h.app.dialog, Some(Dialog::Recovered));
    h.send(Message::Recovered(Choice::UseAll));
    assert_eq!(exposure(&h, "a.jpg"), 0.5);
    let mut h = h.crash();
    assert_eq!(h.app.dialog, None);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").edits, Ok(exposed(0.5).edits.unwrap()));
}

#[test]
fn edits_that_were_locked_out_are_saved_when_the_sidecar_is_as_it_was() {
    let mut h = Harness::generated(&["a.jpg"]);
    edit(&mut h, "a.jpg", Knob::Exposure, 0.5);
    lock_edits(&h, "a.jpg");
    h.flush_writes();
    assert_eq!(what_waits(&h), ["Edits"]);
    fs::remove_file(h.path("a.jpg.xmp")).unwrap();
    h.send(Message::WindowFocused);
    h.flush_writes();
    assert_eq!(h.app.dialog, None);
    assert_eq!(on_disk(&h, "a.jpg").edits, Ok(exposed(0.5).edits.unwrap()));
    assert_eq!(what_waits(&h), [""; 0]);
}

#[test]
fn a_change_whose_photo_is_back_is_saved_also_when_a_refresh_shows_that_photo_first() {
    let h = rated(&["a.jpg"], "5");
    let away = h.dir.path().with_extension("away");
    fs::rename(h.path("a.jpg"), &away).unwrap();
    picture(&h, 200);
    let mut h = h.crash_and_hold();
    fs::rename(&away, h.path("a.jpg")).unwrap();
    h.rereads = Some(Vec::new());
    h.look();
    assert_eq!(h.rereads.take().unwrap().len(), 1, "the window is behind");
    // The answer of that comes too late.
    h.send(Message::Refresh);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
    assert_eq!(what_waits(&h), [""; 0]);
}

/// Rates a.jpg `key` while its sidecar cannot be written.
fn rate_and_fail(h: &mut Harness, key: &str) {
    h.send(Message::CellPressed(h.id("a.jpg")));
    block_writes(h, true);
    h.key(key);
    h.flush_writes();
    block_writes(h, false);
    assert!(h.app.saves().failure(h.id("a.jpg")).is_some());
}

#[test]
fn a_recovered_flag_used_on_a_new_photo_does_not_take_the_rating_of_the_old_one_along() {
    let mut h = rated(&["a.jpg"], "p").crash_and_hold();
    rate_and_fail(&mut h, "5");
    picture(&h, 200);
    h.look();
    assert_eq!(what_waits(&h), ["Flag"]);
    h.send(Message::Recovered(Choice::UseAll));
    h.flush_writes();
    let sidecar = on_disk(&h, "a.jpg");
    assert_eq!(sidecar.flag, Flag::Picked, "it was asked for");
    assert_eq!(sidecar.rating.stars(), 0);
    assert_eq!(what_waits(&h), ["Rating"]);
}

#[test]
fn a_rating_decided_before_the_journal_was_read_leaves_one_that_is_for_another_photo() {
    let dir = TempDir::new("unread");
    image::RgbImage::new(8, 8)
        .save(dir.path().join("a.jpg"))
        .unwrap();
    let mut h = Harness::unread(dir);
    rate_and_fail(&mut h, "5");
    picture(&h, 200);
    h.send(Message::Refresh);
    while h.app.dialog.is_some() {
        h.key("Escape");
    }
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("3");
    h.flush_writes();
    h.send(Message::Journal(journaler::Heard::Found(Vec::new())));
    assert_eq!(what_waits(&h), ["Rating"]);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 3);
}

/// What the last session left in the journal, which this one has not read yet.
fn before_the_journal_is_read(h: Harness) -> (Harness, Vec<Kept>) {
    let mut h = h.crash_and_hold();
    let found = h.looks.take().unwrap().concat();
    let dir = std::mem::replace(&mut h.dir, TempDir::new("unused"));
    drop(h);
    (Harness::unread(dir), found)
}

fn rate(h: &mut Harness, key: &str) {
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key(key);
    h.flush_writes();
}

#[test]
fn a_rating_given_before_the_journal_was_read_leaves_what_it_has_for_the_photo_before() {
    let h = rated(&["a.jpg"], "4");
    picture(&h, 200);
    let (mut h, found) = before_the_journal_is_read(h);
    rate(&mut h, "1");
    h.send(Message::Journal(journaler::Heard::Found(found)));
    assert_eq!(what_waits(&h), ["Rating"]);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 1);
}

#[test]
fn of_two_photos_of_one_name_rated_before_the_journal_was_read_each_has_its_last_word() {
    let (mut h, found) = before_the_journal_is_read(rated(&["a.jpg"], "4"));
    fs::rename(h.path("a.jpg"), h.path("first.txt")).unwrap();
    picture(&h, 200);
    h.send(Message::Refresh);
    rate(&mut h, "2");
    fs::rename(h.path("first.txt"), h.path("a.jpg")).unwrap();
    fs::remove_file(h.path("a.jpg.xmp")).unwrap();
    h.send(Message::Refresh);
    rate(&mut h, "1");
    h.send(Message::Journal(journaler::Heard::Found(found)));
    assert_eq!(what_waits(&h), [""; 0]);
    assert!(h.app.recovering().is_empty());
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 1);
}

#[test]
fn a_recovered_rating_is_asked_about_when_another_app_rates_the_photo_right_after_the_look() {
    let mut h = rated(&["a.jpg"], "4").crash();
    assert_eq!(h.writes.len(), 1, "it is on its way");
    elsewhere(&h, "a.jpg", stars(2));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 2);
    assert_eq!(what_waits(&h), ["Rating"]);
}

#[test]
fn a_photo_that_is_replaced_between_the_reread_and_the_write_does_not_get_the_rating() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.send(Message::Refresh);
    picture(&h, 200);
    block_writes(&h, true);
    h.flush_writes();
    block_writes(&h, false);
    h.send(Message::WindowFocused);
    assert_eq!(what_waits(&h), ["Rating"]);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
}

#[test]
fn a_rating_given_before_the_window_knew_of_the_rewritten_photo_is_asked_about_after_a_crash() {
    let mut h = Harness::generated(&["a.jpg"]);
    picture(&h, 200);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    let mut h = h.crash();
    assert_eq!(h.app.dialog, Some(Dialog::Recovered));
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
    h.send(Message::Recovered(Choice::UseAll));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
}

#[test]
fn a_rating_given_while_the_folder_is_known_to_be_away_waits_for_its_own_photo() {
    let mut h = Harness::generated(&NAMES);
    let away = h.dir.path().with_extension("away");
    fs::rename(h.dir.path(), &away).unwrap();
    for (name, key) in [("b.jpg", "4"), ("a.jpg", "5")] {
        h.send(Message::CellPressed(h.id(name)));
        h.key(key);
        h.flush_writes();
    }
    fs::rename(&away, h.dir.path()).unwrap();
    picture(&h, 200);
    retry(&mut h);
    assert_eq!(on_disk(&h, "b.jpg").rating.stars(), 4);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
    assert_eq!(what_waits(&h), ["Rating"]);
}

#[test]
fn a_recovered_flag_shows_beside_the_rating_of_its_photo_not_of_the_one_before() {
    let mut h = rated(&["a.jpg"], "p").crash_and_hold();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("4");
    h.flush_writes();
    fs::remove_file(h.path("a.jpg.xmp")).unwrap();
    picture(&h, 200);
    h.look();
    h.send(Message::Recovered(Choice::UseAll));
    assert_eq!(h.meta("a.jpg").flag, Flag::Picked);
    assert_eq!(h.meta("a.jpg").rating.stars(), 0);
}

#[test]
fn a_quit_does_not_ask_about_what_the_last_session_left_in_the_journal() {
    let mut h = put_off();
    assert_eq!(what_waits(&h), ["Rating"]);
    h.answers = false;
    h.send(recording(Err("the disk is full")));
    h.send(Message::Closing);
    assert_eq!(h.exits, 1, "it is still there");
}

#[test]
fn a_quit_names_what_only_memory_has_and_goes_on_once_the_journal_has_it() {
    let mut h = rated_before_another_came();
    retry(&mut h);
    h.key("Escape");
    h.answers = false;
    h.send(recording(Err("the disk is full")));
    h.send(Message::Closing);
    h.send(recording(Err("the disk is full")));
    let said = words(&mut h);
    assert!(said.contains("The photo was changed since"), "{said}");
    h.answers = true;
    h.send(Message::Retry);
    assert_eq!(h.exits, 1, "there is room by now");
}

#[test]
fn a_change_that_is_set_apart_does_not_keep_another_photo_out_of_the_trash() {
    let mut h = Harness::generated(&NAMES);
    rate_and_fail(&mut h, "5");
    picture(&h, 200);
    h.send(Message::CellPressed(h.id("b.jpg")));
    h.key("3");
    h.key("cmd+Backspace");
    h.key("Enter");
    assert!(h.trash.is_empty(), "it waits for the write");
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    let writes = std::mem::take(&mut h.writes);
    let of_a = |effect: &Effect| matches!(effect, Effect::Write { id, .. } if *id == h.id("a.jpg"));
    let (a, b): (Vec<Effect>, Vec<Effect>) = writes.into_iter().partition(of_a);
    assert_eq!((a.len(), b.len()), (1, 1));
    h.writes = a;
    h.flush_writes();
    h.writes = b;
    h.flush_writes();
    assert_eq!(h.trash.len(), 1);
}

#[test]
fn a_recovered_rating_does_not_go_to_a_photo_that_took_the_name_after_the_look() {
    let mut h = rated(&["a.jpg"], "5").crash();
    assert_eq!(h.meta("a.jpg").rating.stars(), 5, "it is on its way");
    picture(&h, 200);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
    assert_eq!(what_waits(&h), ["Rating"]);
}

#[test]
fn the_trash_does_not_take_a_rating_that_was_set_apart_for_another_photo() {
    let mut h = rated_before_another_came();
    retry(&mut h);
    assert_eq!(what_waits(&h), ["Rating"]);
    h.key("Escape");
    // The 5 is not for the file that is there. The person throws that one away.
    trashing(&mut h, "a.jpg");
    let gone = h.trash.remove(0);
    let gone = gone.iter().map(|photo| (photo.id, Ok(()))).collect();
    h.send(Message::Trashed(gone));
    assert_eq!(what_waits(&h), ["Rating"]);
}

#[test]
fn edits_made_after_use_take_the_choice_back_also_the_second_time() {
    let mut h = Harness::generated(&NAMES);
    edit(&mut h, "a.jpg", Knob::Exposure, 1.5);
    elsewhere(&h, "a.jpg", exposed(0.3));
    let mut h = h.crash();
    h.key("Escape");
    // The recovered edits are overtaken once.
    edit(&mut h, "a.jpg", Knob::Exposure, 0.6);
    h.flush_writes();
    // The person asks for them. The folder is slow, and the photo is edited meanwhile.
    h.looks = Some(Vec::new());
    h.send(Message::Recovered(Choice::UseAll));
    h.key("Escape");
    edit(&mut h, "a.jpg", Knob::Exposure, 0.9);
    h.look();
    h.flush_writes();
    assert_eq!(exposure_on_disk(&h), 0.9);
}

#[test]
fn a_rating_goes_to_the_photo_the_window_shows() {
    let mut h = Harness::generated(&["a.jpg"]);
    picture(&h, 200);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
    assert_eq!(what_waits(&h), ["Rating"]);
}

#[test]
fn a_photo_that_took_a_name_is_shown_when_the_window_comes_back_and_can_be_rated() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("4");
    h.flush_writes();
    fs::remove_file(h.path("a.jpg.xmp")).unwrap();
    picture(&h, 200);
    h.thumbs.clear();
    h.send(Message::WindowFocused);
    assert_eq!(h.meta("a.jpg").rating.stars(), 0);
    let file = FileStamp::read(&h.path("a.jpg")).unwrap();
    assert_eq!(h.app.library.file(h.id("a.jpg")), Some(file));
    assert!(!h.thumbs.is_empty(), "its thumbnail is another");
    h.key("5");
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
    assert_eq!(what_waits(&h), [""; 0]);
}

#[test]
fn a_pair_whose_raw_was_replaced_stays_a_pair() {
    let dir = TempDir::new("replaced-raw");
    let raw = dir.copy("P8020007.ORF");
    let jpeg = raw.with_extension("JPG");
    image::RgbImage::new(8, 8).save(&jpeg).unwrap();
    let mut h = Harness::open(dir);
    let files = |h: &Harness| {
        let shown = h.app.library.asset(h.id("P8020007.ORF"));
        shown.unwrap().files().count()
    };
    assert_eq!(files(&h), 2);
    let bytes = fs::read(&raw).unwrap();
    fs::write(&raw, [bytes, vec![0]].concat()).unwrap();
    h.send(Message::WindowFocused);
    let file = FileStamp::read(&raw).unwrap();
    assert_eq!(h.app.library.file(h.id("P8020007.ORF")), Some(file));
    assert_eq!(files(&h), 2);
}

#[test]
fn a_photo_that_took_a_name_is_shown_with_what_is_wrong_with_it() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    fs::write(h.path("a.jpg.xmp"), "<broken").unwrap();
    picture(&h, 200);
    h.send(Message::WindowFocused);
    let id = h.id("a.jpg");
    assert!(h.app.warned.contains_key(&id), "{:?}", h.app.scan_warnings);
    fs::remove_file(h.path("a.jpg.xmp")).unwrap();
    picture(&h, 100);
    h.send(Message::WindowFocused);
    assert!(h.app.warned.is_empty() && h.app.scan_warnings.is_empty());
}

#[test]
fn a_photo_that_took_the_name_of_the_open_one_opens_in_its_place_without_its_history() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellOpened(h.id("a.jpg")));
    h.send(Message::SetKnob(Knob::Exposure, 1.5));
    h.flush_writes();
    fs::remove_file(h.path("a.jpg.xmp")).unwrap();
    picture(&h, 200);
    let session = h.app.viewer().unwrap().session;
    h.send(Message::WindowFocused);
    let viewer = h.app.viewer().unwrap();
    assert_ne!(viewer.session, session, "it is decoded anew");
    assert!(!viewer.history().can_undo());
    h.send(Message::SetKnob(Knob::Contrast, 0.2));
    h.flush_writes();
    assert_eq!(exposure_on_disk(&h), 0.0);
}

#[test]
fn a_change_sent_before_the_first_failure_is_for_that_file_too() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    block_writes(&h, true);
    h.key("4");
    let first = std::mem::take(&mut h.writes);
    // A second change is with the writer when the first one fails.
    h.key("5");
    let second = std::mem::replace(&mut h.writes, first);
    h.flush_writes();
    block_writes(&h, false);
    picture(&h, 200);
    h.writes = second;
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
}

#[test]
fn a_rating_that_waits_for_one_photo_survives_a_rating_of_another() {
    let mut h = rated_before_another_came();
    retry(&mut h);
    assert_eq!(what_waits(&h), ["Rating"]);
    h.key("Escape");
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("2");
    h.flush_writes();
    assert_eq!(what_waits(&h), ["Rating"], "the 5 was for another photo");
}

#[test]
fn the_same_rating_given_while_the_new_photo_is_read_is_not_lost() {
    let mut h = rated_before_another_came();
    // The answer that shows what the new photo holds is still on its way.
    let effects = found_another(&mut h);
    h.key("Escape");
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.perform(effects);
    h.flush_writes();
    let waits = what_waits(&h).len();
    let saved = on_disk(&h, "a.jpg").rating.stars();
    h.send(Message::WindowFocused);
    let now = h.meta("a.jpg").rating.stars();
    assert!(
        waits > 0 || saved == 5,
        "waits {waits}, saved {saved}, shown {now}"
    );
}

/// The retry that finds another photo under the name, up to the answer of the read that shows
/// what the new one holds, which is what `perform` does with the effects given back.
fn found_another(h: &mut Harness) -> Vec<Effect> {
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    let writes = std::mem::take(&mut h.writes);
    let (tx, rx) = std::sync::mpsc::channel();
    let writer = SidecarWriter::new(Duration::ZERO, move |w| tx.send(w).unwrap());
    for effect in writes {
        if let Effect::Write {
            id,
            asset,
            change,
            file,
            seq,
            waited,
        } = effect
        {
            writer.submit_after(waited, id, asset, *change, file, seq);
        }
    }
    drop(writer);
    h.app.update(Message::Written(rx.recv().unwrap()))
}

fn edited_before_another_came() -> Harness {
    let mut h = Harness::generated(&["a.jpg"]);
    let mode = |mode| std::os::unix::fs::PermissionsExt::from_mode(mode);
    fs::set_permissions(h.dir.path(), mode(0o500)).unwrap();
    edit(&mut h, "a.jpg", Knob::Exposure, 1.5);
    h.flush_writes();
    fs::set_permissions(h.dir.path(), mode(0o700)).unwrap();
    assert!(h.app.saves().failure(h.id("a.jpg")).is_some());
    let red = image::RgbImage::from_pixel(64, 64, image::Rgb([200, 0, 0]));
    red.save(h.path("new.jpg")).unwrap();
    fs::rename(h.path("new.jpg"), h.path("a.jpg")).unwrap();
    h
}

#[test]
fn the_same_rating_is_not_lost_after_the_journal_answered_either() {
    let mut h = rated_before_another_came();
    let effects = found_another(&mut h);
    let (journal, rest): (Vec<_>, Vec<_>) = effects
        .into_iter()
        .partition(|effect| matches!(effect, Effect::Journal(_)));
    h.perform(journal);
    h.key("Escape");
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.perform(rest);
    h.flush_writes();
    let waits = what_waits(&h).len();
    let saved = on_disk(&h, "a.jpg").rating.stars();
    assert!(waits > 0 || saved == 5, "waits {waits}, saved {saved}");
}

/// `u` on a photo without a flag changes nothing, but `meta_mut` raises the revision, so the
/// answer that shows what the new photo holds is thrown away and nothing asks again. The old
/// photo's edits stay on screen and go out with the next slider.
#[test]
fn the_edits_of_the_old_photo_do_not_reach_the_new_one_after_a_key_that_changes_nothing() {
    let mut h = edited_before_another_came();
    let effects = found_another(&mut h);
    h.key("Escape");
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("u");
    h.perform(effects);
    h.flush_writes();
    h.send(Message::WindowFocused);
    h.key("Escape");
    let shown = exposure(&h, "a.jpg");
    edit(&mut h, "a.jpg", Knob::Contrast, 0.2);
    h.flush_writes();
    let saved = exposure_on_disk(&h);
    assert_eq!(
        (shown, saved),
        (0.0, 0.0),
        "nobody set an exposure on the new photo"
    );
}

#[test]
fn a_slider_moved_while_the_new_photo_is_read_does_not_carry_the_old_edits() {
    let mut h = edited_before_another_came();
    let effects = found_another(&mut h);
    h.key("Escape");
    edit(&mut h, "a.jpg", Knob::Contrast, 0.2);
    h.perform(effects);
    h.flush_writes();
    assert_eq!(exposure_on_disk(&h), 0.0);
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

fn picture(h: &Harness, shade: u8) {
    let picture = image::RgbImage::from_pixel(64, 64, image::Rgb([shade, 0, 0]));
    picture.save(h.path("a.jpg")).unwrap();
}

/// A folder in place of the sidecar makes every write fail.
fn block_writes(h: &Harness, on: bool) {
    let side = h.path("a.jpg.xmp");
    if on {
        fs::create_dir(side).unwrap();
    } else {
        fs::remove_dir(side).unwrap();
    }
}

#[test]
fn an_older_rating_does_not_replace_a_newer_one_unasked() {
    let mut h = rated_before_another_came();
    retry(&mut h);
    assert_eq!(what_waits(&h), ["Rating"]);
    h.send(Message::Recovered(Choice::UseAll));
    // It is on its way, and that write fails.
    block_writes(&h, true);
    h.flush_writes();
    block_writes(&h, false);
    h.send(Message::CellPressed(h.id("a.jpg")));
    // The journal answers and the photo is looked at while the write of 3 is still held back
    // by the writer's debounce.
    h.looks = Some(Vec::new());
    h.key("3");
    assert_eq!(h.meta("a.jpg").rating.stars(), 3);
    h.look();
    h.flush_writes();
    assert_eq!(h.meta("a.jpg").rating.stars(), 3);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 3);
}

#[test]
fn a_rating_of_the_new_photo_does_not_bring_it_what_waited_for_the_old_one() {
    let mut h = rated_before_another_came();
    h.answers = false;
    h.send(recording(Err("another Crema is open")));
    h.send(Message::Refresh);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("p");
    retry(&mut h);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
}

#[test]
fn edits_locked_out_stay_unsaved_while_the_journal_cannot_be_written() {
    let mut h = Harness::generated(&["a.jpg"]);
    edit(&mut h, "a.jpg", Knob::Exposure, 0.5);
    h.answers = false;
    h.send(recording(Err("the disk is full")));
    lock_edits(&h, "a.jpg");
    h.flush_writes();
    h.send(Message::Closing);
    h.flush_writes();
    assert_eq!(h.exits, 0, "it asks before the edits are lost");
    h.send(recording(Err("the disk is full")));
    assert_eq!((&h.app.dialog, h.exits), (&Some(Dialog::Unsaved), 0));
    h.send(Message::Retry);
    h.send(recording(Ok(u64::MAX)));
    assert_eq!(h.exits, 1, "the journal has them now");
}

#[test]
fn a_rating_given_after_the_file_was_rewritten_is_saved_by_the_retry_without_a_question() {
    let mut h = Harness::generated(&["a.jpg"]);
    // Another program writes into the JPEG. The person comes back and rates it.
    picture(&h, 200);
    h.send(Message::WindowFocused);
    h.send(Message::CellPressed(h.id("a.jpg")));
    block_writes(&h, true);
    h.key("5");
    h.flush_writes();
    block_writes(&h, false);
    retry(&mut h);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
}

#[test]
fn a_photo_whose_waiting_change_was_refused_does_not_go_to_the_trash() {
    let mut h = rated_before_another_came();
    // The retry is on its way when the person asks for the Trash.
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("cmd+Backspace");
    h.key("Enter");
    assert!(h.trash.is_empty(), "it waits for the write");
    h.flush_writes();
    assert!(
        h.trash.is_empty(),
        "the file is another photo: {:?}",
        h.trash
    );
}

/// What was decided about one property of a photo, in order.
#[derive(Debug)]
struct Story<T> {
    decided: Vec<T>,
    /// Which of those its sidecar holds.
    saved: usize,
    /// The last one may be lost, as a crash came while the journal could not be written.
    excused: bool,
}

impl<T: PartialEq + std::fmt::Debug> Story<T> {
    fn new(first: T) -> Story<T> {
        Story {
            decided: vec![first],
            saved: 0,
            excused: false,
        }
    }

    fn decide(&mut self, value: T) {
        self.decided.push(value);
        self.excused = false;
    }

    fn is_saved(&self) -> bool {
        self.decided[self.saved] == *self.decided.last().unwrap()
    }

    fn excuse(&mut self) {
        self.excused |= !self.is_saved();
    }

    fn is_lost(&self) -> bool {
        !self.is_saved() && !self.excused
    }

    /// The sidecar holds `now`, which must be one of these and none older than before.
    fn check(&mut self, now: &T, at: &str) {
        let later = self.decided[self.saved..].iter().position(|d| d == now);
        let Some(later) = later else {
            panic!("{at}: holds {now:?}, was {} of {self:?}", self.saved);
        };
        self.saved += later;
    }
}

struct Told {
    rating: Story<u8>,
    flag: Story<Flag>,
    exposure: Story<f32>,
    keywords: [Story<bool>; 2],
}

/// The keywords each photo of [`Turns`] can have.
const WORDS: [[&str; 2]; 3] = [["zero a", "zero b"], ["one a", "one b"], ["two a", "two b"]];

/// Photos that take turns under one name, and what the person decided about each.
struct Turns {
    h: Harness,
    away: TempDir,
    /// Which of them has the name now.
    here: usize,
    /// Every file each photo has been.
    files: Vec<(FileStamp, usize)>,
    keys: [crema_library::PhotoKey; 3],
    /// Answers of rereads arrive later, in any order.
    late: bool,
    touched: u64,
    trashed: usize,
    undone: usize,
    told: [Told; 3],
    /// Nothing can be written beside the photo.
    blocked: bool,
    /// The folder is away.
    gone: bool,
    next_exposure: u16,
    /// How often something was decided while the window showed another photo than was there.
    behind: usize,
}

/// Two writes within one tick of the file system's clock look like one to the app.
fn next_tick() {
    std::thread::sleep(Duration::from_millis(10));
}

impl Turns {
    fn new(late: bool) -> Turns {
        let dir = TempDir::new("turns");
        let away = TempDir::new("turns-away");
        let files = [0, 1, 2].map(|n| {
            let path = away.path().join(format!("{n}.jpg"));
            let picture = image::RgbImage::from_pixel(8 << n, 8, image::Rgb([90; 3]));
            picture.save(&path).unwrap();
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + n);
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(time).unwrap();
            FileStamp::read(&path).unwrap()
        });
        let keys = std::array::from_fn(|n| {
            crema_library::PhotoKey::of(&away.path().join(format!("{n}.jpg"))).unwrap()
        });
        fs::rename(away.path().join("0.jpg"), dir.path().join("a.jpg")).unwrap();
        let mut h = Harness::open(dir);
        h.looks = Some(Vec::new());
        h.rereads = late.then(Vec::new);
        Turns {
            h,
            away,
            here: 0,
            keys,
            files: files.into_iter().enumerate().map(|(n, f)| (f, n)).collect(),
            late,
            touched: 0,
            trashed: 0,
            undone: 0,
            told: std::array::from_fn(|_| Told {
                rating: Story::new(0),
                flag: Story::new(Flag::None),
                exposure: Story::new(0.0),
                keywords: [Story::new(false), Story::new(false)],
            }),
            blocked: false,
            gone: false,
            next_exposure: 0,
            behind: 0,
        }
    }

    fn block(&mut self, on: bool) {
        if self.gone {
            return;
        }
        self.blocked = on;
        self.allow(!on);
    }

    fn allow(&self, writes: bool) {
        let mode = if writes { 0o700 } else { 0o500 };
        let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
        fs::set_permissions(self.h.dir.path(), mode).unwrap();
    }

    /// Takes the folder away, or puts it back.
    fn move_folder(&mut self, out: bool) {
        if self.gone == out {
            return;
        }
        let there = self.h.dir.path().with_extension("gone");
        self.gone = out;
        if out {
            self.allow(true);
            fs::rename(self.h.dir.path(), there).unwrap();
        } else {
            fs::rename(there, self.h.dir.path()).unwrap();
            self.allow(!self.blocked);
        }
    }

    fn swap(&mut self, next: usize) {
        if self.gone || next == self.here {
            return;
        }
        self.allow(true);
        for (n, out) in [(self.here, true), (next, false)] {
            for end in ["", ".xmp"] {
                let there = self.away.path().join(format!("{n}.jpg{end}"));
                let here = self.h.path(&format!("a.jpg{end}"));
                let (from, to) = if out { (here, there) } else { (there, here) };
                if from.exists() {
                    fs::rename(from, to).unwrap();
                }
            }
        }
        self.allow(!self.blocked);
        self.here = next;
    }

    fn close_dialogs(&mut self) {
        while self.h.app.dialog.is_some() {
            self.h.key("Escape");
        }
    }

    /// Selects the photo and says which one the window shows, which is the one a person means.
    fn shown(&mut self) -> Option<usize> {
        self.close_dialogs();
        let id = self.h.app.library.assets().first()?.id();
        let file = self.h.app.library.file(id)?;
        self.h.send(Message::CellPressed(id));
        let n = self
            .files
            .iter()
            .find(|(f, _)| f.same_file(file))
            .unwrap()
            .1;
        self.behind += usize::from(n != self.here);
        Some(n)
    }

    fn rate(&mut self, stars: u8) {
        if let Some(n) = self.shown() {
            self.told[n].rating.decide(stars);
            self.h.key(&stars.to_string());
        }
    }

    fn flag(&mut self, (key, flag): (&str, Flag)) {
        let Some(n) = self.shown() else { return };
        self.h.key(key);
        // Its key takes a flag away that is there.
        let now = self.h.meta("a.jpg").flag;
        assert!(now == flag || now == Flag::None);
        self.told[n].flag.decide(now);
    }

    fn keyword(&mut self, which: usize) {
        let Some(n) = self.shown() else { return };
        let word = KeywordPath::parse(WORDS[n][which]).unwrap();
        let has = self.h.meta("a.jpg").keywords.contains(&word);
        self.told[n].keywords[which].decide(!has);
        self.h.send(Message::Keyword(if has {
            KeywordEdit::Remove(word)
        } else {
            KeywordEdit::Add(word)
        }));
    }

    fn edit(&mut self) {
        let Some(n) = self.shown() else { return };
        self.next_exposure += 1;
        let exposure = f32::from(self.next_exposure) / 64.0;
        edit(&mut self.h, "a.jpg", Knob::Exposure, exposure);
        // One that cannot be opened, or has edits of a newer Crema, cannot be edited.
        if self.h.meta("a.jpg").edits.tone.params.exposure_ev == exposure {
            self.told[n].exposure.decide(exposure);
        }
    }

    /// Has the sidecar's edits be those of a newer Crema, or not any more.
    fn lock(&mut self, on: bool) {
        let side = self.h.path("a.jpg.xmp");
        let Ok(text) = fs::read_to_string(&side) else {
            return;
        };
        let (ours, newer) = ("crema:Version=\"3\"", "crema:Version=\"99\"");
        let (from, to) = if on { (ours, newer) } else { (newer, ours) };
        if text.contains("crema:Edits") && text.contains(from) {
            fs::write(side, text.replace(from, to)).unwrap();
            next_tick();
        }
    }

    fn look(&mut self) {
        self.h.look();
        self.h.looks = Some(Vec::new());
    }

    fn retry(&mut self) {
        if let Some(&(round, _)) = self.h.retries.last() {
            self.h.send(Message::RetryWrites(round));
        }
    }

    /// Has every note fail, or work again, which the journal finds out by itself.
    fn journal_fails(&mut self, fails: bool) {
        let blocker = self.h.data.path().join("recovery.new");
        if fails == self.h.fails {
            return;
        }
        self.h.fails = fails;
        if fails {
            fs::create_dir(blocker).unwrap();
        } else {
            fs::remove_dir(blocker).unwrap();
            self.h.journal.note(Vec::new()).unwrap();
            self.h.send(recording(Ok(self.h.noted)));
        }
    }

    fn restart(mut self) -> Turns {
        let fails = self.h.fails;
        self.h = self.h.crash_and_hold();
        self.h.fails = fails;
        self.h.rereads = self.late.then(Vec::new);
        self
    }

    fn crash(mut self) -> Turns {
        if self.h.fails {
            for told in &mut self.told {
                told.rating.excuse();
                told.flag.excuse();
                told.exposure.excuse();
                told.keywords.iter_mut().for_each(Story::excuse);
            }
        }
        self.restart()
    }

    /// Quits, unless something would be lost by it, which the app has to say.
    fn quit(mut self, at: &str) -> Turns {
        self.h.send(Message::Closing);
        self.h.flush_writes();
        self.h.flush_writes();
        self.check(at);
        if self.h.exits > 0 {
            return self.restart();
        }
        let asks = self.h.app.dialog == Some(Dialog::Unsaved);
        assert!(asks, "{at}: neither ends nor asks: {:?}", self.h.app.quit());
        while self.h.app.quit().is_some() {
            self.h.key("Escape");
        }
        self
    }

    /// Answers of rereads arrive, in any order.
    fn arrive(&mut self, mut roll: impl FnMut(u64) -> usize, all: bool) {
        loop {
            let Some(held) = &mut self.h.rereads else {
                return;
            };
            if held.is_empty() {
                return;
            }
            let answer = held.remove(roll(held.len() as u64));
            self.h.send(answer);
            if !all {
                return;
            }
        }
    }

    /// Another program writes into the photo.
    fn touch(&mut self) {
        if self.gone {
            return;
        }
        self.touched += 1;
        let path = self.h.path("a.jpg");
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(2_000_000 + self.touched);
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(time).unwrap();
        self.files
            .push((FileStamp::read(&path).unwrap(), self.here));
    }

    fn undo_mark(&mut self) {
        let Some(n) = self.shown() else { return };
        let meta = self.h.meta("a.jpg");
        let before = (meta.rating.stars(), meta.flag);
        let words = WORDS[n].map(|word| KeywordPath::parse(word).unwrap());
        let old = words.each_ref().map(|word| meta.keywords.contains(word));
        self.h.key("cmd+z");
        let meta = self.h.meta("a.jpg");
        let (rating, flag) = (meta.rating.stars(), meta.flag);
        let mut touched = usize::from(rating != before.0) + usize::from(flag != before.1);
        for (i, word) in words.iter().enumerate() {
            let now = meta.keywords.contains(word);
            if now != old[i] {
                touched += 1;
                let story = &mut self.told[n].keywords[i];
                assert!(story.decided.contains(&now));
                story.decide(now);
            }
        }
        assert!(touched <= 1);
        if rating != before.0 {
            assert!(self.told[n].rating.decided.contains(&rating));
            self.told[n].rating.decide(rating);
        }
        if flag != before.1 {
            assert!(self.told[n].flag.decided.contains(&flag));
            self.told[n].flag.decide(flag);
        }
    }

    fn undo(&mut self) {
        let Some(n) = self.shown() else { return };
        let id = self.h.id("a.jpg");
        self.h.send(Message::CellOpened(id));
        let before = self.h.meta("a.jpg").edits.tone.params.exposure_ev;
        self.h.key("cmd+z");
        let now = self.h.meta("a.jpg").edits.tone.params.exposure_ev;
        self.h.key("Escape");
        if now != before {
            self.undone += 1;
            let its = self.told[n].exposure.decided.contains(&now);
            assert!(
                its,
                "undo gave {n} the exposure {now}, {:?}",
                self.told[n].exposure
            );
            self.told[n].exposure.decide(now);
        }
    }

    /// Moves the photo to the Trash, and puts the file back from there.
    fn trash(&mut self) {
        let Some(n) = self.shown() else { return };
        self.h.key("cmd+Backspace");
        self.h.key("Enter");
        self.h.flush_writes();
        self.h.flush_writes();
        let Some(gone) = self.h.trash.pop() else {
            return;
        };
        if self.gone || n != self.here {
            // The disk refuses, or it would take another photo.
            let failure = TrashFailure {
                reason: "no".into(),
                rescan: false,
            };
            let answers = gone
                .iter()
                .map(|photo| (photo.id, Err(failure.clone())))
                .collect();
            self.h.send(Message::Trashed(answers));
            return;
        }
        self.trashed += 1;
        let told = &mut self.told[n];
        told.rating.excused = true;
        told.flag.excused = true;
        told.exposure.excused = true;
        told.keywords.iter_mut().for_each(|k| k.excused = true);
        self.allow(true);
        let bin = TempDir::new("bin");
        for end in ["", ".xmp"] {
            let from = self.h.path(&format!("a.jpg{end}"));
            if from.exists() {
                fs::rename(from, bin.path().join(format!("a.jpg{end}"))).unwrap();
            }
        }
        self.h.send(Message::Trashed(
            gone.iter().map(|photo| (photo.id, Ok(()))).collect(),
        ));
        for end in ["", ".xmp"] {
            let from = bin.path().join(format!("a.jpg{end}"));
            if from.exists() {
                fs::rename(from, self.h.path(&format!("a.jpg{end}"))).unwrap();
            }
        }
        self.allow(!self.blocked);
    }

    /// Each sidecar holds what was decided about its own photo, and nothing older than before.
    fn check(&mut self, at: &str) {
        for (n, told) in self.told.iter_mut().enumerate() {
            let photo = if n != self.here {
                self.away.path().join(format!("{n}.jpg"))
            } else if self.gone {
                self.h.dir.path().with_extension("gone").join("a.jpg")
            } else {
                self.h.path("a.jpg")
            };
            let sidecar = xmp::read(&crema_library::asset_of(&photo).unwrap().unwrap()).unwrap();
            let at = |what: &str| format!("{at}: {what} of {n}");
            told.rating.check(&sidecar.rating.stars(), &at("rating"));
            told.flag.check(&sidecar.flag, &at("flag"));
            if let Ok(edits) = &sidecar.edits {
                let exposure = edits.tone.params.exposure_ev;
                told.exposure.check(&exposure, &at("exposure"));
            }
            let words = WORDS[n].map(|word| KeywordPath::parse(word).unwrap());
            for (word, story) in words.iter().zip(&mut told.keywords) {
                story.check(&sidecar.keywords.contains(word), &at("keyword"));
            }
            let own = sidecar.keywords.iter().all(|word| words.contains(word));
            assert!(own, "{} are {:?}", at("keywords"), sidecar.keywords);
        }
    }

    /// Everything works again and each photo is back for a while. Returns how much is saved
    /// and how much the person is asked about, which has to be all of it.
    fn settle(mut self, round: u64) -> (usize, usize) {
        next_tick();
        self.journal_fails(false);
        self.move_folder(false);
        self.block(false);
        for n in [0, 1, 2, 0, 1, 2] {
            self.swap(n);
            self.lock(false);
            self.close_dialogs();
            self.h.send(Message::Refresh);
            for _ in 0..3 {
                self.h.send(Message::WindowFocused);
                self.arrive(|_| 0, true);
                self.h.tick_root();
                self.arrive(|_| 0, true);
                self.look();
                self.arrive(|_| 0, true);
                self.look();
                self.retry();
                self.h.flush_writes();
                self.arrive(|_| 0, true);
            }
            self.check(&format!("round {round}, the end"));
            let sidecar = xmp::read(
                &crema_library::asset_of(&self.h.path("a.jpg"))
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            let meta = self.h.meta("a.jpg");
            assert_eq!(
                meta.rating, sidecar.rating,
                "round {round}: shown and saved"
            );
            assert_eq!(meta.flag, sidecar.flag, "round {round}: shown and saved");
            assert_eq!(
                meta.keywords, sidecar.keywords,
                "round {round}: shown and saved"
            );
        }
        let rows = self.h.app.recovering().rows();
        let waits = |what: &str| {
            let of = |row: &&crate::app::recovering::Row| row.what.to_lowercase().contains(what);
            rows.iter().filter(of).count()
        };
        let lost = |is: fn(&Told) -> bool| self.told.iter().filter(|told| is(told)).count();
        let asked = [
            ("rating", lost(|told| told.rating.is_lost())),
            ("flag", lost(|told| told.flag.is_lost())),
            ("edits", lost(|told| told.exposure.is_lost())),
            (
                "keywords",
                lost(|told| told.keywords.iter().any(Story::is_lost)),
            ),
        ];
        for (what, lost) in asked {
            assert!(
                lost <= waits(what),
                "round {round}: {lost} {what} lost, {rows:?}"
            );
        }
        let saved = self
            .told
            .iter()
            .filter(|told| told.rating.is_saved())
            .count();
        let asked = asked.iter().map(|(_, lost)| lost).sum();
        // Each lost decision is kept for its own photo, with its value.
        let files = self.files;
        let Harness { data, journal, .. } = self.h;
        drop(journal);
        let found = open_journal(data.path()).found;
        for (n, told) in self.told.iter().enumerate() {
            let of = |kept: &&Kept| {
                files
                    .iter()
                    .any(|&(f, m)| m == n && kept.matches_photo(f, Some(self.keys[n])))
            };
            let has = |is: &dyn Fn(&Kept) -> bool| found.iter().filter(of).any(is);
            let last = |s: &Story<u8>| *s.decided.last().unwrap();
            assert!(
                !told.rating.is_lost()
                    || has(&|k| k
                        .change
                        .rating
                        .is_some_and(|r| r.stars() == last(&told.rating))),
                "round {round}: rating of {n}: {:?} {found:?}",
                told.rating
            );
            assert!(
                !told.flag.is_lost()
                    || has(&|k| k.change.flag == told.flag.decided.last().copied()),
                "round {round}: flag of {n}: {:?} {found:?}",
                told.flag
            );
            assert!(
                !told.exposure.is_lost()
                    || has(
                        &|k| k.change.edits.as_ref().map(|e| e.tone.params.exposure_ev)
                            == told.exposure.decided.last().copied()
                    ),
                "round {round}: exposure of {n}: {:?} {found:?}",
                told.exposure
            );
            for (word, story) in WORDS[n].iter().zip(&told.keywords) {
                let word = KeywordPath::parse(word).unwrap();
                let on = *story.decided.last().unwrap();
                assert!(
                    !story.is_lost()
                        || has(&|k| if on {
                            k.change.keywords.add.contains(&word)
                        } else {
                            k.change.keywords.remove.contains(&word)
                        }),
                    "round {round}: {word} of {n}: {story:?} {found:?}"
                );
            }
        }
        (saved, asked)
    }
}

/// Ratings, flags, keywords and edits, Undo and the Trash, refused writes, photos that take
/// each other's names whether the window knows it or not or that another program writes into,
/// late answers of rereads, a folder that goes away, a journal that cannot be written, crashes
/// and quits, in any order. No photo ever gets what was decided about another or something
/// older back, and what was decided last is saved or asked about.
#[test]
fn no_order_of_events_gives_a_photo_what_is_not_its_own_or_loses_what_was_decided() {
    let (mut saved, mut asked, mut behind, mut trashed, mut undone) = (0, 0, 0, 0, 0);
    let batch = std::env::var("CREMA_RECOVERY_BATCH").map_or(0, |value| {
        value.parse::<u32>().expect("number of the recovery batch")
    });
    let start = u64::from(batch) * 600;
    let replay = std::env::var("CREMA_RECOVERY_ROUND")
        .ok()
        .map(|value| value.parse::<u64>().expect("number of the recovery round"));
    let rounds = replay.map_or(start..start + 600, |round| {
        round..round.checked_add(1).expect("round too large")
    });
    for round in rounds {
        let mut state = 0x9e37_79b9_7f4a_7c15 ^ (round + 1).wrapping_mul(0xd134_2543_de82_ef95);
        let mut roll = move |sides: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 33) % sides) as usize
        };
        let mut turns = Turns::new(round % 2 == 0);
        for step in 0..50 {
            let event = roll(33);
            let at = format!("round {round}, step {step}, event {event}");
            match event {
                0 | 1 => turns.rate(1 + roll(5) as u8),
                2 => turns.flag(
                    [
                        ("p", Flag::Picked),
                        ("x", Flag::Rejected),
                        ("u", Flag::None),
                    ][roll(3)],
                ),
                3 | 4 => turns.keyword(roll(2)),
                5 | 6 => turns.edit(),
                7 | 8 => turns.swap((turns.here + 1 + roll(2)) % 3),
                9 => {
                    turns.close_dialogs();
                    turns.h.send(Message::Refresh);
                }
                10 => turns.h.send(Message::WindowFocused),
                11 | 12 => turns.h.flush_writes(),
                30 | 31 => turns.h.land_first(),
                13 => turns.retry(),
                14 => turns.block(!turns.blocked),
                15 => turns.journal_fails(!turns.h.fails),
                16 | 17 => turns.look(),
                18 => turns = turns.crash(),
                19 => turns = turns.quit(&at),
                20 => turns.move_folder(!turns.gone),
                21 | 22 => turns.h.tick_root(),
                23 => {
                    let on = roll(2) == 0;
                    turns.lock(on);
                }
                24..=26 => turns.arrive(&mut roll, false),
                27 => turns.touch(),
                28 => turns.undo(),
                29 => turns.trash(),
                _ => turns.undo_mark(),
            }
            turns.check(&at);
        }
        behind += turns.behind;
        trashed += turns.trashed;
        undone += turns.undone;
        let (now, open) = turns.settle(round);
        saved += now;
        asked += open;
    }
    if replay.is_some() {
        return;
    }
    assert!(
        saved > 1000 && asked > 100 && behind > 500 && trashed > 50 && undone > 50,
        "{saved} saved, {asked} asked, {behind} behind, {trashed} trashed, {undone} undone"
    );
}

#[test]
fn recovery_does_not_apply_edits_to_a_rewritten_tiff() {
    let dir = TempDir::new("middle");
    let name = "portrait.tif";
    let path = dir.path().join(name);
    let mut image = image::RgbImage::new(512, 512);
    image.save(&path).unwrap();
    let mut h = Harness::open(dir);
    let stamp = FileStamp::read(&path).unwrap();
    let key = crema_library::PhotoKey::of(&path).unwrap();
    h.send(Message::CellPressed(h.id(name)));
    h.key("5");
    assert_eq!(h.writes.len(), 1);
    std::thread::sleep(Duration::from_millis(30));
    for y in 64..448 {
        for x in 0..512 {
            image.put_pixel(x, y, image::Rgb([255, 0, 0]));
        }
    }
    image.save(&path).unwrap();
    fs::File::open(&path)
        .unwrap()
        .set_modified(stamp.modified)
        .unwrap();
    let current = FileStamp::read(&path).unwrap();
    assert!(stamp.same_file(current));
    assert_ne!(stamp.changed, current.changed);
    assert_eq!(key, crema_library::PhotoKey::of(&path).unwrap());
    assert_eq!(
        image::open(&path).unwrap().to_rgb8().get_pixel(256, 256).0,
        [255, 0, 0]
    );
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(on_disk(&h, name).rating.stars(), 0);
    assert_eq!(what_waits(&h), ["Rating"]);
}

#[test]
fn a_new_rating_keeps_a_different_photos_recovery_before_startup_finishes() {
    distinct_recovery(true);
}

#[test]
fn a_new_rating_keeps_a_different_photos_recovery_after_startup() {
    distinct_recovery(false);
}

fn distinct_recovery(early: bool) {
    let h = rated(&["a.jpg"], "4");
    let path = h.path("a.jpg");
    let stamp = FileStamp::read(&path).unwrap();
    let key = crema_library::PhotoKey::of(&path).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    for n in 0..=255 {
        let image = image::RgbImage::from_pixel(8, 8, image::Rgb([n, 90, 100]));
        image.save(&path).unwrap();
        if n != 80 && fs::metadata(&path).unwrap().len() == stamp.size {
            break;
        }
    }
    fs::File::open(&path)
        .unwrap()
        .set_modified(stamp.modified)
        .unwrap();
    let after = FileStamp::read(&path).unwrap();
    assert_eq!(
        (stamp.size, stamp.inode, stamp.modified),
        (after.size, after.inode, after.modified)
    );
    assert_ne!(stamp.changed, after.changed);
    assert_ne!(key, crema_library::PhotoKey::of(&path).unwrap());
    let Harness {
        dir, data, journal, ..
    } = h;
    drop(journal);
    let (mut h, found) = Harness::begin(dir, data, None);
    assert_eq!(found.len(), 1);
    if early {
        rate(&mut h, "2");
        h.send(Message::Journal(journaler::Heard::Found(found)));
    } else {
        h.send(Message::Journal(journaler::Heard::Found(found)));
        assert_eq!(what_waits(&h), ["Rating"]);
        h.key("Escape");
        assert!(h.app.dialog.is_none());
        rate(&mut h, "2");
    }
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 2);
    assert_eq!(what_waits(&h), ["Rating"]);
    assert_eq!(journaled(h), 1);
}

#[test]
fn a_legacy_sidecar_change_is_visible_on_focus() {
    let mut h = Harness::generated(&["a.jpg"]);
    let asset = crema_library::asset_of(&h.path("a.jpg")).unwrap().unwrap();
    let legacy = asset.old_sidecar_path().unwrap();
    let doc = |n| {
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="{n}"/></rdf:RDF></x:xmpmeta>"#
        )
    };
    fs::write(&legacy, doc(2)).unwrap();
    h.send(Message::Refresh);
    assert_eq!(h.meta("a.jpg").rating.stars(), 2);
    std::thread::sleep(Duration::from_millis(30));
    fs::write(&legacy, doc(5)).unwrap();
    assert_eq!(xmp::read(&asset).unwrap().rating.stars(), 5);
    h.send(Message::WindowFocused);
    assert_eq!(h.meta("a.jpg").rating.stars(), 5);
    fs::write(asset.sidecar_path(), b"  ").unwrap();
    h.send(Message::Refresh);
    assert_eq!(h.meta("a.jpg").rating.stars(), 5);
    fs::write(&legacy, doc(3)).unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.meta("a.jpg").rating.stars(), 3);
}

fn overlapping_focus_checks(reverse: bool) {
    let mut h = Harness::generated(&["a.jpg"]);
    h.rereads = Some(Vec::new());
    elsewhere(&h, "a.jpg", stars(2));
    h.send(Message::WindowFocused);
    std::thread::sleep(Duration::from_millis(30));
    elsewhere(&h, "a.jpg", stars(5));
    h.send(Message::WindowFocused);
    let replies = h.rereads.as_mut().unwrap();
    assert_eq!(replies.len(), 2);
    if reverse {
        replies.reverse();
    }
    h.answer_rereads();
    assert_eq!(h.meta("a.jpg").rating.stars(), 5);
}

#[test]
fn newer_focus_check_arrives_first() {
    overlapping_focus_checks(true);
}

#[test]
fn newer_focus_check_arrives_last() {
    overlapping_focus_checks(false);
}

#[test]
fn a_replaced_sidecar_is_visible_when_sync_preserves_its_timestamp() {
    let mut h = Harness::generated(&["a.jpg"]);
    elsewhere(&h, "a.jpg", stars(2));
    h.send(Message::Refresh);
    assert_eq!(h.meta("a.jpg").rating.stars(), 2);
    let side = h.path("a.jpg.xmp");
    let before = FileStamp::read(&side).unwrap();
    elsewhere(&h, "a.jpg", stars(5));
    fs::File::open(&side)
        .unwrap()
        .set_modified(before.modified)
        .unwrap();
    assert_ne!(before.inode, FileStamp::read(&side).unwrap().inode);
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
    h.send(Message::WindowFocused);
    assert_eq!(h.meta("a.jpg").rating.stars(), 5);
}

#[test]
fn removing_a_broken_sidecar_clears_the_warning_on_focus() {
    let mut h = Harness::generated(&["a.jpg"]);
    let side = h.path("a.jpg.xmp");
    fs::write(&side, b"<broken").unwrap();
    h.send(Message::WindowFocused);
    assert!(h.app.unknown_metadata.contains(&h.id("a.jpg")));
    fs::remove_file(side).unwrap();
    h.send(Message::WindowFocused);
    assert!(!h.app.unknown_metadata.contains(&h.id("a.jpg")));
}
