mod common;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use common::TempDir;
use common::shoot::{self, Exif};
use crema_core::cull::{Basis, Mark, Skip, Verdict};
use crema_core::{Asset, group_into_assets};
use crema_library::{
    Burst, Culler, Faces, PeopleModel, PhotoKeys, Progress, Recognition, Sightings, Subject,
};
use crema_vision::{Kind, Rect, Sighting};
use image::RgbImage;

const CANON: (&str, &str) = ("Canon", "EOS R6");
const SONY: (&str, &str) = ("SONY", "ILCE-7M3");

struct Roll {
    dir: TempDir,
    cache: PathBuf,
}

impl Roll {
    fn new(label: &str) -> Roll {
        let dir = TempDir::new(label);
        let cache = dir.path().join("cache");
        Roll { dir, cache }
    }

    /// Puts a picture in the roll as shot at `date` and `subsec` by `camera`.
    fn shoot(
        &self,
        name: &str,
        picture: &RgbImage,
        camera: (&str, &str),
        date: &str,
        subsec: &str,
    ) -> PathBuf {
        let exif = Exif {
            make: camera.0,
            model: camera.1,
            date,
            subsec,
        };
        self.dir.write(
            &format!("photos/{name}.jpg"),
            &shoot::jpeg(picture, Some(&exif)),
        )
    }

    fn photos(&self) -> Vec<Asset> {
        let mut paths: Vec<PathBuf> = fs::read_dir(self.dir.path().join("photos"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        paths.sort();
        group_into_assets(paths)
    }

    fn pass(&self, cancel: &AtomicBool, mut after: impl FnMut(Progress)) -> Progress {
        let mut culler = Culler::open(&self.cache).unwrap();
        culler
            .measure(&self.photos(), 2, cancel, &mut after)
            .unwrap()
    }

    fn measured(&self) -> Progress {
        self.pass(&AtomicBool::new(false), |_| {})
    }

    fn bursts(&self, faces: &Faces) -> Vec<Burst> {
        Culler::open(&self.cache)
            .unwrap()
            .bursts(&self.photos(), faces)
    }

    fn log_len(&self) -> u64 {
        fs::metadata(self.cache.join("measures.log")).unwrap().len()
    }
}

fn names(roll: &Roll, burst: &Burst) -> Vec<String> {
    let photos = roll.photos();
    burst
        .frames
        .iter()
        .map(|&at| {
            photos[at]
                .primary()
                .path()
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

/// Five frames a fifth of a second apart, the third the sharp one.
fn burst_of_five(roll: &Roll, seed: u64, name: &str, camera: (&str, &str), second: &str) {
    let sharp = shoot::scene(seed);
    for (i, blur) in [2.5, 1.5, 0.0, 1.5, 3.0].into_iter().enumerate() {
        let frame = if blur == 0.0 {
            sharp.clone()
        } else {
            shoot::blurred(&sharp, blur)
        };
        roll.shoot(
            &format!("{name}{i}"),
            &frame,
            camera,
            second,
            &format!("{}", i * 2),
        );
    }
}

#[test]
fn a_burst_of_real_files_is_found_and_its_sharp_frame_suggested() {
    let roll = Roll::new("cull-burst");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    let done = roll.measured();
    assert_eq!((done.total, done.done, done.failed), (5, 5, 0));
    let found = roll.bursts(&Faces::default());
    assert_eq!(found.len(), 1);
    assert_eq!(names(&roll, &found[0]), ["a0", "a1", "a2", "a3", "a4"]);
    assert_eq!(found[0].ranking.basis, Basis::Regions);
    assert_eq!(found[0].ranking.verdict, Verdict::Suggest(2));
    assert_eq!(found[0].ranking.marks[2], Mark::Sharpest);
    assert_eq!(found[0].ranking.marks[4], Mark::Soft);
}

#[test]
fn two_bursts_of_different_scenes_a_moment_apart_are_two_groups_and_a_lone_shot_is_none() {
    let roll = Roll::new("cull-two");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    for i in 0..4 {
        roll.shoot(
            &format!("b{i}"),
            &shoot::scene(2),
            CANON,
            "2026:10:04 08:04:59",
            &format!("{}", 5 + i),
        );
    }
    roll.shoot("c", &shoot::scene(3), CANON, "2026:10:04 08:05:30", "0");
    roll.measured();
    let found = roll.bursts(&Faces::default());
    let found: Vec<Vec<String>> = found.iter().map(|b| names(&roll, b)).collect();
    assert_eq!(
        found,
        [
            vec!["a0", "a1", "a2", "a3", "a4"],
            vec!["b0", "b1", "b2", "b3"]
        ]
    );
}

/// Frames of one scene seen through a window 600 pixels wide that is this far into it, in
/// pixels across and down.
fn moving(roll: &Roll, at: impl IntoIterator<Item = (u32, u32)>) {
    let scene = shoot::scene(11);
    for (i, (x, y)) in at.into_iter().enumerate() {
        let view = image::imageops::crop_imm(&scene, x, y, 600, 400).to_image();
        roll.shoot(
            &format!("v{i:02}"),
            &view,
            CANON,
            &format!("2026:10:04 08:04:{:02}", 10 + i / 5),
            &format!("{}", i % 5 * 2),
        );
    }
}

#[test]
fn a_burst_held_by_hand_stays_whole() {
    let roll = Roll::new("cull-handheld");
    // It drifts off by a tenth of the view and comes back.
    let across = [60, 54, 46, 40, 30, 22, 14, 6, 0, 4, 14, 24, 32, 40, 50, 58];
    let down = [30, 26, 24, 18, 14, 10, 4, 0, 2, 6, 10, 16, 20, 22, 28, 34];
    moving(&roll, across.into_iter().zip(down));
    roll.measured();
    let found = roll.bursts(&Faces::default());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].frames.len(), 16);
}

#[test]
fn a_slow_pan_is_cut_before_the_view_is_another_one() {
    let roll = Roll::new("cull-pan");
    moving(&roll, (0..40).map(|i| (i * 10, 30)));
    roll.measured();
    let found = roll.bursts(&Faces::default());
    assert!(found.len() > 1);
    for burst in &found {
        let covered = (burst.frames.len() - 1) * 10;
        assert!(covered <= 200, "a burst went {covered} of 600 pixels");
    }
}

#[test]
fn the_sub_second_decides_the_order_of_frames_that_share_a_second() {
    let roll = Roll::new("cull-subsec");
    let scene = shoot::scene(4);
    roll.shoot("late", &scene, CANON, "2026:10:04 08:04:58", "9");
    roll.shoot("early", &scene, CANON, "2026:10:04 08:04:58", "1");
    roll.shoot("middle", &scene, CANON, "2026:10:04 08:04:58", "5");
    roll.measured();
    let found = roll.bursts(&Faces::default());
    assert_eq!(names(&roll, &found[0]), ["early", "middle", "late"]);
}

#[test]
fn two_cameras_shooting_the_same_scene_at_once_are_not_one_burst() {
    let roll = Roll::new("cull-cameras");
    let scene = shoot::scene(5);
    roll.shoot("a1", &scene, CANON, "2026:10:04 08:04:58", "1");
    roll.shoot("b1", &scene, SONY, "2026:10:04 08:04:58", "2");
    roll.shoot("a2", &scene, CANON, "2026:10:04 08:04:58", "3");
    roll.shoot("b2", &scene, SONY, "2026:10:04 08:04:58", "4");
    roll.measured();
    let found = roll.bursts(&Faces::default());
    let found: Vec<Vec<String>> = found.iter().map(|b| names(&roll, b)).collect();
    assert_eq!(found, [vec!["a1", "a2"], vec!["b1", "b2"]]);
}

#[test]
fn photos_with_no_capture_time_are_never_a_burst_however_alike() {
    let roll = Roll::new("cull-untimed");
    let scene = shoot::scene(6);
    roll.dir.write("photos/x1.jpg", &shoot::jpeg(&scene, None));
    roll.dir.write("photos/x2.jpg", &shoot::jpeg(&scene, None));
    roll.shoot("t1", &scene, CANON, "2026:10:04 08:04:58", "1");
    roll.measured();
    assert!(roll.bursts(&Faces::default()).is_empty());
}

#[test]
fn the_same_scene_hours_apart_is_not_a_burst() {
    let roll = Roll::new("cull-hours");
    let scene = shoot::scene(7);
    roll.shoot("morning", &scene, CANON, "2026:10:04 08:04:58", "1");
    roll.shoot("noon", &scene, CANON, "2026:10:04 12:04:58", "1");
    roll.measured();
    assert!(roll.bursts(&Faces::default()).is_empty());
}

#[test]
fn a_pass_stopped_part_way_resumes_without_measuring_again() {
    let roll = Roll::new("cull-resume");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    let stop = AtomicBool::new(false);
    let stopped = {
        let mut culler = Culler::open(&roll.cache).unwrap();
        culler
            .measure(&roll.photos(), 1, &stop, |progress| {
                if progress.done >= 2 {
                    stop.store(true, Ordering::Relaxed);
                }
            })
            .unwrap()
    };
    assert!(stopped.done >= 2 && stopped.done < 5, "{stopped:?}");
    let partial = roll.log_len();
    let resumed = roll.measured();
    assert_eq!((resumed.done, resumed.failed), (5, 0));
    assert!(roll.log_len() > partial);
    let whole = roll.log_len();
    let again = roll.measured();
    assert_eq!((again.done, again.failed), (5, 0));
    assert_eq!(roll.log_len(), whole, "nothing was measured twice");
    assert_eq!(roll.bursts(&Faces::default()).len(), 1);
}

#[test]
fn a_pass_stopped_before_it_starts_measures_nothing() {
    let roll = Roll::new("cull-stopped");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    let done = roll.pass(&AtomicBool::new(true), |_| {});
    assert_eq!(done.done, 0);
    assert!(roll.bursts(&Faces::default()).is_empty());
}

#[test]
fn moving_a_photo_does_not_measure_it_again() {
    let roll = Roll::new("cull-moved");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    roll.measured();
    let whole = roll.log_len();
    fs::rename(
        roll.dir.path().join("photos/a0.jpg"),
        roll.dir.path().join("photos/renamed.jpg"),
    )
    .unwrap();
    roll.measured();
    assert_eq!(roll.log_len(), whole);
    assert_eq!(roll.bursts(&Faces::default()).len(), 1);
}

#[test]
fn changing_a_photos_content_measures_it_again() {
    let roll = Roll::new("cull-changed");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    roll.measured();
    let before = roll.log_len();
    let sharp = shoot::scene(1);
    // The soft last frame becomes the sharp one.
    roll.shoot("a4", &sharp, CANON, "2026:10:04 08:04:58", "8");
    roll.shoot(
        "a2",
        &shoot::blurred(&sharp, 4.0),
        CANON,
        "2026:10:04 08:04:58",
        "4",
    );
    roll.measured();
    assert!(roll.log_len() > before);
    let found = roll.bursts(&Faces::default());
    assert_eq!(found[0].ranking.verdict, Verdict::Suggest(4));
    assert_eq!(found[0].ranking.marks[2], Mark::Soft);
}

/// `subject` where the subject is, a small part of the picture, and `ground` around it.
fn around(subject: &RgbImage, ground: &RgbImage) -> RgbImage {
    let (w, h) = ground.dimensions();
    let (x, y) = (w * 5 / 8, h * 3 / 8);
    let part = image::imageops::crop_imm(subject, x, y, w / 6, h / 5).to_image();
    let mut picture = ground.clone();
    image::imageops::replace(&mut picture, &part, x.into(), y.into());
    picture
}

#[test]
fn focus_behind_a_small_subject_is_not_suggested_over_focus_on_it() {
    let roll = Roll::new("cull-focus-moved");
    for seed in 0..4 {
        let sharp = shoot::scene(seed + 20);
        let soft = shoot::blurred(&sharp, 2.0);
        let at = format!("2026:10:04 08:0{seed}:00");
        for (i, frame) in [around(&sharp, &soft), around(&soft, &sharp)]
            .iter()
            .enumerate()
        {
            roll.shoot(&format!("s{seed}-{i}"), frame, CANON, &at, &i.to_string());
        }
    }
    roll.measured();
    let found = roll.bursts(&Faces::default());
    assert_eq!(found.len(), 4);
    for burst in found {
        assert_eq!(burst.ranking.verdict, Verdict::Differs(vec![0, 1]));
        assert_eq!(burst.ranking.marks, [Mark::Differs, Mark::Differs]);
    }
}

/// Puts a RAW beside the JPEG of `name`, which makes the two a pair. Nothing in it can be
/// read, so what is found of the pair is found from its JPEG.
fn pair_up(roll: &Roll, name: &str) {
    roll.dir.write(
        &format!("photos/{name}.ARW"),
        format!("the RAW of {name}").as_bytes(),
    );
}

#[test]
fn replacing_the_jpeg_of_a_pair_measures_it_again() {
    let roll = Roll::new("cull-pair");
    let sharp = shoot::scene(1);
    let soft = shoot::blurred(&sharp, 3.0);
    let shoot = |name: &str, picture: &RgbImage, subsec: &str| {
        roll.shoot(name, picture, CANON, "2026:10:04 08:04:58", subsec);
    };
    shoot("p0", &sharp, "0");
    shoot("p1", &soft, "1");
    pair_up(&roll, "p0");
    pair_up(&roll, "p1");
    assert!(
        roll.photos()
            .iter()
            .all(|photo| matches!(photo, Asset::Pair { .. }))
    );
    assert_eq!(roll.measured().failed, 0);
    let before = roll.bursts(&Faces::default());
    assert_eq!(before[0].ranking.verdict, Verdict::Suggest(0));
    shoot("p0", &soft, "0");
    shoot("p1", &sharp, "1");
    roll.measured();
    let after = roll.bursts(&Faces::default());
    assert_eq!(after[0].ranking.verdict, Verdict::Suggest(1));
    assert_eq!(after[0].ranking.marks[0], Mark::Soft);
}

#[test]
fn faces_found_in_a_pair_are_what_it_is_judged_by() {
    let roll = Roll::new("cull-pair-faces");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    for i in 0..5 {
        pair_up(&roll, &format!("a{i}"));
    }
    roll.measured();
    let sightings = roll.dir.path().join("sightings");
    see_faces(&roll, &sightings, PeopleModel::Small);
    let found = roll.bursts(&Faces::read(&sightings, &people_on()));
    assert_eq!(found[0].ranking.basis, Basis::Faces);
}

#[test]
fn a_damaged_file_is_skipped_and_the_pass_goes_on() {
    let roll = Roll::new("cull-damaged");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    roll.dir.write(
        "photos/broken.jpg",
        b"\xff\xd8\xff\xe0 not a picture at all",
    );
    roll.dir.write("photos/empty.jpg", b"");
    let done = roll.measured();
    assert_eq!((done.total, done.done, done.failed), (7, 7, 2));
    let found = roll.bursts(&Faces::default());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].frames.len(), 5);
    let again = roll.measured();
    assert_eq!(
        again.failed, 2,
        "they are tried again, not remembered as good"
    );
}

#[test]
fn a_file_that_vanished_before_it_was_measured_is_counted_not_fatal() {
    let roll = Roll::new("cull-vanished");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    let photos = roll.photos();
    fs::remove_file(roll.dir.path().join("photos/a1.jpg")).unwrap();
    let mut culler = Culler::open(&roll.cache).unwrap();
    let done = culler
        .measure(&photos, 2, &AtomicBool::new(false), |_| {})
        .unwrap();
    assert_eq!((done.done, done.failed), (5, 1));
}

#[test]
fn a_preview_too_small_to_judge_is_grouped_but_not_ranked() {
    let roll = Roll::new("cull-small");
    let small = image::imageops::resize(
        &shoot::scene(8),
        640,
        448,
        image::imageops::FilterType::Triangle,
    );
    for i in 0..3 {
        roll.shoot(
            &format!("s{i}"),
            &small,
            CANON,
            "2026:10:04 08:04:58",
            &format!("{i}"),
        );
    }
    roll.measured();
    let found = roll.bursts(&Faces::default());
    assert_eq!(found[0].frames.len(), 3);
    assert_eq!(found[0].ranking.verdict, Verdict::Unjudged);
    assert!(
        found[0]
            .ranking
            .marks
            .iter()
            .all(|mark| *mark == Mark::Left(Skip::TooSmall))
    );
}

fn face_at(x: f32) -> Sighting {
    Sighting {
        kind: Kind::Person,
        rect: Rect {
            x,
            y: 0.25,
            width: 0.25,
            height: 0.3,
        },
        score: 0.9,
        embedding: None,
    }
}

fn people_on() -> Recognition {
    Recognition {
        people: Some(PeopleModel::Small),
        ..Recognition::default()
    }
}

/// Tells the sightings of `dir` that every photo of `roll` has a face where the sharp one
/// has its detail.
fn see_faces(roll: &Roll, dir: &Path, model: PeopleModel) {
    see(roll, dir, Subject::People(model));
}

fn see(roll: &Roll, dir: &Path, subject: Subject) {
    let mut keys = PhotoKeys::open(dir).unwrap();
    let mut seen = Sightings::open(dir, subject).unwrap();
    for photo in roll.photos() {
        let key = keys.key(photo.primary().path()).unwrap();
        seen.insert(key, vec![face_at(0.1)]).unwrap();
    }
}

#[test]
fn faces_found_by_people_recognition_are_what_the_burst_is_judged_by() {
    let roll = Roll::new("cull-faces");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    roll.measured();
    let sightings = roll.dir.path().join("sightings");
    see_faces(&roll, &sightings, PeopleModel::Small);
    let on = Recognition {
        people: Some(PeopleModel::Small),
        ..Recognition::default()
    };
    let found = roll.bursts(&Faces::read(&sightings, &on));
    assert_eq!(found[0].ranking.basis, Basis::Faces);
    let off = roll.bursts(&Faces::read(&sightings, &Recognition::default()));
    assert_eq!(off[0].ranking.basis, Basis::Regions, "people are off");
    let other = Recognition {
        people: Some(PeopleModel::Large),
        ..Recognition::default()
    };
    let none = roll.bursts(&Faces::read(&sightings, &other));
    assert_eq!(
        none[0].ranking.basis,
        Basis::Regions,
        "that model saw nothing"
    );
}

/// `sharp` where a face is, soft all around it.
fn sharp_only_at(sharp: &RgbImage, face: &Rect) -> RgbImage {
    let mut picture = shoot::blurred(sharp, 3.0);
    copy_part(sharp, &mut picture, face);
    picture
}

fn copy_part(from: &RgbImage, to: &mut RgbImage, part: &Rect) {
    let (w, h) = (from.width() as f32, from.height() as f32);
    let (x, y) = ((part.x * w) as u32, (part.y * h) as u32);
    let (w, h) = ((part.width * w) as u32, (part.height * h) as u32);
    let part = image::imageops::crop_imm(from, x, y, w, h).to_image();
    image::imageops::replace(to, &part, x.into(), y.into());
}

/// The first frame is sharp only at its own face, and the second everywhere but at its own.
/// Read at the other's face, or with across and down swapped, the second would win.
#[test]
fn each_frame_is_judged_by_its_own_faces_where_they_are() {
    let roll = Roll::new("cull-own-faces");
    let high_right = Sighting {
        rect: Rect {
            x: 0.6,
            y: 0.05,
            width: 0.3,
            height: 0.3,
        },
        ..face_at(0.0)
    };
    let low_left = Sighting {
        rect: Rect {
            x: 0.05,
            y: 0.6,
            width: 0.3,
            height: 0.3,
        },
        ..face_at(0.0)
    };
    let sharp = shoot::scene(3);
    let first = sharp_only_at(&sharp, &high_right.rect);
    let mut second = sharp.clone();
    copy_part(&shoot::blurred(&sharp, 3.0), &mut second, &low_left.rect);
    let at = "2026:10:04 08:04:58";
    let first = roll.shoot("f0", &first, CANON, at, "0");
    let second = roll.shoot("f1", &second, CANON, at, "2");
    roll.measured();
    let sightings = roll.dir.path().join("sightings");
    let mut keys = PhotoKeys::open(&sightings).unwrap();
    let mut seen = Sightings::open(&sightings, Subject::People(PeopleModel::Small)).unwrap();
    for (photo, face) in [(first, high_right), (second, low_left)] {
        seen.insert(keys.key(&photo).unwrap(), vec![face]).unwrap();
    }
    let found = roll.bursts(&Faces::read(&sightings, &people_on()));
    assert_eq!(found[0].ranking.basis, Basis::Faces);
    assert_eq!(found[0].ranking.verdict, Verdict::Suggest(0));
    assert_eq!(found[0].ranking.marks, [Mark::Sharpest, Mark::Soft]);
}

#[test]
fn animals_found_by_pet_recognition_count_only_while_pets_are_on() {
    let roll = Roll::new("cull-pets");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    roll.measured();
    let sightings = roll.dir.path().join("sightings");
    see(&roll, &sightings, Subject::Pets);
    let on = Recognition {
        pets: true,
        ..Recognition::default()
    };
    let found = roll.bursts(&Faces::read(&sightings, &on));
    assert_eq!(found[0].ranking.basis, Basis::Faces);
    let off = roll.bursts(&Faces::read(&sightings, &Recognition::default()));
    assert_eq!(off[0].ranking.basis, Basis::Regions, "pets are off");
}

#[test]
fn reading_faces_leaves_the_files_of_a_look_going_on_exactly_as_they_are() {
    let roll = Roll::new("cull-readonly");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    let sightings = roll.dir.path().join("sightings");
    see_faces(&roll, &sightings, PeopleModel::Small);
    let file = sightings.join("people-small.log");
    let mut torn = OpenOptions::new().append(true).open(&file).unwrap();
    torn.write_all(&[9, 0, 0, 0, 1, 2, 3, 4, 5]).unwrap();
    drop(torn);
    let before = fs::read(&file).unwrap();
    let on = Recognition {
        people: Some(PeopleModel::Small),
        pets: true,
        ..Recognition::default()
    };
    Faces::read(&sightings, &on);
    assert_eq!(fs::read(&file).unwrap(), before);
    assert!(!sightings.join("pets.log").exists(), "nothing was created");
}

#[test]
fn a_missing_sightings_folder_is_no_faces_and_not_an_error() {
    let roll = Roll::new("cull-nofaces");
    let on = Recognition {
        people: Some(PeopleModel::Small),
        pets: true,
        ..Recognition::default()
    };
    let _ = Faces::read(&roll.dir.path().join("never-made"), &on);
}

#[test]
fn measures_survive_a_torn_end_and_a_file_of_another_kind_is_started_over() {
    let roll = Roll::new("cull-torn");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    roll.measured();
    let log = roll.cache.join("measures.log");
    let mut torn = OpenOptions::new().append(true).open(&log).unwrap();
    torn.write_all(&[200, 0, 0, 0, 7, 7, 7, 7, 1, 2, 3])
        .unwrap();
    drop(torn);
    let whole = roll.measured();
    assert_eq!(whole.failed, 0);
    assert_eq!(roll.bursts(&Faces::default()).len(), 1);

    fs::write(&log, b"some other program's file, longer than a magic").unwrap();
    roll.measured();
    assert_eq!(roll.bursts(&Faces::default()).len(), 1);
}

#[test]
fn a_thousand_photos_are_measured_and_grouped_in_the_order_they_were_shot() {
    let roll = Roll::new("cull-many");
    let small = shoot::scene(9);
    let small = image::imageops::resize(&small, 200, 140, image::imageops::FilterType::Triangle);
    let bytes = |second: usize, tenth: usize| {
        shoot::jpeg(
            &small,
            Some(&Exif {
                make: CANON.0,
                model: CANON.1,
                date: &format!("2026:10:04 08:{:02}:{:02}", second / 60, second % 60),
                subsec: &tenth.to_string(),
            }),
        )
    };
    for i in 0..1000 {
        roll.dir
            .write(&format!("photos/p{i:04}.jpg"), &bytes(i / 5 * 4, i % 5));
    }
    let done = roll.measured();
    assert_eq!((done.total, done.failed), (1000, 0));
    let found = roll.bursts(&Faces::default());
    assert_eq!(found.len(), 200, "five frames a burst");
    assert!(found.iter().all(|b| b.frames.len() == 5));
}

#[test]
fn a_failed_frame_is_not_suggested_from_last_time() {
    let roll = Roll::new("cull-unavailable");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    assert_eq!(roll.measured().failed, 0);
    let photos = roll.photos();
    let mut culler = Culler::open(&roll.cache).unwrap();
    fs::rename(photos[2].primary().path(), roll.dir.path().join("away.jpg")).unwrap();
    let pass = culler
        .measure(&photos, 2, &AtomicBool::new(false), |_| {})
        .unwrap();
    assert_eq!(pass.failed, 1);
    let groups = culler.bursts(&photos, &Faces::default());
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].frames, [0, 1, 3, 4]);
}

#[test]
fn partial_results_only_show_verified_pairs_and_keep_the_original_positions() {
    let roll = Roll::new("cull-partial");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    for i in 0..5 {
        pair_up(&roll, &format!("a{i}"));
    }
    let photos = roll.photos();
    let mut culler = Culler::open(&roll.cache).unwrap();
    let go = AtomicBool::new(false);
    assert_eq!(culler.measure(&photos, 2, &go, |_| {}).unwrap().failed, 0);
    fs::remove_file(photos[1].primary().path()).unwrap();
    fs::write(roll.dir.path().join("photos/a3.jpg"), b"unreadable").unwrap();
    let first = culler.measure(&photos[..3], 2, &go, |_| {}).unwrap();
    assert_eq!(first.failed, 1);
    let frames = |culler: &Culler| {
        let groups = culler.bursts(&photos, &Faces::default());
        assert_eq!(groups.len(), 1);
        groups[0].frames.clone()
    };
    assert_eq!(frames(&culler), [0, 2]);
    let last = culler.measure_chunk(&photos[3..], 2, &go, |_| {}).unwrap();
    assert_eq!(last.failed, 1);
    assert_eq!(frames(&culler), [0, 2, 4]);
}

#[test]
fn a_changed_path_does_not_supply_someone_elses_face() {
    use crema_library::{PhotoKey, Spot, cut_out};
    let dir = TempDir::new("photo-changed");
    let path = dir.path().join("a.png");
    RgbImage::from_pixel(80, 80, image::Rgb([200, 0, 0]))
        .save(&path)
        .unwrap();
    let spot = Spot {
        photo: PhotoKey::of(&path).unwrap(),
        rect: Rect {
            x: 0.25,
            y: 0.25,
            width: 0.5,
            height: 0.5,
        },
    };
    assert_eq!(
        cut_out(&path, &spot, 40).unwrap().get_pixel(20, 20).0,
        [200, 0, 0]
    );
    RgbImage::from_pixel(90, 90, image::Rgb([0, 0, 200]))
        .save(&path)
        .unwrap();
    assert_ne!(spot.photo, PhotoKey::of(&path).unwrap());
    assert!(cut_out(&path, &spot, 40).is_err());
}

#[test]
fn a_winner_removed_between_chunks_leaves_the_final_burst() {
    let roll = Roll::new("late");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    let photos = roll.photos();
    let mut culler = Culler::open(&roll.cache).unwrap();
    let go = AtomicBool::new(false);
    culler.measure_chunk(&photos[..3], 2, &go, |_| {}).unwrap();
    fs::remove_file(photos[2].primary().path()).unwrap();
    culler.measure_chunk(&photos[3..], 2, &go, |_| {}).unwrap();
    let bursts = culler.bursts(&photos, &Faces::default());
    assert_eq!(
        bursts[0].frames,
        [0, 1, 3, 4],
        "winner {:?}",
        bursts[0].ranking.verdict
    );
}

#[test]
fn bad_copies_are_both_counted_as_failures() {
    let roll = Roll::new("twice");
    roll.dir.write("photos/a.jpg", b"invalid jpeg");
    roll.dir.write("photos/b.jpg", b"invalid jpeg");
    let stats = roll.measured();
    assert_eq!((stats.done, stats.failed), (2, 2));
}

#[test]
fn a_copy_that_survives_supplies_the_measure_when_the_first_disappears() {
    let roll = Roll::new("survivor");
    burst_of_five(&roll, 1, "a", CANON, "2026:10:04 08:04:58");
    let winner = roll.photos()[2].primary().path().to_owned();
    fs::copy(&winner, roll.dir.path().join("photos/b.jpg")).unwrap();
    let photos = roll.photos();
    let mut culler = Culler::open(&roll.cache).unwrap();
    let mut calls = 0;
    let stats = culler
        .measure(&photos, 1, &AtomicBool::new(false), |_| {
            calls += 1;
            if calls == 2 {
                fs::remove_file(&winner).unwrap();
            }
        })
        .unwrap();
    assert_eq!((stats.done, stats.failed), (6, 1));
    let bursts = culler.bursts(&photos, &Faces::default());
    assert_eq!(bursts[0].frames, [0, 1, 5, 3, 4]);
    assert_eq!(bursts[0].ranking.verdict, Verdict::Suggest(2));
}

#[allow(dead_code)]
#[path = "../../crema-io/tests/common/dng.rs"]
mod dng;
#[test]
fn a_replaced_companion_cannot_supply_a_different_face() {
    use crema_library::{PhotoKey, Spot, cut_out};
    let dir = TempDir::new("changed-companion");
    let raw = dir.path().join("a.dng");
    let jpeg = dir.path().join("a.jpg");
    fs::write(&raw, dng::with_preview(dng::Photometric::Linear, 1)).unwrap();
    RgbImage::from_pixel(128, 128, image::Rgb([210, 0, 0]))
        .save(&jpeg)
        .unwrap();
    let spot = Spot {
        photo: PhotoKey::of(&raw).unwrap(),
        rect: Rect {
            x: 0.25,
            y: 0.25,
            width: 0.5,
            height: 0.5,
        },
    };
    let before = cut_out(&raw, &spot, 40).unwrap();
    RgbImage::from_pixel(128, 128, image::Rgb([0, 0, 210]))
        .save(&jpeg)
        .unwrap();
    assert_eq!(spot.photo, PhotoKey::of(&raw).unwrap());
    let after = cut_out(&raw, &spot, 40).unwrap();
    fs::remove_file(jpeg).unwrap();
    let raw_only = cut_out(&raw, &spot, 40).unwrap();
    assert_eq!(before, raw_only);
    assert_eq!(after, raw_only);
}
