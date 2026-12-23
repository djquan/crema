//! The recovery journal, and what albums hold, on a disk that is full. These tests start processes, which for an
//! instant share every lock that is held here, so the ones that hold one are not beside them.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

use crema_core::{Flag, Rating};
use crema_io::xmp::SidecarChange;
use crema_library::{
    AlbumId, FileStamp, Journal, Kept, KeyBook, Left, Membership, Note, Past, Request, Unsaved,
    look,
};

mod common;
use common::TempDir;

fn rate(stars: u8) -> SidecarChange {
    SidecarChange {
        rating: Rating::new(stars),
        ..SidecarChange::default()
    }
}

fn keep(photo: usize, was: u8, now: u8) -> Note {
    Note::Keep(Box::new(Unsaved {
        photo: path(photo),
        file: FileStamp {
            modified: SystemTime::UNIX_EPOCH,
            size: 0,
        },
        past: Past::default(),
        was: rate(was),
        change: rate(now),
    }))
}

fn path(photo: usize) -> PathBuf {
    PathBuf::from(format!("/p/{photo}.jpg"))
}

fn small_disk(label: &str) -> TempDir {
    let dir = TempDir::new(label);
    let mount = Command::new("mount")
        .args(["-t", "tmpfs", "-o", "size=256k", "tmpfs"])
        .arg(dir.path())
        .status();
    assert!(mount.unwrap().success());
    dir
}

/// Leaves no room, and notes changes to photos from 1 on until one is refused, which it
/// returns.
fn fill(dir: &TempDir, journal: &mut Journal) -> usize {
    assert!(fs::write(filler(dir), vec![0; 1 << 20]).is_err());
    (1..400)
        .find(|&n| journal.note(vec![keep(n, 0, 3)]).is_err())
        .expect("there was no room")
}

fn filler(dir: &TempDir) -> PathBuf {
    dir.path().join("filler")
}

fn left(dir: &TempDir) -> Vec<Kept> {
    let mut opened = Journal::open(dir.path()).unwrap();
    assert_eq!(opened.journal.take_aside(), None, "all of it is readable");
    opened.found
}

#[test]
fn a_disk_that_was_full_for_a_moment_loses_nothing_noted_meanwhile() {
    let test = "a_disk_that_was_full_for_a_moment_loses_nothing_noted_meanwhile";
    if !common::may_mount(test) {
        return;
    }
    let dir = small_disk("journal-full");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    journal.note(vec![keep(0, 0, 3)]).unwrap();
    let refused = fill(&dir, &mut journal);
    let several = (401..405).map(|n| keep(n, 0, 3)).collect();
    assert!(journal.note(several).is_err());
    fs::remove_file(filler(&dir)).unwrap();
    journal.note(vec![keep(400, 0, 3)]).unwrap();
    drop(journal);
    let mut left: Vec<PathBuf> = left(&dir).into_iter().map(|kept| kept.photo).collect();
    left.sort();
    let mut noted: Vec<PathBuf> = (0..=refused).chain(400..405).map(path).collect();
    noted.sort();
    assert_eq!(left, noted);
}

#[test]
fn what_is_saved_while_the_disk_is_full_never_comes_back() {
    if !common::may_mount("what_is_saved_while_the_disk_is_full_never_comes_back") {
        return;
    }
    let dir = small_disk("journal-stale");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    journal.note(vec![keep(0, 0, 4)]).unwrap();
    journal.note(vec![keep(0, 4, 5)]).unwrap();
    let Note::Keep(mut both) = keep(500, 0, 3) else {
        unreachable!()
    };
    both.change.flag = Some(Flag::Picked);
    journal.note(vec![Note::Keep(both)]).unwrap();
    let refused = fill(&dir, &mut journal);
    assert!(journal.note(vec![keep(0, 5, 0)]).is_err());
    assert!(journal.note(vec![Note::Saved(path(0))]).is_err());
    drop(journal);
    let found = left(&dir);
    assert_eq!(found.len(), refused, "the others that had room");
    assert!(found.iter().all(|kept| kept.photo != path(0)));

    // The next session is no better off, and deals with all of it.
    let mut opened = Journal::open(dir.path()).unwrap();
    let at = opened.found.iter().position(|kept| kept.photo == path(500));
    let mut anew = opened.found.remove(at.unwrap());
    assert!(anew.overtake(&rate(1)));
    let _ = opened.journal.note(vec![Note::Amend(Box::new(anew))]);
    let settled = opened.found.iter().map(|kept| Note::Settled(kept.id));
    let _ = opened.journal.note(settled.collect());
    drop(opened);
    fs::remove_file(filler(&dir)).unwrap();
    let found = left(&dir);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].photo, path(500));
    assert_eq!(found[0].change.rating, None);
    assert_eq!(found[0].change.flag, Some(Flag::Picked));
}

#[test]
fn what_the_first_notes_a_full_disk_refuses_call_saved_does_not_come_back() {
    let test = "what_the_first_notes_a_full_disk_refuses_call_saved_does_not_come_back";
    if !common::may_mount(test) {
        return;
    }
    let dir = small_disk("journal-batch");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    journal.note(vec![keep(0, 0, 3)]).unwrap();
    assert!(fs::write(filler(&dir), vec![0; 1 << 20]).is_err());
    let next = |n: usize| vec![keep(n, 0, 3), Note::Saved(path(n - 1))];
    assert!((1..400).any(|n| journal.note(next(n)).is_err()));
    drop(journal);
    assert_eq!(left(&dir).len(), 0);
}

#[test]
fn a_look_says_when_it_cannot_write_down_what_a_photo_holds_and_the_next_one_does() {
    let test = "a_look_says_when_it_cannot_write_down_what_a_photo_holds_and_the_next_one_does";
    if !common::may_mount(test) {
        return;
    }
    let dir = small_disk("keys-full");
    let photos = TempDir::new("keys-full-photos");
    let photo = photos.path().join("a.jpg");
    fs::write(&photo, [1; 9000]).unwrap();
    let (mut book, _) = KeyBook::open(&dir.path().join("keys.log")).unwrap();
    // The room left in the block of the file is used up first.
    let album = AlbumId(1);
    let request = |path: &PathBuf| Request {
        albums: [(album, [path.clone()].into())].into(),
        ..Request::default()
    };
    let no = AtomicBool::new(false);
    let gone = ["b.jpg", "c.jpg"].map(|name| photos.path().join(name));
    for (n, path) in (3..).zip(&gone) {
        fs::write(path, [n; 9000]).unwrap();
        assert_eq!(look(&mut book, &request(path), &no).recorded, 1);
    }
    assert!(fs::write(filler(&dir), vec![0; 1 << 20]).is_err());
    let refused = (0..200)
        .map(|n| photos.path().join(format!("{n}.jpg")))
        .find(|other| {
            fs::write(other, [2; 100]).unwrap();
            look(&mut book, &request(other), &no).recording.is_some()
        })
        .expect("there was no room");
    assert!(look(&mut book, &request(&photo), &no).recording.is_some());
    let members = gone.each_ref().map(|path| Membership::new(album, path));
    assert!(book.decline(&members).is_err());
    fs::remove_file(filler(&dir)).unwrap();
    let report = look(&mut book, &request(&photo), &no);
    assert_eq!((report.recorded, report.recording), (1, None));
    drop(book);
    let (mut book, aside) = KeyBook::open(&dir.path().join("keys.log")).unwrap();
    assert_eq!(aside, None);
    for photo in [photo, refused] {
        let report = look(&mut book, &request(&photo), &no);
        assert_eq!(report.recorded, 0, "it is on the disk");
    }
    for (path, member) in gone.iter().zip(&members) {
        fs::remove_file(path).unwrap();
        let report = look(&mut book, &request(path), &no);
        assert_eq!(report.left[member], Left::Declined);
    }
}
