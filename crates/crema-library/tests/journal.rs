//! The recovery journal on a real disk, and what it makes of real sidecars.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crema_core::{EditParams, Flag, KeywordPath, Rating};
use crema_io::xmp::{self, KeywordChange, SidecarChange};
use crema_library::{Journal, Kept, Note, OpenedJournal, Verdict, check_kept};

mod common;
use common::TempDir;

fn rate(stars: u8) -> SidecarChange {
    SidecarChange {
        rating: Rating::new(stars),
        ..SidecarChange::default()
    }
}

fn flag(flag: Flag) -> SidecarChange {
    SidecarChange {
        flag: Some(flag),
        ..SidecarChange::default()
    }
}

fn expose(ev: f32) -> SidecarChange {
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = ev;
    SidecarChange {
        edits: Some(edits),
        ..SidecarChange::default()
    }
}

fn unedited() -> SidecarChange {
    SidecarChange {
        edits: Some(EditParams::default()),
        ..SidecarChange::default()
    }
}

fn keyword(add: &str, remove: &str) -> SidecarChange {
    let set = |text: &str| {
        (!text.is_empty())
            .then(|| KeywordPath::parse(text).unwrap())
            .into_iter()
            .collect()
    };
    SidecarChange {
        keywords: KeywordChange {
            add: set(add),
            remove: set(remove),
        },
        ..SidecarChange::default()
    }
}

fn photo(dir: &TempDir, name: &str) -> PathBuf {
    let path = dir.path().join(name);
    image::RgbImage::new(4, 4).save(&path).unwrap();
    path
}

fn modified(photo: &Path) -> SystemTime {
    fs::metadata(photo).unwrap().modified().unwrap()
}

fn kept(photo: &Path, was: SidecarChange, change: SidecarChange) -> Kept {
    let time = fs::metadata(photo).map_or(SystemTime::UNIX_EPOCH, |m| m.modified().unwrap());
    Kept::new(photo.to_path_buf(), time, vec![was], change)
}

fn keep(photo: &Path, was: SidecarChange, change: SidecarChange) -> Note {
    Note::Keep(Box::new(kept(photo, was, change)))
}

/// The photos and changes a new session finds.
fn left(dir: &TempDir) -> Vec<(PathBuf, SidecarChange)> {
    let opened = Journal::open(dir.path()).unwrap();
    assert_eq!(opened.aside, None);
    opened
        .found
        .into_iter()
        .map(|kept| (kept.photo, kept.change))
        .collect()
}

fn asides(dir: &TempDir) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("unread"))
        .collect();
    found.sort();
    found
}

fn log(dir: &TempDir) -> PathBuf {
    dir.path().join("recovery.log")
}

fn write(photo: &Path, change: &SidecarChange) {
    let asset = crema_library::asset_of(photo).unwrap().unwrap();
    xmp::write(&asset, change).unwrap();
}

fn verdict(kept: Kept) -> Verdict {
    let mut checked = check_kept(&[kept]);
    assert_eq!(checked.len(), 1);
    checked.remove(0).1
}

#[test]
fn what_was_not_saved_is_found_by_the_next_session_newest_value_first_place() {
    let dir = TempDir::new("journal-found");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    let (a, b) = (Path::new("/p/a.jpg"), Path::new("/p/b.jpg"));
    journal
        .note(vec![keep(a, rate(0), rate(3)), keep(b, rate(0), rate(5))])
        .unwrap();
    journal.note(vec![keep(a, rate(3), rate(4))]).unwrap();
    journal.note(vec![Note::Saved(b.to_path_buf())]).unwrap();
    drop(journal);
    assert_eq!(left(&dir), [(a.to_path_buf(), rate(4))]);
    assert_eq!(left(&dir).len(), 1, "looking does not use it up");
}

#[test]
fn every_kind_of_change_comes_back_as_it_was() {
    let dir = TempDir::new("journal-kinds");
    let mut edits = expose(0.7);
    edits.rating = Rating::new(2);
    edits.flag = Some(Flag::Rejected);
    edits.keywords = keyword("Animals > Dog", "Old").keywords;
    let odd = {
        use std::os::unix::ffi::OsStrExt;
        Path::new(std::ffi::OsStr::from_bytes(b"/p/caf\xe9 \"x\"\n.jpg"))
    };
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    journal
        .note(vec![keep(odd, unedited(), edits.clone())])
        .unwrap();
    drop(journal);
    assert_eq!(left(&dir), [(odd.to_path_buf(), edits)]);
}

#[test]
fn a_journal_with_nothing_unsaved_takes_no_more_room_than_a_new_one() {
    let dir = TempDir::new("journal-empty");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    let empty = fs::metadata(log(&dir)).unwrap().len();
    for stars in 0..5 {
        let a = Path::new("/p/a.jpg");
        journal
            .note(vec![keep(a, rate(stars), rate(stars + 1))])
            .unwrap();
        assert!(fs::metadata(log(&dir)).unwrap().len() > empty);
        journal.note(vec![Note::Saved(a.to_path_buf())]).unwrap();
        assert_eq!(fs::metadata(log(&dir)).unwrap().len(), empty);
    }
    drop(journal);
    assert_eq!(left(&dir), []);
}

#[test]
fn a_change_made_now_does_not_replace_one_found_for_the_same_photo() {
    let dir = TempDir::new("journal-apart");
    let a = Path::new("/p/a.jpg");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    journal.note(vec![keep(a, rate(0), rate(3))]).unwrap();
    drop(journal);

    let OpenedJournal {
        mut journal, found, ..
    } = Journal::open(dir.path()).unwrap();
    journal
        .note(vec![keep(a, flag(Flag::None), flag(Flag::Picked))])
        .unwrap();
    drop(journal);
    let both = [
        (a.to_path_buf(), rate(3)),
        (a.to_path_buf(), flag(Flag::Picked)),
    ];
    assert_eq!(left(&dir), both);

    let mut journal = Journal::open(dir.path()).unwrap().journal;
    journal.note(vec![Note::Saved(a.to_path_buf())]).unwrap();
    journal.note(vec![Note::Settled(found[0].id)]).unwrap();
    drop(journal);
    assert_eq!(left(&dir), both[1..], "only the settled one is gone");
}

#[test]
fn a_second_crema_is_refused_while_the_first_has_the_journal() {
    let dir = TempDir::new("journal-lock");
    let first = Journal::open(dir.path()).unwrap();
    let refused = Journal::open(dir.path()).err().unwrap();
    assert!(refused.to_string().contains("another Crema"), "{refused}");
    drop(first);
    Journal::open(dir.path()).unwrap();
}

#[test]
fn a_journal_cut_anywhere_gives_back_its_whole_records_and_is_kept_when_it_had_more() {
    let dir = TempDir::new("journal-cut");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    let mut ends = vec![fs::metadata(log(&dir)).unwrap().len() as usize];
    for name in ["/p/a.jpg", "/p/b.jpg", "/p/c.jpg"] {
        journal
            .note(vec![keep(Path::new(name), rate(0), rate(3))])
            .unwrap();
        ends.push(fs::metadata(log(&dir)).unwrap().len() as usize);
    }
    drop(journal);
    let whole = fs::read(log(&dir)).unwrap();
    for cut in 0..=whole.len() {
        let dir = TempDir::new("journal-cut-one");
        fs::write(log(&dir), &whole[..cut]).unwrap();
        let opened = Journal::open(dir.path()).unwrap();
        let held = ends.iter().filter(|&&end| end <= cut).count();
        assert_eq!(opened.found.len(), held.saturating_sub(1), "cut at {cut}");
        let clean = cut == 0 || ends.contains(&cut);
        assert_eq!(opened.aside.is_none(), clean, "cut at {cut}");
        if let Some(aside) = opened.aside {
            assert_eq!(fs::read(aside).unwrap(), &whole[..cut]);
        }
    }
}

#[test]
fn a_damaged_byte_never_changes_what_is_recovered_and_the_file_is_kept() {
    let dir = TempDir::new("journal-damage");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    let names = ["/p/a.jpg", "/p/b.jpg", "/p/c.jpg"];
    for name in names {
        journal
            .note(vec![keep(Path::new(name), rate(0), rate(3))])
            .unwrap();
    }
    drop(journal);
    let whole = fs::read(log(&dir)).unwrap();
    for at in 0..whole.len() {
        let mut bytes = whole.clone();
        bytes[at] ^= 0x41;
        let dir = TempDir::new("journal-damage-one");
        fs::write(log(&dir), &bytes).unwrap();
        let opened = Journal::open(dir.path()).unwrap();
        assert!(opened.found.len() < 3, "byte {at}");
        for (kept, name) in opened.found.iter().zip(names) {
            assert_eq!(kept.photo, Path::new(name));
            assert_eq!(kept.change, rate(3));
        }
        assert_eq!(fs::read(opened.aside.unwrap()).unwrap(), bytes);
    }
}

#[test]
fn the_journal_of_another_version_is_kept_under_a_name_of_its_own_each_time() {
    let dir = TempDir::new("journal-newer");
    for (n, text) in ["crema recovery 2 and more", "something else"]
        .iter()
        .enumerate()
    {
        fs::write(log(&dir), text).unwrap();
        let opened = Journal::open(dir.path()).unwrap();
        assert!(opened.found.is_empty());
        assert_eq!(fs::read_to_string(opened.aside.unwrap()).unwrap(), *text);
        assert_eq!(asides(&dir).len(), n + 1, "none replaced another");
    }
    assert_eq!(left(&dir), []);
}

/// One record as the journal frames it.
fn framed(text: &str) -> Vec<u8> {
    let mut record = vec![b'K'];
    record.extend(text.as_bytes());
    let mut bytes = b"crema recovery 1".to_vec();
    bytes.extend((record.len() as u32).to_le_bytes());
    bytes.extend(&blake3::hash(&record).as_bytes()[..4]);
    bytes.extend(record);
    bytes
}

#[test]
fn edits_with_a_part_this_version_does_not_know_are_not_written_without_it() {
    let known = "id = 1\nphoto = \"/p/a.jpg\"\nmodified = 5\nwas = []\n[change.edits.tone]\nenabled = true\n";
    let dir = TempDir::new("journal-known");
    fs::write(log(&dir), framed(known)).unwrap();
    assert_eq!(left(&dir).len(), 1);
    for more in [
        "[change.edits.halation]\nenabled = true\n",
        "[change.edits.tone.params]\nglow = 0.5\n",
        "[change.location]\nplace = \"home\"\n",
    ] {
        let dir = TempDir::new("journal-unknown");
        fs::write(log(&dir), framed(&format!("{known}{more}"))).unwrap();
        let opened = Journal::open(dir.path()).unwrap();
        assert!(opened.found.is_empty(), "{more}");
        assert!(opened.aside.is_some(), "{more}");
    }
}

#[test]
fn a_long_session_on_one_photo_does_not_grow_the_journal_without_end() {
    let dir = TempDir::new("journal-long");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    let waiting = Path::new("/p/waiting.jpg");
    journal.note(vec![keep(waiting, rate(0), rate(1))]).unwrap();
    let path = PathBuf::from(format!("/p/{}.jpg", "a".repeat(4000)));
    for step in 0..4000 {
        let (was, now) = (expose(step as f32), expose(step as f32 + 1.0));
        journal.note(vec![keep(&path, was, now)]).unwrap();
    }
    let size = fs::metadata(log(&dir)).unwrap().len();
    assert!(size < 9 << 20, "{size} bytes");
    drop(journal);
    let opened = Journal::open(dir.path()).unwrap();
    assert_eq!(opened.found.len(), 2);
    assert_eq!(opened.found[0].change, rate(1));
    assert_eq!(opened.found[1].change, expose(4000.0));
}

#[test]
fn what_a_full_or_lost_disk_refused_is_written_once_it_can_be() {
    let dir = TempDir::new("journal-behind");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    let (a, b) = (Path::new("/p/a.jpg"), Path::new("/p/b.jpg"));
    let big = PathBuf::from(format!("/p/{}", "x".repeat(17 << 20)));
    assert!(
        journal
            .note(vec![
                keep(a, rate(0), rate(3)),
                keep(&big, rate(0), rate(1))
            ])
            .is_err(),
        "one record is more than the journal takes"
    );
    assert!(journal.note(vec![keep(b, rate(0), rate(4))]).is_err());
    journal.note(vec![Note::Saved(big)]).unwrap();
    drop(journal);
    assert_eq!(
        left(&dir),
        [(a.to_path_buf(), rate(3)), (b.to_path_buf(), rate(4))]
    );
}

#[test]
fn a_change_is_ready_while_its_sidecar_holds_what_crema_last_knew() {
    let dir = TempDir::new("check-ready");
    let a = photo(&dir, "a.png");
    let never = kept(&a, unedited(), expose(1.0));
    let Verdict::Ready(now) = verdict(never) else {
        panic!("no sidecar yet");
    };
    assert_eq!(now.asset.primary().path(), a);
    assert_eq!(now.sidecar_mtime, None);

    write(&a, &rate(2));
    assert!(matches!(
        verdict(kept(&a, rate(2), rate(5))),
        Verdict::Ready(_)
    ));
    assert!(
        matches!(
            verdict(kept(&a, unedited(), expose(1.0))),
            Verdict::Ready(_)
        ),
        "a rating given elsewhere does not stand in the way of edits"
    );
}

#[test]
fn a_value_crema_was_writing_when_it_stopped_does_not_stand_in_the_way() {
    let dir = TempDir::new("check-between");
    let a = photo(&dir, "a.png");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    journal
        .note(vec![keep(&a, unedited(), expose(1.0))])
        .unwrap();
    journal
        .note(vec![keep(&a, expose(1.0), expose(2.0))])
        .unwrap();
    drop(journal);
    let found = Journal::open(dir.path()).unwrap().found.remove(0);
    for on_disk in [unedited(), expose(1.0)] {
        write(&a, &on_disk);
        assert!(matches!(verdict(found.clone()), Verdict::Ready(_)));
    }
    write(&a, &expose(2.0));
    assert_eq!(verdict(found.clone()), Verdict::Saved);
    write(&a, &expose(3.0));
    assert!(matches!(verdict(found), Verdict::Changed(_)));
}

#[test]
fn a_change_made_elsewhere_since_is_never_written_over_unasked() {
    let dir = TempDir::new("check-changed");
    let a = photo(&dir, "a.png");
    write(&a, &rate(1));
    let Verdict::Changed(now) = verdict(kept(&a, rate(2), rate(5))) else {
        panic!("someone else rated it");
    };
    assert_eq!(now.sidecar.rating, Rating::new(1).unwrap());
    assert!(now.sidecar_mtime.is_some());
    write(&a, &flag(Flag::Rejected));
    assert!(matches!(
        verdict(kept(&a, flag(Flag::None), flag(Flag::Picked))),
        Verdict::Changed(_)
    ));
}

#[test]
fn keywords_merge_with_what_another_app_wrote() {
    let dir = TempDir::new("check-keywords");
    let a = photo(&dir, "a.png");
    write(&a, &keyword("Beach", ""));
    let add = kept(&a, SidecarChange::default(), keyword("Dog", ""));
    assert!(matches!(verdict(add.clone()), Verdict::Ready(_)));
    write(&a, &keyword("Dog", ""));
    assert_eq!(verdict(add), Verdict::Saved);
    let remove = kept(&a, SidecarChange::default(), keyword("", "Cat"));
    assert_eq!(verdict(remove), Verdict::Saved);
}

#[test]
fn another_photo_under_the_same_name_is_not_given_the_change() {
    let dir = TempDir::new("check-reused");
    let a = photo(&dir, "IMG_0001.png");
    let kept = kept(&a, unedited(), expose(1.0));
    assert!(matches!(verdict(kept.clone()), Verdict::Ready(_)));
    fs::File::options()
        .write(true)
        .open(&a)
        .unwrap()
        .set_modified(modified(&a) + Duration::from_secs(60))
        .unwrap();
    assert!(matches!(verdict(kept), Verdict::Changed(_)));
}

#[test]
fn a_photo_or_folder_that_is_away_makes_its_change_wait() {
    let dir = TempDir::new("check-away");
    let sub = dir.path().join("card");
    fs::create_dir(&sub).unwrap();
    let a = photo(&dir, "card/a.png");
    let b = photo(&dir, "card/b.png");
    let both = [kept(&a, rate(0), rate(5)), kept(&b, rate(0), rate(5))];
    let away = dir.path().join("elsewhere");
    fs::rename(&sub, &away).unwrap();
    for (_, verdict) in check_kept(&both) {
        assert_eq!(verdict, Verdict::Waiting("its folder is not there".into()));
    }
    fs::create_dir(&sub).unwrap();
    for (_, verdict) in check_kept(&both) {
        assert_eq!(verdict, Verdict::Waiting("it is not in its folder".into()));
    }
    fs::remove_dir(&sub).unwrap();
    fs::rename(&away, &sub).unwrap();
    for (_, verdict) in check_kept(&both) {
        assert!(matches!(verdict, Verdict::Ready(_)));
    }
}

#[test]
fn edits_a_newer_crema_or_damage_locked_make_the_change_wait_but_not_a_rating() {
    let dir = TempDir::new("check-locked");
    let a = photo(&dir, "a.png");
    write(&a, &expose(1.0));
    let sidecar = dir.path().join("a.png.xmp");
    let text = fs::read_to_string(&sidecar).unwrap();
    assert!(text.contains("crema:Version=\"3\""), "{text}");
    fs::write(
        &sidecar,
        text.replace("crema:Version=\"3\"", "crema:Version=\"99\""),
    )
    .unwrap();
    let Verdict::Waiting(why) = verdict(kept(&a, expose(1.0), expose(2.0))) else {
        panic!("a newer Crema wrote these edits");
    };
    assert!(why.contains("newer"), "{why}");
    assert!(matches!(
        verdict(kept(&a, rate(0), rate(5))),
        Verdict::Ready(_)
    ));
    fs::write(&sidecar, "<not xmp").unwrap();
    assert!(matches!(
        verdict(kept(&a, rate(0), rate(5))),
        Verdict::Waiting(_)
    ));
}

#[test]
fn a_pair_is_found_by_its_raw_and_shares_its_sidecar() {
    let dir = TempDir::new("check-pair");
    let raw = dir.path().join("a.arw");
    fs::write(&raw, b"not a real raw").unwrap();
    photo(&dir, "a.jpg");
    let Verdict::Ready(now) = verdict(kept(&raw, rate(0), rate(5))) else {
        panic!("the pair is there");
    };
    assert_eq!(now.asset.files().count(), 2);
    assert_eq!(now.asset.sidecar_path(), dir.path().join("a.xmp"));
}
