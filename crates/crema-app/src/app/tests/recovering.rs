//! Changes that a crash kept from reaching their sidecars, from the key press to the next
//! start, with a real journal and real sidecars.

use crema_core::KeywordPath;
use crema_io::xmp::{KeywordChange, SidecarChange};

use super::screen::Screen;
use super::*;
use crate::app::recovering::Choice;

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
    assert_eq!(
        h.app.notice_words(),
        Some("Recovered 2 changes not saved last time")
    );
    h.flush_writes();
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
        Some("1 recovered change waits for its photo")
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

#[test]
fn a_change_made_while_the_folder_is_away_survives_quitting_anyway() {
    let mut h = Harness::generated(&NAMES);
    let home = h.dir.path().to_path_buf();
    let away = home.with_extension("away");
    fs::rename(&home, &away).unwrap();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    assert!(h.app.saves().failure(h.id("a.jpg")).is_some());
    h.key("cmd+q");
    h.flush_writes();
    assert_eq!(h.app.quit(), Some(Quit::Asking));
    let words = Screen::new(std::mem::replace(&mut h.app, empty()))
        .texts()
        .join("\n");
    assert!(words.contains("Crema has a record of them"), "{words}");

    fs::rename(&away, &home).unwrap();
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
}

fn empty() -> App {
    App::new(Config::default(), Vec::new(), WINDOW).0
}

#[test]
fn when_the_journal_cannot_be_written_the_app_says_what_quitting_loses() {
    let mut h = Harness::generated(&NAMES);
    h.send(Message::Journal(journaler::Heard::Recording(Err(
        "the disk is full".into(),
    ))));
    assert_eq!(
        h.app.notice_words(),
        Some("A crash could lose changes not saved yet: the disk is full")
    );
    let home = h.dir.path().to_path_buf();
    let away = home.with_extension("away");
    fs::rename(&home, &away).unwrap();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    h.key("cmd+q");
    h.flush_writes();
    fs::rename(&away, &home).unwrap();
    let words = Screen::new(h.app).texts().join("\n");
    assert!(words.contains("Quitting now loses them"), "{words}");
    assert!(words.contains("the disk is full"), "{words}");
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
    assert_eq!(h.app.dialog, Some(Dialog::Recovered));
    let rows = h.app.recovering().rows();
    assert_eq!(rows.len(), 1);
    h.send(Message::Recovered(Choice::Use(rows[0].id)));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4, "asked for");
    assert_eq!(journaled(h), 0);
}

#[test]
fn a_change_made_before_the_journal_was_read_is_not_undone_either() {
    let mut h = rated(&["a.jpg"], "4").crash_and_hold();
    let kept = h.looks.take().unwrap().remove(0);
    let mut again = Harness::generated(&NAMES);
    let id = kept[0].id;
    again.send(Message::CellPressed(again.id("a.jpg")));
    again.key("1");
    let mut moved = Kept::new(
        again.path("a.jpg"),
        again.meta("a.jpg").modified,
        kept[0].was.clone(),
        kept[0].change.clone(),
    );
    moved.id = id;
    again.send(Message::Journal(journaler::Heard::Found {
        kept: vec![moved],
        aside: None,
    }));
    assert_eq!(again.meta("a.jpg").rating.stars(), 1);
    assert_eq!(again.app.recovering().rows().len(), 1);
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
    let words = h.app.notice_words().unwrap().to_owned();
    assert!(words.starts_with("Recovered 1 change"), "{words}");
    assert!(words.contains("recovery-unread-1.log"), "{words}");
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    assert_eq!(on_disk(&h, "b.jpg").rating.stars(), 0);
}

#[test]
fn edits_the_sidecar_refuses_do_not_come_back_but_the_rating_does() {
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
    assert_eq!(
        h.app.recovering().rows(),
        [],
        "the rating needs no question"
    );
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    assert_eq!(journaled(h), 0);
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
