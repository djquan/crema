//! The recovery journal on a real disk, and what it makes of real sidecars.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crema_core::{Brush, EditParams, Flag, KeywordPath, Mask, MaskShape, Rating, Stroke};
use crema_io::FileStamp;
use crema_io::xmp::{self, KeywordChange, SidecarChange};
use crema_library::{Journal, Kept, Note, OpenedJournal, Verdict, check_kept};

mod common;
use common::{Change, Session, TempDir, Told};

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

fn keep(photo: &Path, was: SidecarChange, change: SidecarChange) -> Told {
    let nowhere = FileStamp {
        device: 0,
        inode: 0,
        changed: (0, 0),
        modified: SystemTime::UNIX_EPOCH,
        size: 0,
    };
    let file = FileStamp::read(photo).unwrap_or(nowhere);
    Told::Change(Box::new(Change {
        photo: photo.to_path_buf(),
        file,
        was,
        change,
    }))
}

/// What the next session finds of a change made step by step.
fn found(notes: Vec<Told>) -> Kept {
    let dir = TempDir::new("journal-of-one");
    let mut journal = Session::open(&dir);
    for note in notes {
        journal.note(vec![note]).unwrap();
    }
    drop(journal);
    let mut found = Journal::open(dir.path()).unwrap().found;
    assert_eq!(found.len(), 1);
    found.remove(0)
}

fn kept(photo: &Path, was: SidecarChange, change: SidecarChange) -> Kept {
    found(vec![keep(photo, was, change)])
}

/// `kept`, found by a session that changes it on.
fn taken_over(mut kept: Kept, was: SidecarChange, change: SidecarChange) -> Told {
    kept.add(&was, change);
    Told::Note(Note::Keep(Box::new(kept)))
}

fn aside(opened: &mut OpenedJournal) -> Option<PathBuf> {
    opened.journal.take_aside()
}

/// The photos and changes a new session finds.
fn left(dir: &TempDir) -> Vec<(PathBuf, SidecarChange)> {
    let mut opened = Journal::open(dir.path()).unwrap();
    assert_eq!(aside(&mut opened), None);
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
    let mut journal = Session::open(&dir);
    let (a, b) = (Path::new("/p/a.jpg"), Path::new("/p/b.jpg"));
    journal
        .note(vec![keep(a, rate(0), rate(3)), keep(b, rate(0), rate(5))])
        .unwrap();
    journal.note(vec![keep(a, rate(3), rate(4))]).unwrap();
    journal.note(vec![Told::Saved(b.to_path_buf())]).unwrap();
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
    let mut journal = Session::open(&dir);
    journal
        .note(vec![keep(odd, unedited(), edits.clone())])
        .unwrap();
    drop(journal);
    assert_eq!(left(&dir), [(odd.to_path_buf(), edits)]);
}

#[test]
fn a_journal_with_nothing_unsaved_takes_no_more_room_than_a_new_one() {
    let dir = TempDir::new("journal-empty");
    let mut journal = Session::open(&dir);
    let empty = fs::metadata(log(&dir)).unwrap().len();
    for stars in 0..5 {
        let a = Path::new("/p/a.jpg");
        journal
            .note(vec![keep(a, rate(stars), rate(stars + 1))])
            .unwrap();
        assert!(fs::metadata(log(&dir)).unwrap().len() > empty);
        journal.note(vec![Told::Saved(a.to_path_buf())]).unwrap();
        assert_eq!(fs::metadata(log(&dir)).unwrap().len(), empty);
    }
    drop(journal);
    assert_eq!(left(&dir), []);
}

#[test]
fn a_change_made_now_does_not_replace_one_found_for_the_same_photo() {
    let dir = TempDir::new("journal-apart");
    let a = Path::new("/p/a.jpg");
    let mut journal = Session::open(&dir);
    journal.note(vec![keep(a, rate(0), rate(3))]).unwrap();
    drop(journal);

    let OpenedJournal { journal, found, .. } = Journal::open(dir.path()).unwrap();
    let mut journal = Session::new(journal);
    journal
        .note(vec![keep(a, flag(Flag::None), flag(Flag::Picked))])
        .unwrap();
    drop(journal);
    let both = [
        (a.to_path_buf(), rate(3)),
        (a.to_path_buf(), flag(Flag::Picked)),
    ];
    assert_eq!(left(&dir), both);

    let mut journal = Session::open(&dir);
    journal.note(vec![keep(a, rate(3), rate(1))]).unwrap();
    journal.note(vec![Told::Saved(a.to_path_buf())]).unwrap();
    journal
        .note(vec![Told::Note(Note::Settled(found[0].id))])
        .unwrap();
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
    let mut journal = Session::open(&dir);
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
        let mut opened = Journal::open(dir.path()).unwrap();
        let aside = aside(&mut opened);
        let held = ends.iter().filter(|&&end| end <= cut).count();
        assert_eq!(opened.found.len(), held.saturating_sub(1), "cut at {cut}");
        let clean = cut == 0 || ends.contains(&cut);
        assert_eq!(aside.is_none(), clean, "cut at {cut}");
        if let Some(aside) = aside {
            assert_eq!(fs::read(aside).unwrap(), &whole[..cut]);
        }
    }
}

#[test]
fn a_damaged_byte_never_changes_what_is_recovered_and_the_file_is_kept() {
    let dir = TempDir::new("journal-damage");
    let mut journal = Session::open(&dir);
    let names = ["/p/a.jpg", "/p/b.jpg", "/p/c.jpg"];
    let mut ends = Vec::new();
    for name in names {
        ends.push(fs::metadata(log(&dir)).unwrap().len() as usize);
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
        let mut opened = Journal::open(dir.path()).unwrap();
        let hit = ends.iter().filter(|&&end| end <= at).count();
        let mut whole = names.to_vec();
        if hit == 0 {
            whole.clear();
        } else {
            whole.remove(hit - 1);
        }
        let photos: Vec<&Path> = opened.found.iter().map(|k| k.photo.as_path()).collect();
        assert_eq!(photos, whole.iter().map(Path::new).collect::<Vec<_>>());
        assert!(opened.found.iter().all(|kept| kept.change == rate(3)));
        assert_eq!(fs::read(aside(&mut opened).unwrap()).unwrap(), bytes);
    }
}

/// A rating given and saved, and then taken back and saved, beside one that waits all along.
/// Returns where each record starts.
fn rated_and_taken_back(dir: &TempDir, a: &Path, waiting: &Path) -> Vec<usize> {
    let mut journal = Session::open(dir);
    let steps = [
        keep(waiting, rate(0), rate(1)),
        keep(a, rate(0), rate(4)),
        Told::Saved(a.to_path_buf()),
        keep(a, rate(4), rate(0)),
        Told::Saved(a.to_path_buf()),
    ];
    let mut starts = Vec::new();
    for step in steps {
        starts.push(fs::metadata(log(dir)).unwrap().len() as usize);
        journal.note(vec![step]).unwrap();
    }
    write(a, &rate(0));
    starts
}

#[test]
fn damage_never_brings_a_settled_value_back_over_a_newer_one_unasked() {
    let (dir, photos) = (
        TempDir::new("journal-gap"),
        TempDir::new("journal-gap-photos"),
    );
    let (a, waiting) = (photo(&photos, "a.png"), photo(&photos, "b.png"));
    let starts = rated_and_taken_back(&dir, &a, &waiting);
    let whole = fs::read(log(&dir)).unwrap();
    for (record, &start) in starts.iter().enumerate() {
        // The length, the checksum, and the text.
        for at in [start, start + 1, start + 3, start + 5, start + 9] {
            let mut bytes = whole.clone();
            bytes[at] ^= 1;
            fs::write(log(&dir), bytes).unwrap();
            let found = Journal::open(dir.path()).unwrap().found;
            let looked = check_kept(&found);
            assert_eq!(found.iter().any(|k| k.photo == waiting), record != 0);
            for (kept, (_, verdict)) in found.iter().zip(looked) {
                let ready = matches!(verdict, Verdict::Ready(_));
                assert!(
                    !ready || kept.photo == waiting,
                    "record {record}, byte {at}"
                );
                // Only a last record that seems cut short is what a crash leaves.
                // A higher length makes it seem so, and a lower one does not.
                let longer = [start + 1, start + 3].contains(&at);
                let cut_short = record + 1 == starts.len() && longer;
                assert_eq!(kept.overtaken, !cut_short, "record {record}, byte {at}");
            }
        }
    }
}

#[test]
fn only_changes_before_the_last_gap_need_review_even_when_an_id_was_used_again() {
    let dir = TempDir::new("journal-many-gaps");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    let note = |n, stars| {
        let mut kept = Kept::new(n, PathBuf::from(format!("/photo/{n}.jpg")));
        kept.change = rate(stars);
        Note::Keep(Box::new(kept))
    };
    journal.note(vec![note(1, 1), note(2, 1)]).unwrap();
    let first = fs::metadata(log(&dir)).unwrap().len() as usize;
    journal.note(vec![note(2, 2), note(3, 2)]).unwrap();
    let second = fs::metadata(log(&dir)).unwrap().len() as usize;
    journal.note(vec![note(2, 4), note(4, 5)]).unwrap();
    drop(journal);
    let mut bytes = fs::read(log(&dir)).unwrap();
    for gap in [second, first] {
        bytes.splice(gap..gap, [0_u8; 32]);
    }
    // A torn final frame could not have settled any of the preceding changes.
    bytes.extend([10, 0, 0, 0, 0]);
    fs::write(log(&dir), &bytes).unwrap();

    let mut opened = Journal::open(dir.path()).unwrap();
    let recovered: Vec<_> = opened
        .found
        .iter()
        .map(|kept| (kept.id, kept.change.rating.unwrap().stars(), kept.overtaken))
        .collect();
    assert_eq!(
        recovered,
        [(1, 1, true), (2, 4, false), (3, 2, true), (4, 5, false)]
    );
    assert_eq!(
        fs::read(opened.journal.take_aside().unwrap()).unwrap(),
        bytes
    );
    drop(opened.journal);
    assert_eq!(Journal::open(dir.path()).unwrap().found, opened.found);
}

#[test]
fn a_gap_after_many_records_keeps_later_edits_and_the_exact_damaged_file() {
    let dir = TempDir::new("journal-gap-after-buffer");
    let mut journal = Session::open(&dir);
    let a = Path::new("/p/first.jpg");
    let b = Path::new("/p/last.jpg");
    for n in 0..500_u16 {
        journal
            .note(vec![keep(a, rate(0), rate(1 + (n % 5) as u8))])
            .unwrap();
    }
    let gap = fs::metadata(log(&dir)).unwrap().len() as usize;
    assert!(gap > 64 << 10);
    journal.note(vec![keep(b, rate(0), rate(3))]).unwrap();
    drop(journal);
    let mut bytes = fs::read(log(&dir)).unwrap();
    bytes.splice(gap..gap, vec![0; 128 << 10]);
    fs::write(log(&dir), &bytes).unwrap();
    let mut opened = Journal::open(dir.path()).unwrap();
    assert_eq!(opened.found.len(), 2);
    assert_eq!(opened.found[0].photo, a);
    assert!(opened.found[0].overtaken);
    assert_eq!(opened.found[1].photo, b);
    assert!(!opened.found[1].overtaken);
    assert_eq!(opened.found[1].change, rate(3));
    assert_eq!(fs::read(aside(&mut opened).unwrap()).unwrap(), bytes);
    drop(opened);
    assert_eq!(
        left(&dir),
        [(a.to_owned(), rate(5)), (b.to_owned(), rate(3))]
    );
}

#[test]
fn a_record_of_a_newer_version_leaves_those_after_it_readable() {
    let (dir, photos) = (
        TempDir::new("journal-mixed"),
        TempDir::new("journal-mixed-photos"),
    );
    let (a, waiting) = (photo(&photos, "a.png"), photo(&photos, "b.png"));
    let starts = rated_and_taken_back(&dir, &a, &waiting);
    let mut bytes = fs::read(log(&dir)).unwrap();
    let theirs = framed("K something newer");
    bytes.splice(starts[2]..starts[2], theirs[16..].iter().copied());
    fs::write(log(&dir), &bytes).unwrap();
    let mut opened = Journal::open(dir.path()).unwrap();
    assert_eq!(fs::read(aside(&mut opened).unwrap()).unwrap(), bytes);
    assert_eq!(opened.found.len(), 1, "the rest is settled");
    assert_eq!(opened.found[0].photo, waiting);
    assert!(
        opened.found[0].overtaken,
        "what is lost may have settled it"
    );
}

#[test]
fn the_journal_of_another_version_is_kept_under_a_name_of_its_own_each_time() {
    let dir = TempDir::new("journal-newer");
    for (n, text) in ["crema recovery 2 and more", "something else"]
        .iter()
        .enumerate()
    {
        fs::write(log(&dir), text).unwrap();
        let mut opened = Journal::open(dir.path()).unwrap();
        assert!(opened.found.is_empty());
        assert_eq!(
            fs::read_to_string(aside(&mut opened).unwrap()).unwrap(),
            *text
        );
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
    let known = "id = 1\nphoto = \"/p/a.jpg\"\nmodified = 5\nsize = 7\nnoted = 6\novertaken = false\n[past]\n[change.edits.tone]\nenabled = true\n";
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
        let mut opened = Journal::open(dir.path()).unwrap();
        assert!(opened.found.is_empty(), "{more}");
        assert!(aside(&mut opened).is_some(), "{more}");
    }
}

#[test]
fn a_long_session_on_one_photo_does_not_grow_the_journal_without_end() {
    let dir = TempDir::new("journal-long");
    let mut journal = Session::open(&dir);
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
    let mut journal = Session::open(&dir);
    let (a, b) = (Path::new("/p/a.jpg"), Path::new("/p/b.jpg"));
    journal.note(vec![keep(a, rate(0), rate(3))]).unwrap();
    // The new file cannot be made while a folder has its name.
    let blocked = dir.path().join("recovery.new");
    fs::create_dir(&blocked).unwrap();
    journal.distrust();
    assert!(journal.note(vec![keep(b, rate(0), rate(4))]).is_err());
    assert!(journal.note(vec![Told::Saved(a.to_path_buf())]).is_err());
    fs::remove_dir(&blocked).unwrap();
    journal.note(Vec::new()).unwrap();
    drop(journal);
    assert_eq!(left(&dir), [(b.to_path_buf(), rate(4))]);
}

#[test]
fn a_journal_too_large_to_read_is_kept_under_another_name() {
    let dir = TempDir::new("journal-huge");
    let huge = 513 << 20;
    fs::File::create(log(&dir)).unwrap().set_len(huge).unwrap();
    let mut opened = Journal::open(dir.path()).unwrap();
    assert!(opened.found.is_empty());
    let aside = aside(&mut opened).expect("it was not read");
    assert_eq!(fs::metadata(aside).unwrap().len(), huge);
}

#[test]
fn a_photo_written_again_between_two_changes_is_known_by_its_newer_time() {
    let dir = TempDir::new("check-rewritten");
    let a = photo(&dir, "a.png");
    let first = keep(&a, rate(0), rate(2));
    let later = SystemTime::now() + Duration::from_secs(60);
    let file = fs::File::options().write(true).open(&a).unwrap();
    file.set_modified(later).unwrap();
    let found = found(vec![first, keep(&a, rate(2), rate(3))]);
    assert!(matches!(verdict(found), Verdict::Ready(_)));
}

#[test]
fn what_the_last_session_left_is_found_when_nothing_can_be_written() {
    let dir = TempDir::new("journal-full");
    let a = Path::new("/p/a.jpg");
    let mut journal = Session::open(&dir);
    journal.note(vec![keep(a, rate(0), rate(3))]).unwrap();
    drop(journal);
    let damaged = [fs::read(log(&dir)).unwrap(), b"damage".to_vec()].concat();
    fs::write(log(&dir), &damaged).unwrap();
    let blocked = dir.path().join("recovery.new");
    fs::create_dir(&blocked).unwrap();
    for _ in 0..3 {
        let mut opened = Journal::open(dir.path()).unwrap();
        assert!(opened.trouble.is_some());
        assert_eq!(opened.found.len(), 1);
        assert!(opened.journal.note(Vec::new()).is_err());
        assert_eq!(aside(&mut opened), None);
    }
    assert_eq!(asides(&dir), [] as [PathBuf; 0], "no copy for every try");
    assert_eq!(fs::read(log(&dir)).unwrap(), damaged);
    fs::remove_dir(&blocked).unwrap();
    let mut opened = Journal::open(dir.path()).unwrap();
    assert_eq!(fs::read(aside(&mut opened).unwrap()).unwrap(), damaged);
    drop(opened);
    assert_eq!(left(&dir), [(a.to_path_buf(), rate(3))]);
}

#[test]
fn a_new_file_that_a_crash_left_half_written_is_no_hindrance() {
    let dir = TempDir::new("journal-stale");
    let a = Path::new("/p/a.jpg");
    let mut journal = Session::open(&dir);
    journal.note(vec![keep(a, rate(0), rate(3))]).unwrap();
    fs::write(dir.path().join("recovery.new"), "crema recovery 1half").unwrap();
    journal.distrust();
    journal.note(Vec::new()).unwrap();
    drop(journal);
    assert_eq!(left(&dir), [(a.to_path_buf(), rate(3))]);
    assert!(!dir.path().join("recovery.new").exists());
}

#[test]
fn many_photos_changed_over_and_over_take_no_more_than_twice_their_room() {
    let dir = TempDir::new("journal-many");
    let mut journal = Session::open(&dir);
    let live = 40 * keep_size(&painted(2, 5000, 0.0));
    for round in 0..8 {
        for n in 0..40 {
            let photo = PathBuf::from(format!("/p/{n}.arw"));
            let step = |ev: usize| painted(2, 5000, ev as f32);
            journal
                .note(vec![keep(&photo, step(round), step(round + 1))])
                .unwrap();
            let size = fs::metadata(log(&dir)).unwrap().len();
            assert!(size < live * 5 / 2, "{size} bytes for {live}");
        }
    }
    drop(journal);
    assert_eq!(left(&dir).len(), 40);
}

fn keep_size(change: &SidecarChange) -> u64 {
    let dir = TempDir::new("journal-size");
    let mut journal = Session::open(&dir);
    let photo = Path::new("/p/a.arw");
    journal
        .note(vec![keep(photo, unedited(), change.clone())])
        .unwrap();
    fs::metadata(log(&dir)).unwrap().len()
}

/// Edits with `masks` brush masks of `points` points each.
fn painted(masks: usize, points: usize, ev: f32) -> SidecarChange {
    let mask = |m: usize| {
        let at = |n: usize| ((n * 7919 + m * 31) % 10_000) as f32 / 1e4;
        Mask::new(MaskShape::Brush(Brush {
            strokes: vec![Stroke {
                erase: false,
                radius: 0.01,
                feather: 0.5,
                strength: 1.0,
                points: (0..points).map(|n| [at(n), at(n * 3 + 1)]).collect(),
            }],
        }))
    };
    let mut change = expose(ev);
    if let Some(edits) = &mut change.edits {
        edits.masks.enabled = true;
        edits.masks.params.list = (0..masks).map(mask).collect();
    }
    change
}

#[test]
fn a_photo_painted_all_over_is_kept_through_many_steps_beside_the_others() {
    let dir = TempDir::new("journal-painted");
    let (a, b) = (Path::new("/p/painted.arw"), Path::new("/p/b.jpg"));
    let mut journal = Session::open(&dir);
    journal.note(vec![keep(b, rate(0), rate(4))]).unwrap();
    for step in 0..40 {
        let ev = step as f32 / 10.0;
        let note = keep(a, painted(2, 5000, ev), painted(2, 5000, ev + 0.1));
        journal.note(vec![note]).unwrap();
    }
    let full = keep(a, painted(2, 5000, 4.0), painted(16, 20_000, 0.0));
    journal.note(vec![full]).unwrap();
    drop(journal);
    assert_eq!(
        left(&dir),
        [
            (b.to_path_buf(), rate(4)),
            (a.to_path_buf(), painted(16, 20_000, 0.0))
        ]
    );
}

#[test]
fn a_change_larger_than_a_record_is_told_and_does_not_stop_the_others() {
    let dir = TempDir::new("journal-huge");
    let mut journal = Session::open(&dir);
    let b = Path::new("/p/b.jpg");
    let huge = PathBuf::from(format!("/p/{}", "x".repeat(65 << 20)));
    let refused = journal
        .note(vec![
            keep(&huge, rate(0), rate(1)),
            keep(b, rate(0), rate(4)),
        ])
        .unwrap_err();
    assert!(refused.to_string().contains("more edits than fit"));
    assert!(
        journal.note(Vec::new()).is_err(),
        "still not on disk, and still said"
    );
    journal.note(vec![Told::Saved(huge)]).unwrap();
    drop(journal);
    assert_eq!(left(&dir), [(b.to_path_buf(), rate(4))]);
}

#[test]
fn a_change_that_was_too_large_is_written_once_it_is_not() {
    let dir = TempDir::new("journal-shrunk");
    let mut journal = Journal::open(dir.path()).unwrap().journal;
    let path = photo(&dir, "a.png");
    let mut kept = Kept::new(1, path.clone());
    kept.set_file(FileStamp::read(&path).unwrap());
    let note = |kept: &Kept| vec![Note::Keep(Box::new(kept.clone()))];
    kept.add(&rate(0), rate(2));
    journal.note(note(&kept)).unwrap();
    kept.photo = format!("/p/{}", "x".repeat(65 << 20)).into();
    kept.add(&rate(2), rate(4));
    assert!(journal.note(note(&kept)).is_err());
    let snapshot = TempDir::new("journal-oversized-snapshot");
    fs::copy(log(&dir), log(&snapshot)).unwrap();
    let mut found = Journal::open(snapshot.path()).unwrap().found;
    assert_eq!(found.len(), 1);
    assert!(matches!(verdict(found.remove(0)), Verdict::Changed(_)));
    kept.photo = path;
    journal.note(note(&kept)).unwrap();
    drop(journal);
    assert_eq!(left(&dir), [(kept.photo, rate(4))]);
}

#[test]
fn what_is_added_is_to_be_synced_once_and_what_is_rewritten_is_already() {
    let dir = TempDir::new("journal-sync");
    let mut journal = Session::open(&dir);
    assert!(journal.unsynced().unwrap().is_none());
    let a = Path::new("/p/a.jpg");
    journal.note(vec![keep(a, rate(0), rate(3))]).unwrap();
    let file = journal.unsynced().unwrap().unwrap();
    let size = fs::metadata(log(&dir)).unwrap().len();
    assert_eq!(file.metadata().unwrap().len(), size);
    assert!(journal.unsynced().unwrap().is_none());
    journal.note(vec![keep(a, rate(3), rate(4))]).unwrap();
    journal.distrust();
    journal.note(Vec::new()).unwrap();
    assert!(journal.unsynced().unwrap().is_none());
}

#[test]
fn what_is_decided_anew_leaves_the_older_change_for_good() {
    let dir = TempDir::new("journal-amend");
    let a = Path::new("/p/a.jpg");
    let mut both = expose(1.0);
    both.rating = Rating::new(4);
    both.keywords = keyword("Dog", "Cat").keywords;
    let mut journal = Session::open(&dir);
    journal.note(vec![keep(a, unedited(), both)]).unwrap();
    drop(journal);

    let OpenedJournal { journal, found, .. } = Journal::open(dir.path()).unwrap();
    let mut journal = Session::new(journal);
    let mut old = found.into_iter().next().unwrap();
    assert!(!old.overtake(&flag(Flag::Picked)), "it set no flag");
    assert!(old.overtake(&rate(1)));
    assert!(old.overtake(&keyword("Cat", "")));
    assert!(!old.overtaken);
    assert!(old.overtake(&expose(2.0)));
    assert!(!old.overtake(&expose(3.0)), "it is marked already");
    journal
        .note(vec![Told::Note(Note::Keep(Box::new(old)))])
        .unwrap();
    // All of it is written again.
    journal.distrust();
    journal.note(Vec::new()).unwrap();
    drop(journal);

    let found = Journal::open(dir.path()).unwrap().found.remove(0);
    let mut rest = expose(1.0);
    rest.keywords = keyword("Dog", "").keywords;
    assert_eq!(found.change, rest);
    assert!(found.overtaken);
}

#[test]
fn an_overtaken_change_is_offered_even_where_nothing_else_stands_in_the_way() {
    let dir = TempDir::new("check-overtaken");
    let a = photo(&dir, "a.png");
    let mut old = kept(&a, unedited(), expose(1.0));
    assert!(matches!(verdict(old.clone()), Verdict::Ready(_)));
    old.overtake(&expose(0.5));
    assert!(matches!(verdict(old), Verdict::Changed(_)));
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

fn written_at(photo: &Path, time: SystemTime) {
    let asset = crema_library::asset_of(photo).unwrap().unwrap();
    fs::File::options()
        .write(true)
        .open(asset.sidecar_path())
        .unwrap()
        .set_modified(time)
        .unwrap();
}

#[test]
fn a_value_crema_was_writing_when_it_stopped_does_not_stand_in_the_way() {
    let dir = TempDir::new("check-between");
    let a = photo(&dir, "a.png");
    let found = found(vec![
        keep(&a, unedited(), expose(1.0)),
        keep(&a, expose(1.0), expose(2.0)),
    ]);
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
fn a_value_crema_only_passed_through_is_someone_elses_when_written_later() {
    let dir = TempDir::new("check-passed");
    let a = photo(&dir, "a.png");
    let later = SystemTime::now() + Duration::from_secs(60);
    let flagged = found(vec![
        keep(&a, flag(Flag::None), flag(Flag::Picked)),
        keep(&a, flag(Flag::Picked), flag(Flag::Rejected)),
    ]);
    write(&a, &flag(Flag::Picked));
    assert!(matches!(verdict(flagged.clone()), Verdict::Ready(_)));
    written_at(&a, later);
    assert!(matches!(verdict(flagged.clone()), Verdict::Changed(_)));
    write(&a, &flag(Flag::None));
    written_at(&a, later);
    assert!(
        matches!(verdict(flagged), Verdict::Ready(_)),
        "nothing was decided about it since"
    );
}

#[test]
fn the_first_value_counts_however_many_came_after_it() {
    let dir = TempDir::new("check-first");
    let a = photo(&dir, "a.png");
    let steps = |n: usize| {
        let ev = |step: usize| {
            if step == 0 {
                unedited()
            } else {
                expose(step as f32 / 100.0)
            }
        };
        (0..n)
            .map(|step| keep(&a, ev(step), ev(step + 1)))
            .collect()
    };
    let found = found(steps(100));
    write(&a, &unedited());
    assert!(matches!(verdict(found.clone()), Verdict::Ready(_)));
    write(&a, &expose(0.99));
    assert!(
        matches!(verdict(found), Verdict::Ready(_)),
        "nor the newest"
    );
}

#[test]
fn a_change_recovered_twice_still_knows_what_the_photo_held_at_first() {
    let dir = TempDir::new("check-twice");
    let a = photo(&dir, "a.png");
    let first = kept(&a, unedited(), expose(1.0));
    let again = found(vec![taken_over(
        first,
        unedited(),
        SidecarChange::default(),
    )]);
    write(&a, &unedited());
    assert!(matches!(verdict(again), Verdict::Ready(_)));
}

#[test]
fn a_recovered_change_made_anew_still_knows_the_value_before_the_first_crash() {
    let dir = TempDir::new("check-first-crash");
    let a = photo(&dir, "a.png");
    let first = kept(&a, rate(2), rate(4));
    let again = found(vec![taken_over(first, rate(4), rate(5))]);
    write(&a, &rate(2));
    assert!(matches!(verdict(again), Verdict::Ready(_)));
}

#[test]
fn two_changes_made_one_still_know_what_each_of_them_replaced() {
    let dir = TempDir::new("check-both");
    let a = photo(&dir, "a.png");
    let mut both = kept(&a, flag(Flag::None), flag(Flag::Picked));
    both.absorb(kept(&a, rate(2), rate(4)));
    write(&a, &rate(2));
    assert!(matches!(verdict(both.clone()), Verdict::Ready(_)));
    write(&a, &both.change);
    assert_eq!(verdict(both), Verdict::Saved);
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
fn a_rating_is_not_saved_because_another_photo_of_the_name_has_the_same() {
    let dir = TempDir::new("check-same-rating");
    let a = photo(&dir, "a.png");
    let waits = kept(&a, rate(0), rate(4));
    fs::rename(&a, dir.path().join("away.png")).unwrap();
    image::RgbImage::new(9, 9).save(&a).unwrap();
    write(&a, &rate(4));
    assert!(matches!(verdict(waits), Verdict::Changed(_)));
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
fn another_photo_of_the_same_time_is_known_by_its_size() {
    let dir = TempDir::new("check-shifted");
    let a = photo(&dir, "IMG_0001.png");
    let at = modified(&a);
    let kept = kept(&a, unedited(), expose(1.0));
    let longer = [fs::read(&a).unwrap(), b"more".to_vec()].concat();
    fs::write(&a, longer).unwrap();
    let file = fs::File::options().write(true).open(&a).unwrap();
    file.set_modified(at).unwrap();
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

#[test]
fn a_raw_that_joined_a_jpeg_is_not_given_its_change_unasked() {
    let dir = TempDir::new("check-joined");
    let jpeg = photo(&dir, "a.jpg");
    let edits = kept(&jpeg, unedited(), expose(1.0));
    let rating = kept(&jpeg, rate(0), rate(4));
    assert!(matches!(verdict(edits.clone()), Verdict::Ready(_)));
    fs::write(dir.path().join("a.arw"), b"not a real raw").unwrap();
    let Verdict::Waiting(why) = verdict(edits) else {
        panic!("edits of a JPEG are for the JPEG");
    };
    assert!(why.contains("RAW"), "{why}");
    assert!(matches!(verdict(rating), Verdict::Changed(_)));
}

#[test]
fn one_photo_that_cannot_be_looked_at_does_not_keep_the_others_waiting() {
    let dir = TempDir::new("check-bad");
    let (a, b) = (photo(&dir, "a.png"), photo(&dir, "b.png"));
    fs::create_dir(dir.path().join("a.png.xmp")).unwrap();
    let checked = check_kept(&[kept(&a, rate(0), rate(4)), kept(&b, rate(0), rate(4))]);
    assert!(matches!(checked[0].1, Verdict::Waiting(_)));
    assert!(matches!(checked[1].1, Verdict::Ready(_)));
}

#[test]
fn recovery_asks_before_rating_a_same_size_replacement_with_a_restored_time() {
    let dir = TempDir::new("journal-stamp");
    let a = photo(&dir, "a.png");
    let original = modified(&a);
    let change = kept(&a, rate(0), rate(4));
    let b = photo(&dir, "b.png");
    fs::File::open(&b).unwrap().set_modified(original).unwrap();
    fs::rename(b, &a).unwrap();
    assert!(matches!(verdict(change), Verdict::Changed(_)));
}

#[test]
fn a_restored_timestamp_does_not_hide_an_in_place_edit_from_recovery() {
    let dir = TempDir::new("journal-content");
    let a = photo(&dir, "a.png");
    let original = modified(&a);
    let mut change = kept(&a, rate(0), rate(4));
    change.key = Some(crema_library::PhotoKey::of(&a).unwrap());
    let mut bytes = fs::read(&a).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::thread::sleep(Duration::from_millis(25));
    fs::write(&a, &bytes).unwrap();
    fs::File::open(&a).unwrap().set_modified(original).unwrap();
    assert!(matches!(verdict(change), Verdict::Changed(_)));
    assert_eq!(fs::read(a).unwrap(), bytes);
}

#[test]
fn a_journal_from_before_file_identity_checks_needs_confirmation() {
    let dir = TempDir::new("journal-older");
    let a = photo(&dir, "a.png");
    let change = kept(&a, rate(0), rate(4));
    let mut old = toml::Value::try_from(&change).unwrap();
    old.as_table_mut().unwrap().remove("identity").unwrap();
    let recovered: Kept = old.try_into().unwrap();
    assert_eq!(recovered.change, change.change);
    assert!(matches!(verdict(recovered), Verdict::Changed(_)));
}

#[test]
fn undo_still_prevents_automatic_replay_when_the_new_record_no_longer_fits() {
    let dir = TempDir::new("journal-undo");
    let path = photo(&dir, "a.png");
    let mut journal = Session::open(&dir);
    journal
        .note(vec![keep(&path, unedited(), expose(1.0))])
        .unwrap();
    drop(journal);
    let OpenedJournal {
        mut journal,
        mut found,
        ..
    } = Journal::open(dir.path()).unwrap();
    let mut old = found.remove(0);
    let original = old.change.clone();
    // Extra rating history makes the replacement larger even after the rating is removed.
    old.add(&rate(0), rate(4));
    assert!(old.overtake(&rate(0)));
    assert!(old.overtake(&unedited()));
    assert_eq!(old.change, original);
    let blocked = dir.path().join("recovery.new");
    fs::create_dir(&blocked).unwrap();
    journal.distrust();
    assert!(journal.note(vec![Note::Keep(Box::new(old))]).is_err());
    drop(journal);
    fs::remove_dir(blocked).unwrap();
    let reopened = Journal::open(dir.path()).unwrap();
    assert_eq!(reopened.found.len(), 1);
    let recovered = &reopened.found[0];
    assert_eq!(recovered.change, original);
    assert!(matches!(verdict(recovered.clone()), Verdict::Changed(_)));
    assert!(!dir.path().join("a.png.xmp").exists());
}

#[test]
fn recovery_checks_keep_request_order_across_folders_and_repeated_paths() {
    let first = TempDir::new("journal-order-a");
    let second = TempDir::new("journal-order-b");
    let a = photo(&first, "same.jpg");
    let b = photo(&second, "same.jpg");
    let c = photo(&first, "gone.jpg");
    let d = photo(&first, "paired.jpg");
    let mut changes = [&a, &b, &c, &a, &d, &b].map(|path| kept(path, rate(0), rate(5)));
    for (index, change) in changes.iter_mut().enumerate() {
        change.id = 20 - index as u64;
    }
    fs::remove_file(&c).unwrap();
    fs::write(first.path().join("paired.arw"), b"RAW").unwrap();
    write(&b, &rate(5));
    let verdicts = check_kept(&changes);
    let ids: Vec<_> = verdicts.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [20, 19, 18, 17, 16, 15]);
    for i in [0, 3] {
        assert!(
            matches!(&verdicts[i].1,Verdict::Ready(current) if current.asset.primary().path()==a)
        );
    }
    assert!(matches!(&verdicts[1].1, Verdict::Saved));
    assert!(matches!(&verdicts[2].1, Verdict::Waiting(_)));
    assert!(
        matches!(&verdicts[4].1,Verdict::Changed(current) if current.asset.primary().path()==first.path().join("paired.arw"))
    );
    assert!(matches!(&verdicts[5].1, Verdict::Saved));
    assert!(!first.path().join("same.jpg.xmp").exists());
}
