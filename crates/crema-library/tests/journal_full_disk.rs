//! The recovery journal, and what albums hold, on a disk that is full. These tests start processes, which for an
//! instant share every lock that is held here, so the ones that hold one are not beside them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

use crema_core::{Flag, KeywordPath, Rating};
use crema_io::xmp::SidecarChange;
use crema_library::{
    AlbumId, FileStamp, Journal, Kept, KeyBook, Left, Membership, Note, Past, Request, Unsaved,
    look,
};

mod common;
use common::TempDir;

const NOWHERE: FileStamp = FileStamp {
    modified: SystemTime::UNIX_EPOCH,
    size: 0,
};

fn rate(stars: u8) -> SidecarChange {
    SidecarChange {
        rating: Rating::new(stars),
        ..SidecarChange::default()
    }
}

fn keep(photo: usize, was: u8, now: u8) -> Note {
    Note::Keep(Box::new(Unsaved {
        photo: path(photo),
        file: NOWHERE,
        past: Past::default(),
        was: rate(was),
        change: rate(now),
    }))
}

fn path(photo: usize) -> PathBuf {
    PathBuf::from(format!("/p/{photo}.jpg"))
}

fn small_disk(label: &str) -> TempDir {
    disk(label, "256k")
}

fn disk(label: &str, size: &str) -> TempDir {
    let dir = TempDir::new(label);
    let mount = Command::new("mount")
        .args(["-t", "tmpfs", "-o", &format!("size={size}"), "tmpfs"])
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

/// What the app says as it takes over what was found: each is unsaved work of its own now.
fn taken_over(found: &[Kept]) -> Vec<Note> {
    let anew = |kept: &Kept| {
        let change = Unsaved {
            photo: kept.photo.clone(),
            file: kept.file(),
            past: kept.past.clone(),
            was: rate(0),
            change: kept.change.clone(),
        };
        [Note::Keep(Box::new(change)), Note::Settled(kept.id)]
    };
    found.iter().flat_map(anew).collect()
}

#[test]
fn a_start_on_a_full_disk_loses_nothing_that_the_last_session_kept() {
    if !common::may_mount("a_start_on_a_full_disk_loses_nothing_that_the_last_session_kept") {
        return;
    }
    let dir = small_disk("journal-again");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    journal
        .note((0..100).map(|n| keep(n, 0, 4)).collect())
        .unwrap();
    drop(journal);
    assert!(fs::write(filler(&dir), vec![0; 1 << 20]).is_err());

    let mut opened = Journal::open(dir.path()).unwrap();
    let notes = taken_over(&opened.found);
    assert!(opened.journal.note(notes).is_err());
    // One is changed again, and one is saved.
    assert!(opened.journal.note(vec![keep(98, 4, 2)]).is_err());
    assert!(opened.journal.note(vec![Note::Saved(path(99))]).is_err());
    drop(opened);
    let found = left(&dir);
    let photos: BTreeSet<&PathBuf> = found.iter().map(|kept| &kept.photo).collect();
    assert_eq!(
        photos,
        (0..99).map(path).collect::<BTreeSet<_>>().iter().collect()
    );
    for kept in &found {
        assert_eq!(kept.change, rate(4));
        assert_eq!(kept.overtaken, kept.photo == path(98), "{:?}", kept.photo);
    }
}

#[test]
fn a_value_taken_back_on_a_full_disk_is_only_offered() {
    if !common::may_mount("a_value_taken_back_on_a_full_disk_is_only_offered") {
        return;
    }
    let dir = small_disk("journal-back");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    journal.note(vec![keep(0, 0, 3), keep(500, 0, 3)]).unwrap();
    fill(&dir, &mut journal);
    assert!(journal.note(vec![keep(0, 3, 0)]).is_err());
    let Note::Keep(mut more) = keep(500, 3, 3) else {
        unreachable!()
    };
    more.change.flag = Some(Flag::Picked);
    assert!(journal.note(vec![Note::Keep(more)]).is_err());
    drop(journal);
    let found = left(&dir);
    let of = |n: usize| found.iter().find(|kept| kept.photo == path(n)).unwrap();
    assert!(of(0).overtaken);
    assert!(!of(500).overtaken, "it was not taken back");
}

#[test]
fn a_journal_that_cannot_be_written_anew_leaves_the_room_there_was() {
    if !common::may_mount("a_journal_that_cannot_be_written_anew_leaves_the_room_there_was") {
        return;
    }
    let dir = disk("journal-room", "7m");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    let long = |n: usize, was: u8, now: u8| {
        let Note::Keep(mut note) = keep(n, was, now) else {
            unreachable!()
        };
        note.photo = PathBuf::from(format!("/p/{n}{}.jpg", "a".repeat(3000)));
        Note::Keep(note)
    };
    // 3 MB of changes, and then one made over and over until the file is looked at for waste.
    let all = (0..1000).map(|n| long(n, 0, 3)).collect();
    journal.note(all).unwrap();
    let size = || fs::metadata(dir.path().join("recovery.log")).unwrap().len();
    for step in (0..5u8).cycle() {
        journal.note(vec![long(0, step, (step + 1) % 5)]).unwrap();
        if size() > 4 << 20 {
            break;
        }
    }
    let sidecar = fs::write(dir.path().join("a.jpg.xmp"), vec![b'x'; 16 << 10]);
    assert!(sidecar.is_ok(), "{sidecar:?}");
    drop(journal);
    assert_eq!(left(&dir).len(), 1000);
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

/// Changes, saves, crashes, and disks that fill up and empty again, in any order. What a new
/// session would save unasked is always part of what was last unsaved, and all of that is
/// there whenever the last note was called written.
#[test]
fn no_order_of_events_on_a_full_disk_brings_back_what_is_no_longer_so() {
    if !common::may_mount("no_order_of_events_on_a_full_disk_brings_back_what_is_no_longer_so") {
        return;
    }
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut roll = move |sides: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) % sides
    };
    let (mut full, mut crashes, mut offers) = (0, 0, 0);
    for round in 0..60 {
        let dir = disk("journal-any", "64k");
        let mut opened = Journal::open(dir.path()).unwrap();
        let mut unsaved: BTreeMap<PathBuf, SidecarChange> = BTreeMap::new();
        let mut written = true;
        for step in 0..120 {
            let photo = path(roll(6) as usize);
            let notes = match roll(12) {
                0 => {
                    let _ = fs::write(filler(&dir), vec![0; 1 << 20]);
                    continue;
                }
                1 => {
                    let _ = fs::remove_file(filler(&dir));
                    continue;
                }
                2 => {
                    drop(opened);
                    crashes += 1;
                    opened = Journal::open(dir.path()).unwrap();
                    let (offered, ready): (Vec<Kept>, Vec<Kept>) = opened
                        .found
                        .iter()
                        .cloned()
                        .partition(|kept| kept.overtaken);
                    let at = format!("round {round}, step {step}");
                    let mut found: BTreeMap<PathBuf, SidecarChange> = BTreeMap::new();
                    for kept in &ready {
                        let known = unsaved.get(&kept.photo);
                        let holds =
                            known.is_some_and(|c| c.clone().then(kept.change.clone()) == *c);
                        assert!(holds, "{at}: {:?} after {known:?}", kept.change);
                        let change = found.entry(kept.photo.clone()).or_default();
                        *change = change.clone().then(kept.change.clone());
                    }
                    if written {
                        assert_eq!(found, unsaved, "{at}");
                        assert!(offered.is_empty(), "{at}");
                    }
                    offers += offered.len();
                    unsaved = found;
                    let mut notes = taken_over(&ready);
                    notes.extend(offered.iter().map(|kept| Note::Settled(kept.id)));
                    notes
                }
                3 | 4 => {
                    unsaved.remove(&photo);
                    vec![Note::Saved(photo)]
                }
                _ => {
                    let mut change = rate(roll(6) as u8);
                    if roll(3) == 0 {
                        change.flag = Some([Flag::Picked, Flag::Rejected][roll(2) as usize]);
                    }
                    if roll(4) == 0 {
                        let word = "a".repeat(roll(3000) as usize + 1);
                        change.keywords.add.extend(KeywordPath::parse(&word));
                    }
                    let all = unsaved.entry(photo.clone()).or_default();
                    *all = all.clone().then(change);
                    vec![Note::Keep(Box::new(Unsaved {
                        photo,
                        file: NOWHERE,
                        past: Past::default(),
                        was: rate(0),
                        change: all.clone(),
                    }))]
                }
            };
            written = opened.journal.note(notes).is_ok();
            full += usize::from(!written);
        }
    }
    assert!(
        full > 500 && crashes > 300 && offers > 20,
        "{full} {crashes} {offers}"
    );
}
