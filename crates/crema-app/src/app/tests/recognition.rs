use std::sync::mpsc::{self, Receiver, RecvTimeoutError};

use crema_library::{
    ActiveSource, Being, Dirs, People, PeopleModel, PhotoKeys, SUBJECT, Sightings, Species, Subject,
};
use crema_vision::{Embedding, Kind, Rect, Sighting};

use super::*;
use crate::recognizer::{Heard, Recognizer};

const ANA: [f32; 3] = [1.0, 0.1, 0.0];
const BO: [f32; 3] = [0.0, 0.1, 1.0];
const REX: [f32; 3] = [1.0, 0.0, 0.1];

fn seen(kind: Kind, x: f32, vector: Option<&[f32]>) -> Sighting {
    Sighting {
        kind,
        rect: Rect {
            x,
            y: 0.25,
            width: 0.25,
            height: 0.25,
        },
        score: 0.9,
        embedding: vector.map(|vector| Embedding::new(vector).unwrap()),
    }
}

fn person(x: f32, vector: &[f32]) -> Sighting {
    seen(Kind::Person, x, Some(vector))
}

fn animal(species: Species, vector: Option<&[f32]>) -> Sighting {
    seen(Kind::Animal(species), 0.5, vector)
}

/// The app with the recognizer it runs with, on a library whose every photo was looked at
/// before, so that no model has to run.
struct Recognized {
    h: Harness,
    recognizer: Recognizer,
    heard: Receiver<Heard>,
    dirs: Dirs,
    _data: TempDir,
}

impl Recognized {
    fn new(photos: &[(&str, Vec<Sighting>)]) -> Recognized {
        let dir = TempDir::new("recognized");
        let data = TempDir::new("recognized-data");
        let dirs = Dirs {
            config: data.path().join("config"),
            cache: data.path().join("cache"),
            data: data.path().join("data"),
        };
        let mut keys = PhotoKeys::open(&dirs.sightings()).unwrap();
        let mut people =
            Sightings::open(&dirs.sightings(), Subject::People(PeopleModel::Small)).unwrap();
        let mut pets = Sightings::open(&dirs.sightings(), Subject::Pets).unwrap();
        for (at, (name, sightings)) in photos.iter().enumerate() {
            let path = dir.path().join(name);
            image::RgbImage::from_pixel(64, 48, image::Rgb([80, at as u8, 100]))
                .save(&path)
                .unwrap();
            let key = keys.key(&path).unwrap();
            let (faces, animals) = sightings
                .iter()
                .cloned()
                .partition(|sighting| sighting.kind == Kind::Person);
            people.insert(key, faces).unwrap();
            pets.insert(key, animals).unwrap();
        }
        let (tell, heard) = mpsc::channel();
        let recognizer = Recognizer::new(&dirs, move |word| {
            let _ = tell.send(word);
        });
        let mut recognized = Recognized {
            h: Harness::open(dir),
            recognizer,
            heard,
            dirs,
            _data: data,
        };
        recognized.has_models();
        recognized
    }

    /// The app takes the models for being here.
    fn has_models(&mut self) {
        let files = PeopleModel::ALL.into_iter().flat_map(PeopleModel::files);
        let files = files.chain(crema_library::PET_FILES);
        self.h.send(Message::Heard(Heard::Models {
            here: files.collect(),
            stored: true,
        }));
    }

    fn ask(&mut self, ask: Ask) {
        self.h.send(Message::Recognize(ask));
        self.settle();
    }

    fn dispatch(&mut self) {
        for order in std::mem::take(&mut self.h.orders) {
            self.recognizer.run(order);
        }
    }

    /// Carries out what the app ordered, and hands it the answers until it is quiet.
    fn settle(&mut self) {
        loop {
            self.dispatch();
            let busy = self.recognition().deleting
                || self.recognition().is_looking()
                || !self.recognition().faces_settled();
            let wait = if busy {
                Duration::from_secs(30)
            } else {
                Duration::from_millis(150)
            };
            match self.heard.recv_timeout(wait) {
                Ok(word) => {
                    self.h.send(Message::Heard(word));
                }
                Err(RecvTimeoutError::Timeout) if !busy => return,
                Err(e) => panic!("the look never ended: {e}"),
            }
        }
    }

    fn download_turn(&self) -> u64 {
        let Some(Order::Download { turn, .. }) = self.h.orders.last() else {
            panic!("expected a download, got {:?}", self.h.orders);
        };
        *turn
    }

    fn turn_on(&mut self) {
        self.ask(Ask::People(Some(PeopleModel::Small)));
        self.ask(Ask::Pets(true));
    }

    fn recognition(&self) -> &Recognizing {
        &self.h.app.recognition
    }

    fn name_stranger(&mut self, at: usize, name: &str) -> crema_library::PersonId {
        self.ask(Ask::OpenPage);
        let spot = self.recognition().cast.strangers[at].spots[0];
        self.ask(Ask::Draft(Naming::Stranger(spot), name.into()));
        self.ask(Ask::Submit(Naming::Stranger(spot)));
        self.id(name)
    }

    fn id(&self, name: &str) -> crema_library::PersonId {
        let people = self.recognition().people.all();
        people.iter().find(|p| p.name == name).unwrap().id
    }

    fn saved_names(&mut self) -> Vec<String> {
        iced::futures::executor::block_on(self.recognizer.flush_names())
            .unwrap()
            .unwrap();
        let people = People::load(&self.dirs.people_file()).unwrap();
        people.all().iter().map(|p| p.name.clone()).collect()
    }
}

fn family() -> Recognized {
    Recognized::new(&[
        ("1.png", vec![person(0.0, &ANA), person(0.5, &BO)]),
        ("2.png", vec![person(0.1, &ANA)]),
        (
            "3.png",
            vec![person(0.1, &BO), animal(Species::Dog, Some(&REX))],
        ),
        ("4.png", vec![animal(Species::Dog, Some(&REX))]),
        ("5.png", vec![animal(Species::Bird, None)]),
    ])
}

#[test]
fn nothing_looks_at_a_photo_until_recognition_is_turned_on() {
    let mut r = family();
    r.h.send(Message::Refresh);
    assert!(r.h.orders.is_empty(), "{:?}", r.h.orders);
    assert!(r.recognition().cast.strangers.is_empty());
    assert_eq!(r.recognition().progress, None);
    assert!(!r.h.app.config.recognition.any());
}

#[test]
fn turning_it_on_finds_everyone_and_is_remembered() {
    let mut r = family();
    r.turn_on();
    assert_eq!(r.recognition().cast.strangers.len(), 3);
    assert_eq!(r.recognition().photo_count(Who::Species(Species::Dog)), 2);
    assert_eq!(r.recognition().photo_count(Who::Species(Species::Bird)), 1);
    let saved = &r.h.saved.last().unwrap().recognition;
    assert_eq!((saved.people, saved.pets), (Some(PeopleModel::Small), true));
}

#[test]
fn without_the_models_nothing_starts_and_the_download_covers_just_what_is_missing() {
    let mut r = family();
    r.h.send(Message::Heard(Heard::Models {
        here: vec![PeopleModel::Small.files()[0]],
        stored: true,
    }));
    r.h.send(Message::Recognize(Ask::People(Some(PeopleModel::Small))));
    assert!(r.h.orders.is_empty(), "{:?}", r.h.orders);
    r.h.send(Message::Recognize(Ask::Download));
    r.h.send(Message::Recognize(Ask::Download));
    let [Order::Download { files, .. }] = r.h.orders.as_slice() else {
        panic!("one download, not {:?}", r.h.orders);
    };
    let face_model = PeopleModel::Small.files()[1];
    assert_eq!(files, &[face_model]);
    assert_eq!(r.recognition().download, Some((0, face_model.bytes)));

    let turn = r.download_turn();
    r.h.orders.clear();
    r.h.send(Message::Heard(Heard::Downloading { turn, bytes: 1_000 }));
    assert_eq!(r.recognition().download, Some((1_000, face_model.bytes)));
    r.h.send(Message::Heard(Heard::Downloaded {
        turn,
        result: Ok(()),
    }));
    assert!(matches!(r.h.orders.as_slice(), [Order::CheckModels]));
    r.h.orders.clear();
    r.has_models();
    assert!(
        matches!(r.h.orders.as_slice(), [Order::Look { .. }]),
        "the look starts by itself: {:?}",
        r.h.orders
    );
}

#[test]
fn a_failed_download_says_why_and_can_be_started_again() {
    let mut r = family();
    r.h.send(Message::Heard(Heard::Models {
        here: Vec::new(),
        stored: false,
    }));
    r.h.send(Message::Recognize(Ask::Pets(true)));
    r.h.send(Message::Recognize(Ask::Download));
    let turn = r.download_turn();
    r.h.send(Message::Heard(Heard::Downloaded {
        turn,
        result: Err("no route to host".into()),
    }));
    assert_eq!(r.recognition().download, None);
    assert_eq!(
        r.recognition().not_downloaded.as_deref(),
        Some("no route to host")
    );
    r.h.orders.clear();
    r.h.send(Message::Recognize(Ask::Download));
    assert!(matches!(r.h.orders.as_slice(), [Order::Download { .. }]));
    assert_eq!(r.recognition().not_downloaded, None);
}

#[test]
fn a_previous_download_cannot_report_progress_success_or_failure_for_its_replacement() {
    for result in [
        Ok(()),
        Err("cancelled".into()),
        Err("connection reset".into()),
    ] {
        let mut r = family();
        r.h.send(Message::Recognize(Ask::Subjects(true)));
        r.h.send(Message::Recognize(Ask::Download));
        let turn = r.download_turn();
        r.h.send(Message::Recognize(Ask::CancelDownload));
        assert!(r.recognition().download.is_none());
        r.h.send(Message::Recognize(Ask::Download));
        let expected = Some((0, SUBJECT.bytes));
        assert_eq!(r.recognition().download, expected);
        r.h.send(Message::Heard(Heard::Downloading { turn, bytes: 500 }));
        assert_eq!(r.recognition().download, expected);
        r.h.send(Message::Heard(Heard::Downloaded { turn, result }));
        assert_eq!(r.recognition().download, expected);
        assert_eq!(r.recognition().not_downloaded, None);
    }
}

#[test]
fn deleting_data_finishes_only_when_the_files_are_gone() {
    let mut r = family();
    let settled = |r: &Recognized| r.recognition().settled(&r.h.app.config.recognition);
    r.h.send(Message::Recognize(Ask::DeleteData));
    assert!(r.dirs.sightings().exists());
    assert!(!settled(&r));
    r.h.send(Message::Recognize(Ask::DeleteData));
    r.h.send(Message::Recognize(Ask::Subjects(true)));
    r.h.send(Message::Recognize(Ask::Download));
    assert!(matches!(r.h.orders.as_slice(), [Order::DeleteData]));
    r.settle();
    assert!(settled(&r));
    assert!(!r.dirs.sightings().exists());
    r.h.send(Message::Recognize(Ask::Download));
    assert!(r.recognition().download.is_some());
}

#[test]
fn a_normal_quit_waits_until_recognition_data_is_gone() {
    let mut r = family();
    r.h.send(Message::Recognize(Ask::DeleteData));
    r.h.send(Message::Closing);
    assert_eq!(r.h.exits, 0);
    r.settle();
    assert!(!r.dirs.sightings().exists());
    assert_eq!(r.h.exits, 1);
}

#[test]
fn a_failed_deletion_stays_visible_when_quitting() {
    let mut r = family();
    let other = r.dirs.data.join("other");
    fs::hard_link(r.dirs.sightings().join("photos.log"), &other).unwrap();
    let before = fs::read(&other).unwrap();
    r.h.send(Message::Recognize(Ask::DeleteData));
    r.h.send(Message::Closing);
    r.settle();
    assert_eq!(r.h.exits, 0);
    assert_eq!(r.h.app.quit(), None);
    assert_eq!(fs::read(other).unwrap(), before);
    assert!(r.h.app.notice_words().unwrap().contains("photos.log"));
    assert!(r.recognition().has_data());
}

#[test]
fn a_name_is_on_disk_and_shows_their_photos() {
    let mut r = family();
    r.turn_on();
    let at = r.recognition().cast.strangers.iter();
    let ana = at
        .clone()
        .position(|s| s.being == Being::Person && s.spots.len() == 2)
        .unwrap();
    let id = r.name_stranger(ana, "Ana");
    assert_eq!(r.saved_names(), ["Ana"]);
    assert_eq!(r.recognition().photo_count(Who::Person(id)), 2);
    assert_eq!(r.recognition().cast.strangers.len(), 2);
    assert!(r.h.app.people_page().unwrap().draft.is_none());

    r.ask(Ask::Show(Some(Who::Person(id))));
    assert!(matches!(r.h.app.route, Route::Grid));
    assert_eq!(r.h.app.source, Some(ActiveSource::AllPhotos));
    assert_eq!(r.h.app.title(), "Ana");
    assert_eq!(r.h.app.library.shown().len(), 2);

    r.ask(Ask::Show(None));
    assert_eq!(r.h.app.library.shown().len(), 5);
    assert_eq!(r.h.app.title(), "All Photos");
}

#[test]
fn a_subject_with_no_remaining_matches_offers_to_clear_the_filter() {
    let mut r = family();
    r.turn_on();
    r.ask(Ask::Show(Some(Who::Species(Species::Cat))));
    assert_eq!(r.h.app.empty_grid(), Some(EmptyGrid::Filtered));
    r.h.send(Message::ClearFilter);
    assert_eq!(r.h.app.library.shown().len(), 5);
}

#[test]
fn an_animal_shows_its_photos_and_clearing_the_filter_shows_all() {
    let mut r = family();
    r.turn_on();
    r.ask(Ask::Show(Some(Who::Species(Species::Bird))));
    assert_eq!(r.h.app.library.shown().len(), 1);
    r.h.send(Message::Refresh);
    r.settle();
    assert_eq!(r.h.app.library.shown().len(), 1, "a refresh keeps it");
    r.h.send(Message::ClearFilter);
    assert_eq!(r.h.app.library.shown().len(), 5);
    r.ask(Ask::Show(Some(Who::Species(Species::Bird))));
    r.h.send(Message::SelectFolder(0));
    r.settle();
    assert_eq!(r.h.app.library.shown().len(), 5, "another source, everyone");
}

/// A dog seen in three photos, of which only the first was confirmed.
fn named_dog() -> (Recognized, crema_library::PersonId) {
    let dog = || vec![animal(Species::Dog, Some(&REX))];
    let mut r = Recognized::new(&[("1.png", dog()), ("2.png", dog()), ("3.png", dog())]);
    r.turn_on();
    let id = r.name_stranger(0, "Rex");
    let spots = r.recognition().known(id).unwrap().confirmed.clone();
    for spot in &spots[1..] {
        r.ask(Ask::Refuse(id, *spot));
    }
    (r, id)
}

#[test]
fn a_refused_match_is_not_offered_again() {
    let (mut r, id) = named_dog();
    let known = r.recognition().known(id).unwrap();
    assert_eq!((known.confirmed.len(), known.alike.len()), (1, 0));
    r.h.send(Message::Refresh);
    r.settle();
    let known = r.recognition().known(id).unwrap();
    assert_eq!((known.confirmed.len(), known.alike.len()), (1, 0));
}

#[test]
fn a_pet_that_looks_alike_counts_only_once_confirmed_and_a_person_at_once() {
    let dog = || animal(Species::Dog, Some(&REX));
    let mut r = Recognized::new(&[
        ("1.png", vec![dog(), person(0.0, &ANA)]),
        ("2.png", vec![dog(), person(0.0, &ANA)]),
    ]);
    r.turn_on();
    for (being, name) in [(Being::Dog, "Rex"), (Being::Person, "Ana")] {
        let strangers = &r.recognition().cast.strangers;
        let at = strangers.iter().position(|s| s.being == being).unwrap();
        r.name_stranger(at, name);
    }
    // Only one spot of each was ever confirmed.
    let mut names = r.recognition().people.clone();
    for name in ["Rex", "Ana"] {
        let id = r.id(name);
        let spots = names.get(id).unwrap().confirmed.clone();
        let being = names.get(id).unwrap().being;
        names.forget(id);
        names.name(being, name, &spots[..1]).unwrap();
    }
    r.h.app.recognition.people = names;
    r.h.send(Message::Refresh);
    r.settle();

    let (rex, ana) = (r.id("Rex"), r.id("Ana"));
    assert_eq!(r.recognition().photo_count(Who::Person(rex)), 1);
    assert_eq!(r.recognition().to_check(rex), 1);
    assert_eq!(r.recognition().photo_count(Who::Person(ana)), 2);
    assert_eq!(r.recognition().to_check(ana), 0);

    let offered = r.recognition().known(rex).unwrap().alike.clone();
    r.ask(Ask::Confirm(rex, offered));
    assert_eq!(r.recognition().photo_count(Who::Person(rex)), 2);
    assert_eq!(r.recognition().to_check(rex), 0);
}

#[test]
fn faces_arrive_for_the_page() {
    let mut r = family();
    r.turn_on();
    r.ask(Ask::OpenPage);
    let recognition = r.recognition();
    assert!(recognition.faces_settled());
    assert!(!recognition.strangers_shown().is_empty());
    for spot in recognition
        .strangers_shown()
        .iter()
        .flat_map(stranger_faces)
    {
        assert!(recognition.face(spot).is_some(), "{spot:?}");
    }
}

#[test]
fn an_unavailable_photo_finishes_loading_and_is_retried_on_the_next_visit() {
    let mut r = family();
    r.turn_on();
    let spot = *stranger_faces(&r.recognition().cast.strangers[0])
        .first()
        .unwrap();
    let path = r.recognition().cast.paths[&spot.photo][0].clone();
    let away = path.with_extension("away");
    fs::rename(&path, &away).unwrap();
    r.ask(Ask::OpenPage);
    assert!(r.recognition().faces_settled());
    assert!(r.recognition().face(&spot).is_none());

    r.h.key("Escape");
    fs::rename(away, path).unwrap();
    r.ask(Ask::OpenPage);
    assert!(r.recognition().face(&spot).is_some());
}

#[test]
fn a_refresh_that_finds_the_photo_elsewhere_retries_its_unavailable_face() {
    let mut r = family();
    r.turn_on();
    let spot = stranger_faces(&r.recognition().cast.strangers[0])[0];
    let path = r.recognition().cast.paths[&spot.photo][0].clone();
    let moved = path.with_file_name("moved.png");
    fs::rename(&path, &moved).unwrap();
    r.ask(Ask::OpenPage);
    assert!(r.recognition().face(&spot).is_none());

    fs::copy(r.h.path("5.png"), &path).unwrap();
    r.h.send(Message::WindowFocused);
    assert!(r.h.app.people_page().is_some());
    r.settle();
    assert_eq!(r.recognition().cast.paths[&spot.photo], [moved]);
    assert!(r.recognition().face(&spot).is_some());
}

#[test]
fn a_late_failure_from_before_refresh_cannot_hide_the_restored_photo() {
    let mut r = family();
    r.turn_on();
    let spot = stranger_faces(&r.recognition().cast.strangers[0])[0];
    let path = r.recognition().cast.paths[&spot.photo][0].clone();
    let away = path.with_extension("away");
    fs::rename(&path, &away).unwrap();
    r.h.send(Message::Recognize(Ask::OpenPage));
    r.dispatch();
    let next = |r: &Recognized| r.heard.recv_timeout(Duration::from_secs(10)).unwrap();
    let failure = loop {
        let heard = next(&r);
        if matches!(&heard, Heard::Face { spot: old, picture: None, .. } if *old == spot) {
            break heard;
        }
        r.h.send(Message::Heard(heard));
    };

    fs::copy(away, &path).unwrap();
    r.h.send(Message::WindowFocused);
    assert!(r.h.app.people_page().is_some());
    r.dispatch();
    loop {
        let heard = next(&r);
        let fresh = matches!(heard, Heard::Cast { .. });
        r.h.send(Message::Heard(heard));
        if fresh {
            break;
        }
    }
    r.h.send(Message::Heard(failure));
    r.settle();
    assert!(r.recognition().face(&spot).is_some());
}

#[test]
fn an_in_flight_face_cannot_restore_a_picture_after_deleting_recognition_data() {
    let mut r = family();
    r.turn_on();
    r.h.send(Message::Recognize(Ask::OpenPage));
    r.dispatch();
    let face = r.heard.recv_timeout(Duration::from_secs(30)).unwrap();
    let Heard::Face {
        spot,
        picture: Some(_),
        ..
    } = face
    else {
        panic!("expected a face, got {face:?}");
    };
    r.ask(Ask::DeleteData);
    r.h.send(Message::Heard(face));
    assert!(r.recognition().face(&spot).is_none());
}

#[test]
fn nothing_moves_while_a_name_is_typed() {
    let mut r = family();
    r.turn_on();
    r.ask(Ask::OpenPage);
    let spot = r.recognition().cast.strangers[0].spots[0];
    r.ask(Ask::Draft(Naming::Stranger(spot), "A".into()));
    let before = r.recognition().cast.clone();
    fs::remove_file(r.h.dir.path().join("5.png")).unwrap();
    r.h.send(Message::Recognize(Ask::TryAgain));
    r.settle();
    assert_eq!(r.recognition().cast, before);
    r.ask(Ask::Draft(Naming::Stranger(spot), String::new()));
    assert_ne!(r.recognition().cast, before, "the news waited");
}

#[test]
fn renaming_to_a_taken_name_joins_them_and_stays_on_their_page() {
    let mut r = family();
    r.turn_on();
    let people: Vec<usize> = (0..3)
        .filter(|&at| r.recognition().cast.strangers[at].being == Being::Person)
        .collect();
    let first = r.name_stranger(people[0], "Ana");
    let at = r.recognition().cast.strangers.iter();
    let other = at.clone().position(|s| s.being == Being::Person).unwrap();
    let second = r.name_stranger(other, "Bo");
    r.ask(Ask::OpenPerson(second));
    r.ask(Ask::Draft(Naming::Person(second), "ana".into()));
    r.ask(Ask::Submit(Naming::Person(second)));
    assert_eq!(r.h.app.people_page().unwrap().open, Some(first));
    assert_eq!(r.recognition().known(first).unwrap().confirmed.len(), 4);
    assert_eq!(r.saved_names(), ["Ana"]);
}

#[test]
fn saved_details_that_disagree_keep_both_names_and_explain_why() {
    let mut r = family();
    let file = r.dirs.people_file();
    let original = "version = 1
[[person]]
id = 1
name = 'Ana'
being = 'person'
color = 'blue'
[[person]]
id = 2
name = 'Bo'
being = 'person'
color = 'red'
";
    fs::write(&file, original).unwrap();
    let people = People::load(&file).unwrap();
    r.h.app.recognition = Recognizing::new(Ok(people), Vec::new());
    r.has_models();
    r.turn_on();
    let id = r.id("Bo");
    r.ask(Ask::OpenPage);
    r.ask(Ask::OpenPerson(id));
    r.ask(Ask::Draft(Naming::Person(id), "Ana".into()));
    r.ask(Ask::Submit(Naming::Person(id)));
    let notice = r.h.app.notice_words().unwrap();
    assert!(notice.contains("saved details conflict"), "{notice}");
    assert_eq!(r.h.app.people_page().unwrap().open, Some(id));
    assert_eq!(r.saved_names(), ["Ana", "Bo"]);
    assert_eq!(fs::read_to_string(file).unwrap(), original);
}

#[test]
fn a_forget_confirmation_cannot_move_to_a_different_person() {
    let mut r = family();
    r.turn_on();
    let first = r.name_stranger(0, "Ana");
    let second = r.name_stranger(0, "Bo");
    r.ask(Ask::OpenPerson(first));
    r.ask(Ask::Forget(first));
    r.ask(Ask::Forget(second));
    assert_eq!(r.saved_names(), ["Ana", "Bo"]);
    r.ask(Ask::Draft(Naming::Person(first), "Anne".into()));
    r.ask(Ask::Submit(Naming::Person(first)));
    r.ask(Ask::Forget(first));
    assert_eq!(r.saved_names(), ["Anne", "Bo"]);
}

#[test]
fn a_late_confirmation_cannot_undo_a_refusal() {
    let (mut r, id) = named_dog();
    let refused = r.recognition().people.get(id).unwrap().refused[0];
    r.ask(Ask::Confirm(id, vec![refused]));
    assert_eq!(r.saved_names(), ["Rex"]);
    let people = People::load(&r.dirs.people_file()).unwrap();
    let rex = people.get(id).unwrap();
    assert!(rex.refused.contains(&refused));
    assert_eq!(rex.confirmed.len(), 1);
}

#[test]
fn a_name_is_forgotten_only_on_the_second_press() {
    let (mut r, id) = named_dog();
    r.ask(Ask::OpenPerson(id));
    r.ask(Ask::Forget(id));
    assert_eq!(r.saved_names(), ["Rex"]);
    r.ask(Ask::Forget(id));
    assert!(r.saved_names().is_empty());
    assert_eq!(r.h.app.people_page().unwrap().open, None);
    assert!(r.recognition().known(id).is_none());
}

#[test]
fn escape_goes_back_one_page_at_a_time() {
    let (mut r, id) = named_dog();
    r.ask(Ask::OpenPerson(id));
    r.h.key("Escape");
    assert_eq!(r.h.app.people_page().unwrap().open, None);
    r.h.key("Escape");
    assert!(matches!(r.h.app.route, Route::Grid));
}

#[test]
fn names_that_could_not_be_read_are_shown_as_locked_and_never_written() {
    let mut r = family();
    r.h.app.recognition = Recognizing::new(Err("a newer Crema wrote it".into()), Vec::new());
    r.has_models();
    r.turn_on();
    r.ask(Ask::OpenPage);
    let spot = r.recognition().cast.strangers[0].spots[0];
    r.ask(Ask::Draft(Naming::Stranger(spot), "Ana".into()));
    r.ask(Ask::Submit(Naming::Stranger(spot)));
    assert!(r.recognition().people.all().is_empty());
    assert!(!r.dirs.people_file().exists());
    let words = r.h.app.notice_words().unwrap();
    assert!(words.contains("a newer Crema wrote it"), "{words}");
}

#[test]
fn a_photo_the_models_must_see_reports_that_they_are_gone() {
    let mut r = family();
    image::RgbImage::from_pixel(9, 9, image::Rgb([1, 2, 3]))
        .save(r.h.dir.path().join("new.png"))
        .unwrap();
    r.ask(Ask::Pets(true));
    let reason = r
        .recognition()
        .failed
        .clone()
        .expect("no model to look with");
    assert!(reason.contains("dfine"), "{reason}");
    assert!(!r.recognition().is_looking());
    assert!(
        !r.recognition().missing(r.h.app.config.models()).is_empty(),
        "the settings offer the download"
    );
}

#[test]
fn turning_it_off_leaves_the_page_and_the_filter() {
    let mut r = family();
    r.turn_on();
    r.ask(Ask::Show(Some(Who::Species(Species::Bird))));
    r.ask(Ask::People(None));
    r.ask(Ask::OpenPage);
    r.ask(Ask::Pets(false));
    assert!(matches!(r.h.app.route, Route::Grid));
    assert_eq!(r.h.app.library.shown().len(), 5);
    assert!(r.recognition().cast.paths.is_empty());
}

#[test]
fn settings_can_delete_sightings_without_installed_models() {
    let mut r = family();
    r.ask(Ask::OpenSettings);
    assert!(!r.h.app.config.recognition.any());
    assert!(r.recognition().cast.paths.is_empty());
    assert!(r.recognition().has_data());
    r.ask(Ask::DeleteData);
    assert!(!r.dirs.sightings().exists());
    assert!(!r.recognition().has_data());
}

#[test]
fn settings_can_delete_an_unfinished_download_on_its_own() {
    let mut r = family();
    r.ask(Ask::DeleteData);
    fs::create_dir_all(r.dirs.models()).unwrap();
    let part = r.dirs.models().join(format!("{}.part", SUBJECT.name));
    fs::write(&part, b"unfinished").unwrap();
    r.ask(Ask::OpenSettings);
    assert!(r.recognition().has_data());
    r.ask(Ask::DeleteData);
    assert!(!part.exists());
    assert!(!r.recognition().has_data());
}

#[test]
fn deleting_sightings_leaves_unrelated_files_and_folders_alone() {
    let mut r = family();
    let dir = r.dirs.sightings();
    let other = dir.join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("notes"), b"keep me").unwrap();
    fs::write(dir.join("work.log"), b"also mine").unwrap();
    r.ask(Ask::DeleteData);
    assert_eq!(fs::read(other.join("notes")).unwrap(), b"keep me");
    assert_eq!(fs::read(dir.join("work.log")).unwrap(), b"also mine");
    assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
    assert!(!r.recognition().has_data());
}

#[test]
fn deleting_models_never_follows_a_link_to_another_folder() {
    let mut r = family();
    let dir = TempDir::new("elsewhere");
    let other = dir.path().join(SUBJECT.name);
    fs::write(&other, b"not ours").unwrap();
    std::os::unix::fs::symlink(dir.path(), r.dirs.models()).unwrap();
    r.ask(Ask::DeleteData);
    assert_eq!(fs::read(other).unwrap(), b"not ours");
    assert!(!r.dirs.sightings().exists());
    let notice = r.h.app.notice_words().unwrap();
    assert!(notice.contains("Not everything deleted"), "{notice}");
    assert!(notice.contains("models"), "{notice}");
    assert!(r.recognition().has_data());
}

#[test]
fn a_linked_sightings_folder_is_reported_instead_of_claiming_to_delete_it() {
    let mut r = family();
    let dir = r.dirs.sightings();
    let other = dir.with_file_name("another");
    fs::rename(&dir, &other).unwrap();
    std::os::unix::fs::symlink(&other, &dir).unwrap();
    r.ask(Ask::DeleteData);
    assert!(dir.is_symlink());
    assert!(other.join("photos.log").exists());
    let notice = r.h.app.notice_words().unwrap();
    assert!(notice.contains("Not everything deleted"), "{notice}");
    assert!(notice.contains("sightings"), "{notice}");
    assert!(r.recognition().has_data());
}

#[test]
fn deleting_the_data_turns_it_off_and_keeps_the_names() {
    let mut r = family();
    r.turn_on();
    r.name_stranger(0, "Ana");
    let model = PeopleModel::Small.files()[0];
    fs::create_dir_all(r.dirs.models()).unwrap();
    let file = r.dirs.models().join(model.name);
    fs::write(&file, vec![0; model.bytes as usize]).unwrap();
    let store = ModelStore::new(r.dirs.models());
    assert_eq!(store.here(), [model]);
    r.ask(Ask::Subjects(true));

    r.ask(Ask::DeleteData);
    assert!(r.h.app.config.models().is_empty());
    assert!(!r.h.app.config.recognition.any());
    assert!(!r.dirs.sightings().exists());
    assert!(!file.exists());
    assert_eq!(r.saved_names(), ["Ana"]);
    assert!(!r.recognition().has_data());
}

#[test]
fn selecting_subjects_downloads_its_own_model_and_looks_at_no_photo() {
    let mut r = family();
    r.h.send(Message::Recognize(Ask::Subjects(true)));
    assert!(r.h.orders.is_empty(), "{:?}", r.h.orders);
    assert!(r.h.saved.last().unwrap().select_subject);
    r.h.send(Message::Recognize(Ask::Download));
    let [Order::Download { files, .. }] = r.h.orders.as_slice() else {
        panic!("one download, not {:?}", r.h.orders);
    };
    assert_eq!(files, &[SUBJECT]);
    let settled = |r: &Recognized| r.recognition().settled(&r.h.app.config.recognition);
    assert!(!settled(&r), "it is still downloading");

    r.h.orders.clear();
    r.h.send(Message::Recognize(Ask::Subjects(false)));
    assert!(matches!(r.h.orders.as_slice(), [Order::CancelDownload]));
    assert_eq!(r.recognition().download, None);
    assert!(settled(&r), "no look is waited for");
}

#[test]
fn switching_subjects_leaves_a_failed_look_its_reason_and_its_way_to_try_again() {
    let mut r = stopped_look();
    let reason = r.recognition().failed.clone();
    assert!(reason.is_some());
    for on in [true, false] {
        r.ask(Ask::Subjects(on));
        assert_eq!(r.recognition().failed, reason);
    }
    r.ask(Ask::Subjects(true));
    r.h.send(Message::Recognize(Ask::Download));
    assert_eq!(r.recognition().failed, reason, "that is for other models");
}

#[test]
fn a_look_that_lacked_its_model_starts_again_once_that_is_downloaded() {
    let mut r = stopped_look();
    r.h.orders.clear();
    r.h.send(Message::Recognize(Ask::Download));
    let turn = r.download_turn();
    r.h.send(Message::Heard(Heard::Downloaded {
        turn,
        result: Ok(()),
    }));
    r.h.orders.clear();
    r.has_models();
    assert!(
        matches!(r.h.orders.as_slice(), [Order::Look { .. }]),
        "{:?}",
        r.h.orders
    );
    assert_eq!(r.recognition().failed, None);
}

/// A look that ended because the model of cats and dogs is gone.
fn stopped_look() -> Recognized {
    let mut r = family();
    image::RgbImage::from_pixel(9, 9, image::Rgb([1, 2, 3]))
        .save(r.h.dir.path().join("new.png"))
        .unwrap();
    r.ask(Ask::Pets(true));
    r
}

#[test]
fn a_missing_subject_model_does_not_hold_recognition_back() {
    let mut r = family();
    r.h.send(Message::Recognize(Ask::Subjects(true)));
    r.turn_on();
    assert_eq!(r.recognition().cast.strangers.len(), 3);
    let turn = r.recognition().progress;
    r.ask(Ask::Subjects(false));
    assert_eq!(
        r.recognition().progress,
        turn,
        "nor does it start a new look"
    );
    assert_eq!(r.recognition().cast.strangers.len(), 3);
}

#[test]
fn removing_a_folder_takes_its_photos_out() {
    let mut r = family();
    r.turn_on();
    assert_eq!(r.recognition().cast.paths.len(), 5);
    r.h.send(Message::RemoveFolder(0));
    r.settle();
    assert!(r.recognition().cast.paths.is_empty());
}

#[test]
fn every_page_and_state_draws() {
    let (mut r, id) = named_dog();
    let _ = r.h.app.view();
    r.ask(Ask::OpenPage);
    let _ = r.h.app.view();
    r.ask(Ask::OpenPerson(id));
    let _ = r.h.app.view();
    r.ask(Ask::Forget(id));
    let _ = r.h.app.view();
    r.ask(Ask::OpenSettings);
    let _ = r.h.app.view();
    r.h.send(Message::Heard(Heard::Models {
        here: Vec::new(),
        stored: false,
    }));
    let _ = r.h.app.view();
    r.h.send(Message::Recognize(Ask::Download));
    let _ = r.h.app.view();
}

#[test]
fn a_photo_that_moved_still_shows_the_animal_that_is_looked_at() {
    let mut r = family();
    r.turn_on();
    let mut keys = relocating::Keys::new();
    relocating::album_of_everything(&mut r.h, "Everything");
    r.h.relocate(&mut keys);
    r.settle();
    r.ask(Ask::Show(Some(Who::Species(Species::Bird))));
    assert_eq!(r.h.app.library.shown().len(), 1);
    let dir = r.h.dir.path();
    fs::create_dir(dir.join("birds")).unwrap();
    fs::rename(dir.join("5.png"), dir.join("birds/5.png")).unwrap();
    r.h.send(Message::WindowFocused);
    r.h.relocate(&mut keys);
    assert_eq!(r.h.app.library.shown().len(), 1);
}

#[test]
fn people_are_looked_for_again_in_a_photo_that_is_another_one_now() {
    let mut r = family();
    r.turn_on();
    assert_eq!(r.recognition().photo_count(Who::Species(Species::Bird)), 1);
    image::RgbImage::from_pixel(96, 48, image::Rgb([8, 9, 100]))
        .save(r.h.path("5.png"))
        .unwrap();
    r.h.orders.clear();
    r.h.send(Message::WindowFocused);
    let file = fs::metadata(r.h.path("5.png")).unwrap().len();
    assert_eq!(r.h.meta("5.png").size, file, "the window knows");
    assert!(
        r.h.orders.iter().any(|o| matches!(o, Order::Look { .. })),
        "no look was asked for; the new 5.png still counts as a bird: {}",
        r.recognition().photo_count(Who::Species(Species::Bird))
    );
}
