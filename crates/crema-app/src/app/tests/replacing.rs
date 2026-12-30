//! Another photo takes the name of one the window shows. Nothing that was asked, suggested or
//! done for the old one happens to the new one.

use super::relocating::{Keys, album_of_everything};
use super::saving::NEWER_EDITS;
use super::*;
use crate::panel::Knob;
use crema_core::KeywordPath;
use crema_core::cull::Verdict;
use crema_io::xmp::SidecarChange;
use crema_library::ActiveSource;

fn on_disk(h: &Harness, name: &str) -> xmp::Sidecar {
    let asset = crema_library::asset_of(&h.path(name)).unwrap().unwrap();
    xmp::read(&asset).unwrap()
}

fn replace(h: &Harness, name: &str, shade: u8) {
    let _ = fs::remove_file(h.path(&format!("{name}.xmp")));
    let picture = image::RgbImage::from_pixel(64, 64, image::Rgb([shade, 0, 0]));
    picture.save(h.path(name)).unwrap();
}

fn elsewhere(h: &Harness, name: &str, stars: u8) {
    let asset = crema_library::asset_of(&h.path(name)).unwrap().unwrap();
    let change = SidecarChange {
        rating: Rating::new(stars),
        ..SidecarChange::default()
    };
    xmp::write(&asset, &change).unwrap();
}

fn dog() -> KeywordPath {
    KeywordPath::parse("Dog").unwrap()
}

fn bursting(verdict: Verdict) -> Harness {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.key("g");
    let turn = h
        .culls
        .iter()
        .rev()
        .find_map(|order| match order {
            culler::Order::Measure { turn, .. } => Some(*turn),
            culler::Order::Stop => None,
        })
        .unwrap();
    let bursts = vec![culling::burst(&[0, 1, 2], verdict)];
    h.send(Message::Culled(culler::Heard::Bursts { turn, bursts }));
    h.send(Message::Culled(culler::Heard::Measured {
        turn,
        result: Ok(Default::default()),
    }));
    h
}

fn grow(h: &Harness, name: &str) {
    let bytes = fs::read(h.path(name)).unwrap();
    fs::write(h.path(name), [bytes, vec![0]].concat()).unwrap();
}

const JPEG: &str = "IMG_4002.JPG";
const DNG: &str = "IMG_4095.DNG";

#[test]
fn the_rating_shown_given_again_while_another_apps_rating_is_being_read_is_kept() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    elsewhere(&h, "a.jpg", 2);
    h.rereads = Some(Vec::new());
    h.send(Message::WindowFocused);
    h.key("5");
    h.answer_rereads();
    h.flush_writes();
    let rows = h.app.recovering().rows();
    assert_eq!(
        (
            h.meta("a.jpg").rating.stars(),
            on_disk(&h, "a.jpg").rating.stars()
        ),
        (5, 5),
        "the person's 5 came last; {rows:?}"
    );
}

#[test]
fn a_look_at_new_photos_does_not_count_as_the_answer_that_is_still_due() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    h.send(Message::Refresh);
    h.rereads = Some(Vec::new());
    h.settle();
    let early = h.rereads.as_mut().unwrap().pop().unwrap();
    h.send(Message::CellPressed(h.id("a.jpg")));
    elsewhere(&h, "a.jpg", 2);
    h.send(Message::WindowFocused);
    h.send(early);
    h.key("5");
    h.answer_rereads();
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
}

#[test]
fn a_rating_given_again_while_another_photo_is_being_read_does_not_go_to_that_one() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    replace(&h, "a.jpg", 200);
    h.rereads = Some(Vec::new());
    h.send(Message::WindowFocused);
    h.key("5");
    h.answer_rereads();
    h.flush_writes();
    // It was for the old photo, whose sidecar has it. Nothing to ask.
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
    assert_eq!(h.meta("a.jpg").rating.stars(), 0);
}

#[test]
fn undo_does_not_give_a_photo_the_edits_of_the_one_before_after_a_refresh() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.5));
    h.send(Message::SetKnob(Knob::Contrast, 0.3));
    h.flush_writes();
    h.key("Escape");
    replace(&h, "a.jpg", 200);
    h.send(Message::Refresh);
    h.send(Message::WindowFocused);
    h.view("a.jpg");
    assert_eq!(h.meta("a.jpg").edits.tone.params.exposure_ev, 0.0);
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(
        on_disk(&h, "a.jpg").edits.unwrap().tone.params.exposure_ev,
        0.0
    );
}

#[test]
fn the_trash_does_not_take_a_photo_that_took_the_name_while_the_move_waited() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.send(Message::CellPressed(h.id("b.jpg")));
    h.key("4");
    h.key("cmd+a");
    h.key("cmd+Backspace");
    h.key("Enter");
    assert!(h.trash.is_empty(), "it waits for the rating of b");
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    let shown = h.app.library.meta(h.id("a.jpg")).unwrap().size;
    assert_eq!(
        shown,
        fs::metadata(h.path("a.jpg")).unwrap().len(),
        "the window knows"
    );
    let words = "Not moved to the Trash: 1 picture changed on disk meanwhile";
    assert_eq!(h.app.notice_words(), Some(words));
    h.flush_writes();
    let taken: Vec<usize> = h.trash.iter().map(Vec::len).collect();
    assert!(
        h.trash
            .iter()
            .flatten()
            .all(|photo| photo.asset.primary().name() != "a.jpg"),
        "the new a.jpg goes to the Trash though nobody asked for that: {taken:?}"
    );
}

#[test]
fn a_photo_that_is_replaced_while_it_goes_to_the_trash_is_not_said_to_have_stayed() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("cmd+Backspace");
    h.key("Enter");
    assert_eq!(h.trash.len(), 1, "it is on its way");
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    let words = h.app.notice_words().unwrap_or_default();
    assert!(!words.contains("Not moved"), "{words}");
}

#[test]
fn the_trash_question_asked_about_one_photo_does_not_take_another() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("cmd+Backspace");
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    h.key("Enter");
    assert!(h.trash.is_empty(), "{:?}", h.trash);
    assert_eq!(h.app.dialog, None);
    let notice = h.app.notice_words().unwrap();
    assert!(notice.contains("changed on disk"), "{notice}");
}

#[test]
fn cancel_in_the_keyword_sheet_does_not_give_a_photo_the_keywords_of_the_one_before() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.send(Message::Keyword(KeywordEdit::Add(dog())));
    h.flush_writes();
    h.send(Message::Action(Action::EditKeywords));
    h.send(Message::Keyword(KeywordEdit::Remove(dog())));
    h.flush_writes();
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    assert!(h.meta("a.jpg").keywords.is_empty());
    h.key("Escape");
    h.flush_writes();
    assert!(
        on_disk(&h, "a.jpg").keywords.is_empty(),
        "Dog was a keyword of the old photo"
    );
}

#[test]
fn a_suggestion_made_for_the_old_frame_does_not_pick_the_new_one() {
    let mut h = bursting(Verdict::Suggest(1));
    let orders = h.culls.len();
    replace(&h, "b.jpg", 200);
    h.send(Message::WindowFocused);
    let measured_again = h.culls.len() > orders;
    h.key("a");
    h.flush_writes();
    let flags = ["a.jpg", "b.jpg", "c.jpg"].map(|n| on_disk(&h, n).flag);
    assert_eq!(flags, [Flag::None; 3], "nobody measured the new b.jpg");
    assert!(measured_again);
}

#[test]
fn a_crop_in_progress_is_asked_about_and_the_picture_opens_anew() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    assert!(h.viewer().crop.is_some());
    h.send(Message::Crop(CropEdit::Angle(3.0)));
    grow(&h, JPEG);
    let session = h.viewer().session;
    h.send(Message::WindowFocused);
    assert_ne!(h.viewer().session, session);
    assert!(h.viewer().crop.is_none());
    h.flush_writes();
    assert!(!h.path("IMG_4002.JPG.xmp").exists());
    let rows = h.app.recovering().rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    h.load();
    h.render_all();
    assert!(h.viewer().settled());
}

#[test]
fn a_slider_drag_on_a_photo_that_was_replaced_is_asked_about() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::Slide(Knob::Exposure, 0.7));
    assert!(h.viewer().drag().is_some());
    grow(&h, JPEG);
    h.send(Message::WindowFocused);
    h.send(Message::Slide(Knob::Exposure, 0.9));
    h.send(Message::SlideReleased);
    h.flush_writes();
    let rows = h.app.recovering().rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
}

#[test]
fn both_sides_of_compare_open_anew() {
    let mut h = Harness::fixtures();
    for (n, name) in [DNG, JPEG].into_iter().enumerate() {
        let at = h.app.library.position(h.id(name)).unwrap();
        h.click(at, if n == 0 { Mods::NONE } else { Mods::COMMAND });
    }
    h.key("k");
    h.load();
    h.render_all();
    assert!(h.app.settled());
    let before: Vec<u64> = h.app.sessions().map(|v| v.session).collect();
    grow(&h, JPEG);
    grow(&h, DNG);
    h.send(Message::WindowFocused);
    let after: Vec<u64> = h.app.sessions().map(|v| v.session).collect();
    assert_eq!(after.len(), 2);
    assert!(
        after.iter().all(|s| !before.contains(s)),
        "{before:?} {after:?}"
    );
    h.load();
    h.render_all();
    assert!(h.app.settled());
    h.key("3");
    h.flush_writes();
    let stars = [JPEG, DNG].map(|n| on_disk(&h, n).rating.stars());
    assert!(stars.contains(&3), "{stars:?}");
}

#[test]
fn overlapping_replacements_show_the_last_file_even_when_the_first_reply_arrives_first() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.rereads = Some(Vec::new());
    grow(&h, "a.jpg");
    elsewhere(&h, "a.jpg", 2);
    h.send(Message::WindowFocused);
    grow(&h, "a.jpg");
    elsewhere(&h, "a.jpg", 5);
    h.send(Message::WindowFocused);
    assert_eq!(h.rereads.as_ref().unwrap().len(), 2);
    h.answer_rereads();
    assert_eq!(h.meta("a.jpg").rating.stars(), 5);
    assert_eq!(
        h.app.library.file(h.id("a.jpg")),
        Some(FileStamp::read(&h.path("a.jpg")).unwrap())
    );
}

#[test]
fn a_repaired_sidecar_does_not_keep_a_warning_from_an_older_batch_of_replacements() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.rereads = Some(Vec::new());
    grow(&h, "a.jpg");
    grow(&h, "b.jpg");
    elsewhere(&h, "b.jpg", 3);
    let sidecar = h.path("a.jpg.xmp");
    fs::write(&sidecar, b"<broken").unwrap();
    h.send(Message::WindowFocused);
    fs::remove_file(&sidecar).unwrap();
    elsewhere(&h, "a.jpg", 5);
    let effects = h.app.recheck_photos([h.id("a.jpg")]);
    h.perform(effects);
    let stale = h.rereads.as_mut().unwrap().remove(0);
    h.send(stale);
    assert_eq!(h.meta("b.jpg").rating.stars(), 3);
    assert!(!h.app.scan_warnings.iter().any(|note| note.path == sidecar));
    h.answer_rereads();
    assert_eq!(h.meta("a.jpg").rating.stars(), 5);
    assert!(!h.app.scan_warnings.iter().any(|note| note.path == sidecar));
}

#[test]
fn rereads_that_arrive_in_the_other_order_lose_nothing() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.rereads = Some(Vec::new());
    replace(&h, "a.jpg", 100);
    h.send(Message::WindowFocused);
    std::thread::sleep(Duration::from_millis(20));
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    let mut answers = h.rereads.take().unwrap();
    assert_eq!(answers.len(), 2);
    let old = answers.remove(0);
    h.send(answers.remove(0));
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("4");
    h.send(old);
    h.flush_writes();
    let rows = h.app.recovering().rows();
    let saved = on_disk(&h, "a.jpg").rating.stars();
    assert!(saved == 4, "saved {saved}, {rows:?}");
}

#[test]
fn a_quit_with_a_crop_of_a_replaced_photo_open_ends() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.key("c");
    h.send(Message::Crop(CropEdit::Angle(3.0)));
    grow(&h, JPEG);
    h.rereads = Some(Vec::new());
    h.send(Message::WindowFocused);
    h.send(Message::Closing);
    h.answer_rereads();
    h.flush_writes();
    h.flush_writes();
    assert_eq!(h.exits, 1, "{:?} {:?}", h.app.quit(), h.app.dialog);
}

#[test]
fn a_jpeg_that_was_rewritten_and_joined_by_a_raw_is_shown_as_the_pair_it_is() {
    let dir = TempDir::new("joined");
    let raw = dir.copy("P8020007.ORF");
    let jpeg = raw.with_extension("JPG");
    let away = dir.path().join("away.txt");
    fs::rename(&raw, &away).unwrap();
    image::RgbImage::new(8, 8).save(&jpeg).unwrap();
    let mut h = Harness::open(dir);
    image::RgbImage::new(16, 16).save(&jpeg).unwrap();
    fs::rename(&away, &raw).unwrap();
    for _ in 0..3 {
        h.send(Message::WindowFocused);
    }
    let size = h
        .app
        .library
        .meta(h.app.library.assets()[0].id())
        .unwrap()
        .size;
    assert_ne!(size, 0);
    h.send(Message::CellPressed(h.app.library.assets()[0].id()));
    h.key("5");
    h.flush_writes();
    let rows = h.app.recovering().rows();
    let shown = h.app.library.meta(h.app.library.assets()[0].id()).unwrap();
    let real = [&raw, &jpeg].map(|p| fs::metadata(p).unwrap().len());
    assert!(
        real.contains(&shown.size),
        "shows a file of {} bytes, there are {real:?}, {rows:?}",
        shown.size
    );
}

#[test]
fn a_rating_that_waits_for_a_jpeg_survives_a_rating_of_a_pair_of_its_name() {
    let dir = TempDir::new("jpeg-then-pair");
    let raw = dir.copy("P8020007.ORF");
    let jpeg = raw.with_extension("JPG");
    let aside = TempDir::new("aside");
    fs::rename(&raw, aside.path().join("raw")).unwrap();
    image::RgbImage::new(8, 8).save(&jpeg).unwrap();
    let mut h = Harness::open(dir);
    h.send(Message::CellPressed(h.id("P8020007.JPG")));
    // The card is out when the JPEG is rated.
    let away = h.dir.path().with_extension("away");
    fs::rename(h.dir.path(), &away).unwrap();
    h.key("5");
    h.flush_writes();
    // Another card has a RAW and a JPEG of that name.
    fs::create_dir(h.dir.path()).unwrap();
    fs::rename(aside.path().join("raw"), &raw).unwrap();
    image::RgbImage::new(16, 16).save(&jpeg).unwrap();
    h.send(Message::Refresh);
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
    let rows = h.app.recovering().rows();
    assert_eq!(rows.len(), 1, "the 5 is asked about: {rows:?}");
    h.key("Escape");
    h.send(Message::CellPressed(h.id("P8020007.ORF")));
    h.key("2");
    h.flush_writes();
    let rows = h.app.recovering().rows();
    fs::remove_dir_all(&away).unwrap();
    assert_eq!(
        rows.len(),
        1,
        "the 5 was for another photo, and nothing was said: {rows:?}"
    );
}

#[test]
fn a_frame_that_changed_while_the_disk_was_asked_is_not_rejected() {
    let mut h = bursting(Verdict::Suggest(1));
    let effects = h.app.update(Message::Action(Action::AcceptSuggestion));
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    h.perform(effects);
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").flag, Flag::None);
}

#[test]
fn returning_shows_the_new_photo_also_while_the_old_one_has_something_unsaved() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    fs::create_dir(h.path("a.jpg.xmp")).unwrap();
    h.key("5");
    h.flush_writes();
    fs::remove_dir(h.path("a.jpg.xmp")).unwrap();
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    assert_eq!(
        h.meta("a.jpg").rating.stars(),
        0,
        "still shows the old one's 5"
    );
}

/// A copy of `a.jpg` that is still being written.
fn half_copied(h: &mut Harness) -> Vec<u8> {
    let bytes = fs::read(h.path("a.jpg")).unwrap();
    fs::write(h.path("b.jpg"), &bytes[..bytes.len() / 2]).unwrap();
    h.send(Message::Refresh);
    bytes
}

#[test]
fn a_photo_that_was_still_being_copied_is_shown_by_itself_and_can_be_rated() {
    let mut h = Harness::generated(&["a.jpg"]);
    let bytes = half_copied(&mut h);
    fs::write(h.path("b.jpg"), &bytes[..bytes.len() - 1]).unwrap();
    h.settle();
    fs::write(h.path("b.jpg"), &bytes).unwrap();
    h.settle();
    h.send(Message::CellPressed(h.id("b.jpg")));
    h.key("5");
    h.flush_writes();
    assert_eq!(on_disk(&h, "b.jpg").rating.stars(), 5);
    assert!(h.app.recovering().rows().is_empty());
}

#[test]
fn a_file_finished_after_a_focus_check_is_still_seen_by_the_scan_timer() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::Refresh);
    let original = h.id("a.jpg");
    assert_eq!(h.settling.len(), 1);
    h.send(Message::WindowFocused);
    grow(&h, "a.jpg");
    elsewhere(&h, "a.jpg", 3);
    h.settle();
    assert_ne!(h.id("a.jpg"), original);
    assert_eq!(h.meta("a.jpg").rating.stars(), 3);
}

#[test]
fn photos_are_read_again_only_until_they_stay_as_they_are() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::Refresh);
    assert_eq!(h.settling.len(), 1, "it was written this moment");
    h.settle();
    assert!(h.settling.is_empty());
    let file = fs::File::options()
        .write(true)
        .open(h.path("a.jpg"))
        .unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(60))
        .unwrap();
    h.send(Message::Refresh);
    assert!(h.settling.is_empty(), "it has been there for a while");
}

#[test]
fn a_photo_that_took_a_name_unseen_does_not_go_to_the_trash() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("cmd+Backspace");
    h.key("Enter");
    let photos = h.trash.remove(0);
    replace(&h, "a.jpg", 200);
    let results = disk::trash(photos);
    assert!(results[0].1.is_err());
    h.send(Message::Trashed(results));
    assert!(h.path("a.jpg").exists());
    let size = fs::metadata(h.path("a.jpg")).unwrap().len();
    assert_eq!(h.meta("a.jpg").size, size, "the window shows it now");
}

#[test]
fn the_photo_that_took_a_name_is_selected_and_focused_in_its_place() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.click(1, Mods::COMMAND);
    replace(&h, "b.jpg", 200);
    h.send(Message::WindowFocused);
    assert_eq!(h.app.selection.focus(), Some(h.id("b.jpg")));
    assert_eq!(h.app.selection.len(), 2);
    h.key("3");
    h.flush_writes();
    let stars = ["a.jpg", "b.jpg", "c.jpg"].map(|name| on_disk(&h, name).rating.stars());
    assert_eq!(stars, [3, 3, 0]);
}

#[test]
fn a_photo_that_took_a_name_and_that_the_filter_hides_hands_the_focus_on() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.key("cmd+a");
    h.key("5");
    h.flush_writes();
    h.send(Message::FilterRating(RuleRating::AtLeast(Rating::MAX)));
    h.send(Message::CellPressed(h.id("b.jpg")));
    replace(&h, "b.jpg", 200);
    h.send(Message::WindowFocused);
    assert_eq!(h.app.selection.focus(), Some(h.id("c.jpg")));
}

#[test]
fn a_rating_that_waited_is_asked_about_once_another_app_rated_the_photo() {
    let mut h = Harness::generated(&["a.jpg"]);
    let mode = |mode| std::os::unix::fs::PermissionsExt::from_mode(mode);
    fs::set_permissions(h.dir.path(), mode(0o500)).unwrap();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("4");
    h.flush_writes();
    fs::set_permissions(h.dir.path(), mode(0o700)).unwrap();
    assert!(h.app.saves().failure(h.id("a.jpg")).is_some());
    elsewhere(&h, "a.jpg", 2);
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 2);
    assert_eq!(h.meta("a.jpg").rating.stars(), 2, "the window shows it");
    assert!(h.app.saves().is_empty());
    let rows = h.app.recovering().rows();
    assert!(rows.len() == 1 && rows[0].usable, "{rows:?}");
}

fn covered(viewing: bool) -> (Harness, Keys) {
    let dir = TempDir::new("replacing-cover");
    for (n, name) in ["trip/a.jpg", "home/b.jpg", "home/c.jpg"]
        .iter()
        .enumerate()
    {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::RgbImage::from_pixel(8 + n as u32, 8, image::Rgb([n as u8 * 40, 9, 9]))
            .save(path)
            .unwrap();
    }
    let mut keys = Keys::new();
    let mut h = Harness::open(dir);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: true,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name("One".into())));
    h.send(Message::Action(Action::Confirm));
    h.relocate(&mut keys);
    let home = h.path("home");
    h.app.config.roots.push(Root {
        path: home.clone(),
        subfolders: true,
    });
    h.send(Message::SelectSource(ActiveSource::Folder(home)));
    h.relocate(&mut keys);
    assert_eq!(h.names(), ["b.jpg", "c.jpg"]);
    if viewing {
        h.send(Message::CellOpened(h.id("b.jpg")));
    } else {
        h.send(Message::CellPressed(h.id("b.jpg")));
    }
    fs::rename(h.path("trip/a.jpg"), h.path("home/b.jpg")).unwrap();
    (h, keys)
}

fn quit_asks() -> Harness {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    fs::create_dir(h.path("a.jpg.xmp")).unwrap();
    h.key("5");
    h.flush_writes();
    h.send(Message::Closing);
    h.flush_writes();
    assert_eq!(h.app.quit(), Some(Quit::Asking));
    assert_eq!(h.app.dialog, Some(Dialog::Unsaved));
    fs::remove_dir(h.path("a.jpg.xmp")).unwrap();
    replace(&h, "a.jpg", 200);
    h
}

fn lone_jpeg() -> (Harness, PathBuf, PathBuf) {
    let dir = TempDir::new("replacing-joined");
    let raw = dir.copy("P8020007.ORF");
    let away = dir.path().join("away.txt");
    fs::rename(&raw, &away).unwrap();
    image::RgbImage::new(8, 8)
        .save(raw.with_extension("JPG"))
        .unwrap();
    (Harness::open(dir), raw, away)
}

#[test]
fn an_album_photo_that_takes_a_name_in_the_open_folder_is_shown_there() {
    let (mut h, mut keys) = covered(false);
    h.rereads = Some(Vec::new());
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    assert_eq!(h.names(), ["b.jpg", "c.jpg"], "after the look");
    h.answer_rereads();
    assert_eq!(h.names(), ["b.jpg", "c.jpg"], "after the reread");
}

#[test]
fn an_album_photo_that_takes_the_name_of_the_open_one_opens_in_its_place() {
    let (mut h, mut keys) = covered(true);
    h.rereads = Some(Vec::new());
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    h.answer_rereads();
    h.send(Message::WindowFocused);
    h.settle();
    assert_eq!(h.viewing().as_deref(), Some("b.jpg"));
    assert_eq!(h.app.library.shown().len(), 2);
}

#[test]
fn a_quit_that_asks_goes_on_once_what_it_asked_about_is_set_apart() {
    let mut h = quit_asks();
    h.send(Message::WindowFocused);
    h.flush_writes();
    assert!(h.app.saves().is_empty(), "the journal has it");
    assert_eq!(h.exits, 1, "{:?} {:?}", h.app.quit(), h.app.dialog);
}

#[test]
fn a_quit_that_waits_for_a_pick_of_a_photo_that_is_gone_ends() {
    let mut h = bursting(Verdict::Suggest(1));
    let pick = h.app.update(Message::Action(Action::AcceptSuggestion));
    h.rereads = Some(Vec::new());
    replace(&h, "b.jpg", 200);
    h.send(Message::WindowFocused);
    h.send(Message::Closing);
    assert_eq!(h.app.quit(), Some(Quit::Saving));
    h.answer_rereads();
    h.perform(pick);
    h.flush_writes();
    h.tick_root();
    assert_eq!(h.exits, 1, "{:?} {:?}", h.app.quit(), h.app.dialog);
}

#[test]
fn paste_special_asked_for_one_photo_does_not_edit_another() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.view("b.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.5));
    h.key("Escape");
    h.flush_writes();
    h.send(Message::CellPressed(h.id("b.jpg")));
    h.send(Message::Action(Action::CopyEdits));
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.send(Message::Action(Action::PasteSpecial));
    assert!(matches!(h.app.dialog, Some(Dialog::PasteSpecial(_))));
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    h.key("Enter");
    h.flush_writes();
    let ev = on_disk(&h, "a.jpg").edits.unwrap().tone.params.exposure_ev;
    assert_eq!(ev, 0.0, "the person asked for the old a.jpg");
}

#[test]
fn the_same_rating_given_while_the_folders_are_being_checked_is_kept() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    elsewhere(&h, "a.jpg", 2);
    let focus = h.app.update(Message::WindowFocused);
    h.key("5");
    h.perform(focus);
    h.flush_writes();
    let rows = h.app.recovering().rows();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5, "{rows:?}");
}

#[test]
fn the_same_rating_given_while_a_flag_is_being_written_is_kept() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    elsewhere(&h, "a.jpg", 2);
    h.key("p");
    h.key("5");
    h.flush_writes();
    let rows = h.app.recovering().rows();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5, "{rows:?}");
}

#[test]
fn a_rating_that_waits_for_a_jpeg_that_a_raw_joined_is_asked_about() {
    let (mut h, raw, away) = lone_jpeg();
    h.send(Message::CellPressed(h.id("P8020007.JPG")));
    fs::create_dir(h.path("P8020007.JPG.xmp")).unwrap();
    h.key("5");
    h.flush_writes();
    fs::remove_dir(h.path("P8020007.JPG.xmp")).unwrap();
    fs::rename(&away, &raw).unwrap();
    h.send(Message::Refresh);
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
    h.send(Message::Refresh);
    let rows = h.app.recovering().rows();
    let stars = h.meta("P8020007.ORF").rating.stars();
    assert!(stars == 5 || rows.len() == 1, "shows {stars}, {rows:?}");
}

#[test]
fn a_pick_of_a_frame_that_was_replaced_unseen_rejects_nothing() {
    let mut h = bursting(Verdict::Suggest(1));
    replace(&h, "b.jpg", 200);
    h.key("a");
    h.flush_writes();
    let flags = ["a.jpg", "b.jpg", "c.jpg"].map(|n| on_disk(&h, n).flag);
    let rows = h.app.recovering().rows();
    assert_eq!(
        flags,
        [Flag::None; 3],
        "{rows:?} {:?}",
        h.app.notice_words()
    );
}

#[test]
fn a_quit_that_saves_a_photo_that_is_replaced_ends() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.send(Message::Closing);
    assert_eq!(h.app.quit(), Some(Quit::Saving));
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    h.flush_writes();
    h.tick_root();
    assert_eq!(h.exits, 1, "{:?} {:?}", h.app.quit(), h.app.dialog);
}

#[test]
fn rereads_of_new_photos_stop() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    let ahead = SystemTime::now() + Duration::from_secs(3600);
    let file = fs::File::options()
        .write(true)
        .open(h.path("b.jpg"))
        .unwrap();
    file.set_modified(ahead).unwrap();
    h.send(Message::Refresh);
    h.settle();
    fs::remove_file(h.path("a.jpg")).unwrap();
    fs::create_dir(h.path("a.jpg")).unwrap();
    h.send(Message::WindowFocused);
    let mut rounds = 0;
    while !h.settling.is_empty() && rounds < 50 {
        h.settle();
        rounds += 1;
    }
    assert!(rounds < 50);
}

#[test]
fn a_jpeg_that_a_raw_joined_unseen_stays_with_the_sidecar_of_that() {
    let (mut h, raw, away) = lone_jpeg();
    fs::rename(&away, &raw).unwrap();
    let settings = raw.with_extension("xmp");
    fs::write(&settings, "of the RAW").unwrap();
    h.send(Message::CellPressed(h.id("P8020007.JPG")));
    h.key("cmd+Backspace");
    h.key("Enter");
    let results = disk::trash(h.trash.remove(0));
    assert!(results[0].1.is_err());
    assert!(settings.exists() && raw.with_extension("JPG").exists());
}

/// How long the window takes to show `count` photos that another program wrote anew.
fn time_to_show_rewritten(count: usize) -> Duration {
    let dir = TempDir::new("replacing-many");
    let picture = dir.path().join("0.jpg");
    image::RgbImage::new(8, 8).save(&picture).unwrap();
    let mut bytes = fs::read(&picture).unwrap();
    let names: Vec<String> = (0..count).map(|at| format!("{at}.jpg")).collect();
    for name in &names[1..] {
        fs::write(dir.path().join(name), &bytes).unwrap();
    }
    let mut h = Harness::open(dir);
    h.key("cmd+a");
    let mut rewritten = || {
        bytes.push(0);
        for name in &names {
            fs::write(h.path(name), &bytes).unwrap();
        }
        h.rereads = Some(Vec::new());
        h.send(Message::WindowFocused);
        let answer = h.rereads.take().unwrap().remove(0);
        let start = std::time::Instant::now();
        let effects = h.app.update(answer);
        let took = start.elapsed();
        h.perform(effects);
        let shown = (h.app.library.shown().len(), h.app.selection.len());
        assert_eq!(shown, (count, count));
        took
    };
    rewritten().min(rewritten())
}

#[test]
fn a_folder_of_many_rewritten_photos_does_not_freeze_the_window() {
    // One pass for all takes about 8 times as long, one for each photo about 50 times. A busy
    // machine can slow down one try, but not all of them.
    let mut tries = Vec::new();
    let mut one_pass = || {
        let (few, many) = (time_to_show_rewritten(1000), time_to_show_rewritten(8000));
        tries.push((few, many));
        many < few * 20
    };
    let fast = (0..5).any(|_| one_pass());
    assert!(fast, "for 1000 and for 8000: {tries:?}");
}

#[test]
fn a_photo_that_moved_onto_a_selected_one_is_selected_in_its_place() {
    let (mut h, mut keys) = covered(false);
    h.rereads = Some(Vec::new());
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    assert_eq!(h.app.selection.focus(), Some(h.id("b.jpg")));
}

#[test]
fn a_photo_that_moved_onto_one_of_several_selected_ones_is_selected_with_the_others() {
    let (mut h, mut keys) = covered(false);
    h.key("cmd+a");
    h.rereads = Some(Vec::new());
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    assert_eq!(h.selected(), ["b.jpg", "c.jpg"]);
}

#[test]
fn a_slider_in_hand_is_for_the_photo_shown_and_not_for_one_that_moved_over_it() {
    let (mut h, mut keys) = covered(true);
    h.load();
    h.rereads = Some(Vec::new());
    h.send(Message::Slide(Knob::Exposure, 0.7));
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    h.send(Message::SlideReleased);
    h.flush_writes();
    let now = on_disk(&h, "home/b.jpg").edits.unwrap();
    assert_eq!(now.tone.params.exposure_ev, 0.0);
    assert_eq!(h.meta("b.jpg").edits.tone.params.exposure_ev, 0.0);
    let rows = h.app.recovering().rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].what, "Edits");
}

#[test]
fn an_export_asked_for_one_photo_does_not_export_another() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.send(Message::Action(Action::Export));
    assert!(matches!(h.app.dialog, Some(Dialog::Export(_))));
    replace(&h, "b.jpg", 200);
    h.send(Message::WindowFocused);
    assert!(h.app.dialog.is_some(), "it is about the other one");
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    assert_eq!(h.app.dialog, None);
}

#[test]
fn a_photo_replaced_while_the_bursts_are_shown_is_selected_in_the_grid_after_them() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.send(Message::CellPressed(h.id("b.jpg")));
    h.key("g");
    assert!(h.app.bursts_page());
    replace(&h, "b.jpg", 200);
    h.send(Message::WindowFocused);
    h.key("Escape");
    assert!(!h.app.bursts_page());
    assert_eq!(h.app.selection.focus(), Some(h.id("b.jpg")));
}

#[test]
fn rereads_of_a_folder_that_was_closed_are_not_waited_for() {
    let mut h = Harness::generated(&["a.jpg"]);
    let _ = h.app.update(Message::WindowFocused);
    h.send(Message::Refresh);
    h.settle();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("5");
    h.flush_writes();
    h.key("5");
    assert!(h.writes.is_empty(), "it has that already");
}

#[test]
fn the_side_panel_stays_as_it_was_when_the_open_photo_is_replaced() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellOpened(h.id("a.jpg")));
    h.load();
    h.send(Message::Expand(Section::Tone));
    let layout = h.app.viewer().unwrap().layout();
    assert_ne!(layout, PanelLayout::default());
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    let viewer = h.app.viewer().unwrap();
    assert_eq!((viewer.asset, viewer.layout()), (h.id("a.jpg"), layout));
}

#[test]
fn edits_that_change_nothing_do_not_keep_out_what_is_being_read() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellOpened(h.id("a.jpg")));
    h.load();
    elsewhere(&h, "a.jpg", 5);
    h.rereads = Some(Vec::new());
    h.send(Message::WindowFocused);
    h.send(Message::SlideReleased);
    h.answer_rereads();
    assert_eq!(h.meta("a.jpg").rating.stars(), 5);
}

#[test]
fn an_unsaved_rating_of_a_photo_that_an_album_photo_was_moved_over_is_asked_about() {
    let (mut h, mut keys) = covered(false);
    h.key("4");
    h.rereads = Some(Vec::new());
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    h.flush_writes();
    assert_eq!(on_disk(&h, "home/b.jpg").rating.stars(), 0);
    assert_eq!(h.meta("b.jpg").rating.stars(), 0);
    assert_eq!(h.app.recovering().rows().len(), 1);
}

#[test]
fn a_crop_in_progress_goes_on_when_another_photo_is_replaced() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.view("a.jpg");
    h.key("c");
    h.send(Message::Crop(CropEdit::Angle(3.0)));
    replace(&h, "b.jpg", 200);
    h.send(Message::WindowFocused);
    assert!(h.viewer().crop.is_some());
}

/// The rating 4 could not be written.
fn four_waits(h: &mut Harness) {
    fs::set_permissions(h.dir.path(), mode(0o500)).unwrap();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("4");
    h.flush_writes();
    fs::set_permissions(h.dir.path(), mode(0o700)).unwrap();
    assert!(h.app.saves().failure(h.id("a.jpg")).is_some());
}

#[test]
fn a_flag_given_while_a_rating_waits_does_not_put_that_over_a_newer_one() {
    let mut h = Harness::generated(&["a.jpg"]);
    four_waits(&mut h);
    elsewhere(&h, "a.jpg", 2);
    h.key("p");
    h.flush_writes();
    let rows = h.app.recovering().rows();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 2, "{rows:?}");
}

#[test]
fn a_rating_that_waited_does_not_hide_a_newer_one_in_the_old_sidecar() {
    let dir = TempDir::new("replacing-legacy");
    image::RgbImage::new(8, 8)
        .save(dir.path().join("a.jpg"))
        .unwrap();
    let old = |stars: u8| {
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="{stars}"/></rdf:RDF></x:xmpmeta>"#
        )
    };
    fs::write(dir.path().join("a.xmp"), old(1)).unwrap();
    let mut h = Harness::open(dir);
    assert_eq!(h.meta("a.jpg").rating.stars(), 1);
    four_waits(&mut h);
    fs::write(h.path("a.xmp"), old(2)).unwrap();
    let kept = h.app.saves().iter().count();
    assert_eq!(kept, 1);
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
    let rows = h.app.recovering().rows();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 2, "{rows:?}");
}

#[test]
fn a_rating_that_waited_is_not_written_over_a_newer_one_in_a_linked_sidecar() {
    let mut h = Harness::generated(&["a.jpg"]);
    fs::create_dir(h.path("side")).unwrap();
    elsewhere(&h, "a.jpg", 1);
    fs::rename(h.path("a.jpg.xmp"), h.path("side/s.xmp")).unwrap();
    std::os::unix::fs::symlink(h.path("side/s.xmp"), h.path("a.jpg.xmp")).unwrap();
    h.send(Message::Refresh);
    assert_eq!(h.meta("a.jpg").rating.stars(), 1);
    fs::set_permissions(h.path("side"), mode(0o500)).unwrap();
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("4");
    h.flush_writes();
    fs::set_permissions(h.path("side"), mode(0o700)).unwrap();
    assert!(h.app.saves().failure(h.id("a.jpg")).is_some());
    elsewhere(&h, "a.jpg", 2);
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 2);
    assert!(
        fs::symlink_metadata(h.path("a.jpg.xmp"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(h.app.recovering().rows().len(), 1);
}

#[test]
fn two_photos_that_became_one_pair_are_one_cell() {
    let dir = TempDir::new("replacing-two");
    let raw = dir.copy("P8020007.ORF");
    let jpeg = raw.with_extension("JPG");
    image::RgbImage::new(8, 8).save(&jpeg).unwrap();
    let own = dir.path().join("P8020007.JPG.xmp");
    fs::write(&own, NEWER_EDITS).unwrap();
    let mut h = Harness::open(dir);
    assert_eq!(h.names().len(), 2, "each has a sidecar of its own");
    h.key("cmd+a");
    fs::set_permissions(h.dir.path(), mode(0o500)).unwrap();
    h.key("4");
    h.flush_writes();
    fs::set_permissions(h.dir.path(), mode(0o700)).unwrap();
    fs::remove_file(&own).unwrap();
    image::RgbImage::new(16, 16).save(&jpeg).unwrap();
    let bytes = fs::read(&raw).unwrap();
    fs::write(&raw, [&bytes[..], &[0]].concat()).unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.names(), ["P8020007.ORF"]);
    assert_eq!(h.app.selection.len(), 1);
    assert_eq!(h.app.selection.focus(), Some(h.id("P8020007.ORF")));
    assert_eq!(h.meta("P8020007.ORF").rating.stars(), 0);
    assert!(h.app.saves().is_empty());
    assert_eq!(
        h.app.recovering().rows().len(),
        2,
        "both 4s are asked about"
    );
}

#[test]
fn a_raw_that_moves_beside_a_jpeg_of_the_album_does_not_show_that_twice() {
    let dir = TempDir::new("replacing-beside");
    let raw = dir.copy("P8020007.ORF");
    fs::create_dir(dir.path().join("trip")).unwrap();
    fs::create_dir(dir.path().join("home")).unwrap();
    fs::rename(&raw, dir.path().join("trip/P8020007.ORF")).unwrap();
    image::RgbImage::new(8, 8)
        .save(dir.path().join("home/P8020007.JPG"))
        .unwrap();
    let mut keys = Keys::new();
    let mut h = Harness::open(dir);
    album_of_everything(&mut h, "All");
    h.relocate(&mut keys);
    assert_eq!(h.names().len(), 2);
    h.send(Message::CellPressed(h.id("P8020007.JPG")));
    fs::set_permissions(h.path("home"), mode(0o500)).unwrap();
    h.key("4");
    h.flush_writes();
    fs::set_permissions(h.path("home"), mode(0o700)).unwrap();
    fs::rename(h.path("trip/P8020007.ORF"), h.path("home/P8020007.ORF")).unwrap();
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    let rows = h.app.recovering().rows();
    let files: Vec<usize> = (h.app.library.shown().iter())
        .map(|&id| h.app.library.asset(id).unwrap().files().count())
        .collect();
    assert_eq!(
        h.names(),
        ["P8020007.ORF"],
        "files in each {files:?}, {rows:?}"
    );
}

#[test]
fn the_count_of_rereads_ends_at_zero() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    for round in 0..40_u32 {
        let held = h.app.update(Message::WindowFocused);
        if round % 3 == 0 {
            replace(&h, "a.jpg", round as u8);
        }
        if round % 5 == 0 {
            h.send(Message::Refresh);
        }
        if round % 7 == 0 {
            h.send(Message::WindowFocused);
        }
        h.perform(held);
        h.tick_root();
        while !h.settling.is_empty() {
            h.settle();
        }
        assert_eq!(h.app.scan.rereads_due, 0, "round {round}");
    }
}

#[test]
fn a_rating_sent_again_without_its_edits_does_not_go_over_a_newer_one() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.view("a.jpg");
    fs::set_permissions(h.dir.path(), mode(0o500)).unwrap();
    h.send(Message::SetKnob(Knob::Exposure, 1.5));
    h.key("4");
    h.flush_writes();
    fs::set_permissions(h.dir.path(), mode(0o700)).unwrap();
    assert!(h.app.saves().failure(h.id("a.jpg")).is_some());
    let newer = NEWER_EDITS.replace("xmp:Rating=\"1\"", "xmp:Rating=\"0\"");
    fs::write(h.path("a.jpg.xmp"), newer).unwrap();
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    // The write is refused for its edits, and the rating is sent again on its own.
    h.flush_writes();
    assert_eq!(h.writes.len(), 1);
    // Another app rates the photo before that is written.
    let text = fs::read_to_string(h.path("a.jpg.xmp")).unwrap();
    fs::write(
        h.path("a.jpg.xmp"),
        text.replace("xmp:Rating=\"0\"", "xmp:Rating=\"2\""),
    )
    .unwrap();
    h.flush_writes();
    let rows = h.app.recovering().rows();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 2, "{rows:?}");
}

#[test]
fn retry_does_not_open_the_dialog_again_before_the_journal_answered() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    journal_fails(&mut h, true);
    h.key("5");
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    assert!(h.app.saves().is_empty());
    h.send(Message::Closing);
    assert_eq!(h.app.quit(), Some(Quit::Asking));
    assert_eq!(h.app.dialog, Some(Dialog::Unsaved));
    journal_fails(&mut h, false);
    let effects = h.app.update(Message::Action(Action::Confirm));
    let between = (h.app.quit(), h.app.dialog.clone());
    h.perform(effects);
    assert_eq!(h.exits, 1);
    assert_eq!(between, (Some(Quit::Saving), None));
}

/// Whether the journal can be written, as on a full disk.
fn journal_fails(h: &mut Harness, fails: bool) {
    let blocker = h.data.path().join("recovery.new");
    h.fails = fails;
    if fails {
        fs::create_dir(blocker).unwrap();
    } else {
        fs::remove_dir(blocker).unwrap();
    }
}

fn mode(mode: u32) -> fs::Permissions {
    std::os::unix::fs::PermissionsExt::from_mode(mode)
}

#[test]
fn a_new_rating_while_an_older_one_waits_is_the_last_word() {
    let mut h = Harness::generated(&["a.jpg"]);
    four_waits(&mut h);
    elsewhere(&h, "a.jpg", 2);
    h.key("5");
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
    assert!(h.app.recovering().rows().is_empty());
}

/// What the move to the Trash is given for the photo `name`.
fn doomed(h: &mut Harness, name: &str) -> Doomed {
    h.send(Message::CellPressed(h.id(name)));
    h.key("cmd+Backspace");
    h.key("Enter");
    h.trash.remove(0).remove(0)
}

#[test]
fn a_photo_that_was_rewritten_or_that_moved_can_go_to_the_trash() {
    let mut keys = Keys::new();
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    album_of_everything(&mut h, "All");
    h.relocate(&mut keys);
    replace(&h, "a.jpg", 200);
    fs::rename(h.path("b.jpg"), h.path("moved.jpg")).unwrap();
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    for name in ["a.jpg", "moved.jpg", "c.jpg"] {
        let photo = doomed(&mut h, name);
        assert!(disk::can_trash(&photo), "{name}");
        h.send(Message::Trashed(vec![(photo.id, Ok(()))]));
    }
}

#[test]
fn an_unsaved_rating_of_a_photo_out_of_sight_is_asked_about_when_an_album_photo_covers_that() {
    let (mut h, mut keys) = covered(false);
    let home = h.path("home");
    fs::rename(h.path("home/b.jpg"), h.path("trip/a.jpg")).unwrap();
    image::RgbImage::new(9, 9)
        .save(h.path("home/b.jpg"))
        .unwrap();
    h.send(Message::Refresh);
    h.send(Message::CellPressed(h.id("b.jpg")));
    fs::set_permissions(&home, mode(0o500)).unwrap();
    h.key("4");
    h.flush_writes();
    fs::set_permissions(&home, mode(0o700)).unwrap();
    let album = h.app.config.organization.albums[0].id;
    h.send(Message::SelectSource(ActiveSource::Album(album)));
    h.relocate(&mut keys);
    assert_eq!(h.names(), ["a.jpg"]);
    fs::rename(h.path("trip/a.jpg"), h.path("home/b.jpg")).unwrap();
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    h.flush_writes();
    assert_eq!(h.names(), ["b.jpg"]);
    assert_eq!(on_disk(&h, "home/b.jpg").rating.stars(), 0);
    assert_eq!(h.app.recovering().rows().len(), 1);
}

#[test]
fn a_keyword_sheet_about_a_photo_that_was_replaced_closes() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("cmd+shift+k");
    assert!(h.app.keyword_sheet().is_some());
    replace(&h, "b.jpg", 200);
    h.send(Message::WindowFocused);
    assert!(h.app.keyword_sheet().is_some(), "it is about the other one");
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    assert_eq!(h.app.dialog, None);
}

#[test]
fn a_paste_onto_a_photo_that_was_replaced_since_is_not_waiting_to_be_undone() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.view("b.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 1.5));
    h.key("Escape");
    h.key("cmd+shift+c");
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("cmd+shift+v");
    assert_eq!(h.meta("a.jpg").edits.tone.params.exposure_ev, 1.5);
    h.flush_writes();
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    h.key("cmd+z");
    assert_eq!(h.app.notice_words(), Some("Nothing to undo"));
}

#[test]
fn a_flag_given_now_is_saved_while_the_older_rating_beside_it_is_asked_about() {
    let mut h = Harness::generated(&["a.jpg"]);
    four_waits(&mut h);
    elsewhere(&h, "a.jpg", 2);
    h.key("p");
    h.flush_writes();
    h.flush_writes();
    let now = on_disk(&h, "a.jpg");
    assert_eq!((now.rating.stars(), now.flag), (2, Flag::Picked));
    assert_eq!(h.meta("a.jpg").rating.stars(), 2);
    let rows = h.app.recovering().rows();
    let asked: Vec<&str> = rows.iter().map(|row| row.what.as_str()).collect();
    assert_eq!(asked, ["Rating"]);
    assert!(h.app.saves().is_empty());
}

#[test]
fn the_same_rating_given_again_while_it_waits_is_the_last_word() {
    let mut h = Harness::generated(&["a.jpg"]);
    four_waits(&mut h);
    elsewhere(&h, "a.jpg", 2);
    h.key("4");
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    assert!(h.app.recovering().rows().is_empty());
}

/// Of a 4 and what was decided right after, the 4 was saved, by a clock that is ahead, and the
/// write of the rest failed.
fn four_landed_late(next: &str) -> Harness {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::CellPressed(h.id("a.jpg")));
    h.key("4");
    h.key(next);
    h.land_first();
    let side = h.path("a.jpg.xmp");
    let side = fs::File::options().write(true).open(side).unwrap();
    side.set_modified(SystemTime::now() + Duration::from_secs(30))
        .unwrap();
    fs::set_permissions(h.dir.path(), mode(0o500)).unwrap();
    h.flush_writes();
    fs::set_permissions(h.dir.path(), mode(0o700)).unwrap();
    assert!(h.app.saves().failure(h.id("a.jpg")).is_some());
    h
}

#[test]
fn an_own_rating_that_landed_late_raises_no_question_about_the_next_one() {
    for flag in [false, true] {
        let mut h = four_landed_late("5");
        if flag {
            h.key("p");
        } else {
            h.send(Message::RetryWrites(h.retries.last().unwrap().0));
        }
        h.flush_writes();
        assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 5);
        assert!(h.app.recovering().rows().is_empty());
    }
}

#[test]
fn a_rating_that_was_saved_does_not_come_back_after_another_app_took_it_away() {
    let mut h = four_landed_late("p");
    elsewhere(&h, "a.jpg", 0);
    h.send(Message::RetryWrites(h.retries.last().unwrap().0));
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
    assert_eq!(h.app.recovering().rows().len(), 1);
}

#[test]
fn a_rating_that_was_saved_does_not_come_back_at_the_next_start_either() {
    let h = four_landed_late("p");
    elsewhere(&h, "a.jpg", 0);
    let mut h = h.crash();
    h.flush_writes();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 0);
    assert_eq!(h.app.recovering().rows().len(), 1);
}

#[test]
fn a_retry_that_landed_late_does_not_come_back_with_a_flag_given_after_it() {
    let mut h = Harness::generated(&["a.jpg"]);
    four_waits(&mut h);
    h.send(Message::RetryWrites(h.retries.last().unwrap().0));
    h.key("p");
    h.land_first();
    assert_eq!(on_disk(&h, "a.jpg").rating.stars(), 4);
    elsewhere(&h, "a.jpg", 0);
    // The next flag takes the place of the first one, which the writer still held back.
    h.writes.clear();
    h.key("x");
    h.flush_writes();
    h.flush_writes();
    let now = on_disk(&h, "a.jpg");
    assert_eq!((now.rating.stars(), now.flag), (0, Flag::Rejected));
    let rows = h.app.recovering().rows();
    let asked: Vec<&str> = rows.iter().map(|row| row.what.as_str()).collect();
    assert_eq!(asked, ["Rating"]);
}

/// A RAW of `trip` and the open JPEG of its name in `home`, with `others` beside that. All are
/// of the open album.
fn apart(others: &[&str]) -> (Harness, Keys) {
    let dir = TempDir::new("replacing-apart");
    let raw = dir.copy("P8020007.ORF");
    for folder in ["trip", "home"] {
        fs::create_dir(dir.path().join(folder)).unwrap();
    }
    fs::rename(&raw, dir.path().join("trip/P8020007.ORF")).unwrap();
    let picture = image::RgbImage::from_pixel(64, 64, image::Rgb([120, 90, 60]));
    let jpeg = dir.path().join("home/P8020007.JPG");
    picture.save(jpeg).unwrap();
    for name in others {
        let path = dir.path().join("home").join(name);
        image::RgbImage::new(8, 8).save(path).unwrap();
    }
    let mut keys = Keys::new();
    let mut h = Harness::open(dir);
    album_of_everything(&mut h, "All");
    h.relocate(&mut keys);
    h.view("P8020007.JPG");
    (h, keys)
}

fn join(h: &mut Harness, keys: &mut Keys) {
    let (from, to) = (h.path("trip/P8020007.ORF"), h.path("home/P8020007.ORF"));
    fs::rename(from, to).unwrap();
    h.send(Message::WindowFocused);
    h.relocate(keys);
    h.flush_writes();
}

#[test]
fn a_jpeg_that_a_raw_joins_stays_open_and_selected_as_the_pair() {
    for (album_first, open) in [(false, true), (true, true), (true, false)] {
        let (mut h, mut keys) = apart(&["A.JPG", "Z.JPG"]);
        if album_first {
            h.rereads = Some(Vec::new());
        }
        if !open {
            h.key("Escape");
            h.click(1, Mods::NONE);
            h.click(3, Mods::COMMAND);
            assert_eq!(h.selected(), ["P8020007.JPG", "Z.JPG"]);
        }
        join(&mut h, &mut keys);
        assert_eq!(h.names(), ["A.JPG", "P8020007.ORF", "Z.JPG"]);
        if open {
            assert_eq!(h.viewing().as_deref(), Some("P8020007.ORF"));
        } else {
            assert_eq!(h.selected(), ["P8020007.ORF", "Z.JPG"]);
        }
    }
}

#[test]
fn a_slider_or_crop_in_hand_of_a_jpeg_that_a_raw_joins_is_asked_about() {
    for crop in [false, true] {
        let (mut h, mut keys) = apart(&[]);
        if crop {
            h.key("c");
            h.send(Message::Crop(CropEdit::Angle(3.0)));
        } else {
            h.send(Message::Slide(Knob::Exposure, 0.7));
        }
        join(&mut h, &mut keys);
        assert_eq!(h.names(), ["P8020007.ORF"]);
        let rows = h.app.recovering().rows();
        assert_eq!(rows.len(), 1, "crop {crop}: {rows:?}");
        assert_eq!(rows[0].what, "Edits");
        let unused = h.path("home/P8020007.JPG.xmp");
        assert!(!unused.exists(), "the pair has its sidecar beside the RAW");
    }
}

#[test]
fn an_album_photo_whose_folder_is_a_link_by_now_can_go_to_the_trash() {
    let (mut h, mut keys) = apart(&[]);
    h.key("Escape");
    fs::rename(h.path("home"), h.path("big")).unwrap();
    std::os::unix::fs::symlink(h.path("big"), h.path("home")).unwrap();
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    let doomed = doomed(&mut h, "P8020007.JPG");
    assert!(disk::can_trash(&doomed));
}

#[test]
fn a_changed_missing_or_split_pair_stays_whole_and_refreshes() {
    for change in ["changed", "missing", "split"] {
        let dir = TempDir::new(change);
        let raw = dir.path().join("a.dng");
        let jpeg = dir.path().join("a.jpg");
        let stem = dir.path().join("a.xmp");
        fs::write(&raw, dng::with_preview(dng::Photometric::Linear, 1)).unwrap();
        image::RgbImage::new(8, 8).save(&jpeg).unwrap();
        let asset = crate::testing::asset_at(&raw);
        xmp::write(
            &asset,
            &SidecarChange {
                rating: Rating::new(4),
                ..Default::default()
            },
        )
        .unwrap();
        let mut h = Harness::open(dir);
        let photo = doomed(&mut h, "a.dng");
        assert!(disk::can_trash(&photo));
        match change {
            "changed" => image::RgbImage::new(64, 48).save(&jpeg).unwrap(),
            "missing" => fs::rename(&jpeg, h.path("away.jpg")).unwrap(),
            "split" => fs::copy(&stem, h.path("a.jpg.xmp")).map(drop).unwrap(),
            _ => unreachable!(),
        }
        let snapshot = || {
            fs::read_dir(raw.parent().unwrap())
                .unwrap()
                .map(|entry| {
                    let path = entry.unwrap().path();
                    let data = fs::read(&path).unwrap();
                    (path, data)
                })
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let before = snapshot();
        let results = disk::trash(vec![photo]);
        assert!(results[0].1.as_ref().unwrap_err().rescan, "{change}");
        h.send(Message::Trashed(results));
        assert_eq!(snapshot(), before, "{change}");
        assert_eq!(h.names().len(), if change == "changed" { 1 } else { 2 });
    }
}

#[test]
fn a_link_to_the_same_folder_does_not_block_a_move() {
    let mut h = Harness::generated(&["a.jpg"]);
    let photo = doomed(&mut h, "a.jpg");
    let dir = TempDir::new("link");
    let moved = dir.path().join("moved");
    let folder = h.dir.path().to_path_buf();
    fs::rename(&folder, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &folder).unwrap();
    assert!(disk::can_trash(&photo));
}

#[test]
fn trash_refuses_a_replacement_with_the_same_size_and_modification_time() {
    let mut h = Harness::generated(&["a.jpg"]);
    let path = h.path("a.jpg");
    let saved = doomed(&mut h, "a.jpg");
    let original = fs::read(&path).unwrap();
    let next = h.path("replacement.jpg");
    let decoded = image::load_from_memory(&original).unwrap().to_rgb8();
    let mut changed = decoded.clone();
    for pixel in changed.pixels_mut() {
        for c in &mut pixel.0 {
            *c = 255 - *c;
        }
    }
    changed.save(&next).unwrap();
    let mut bytes = fs::read(&next).unwrap();
    assert!(
        bytes.len() <= original.len(),
        "replacement too large {} {}",
        bytes.len(),
        original.len()
    );
    bytes.resize(original.len(), 0);
    fs::write(&next, bytes).unwrap();
    fs::File::open(&next)
        .unwrap()
        .set_modified(saved.file.modified)
        .unwrap();
    fs::rename(&next, &path).unwrap();
    assert_ne!(image::open(&path).unwrap().to_rgb8(), decoded);
    assert!(
        !disk::can_trash(&saved),
        "preflight allowed a different photo"
    );
}

#[test]
fn undo_skips_a_replacement_with_the_same_rating_as_the_original() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("cmd+a");
    h.key("4");
    h.flush_writes();
    replace(&h, "a.jpg", 200);
    elsewhere(&h, "a.jpg", 4);
    let sidecar = h.path("a.jpg.xmp");
    let before = fs::read(&sidecar).unwrap();
    h.send(Message::WindowFocused);
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(fs::read(&sidecar).unwrap(), before);
    assert_eq!(on_disk(&h, "b.jpg").rating, Rating::UNRATED);
}

#[test]
fn undoing_a_keyword_batch_leaves_a_replacement_with_the_same_keyword_alone() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("cmd+a");
    let word = KeywordPath::parse("Places > Home").unwrap();
    h.send(Message::Keyword(KeywordEdit::Add(word.clone())));
    h.flush_writes();
    replace(&h, "a.jpg", 200);
    let sidecar = h.path("a.jpg.xmp");
    let asset = crema_library::asset_of(&h.path("a.jpg")).unwrap().unwrap();
    let mut change = SidecarChange::default();
    change.keywords.add.insert(word);
    xmp::write(&asset, &change).unwrap();
    let before = fs::read(&sidecar).unwrap();
    h.send(Message::WindowFocused);
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(fs::read(&sidecar).unwrap(), before);
    assert!(on_disk(&h, "b.jpg").keywords.is_empty());
}

#[test]
fn sorting_by_file_size_tracks_a_replacement_and_keeps_the_focused_photo() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.click(1, Mods::NONE);
    h.send(Message::Sort(SortChoice(SortKey::FileSize)));
    assert_eq!(h.names(), ["a.jpg", "b.jpg", "c.jpg"]);
    replace(&h, "a.jpg", 200);
    h.send(Message::WindowFocused);
    assert!(h.meta("a.jpg").size > h.meta("b.jpg").size);
    assert_eq!(h.names(), ["b.jpg", "c.jpg", "a.jpg"]);
    assert_eq!(h.focused().as_deref(), Some("b.jpg"));
    h.key("shift+o");
    assert_eq!(h.names(), ["a.jpg", "b.jpg", "c.jpg"]);
    assert_eq!(h.selected(), ["b.jpg"]);
    let saved = &h.saved.last().unwrap().last_query;
    assert_eq!(
        (saved.sort, saved.dir),
        (SortKey::FileSize, Direction::Descending)
    );
    assert!(!h.path("b.jpg.xmp").exists());
}

#[test]
fn redo_never_writes_a_rating_to_a_replacement_with_the_same_name() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("cmd+a");
    h.key("4");
    h.key("cmd+z");
    h.flush_writes();
    replace(&h, "a.jpg", 200);
    elsewhere(&h, "a.jpg", 0);
    let sidecar = h.path("a.jpg.xmp");
    let before = fs::read(&sidecar).unwrap();
    h.send(Message::WindowFocused);
    h.key("cmd+y");
    h.flush_writes();
    assert_eq!(fs::read(&sidecar).unwrap(), before);
    assert_eq!(on_disk(&h, "b.jpg").rating.stars(), 4);
}
