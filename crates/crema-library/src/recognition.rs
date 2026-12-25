//! Looks at the photos for faces and animals, and works out who is who.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crema_core::{Asset, File, group_into_assets};
use crema_io::FileStamp;
use crema_vision::{
    Cutter, Embedding, Eyes, Kind, LOOK_EDGE, Rect, Species, Thresholds, VisionError, group,
};
use image::{RgbImage, imageops};

use crate::models::{ModelError, ModelStore, PeopleModel, Recognition, SUBJECT};
use crate::people::{Being, People, PersonId, Spot};
use crate::scan::{Root, walk};
use crate::sightings::{PhotoKey, PhotoKeys, Sightings, Subject};
use crate::thumbs::{ThumbError, unedited};

/// Everything seen so far for the subjects that are turned on.
pub struct Index {
    keys: PhotoKeys,
    seen: Vec<(Subject, Sightings)>,
}

impl Index {
    /// Opens the files in `dir`, creating them as needed.
    pub fn open(dir: &Path, wanted: &Recognition) -> io::Result<Index> {
        let people = wanted.people.map(Subject::People);
        let pets = wanted.pets.then_some(Subject::Pets);
        Ok(Index {
            keys: PhotoKeys::open(dir)?,
            seen: people
                .into_iter()
                .chain(pets)
                .map(|subject| Ok((subject, Sightings::open(dir, subject)?)))
                .collect::<io::Result<_>>()?,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    /// Photos that could not be read. They are tried again the next time.
    pub failed: usize,
}

/// The photos under `roots`. Folders that cannot be listed are left out; the library scan
/// reports them.
pub fn photos(roots: &[Root], cancel: &AtomicBool) -> Vec<Asset> {
    walk(roots)
        .take_while(|_| !cancel.load(Ordering::Relaxed))
        .flatten()
        .flat_map(|listing| group_into_assets(listing.files))
        .collect()
}

/// Those of `photos` that `index` lacks something of. A file that cannot be read is among
/// them, so that a look counts it. This opens every file not known yet.
pub fn unseen(index: &mut Index, photos: Vec<Asset>, cancel: &AtomicBool) -> Vec<Asset> {
    index.keys.start_pass();
    let lacking = |photo: &Asset| {
        let Ok(key) = index.keys.key(photo.primary().path()) else {
            return true;
        };
        index.seen.iter().any(|(_, seen)| seen.get(key).is_none())
    };
    photos
        .into_iter()
        .take_while(|_| !cancel.load(Ordering::Relaxed))
        .filter(lacking)
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum EyesError {
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Vision(#[from] VisionError),
}

/// Loads the models for what is `wanted`, each to run on `threads` threads. They take a few
/// hundred megabytes, so they are not kept once a look is over.
pub fn open_eyes(
    models: &ModelStore,
    wanted: &Recognition,
    threads: usize,
) -> Result<Vec<(Subject, Eyes)>, EyesError> {
    let mut eyes = Vec::new();
    if let Some(model) = wanted.people {
        let people = Eyes::open(Some(models.people(model)?), None, threads)?;
        eyes.push((Subject::People(model), people));
    }
    if wanted.pets {
        eyes.push((
            Subject::Pets,
            Eyes::open(None, Some(models.pets()?), threads)?,
        ));
    }
    Ok(eyes)
}

/// Loads the model that cuts out what a picture is of.
pub fn open_cutter(models: &ModelStore, threads: usize) -> Result<Cutter, EyesError> {
    Ok(Cutter::open(models.read(&SUBJECT)?, threads)?)
}

/// Looks at each of `photos` with the models in `eyes`, telling `progress` after each how far
/// it is and what is seen by then. Stops early once `cancel` is set.
pub fn look_through(
    index: &mut Index,
    eyes: &[(Subject, Eyes)],
    photos: &[Asset],
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress, &Index),
) -> io::Result<Progress> {
    let mut at = Progress {
        total: photos.len(),
        ..Progress::default()
    };
    progress(at, index);
    for photo in photos {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if !look(index, eyes, photo)? {
            index.keys.invalidate(photo.primary().path());
            at.failed += 1;
        }
        at.done += 1;
        progress(at, index);
    }
    Ok(at)
}

/// Looks at one photo. `false` when it could not be read; an error when what was seen could
/// not be saved, which would fail for every other photo too.
fn look(index: &mut Index, eyes: &[(Subject, Eyes)], asset: &Asset) -> io::Result<bool> {
    let path = asset.primary().path();
    let Ok(key) = index.keys.key(path) else {
        return Ok(false);
    };
    let mut lacking: Vec<_> = index
        .seen
        .iter_mut()
        .filter(|(_, seen)| seen.get(key).is_none())
        .filter_map(|(subject, seen)| {
            let (_, eyes) = eyes.iter().find(|(s, _)| s == subject)?;
            Some((eyes, seen))
        })
        .collect();
    if lacking.is_empty() {
        return Ok(true);
    }
    let Ok(picture) = unedited(asset.primary(), LOOK_EDGE) else {
        return Ok(false);
    };
    if index.keys.unchanged(path) != Some(key) {
        return Ok(false);
    }
    for (eyes, seen) in &mut lacking {
        // The models run on whatever a file holds, and one bad photo must not end the scan.
        let Ok(Ok(found)) = catch_unwind(AssertUnwindSafe(|| eyes.look(&picture))) else {
            return Ok(false);
        };
        seen.insert(key, found)?;
    }
    Ok(true)
}

/// The part of the photo at `path` around `spot`, square and `edge` pixels a side at most.
pub fn cut_out(path: &Path, spot: &Spot, edge: u32) -> Result<RgbImage, ThumbError> {
    let io_error = |source| ThumbError::Io {
        path: path.to_path_buf(),
        source,
    };
    let primary =
        File::new(path.to_owned()).ok_or_else(|| io_error(io::ErrorKind::InvalidInput.into()))?;
    let before = FileStamp::opened(path).map_err(io_error)?;
    let verify = || {
        if PhotoKey::of(path).map_err(io_error)? != spot.photo
            || FileStamp::read(path).map_err(io_error)? != before
        {
            return Err(io_error(io::Error::other(
                "photo changed since recognition",
            )));
        }
        Ok(())
    };
    verify()?;
    let picture = unedited(&primary, LOOK_EDGE)?;
    verify()?;
    let (x, y, side) = around(spot.rect, picture.width(), picture.height());
    let part = imageops::crop_imm(&picture, x, y, side, side).to_image();
    Ok(if side > edge {
        imageops::thumbnail(&part, edge, edge)
    } else {
        part
    })
}

/// The corner and side of a square in a `width` by `height` picture that shows `rect` with
/// some room around it.
fn around(rect: Rect, width: u32, height: u32) -> (u32, u32, u32) {
    const ROOM: f32 = 1.5;
    let (w, h) = (width as f32, height as f32);
    let side = (rect.width * w).max(rect.height * h) * ROOM;
    let side = side.round().clamp(1.0, w.min(h).max(1.0));
    let corner = |at: f32, length: f32, limit: f32| {
        ((at + length / 2.0) * limit - side / 2.0)
            .round()
            .clamp(0.0, limit - side)
    };
    (
        corner(rect.x, rect.width, w) as u32,
        corner(rect.y, rect.height, h) as u32,
        side as u32,
    )
}

/// Someone with a name, and where they are.
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    pub id: PersonId,
    /// Where the user said it is them.
    pub confirmed: Vec<Spot>,
    /// Where it looks like them, most alike first.
    pub alike: Vec<Spot>,
}

/// Someone seen more than once who has no name.
#[derive(Clone, Debug, PartialEq)]
pub struct Stranger {
    pub being: Being,
    pub spots: Vec<Spot>,
}

/// Who is in which photo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cast {
    pub known: Vec<Known>,
    /// The one seen most first.
    pub strangers: Vec<Stranger>,
    /// The photos each species is in.
    pub animals: BTreeMap<Species, Vec<PhotoKey>>,
    /// Where each photo is. Copies of one photo share a key.
    pub paths: HashMap<PhotoKey, Vec<PathBuf>>,
}

impl Cast {
    /// Works out who is in the photos at `paths` from what has been seen so far. This
    /// compares every face with every other, so it belongs on a thread of its own.
    pub fn of(index: &Index, people: &People, paths: &[PathBuf]) -> Cast {
        let mut cast = Cast::default();
        for path in paths {
            if let Some(key) = index.keys.checked(path) {
                cast.paths.entry(key).or_default().push(path.clone());
            }
        }
        let mut photos: Vec<PhotoKey> = cast.paths.keys().copied().collect();
        photos.sort_unstable();
        let mut faces: BTreeMap<Being, Faces> = BTreeMap::new();
        for (subject, seen) in &index.seen {
            for &photo in &photos {
                for sighting in seen.get(photo).unwrap_or_default() {
                    if let Kind::Animal(species) = sighting.kind {
                        let photos = cast.animals.entry(species).or_default();
                        if photos.last() != Some(&photo) {
                            photos.push(photo);
                        }
                    }
                    if let Some(being) = Being::of(sighting.kind)
                        && let Some(vector) = &sighting.embedding
                    {
                        let faces = faces.entry(being).or_insert_with(|| Faces::by(*subject));
                        let rect = sighting.rect;
                        faces.spots.push(Spot { photo, rect });
                        faces.vectors.push(vector);
                    }
                }
            }
        }
        for person in people.all() {
            // A name given to a face the model in use does not see still counts.
            let here = |s: &&Spot| cast.paths.contains_key(&s.photo);
            cast.known.push(Known {
                id: person.id,
                confirmed: person.confirmed.iter().filter(here).copied().collect(),
                alike: Vec::new(),
            });
        }
        for (being, faces) in faces {
            faces.sort_into(&mut cast, being, people);
        }
        cast.strangers
            .sort_by_key(|s| std::cmp::Reverse(s.spots.len()));
        cast
    }
}

/// The faces of one kind of being, with their vectors.
struct Faces<'a> {
    limits: Thresholds,
    spots: Vec<Spot>,
    vectors: Vec<&'a Embedding>,
}

impl Faces<'_> {
    fn by(subject: Subject) -> Self {
        Faces {
            limits: limits(subject),
            spots: Vec::new(),
            vectors: Vec::new(),
        }
    }

    fn sort_into(self, cast: &mut Cast, being: Being, people: &People) {
        let mut in_photo: HashMap<PhotoKey, Vec<usize>> = HashMap::new();
        for (i, spot) in self.spots.iter().enumerate() {
            in_photo.entry(spot.photo).or_default().push(i);
        }
        let find = |said: &[Spot]| -> Vec<usize> {
            let mut found: Vec<_> = said
                .iter()
                .filter_map(|s| {
                    let near = in_photo.get(&s.photo)?.iter().copied();
                    near.filter(|&i| self.spots[i].is(s)).max_by(|&a, &b| {
                        let overlap = |i: usize| self.spots[i].rect.overlap(s.rect);
                        overlap(a).total_cmp(&overlap(b))
                    })
                })
                .collect();
            // A new model can find one face where an older model found two.
            found.sort_unstable();
            found.dedup();
            found
        };
        let (places, known): (Vec<usize>, Vec<crema_vision::Known>) = people
            .all()
            .iter()
            .enumerate()
            .filter(|(_, person)| person.being == being)
            .map(|(at, person)| {
                let known = crema_vision::Known {
                    confirmed: find(&person.confirmed),
                    refused: find(&person.refused),
                };
                (at, known)
            })
            .unzip();
        let found = group(&self.vectors, &known, self.limits);
        let spots = |of: Vec<usize>| of.into_iter().map(|i| self.spots[i]).collect();
        for (at, alike) in places.into_iter().zip(found.alike) {
            cast.known[at].alike = spots(alike);
        }
        let strangers = found.strangers.into_iter();
        cast.strangers.extend(strangers.map(|group| Stranger {
            being,
            spots: spots(group),
        }));
    }
}

/// How alike two sightings must be under each model.
///
/// People were tuned on 9,164 photos of 1,680 people from Labeled Faces in the Wild. With one
/// confirmed face each, the small model found 96% of the others and 1.1% of its names were
/// wrong; the large one found 87% and 0.5%.
///
/// Pets were tuned on DogFaceNet, 7,904 photos of 1,392 dogs. Among three dogs, 88% were found
/// and 5% of the names were wrong; among ten, 83% and 15%. So a pet's name is only ever
/// offered, for the user to confirm.
fn limits(subject: Subject) -> Thresholds {
    match subject {
        Subject::People(PeopleModel::Small) => Thresholds {
            name: 0.45,
            join: 0.45,
            lead: 0.05,
        },
        Subject::People(PeopleModel::Large) => Thresholds {
            name: 0.45,
            join: 0.4,
            lead: 0.05,
        },
        Subject::Pets => Thresholds {
            name: 0.58,
            join: 0.75,
            lead: 0.05,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sightings::tests::sighting;
    use crate::testing::TempDir as Folder;
    use crema_vision::Sighting;

    fn wanted() -> Recognition {
        Recognition {
            people: Some(PeopleModel::Small),
            pets: true,
            ..Recognition::default()
        }
    }

    /// An index in which each of `photos` was looked at and `seen` in it.
    fn index(folder: &Folder, photos: &[(&str, Vec<Sighting>)]) -> (Index, Vec<PathBuf>) {
        let mut index = Index::open(&folder.0.join("data"), &wanted()).unwrap();
        let mut paths = Vec::new();
        for (name, seen) in photos {
            let path = folder.photo(name, name.as_bytes());
            let key = index.keys.key(&path).unwrap();
            for (subject, sightings) in &mut index.seen {
                let of_subject = |s: &&Sighting| {
                    (s.kind == Kind::Person) == matches!(subject, Subject::People(_))
                };
                let seen = seen.iter().filter(of_subject).cloned().collect();
                sightings.insert(key, seen).unwrap();
            }
            paths.push(path);
        }
        (index, paths)
    }

    fn face(x: f32, vector: &[f32]) -> Sighting {
        sighting(Kind::Person, x, Some(vector))
    }

    const ANA: [f32; 3] = [1.0, 0.1, 0.0];
    const BO: [f32; 3] = [0.0, 0.1, 1.0];

    #[test]
    fn two_old_boxes_matching_one_new_face_only_vote_once() {
        let folder = Folder::new("one-vote");
        let (index, paths) = index(
            &folder,
            &[
                ("first.jpg", vec![face(0.2, &[1., 0., 0.])]),
                ("second.jpg", vec![face(0.2, &[0., 1., 0.])]),
                ("maybe.jpg", vec![face(0.2, &[0.75, 0., 0.66])]),
            ],
        );
        let at = |i: usize, x: f32| Spot {
            photo: index.keys.known(&paths[i]).unwrap(),
            rect: face(x, &ANA).rect,
        };
        let mut people = People::default();
        let said = [at(0, 0.175), at(1, 0.2), at(0, 0.225)];
        assert!(!said[0].is(&said[2]));
        people.name(Being::Person, "Ana", &said).unwrap();
        let cast = Cast::of(&index, &people, &paths);
        assert_eq!(cast.known[0].confirmed, said);
        assert!(cast.known[0].alike.is_empty());
    }

    #[test]
    fn a_name_given_once_is_found_in_the_other_photos() {
        let folder = Folder::new("cast");
        let dog = |x| sighting(Kind::Animal(Species::Dog), x, Some(&[1.0, 0.0, 0.1]));
        let bird = sighting(Kind::Animal(Species::Bird), 0.1, None);
        let (index, paths) = index(
            &folder,
            &[
                ("1.jpg", vec![face(0.1, &ANA), face(0.6, &BO), dog(0.3)]),
                ("2.jpg", vec![face(0.2, &ANA), bird.clone(), bird]),
                ("3.jpg", vec![face(0.3, &BO), dog(0.5)]),
            ],
        );
        let mut people = People::default();
        let before = Cast::of(&index, &people, &paths);
        assert_eq!(before.strangers.len(), 3, "{before:?}");
        assert!(before.strangers.iter().all(|s| s.spots.len() == 2));
        assert_eq!(before.animals[&Species::Bird].len(), 1, "once a photo");
        assert_eq!(before.animals[&Species::Dog].len(), 2);

        let key = |i: usize| index.keys.known(&paths[i]).unwrap();
        let ana = Spot {
            photo: key(0),
            rect: face(0.1, &ANA).rect,
        };
        let id = people.name(Being::Person, "Ana", &[ana]).unwrap();
        let cast = Cast::of(&index, &people, &paths);
        assert_eq!(cast.known.len(), 1);
        assert_eq!(
            (cast.known[0].id, &cast.known[0].confirmed),
            (id, &vec![ana])
        );
        assert_eq!(cast.known[0].alike.len(), 1);
        assert_eq!(cast.known[0].alike[0].photo, key(1));
        assert_eq!(cast.strangers.len(), 2, "the dog and the other person");

        people.refuse(id, cast.known[0].alike[0]);
        let cast = Cast::of(&index, &people, &paths);
        assert!(
            cast.known[0].alike.is_empty(),
            "the user said it is not her"
        );
    }

    #[test]
    fn a_dog_is_never_taken_for_a_person_or_a_cat() {
        let folder = Folder::new("beings");
        let one = |species| sighting(Kind::Animal(species), 0.4, Some(&ANA));
        let (index, paths) = index(
            &folder,
            &[
                ("1.jpg", vec![face(0.1, &ANA)]),
                ("2.jpg", vec![one(Species::Dog)]),
                ("3.jpg", vec![one(Species::Cat)]),
            ],
        );
        let cast = Cast::of(&index, &People::default(), &paths);
        assert!(cast.strangers.is_empty(), "{cast:?}");
    }

    #[test]
    fn only_photos_in_the_library_count_and_copies_share_what_was_seen() {
        let folder = Folder::new("present");
        let (mut index, mut paths) = index(
            &folder,
            &[
                ("1.jpg", vec![face(0.1, &ANA)]),
                ("2.jpg", vec![face(0.1, &ANA)]),
            ],
        );
        let copy = folder.photo("copy.jpg", b"1.jpg");
        index.keys.key(&copy).unwrap();
        paths.push(copy);
        paths.push(folder.0.join("never-seen.jpg"));
        let cast = Cast::of(&index, &People::default(), &paths);
        assert_eq!(cast.strangers[0].spots.len(), 2, "a copy is the same photo");
        assert_eq!(cast.paths.len(), 2);
        assert_eq!(cast.paths.values().map(Vec::len).sum::<usize>(), 3);
        paths.remove(1);
        let cast = Cast::of(&index, &People::default(), &paths);
        assert!(
            cast.strangers.is_empty(),
            "seen in one photo of the library"
        );
    }

    #[test]
    fn an_unreadable_photo_is_absent_from_every_cast_even_with_warm_sightings() {
        let folder = Folder::new("missing");
        let (warm, paths) = index(
            &folder,
            &[
                ("1.jpg", vec![face(0.1, &ANA)]),
                ("2.jpg", vec![face(0.1, &ANA)]),
            ],
        );
        drop(warm);
        let mut index = Index::open(&folder.0.join("data"), &wanted()).unwrap();
        let go = AtomicBool::new(false);
        let photos = group_into_assets(paths.clone());
        let cast = |index: &Index| Cast::of(index, &People::default(), &paths);
        assert!(unseen(&mut index, photos.clone(), &go).is_empty());
        assert_eq!(cast(&index).strangers.len(), 1);
        std::fs::remove_file(&paths[0]).unwrap();
        let todo = unseen(&mut index, photos.clone(), &go);
        assert_eq!(todo.len(), 1);
        let check = |index: &Index| {
            let found = cast(index);
            assert!(found.strangers.is_empty());
            assert_eq!(
                found.paths.into_values().flatten().collect::<Vec<_>>(),
                paths[1..]
            );
        };
        check(&index);
        let end = look_through(&mut index, &[], &todo, &go, |_, current| check(current)).unwrap();
        assert_eq!(end.failed, 1);
        folder.photo("1.jpg", b"1.jpg");
        assert!(unseen(&mut index, photos, &go).is_empty());
        assert_eq!(cast(&index).strangers.len(), 1);
    }

    #[test]
    fn a_scan_counts_photos_it_cannot_read_and_goes_on() {
        let folder = Folder::new("scan");
        let dir = folder.0.join("photos");
        std::fs::create_dir(&dir).unwrap();
        RgbImage::new(64, 48).save(dir.join("a.png")).unwrap();
        std::fs::write(dir.join("b.jpg"), b"not a photo").unwrap();
        let photos_of = |roots: &[Root]| photos(roots, &AtomicBool::new(false));
        let roots = [Root {
            path: dir,
            subfolders: true,
        }];
        let pets = Recognition {
            people: None,
            ..wanted()
        };
        let mut index = Index::open(&folder.0.join("data"), &pets).unwrap();
        let nothing = Eyes::open(None, None, 1).unwrap();
        let eyes = [(Subject::Pets, nothing)];
        let mut told = Vec::new();
        let go = AtomicBool::new(false);
        let todo = unseen(&mut index, photos_of(&roots), &go);
        assert_eq!(todo.len(), 2);
        let end = look_through(&mut index, &eyes, &todo, &go, |at, index| {
            told.push((at.done, index.seen[0].1.iter().count()));
        })
        .unwrap();
        let whole = Progress {
            done: 2,
            total: 2,
            failed: 1,
        };
        assert_eq!(end, whole);
        assert_eq!(told, [(0, 0), (1, 1), (2, 1)]);
        let again = unseen(&mut index, photos_of(&roots), &go);
        assert_eq!(again.len(), 1, "only the unreadable one is tried again");

        go.store(true, Ordering::Relaxed);
        let end = look_through(&mut index, &eyes, &todo, &go, |_, _| {}).unwrap();
        assert_eq!(end.done, 0, "cancelled");
        assert!(unseen(&mut index, todo, &go).is_empty());
        assert!(photos(&roots, &go).is_empty());
    }

    #[test]
    fn a_face_is_cut_out_square_and_inside_the_picture() {
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        assert_eq!(around(rect(0.4, 0.4, 0.1, 0.2), 1000, 500), (375, 175, 150));
        let (x, y, side) = around(rect(0.9, 0.0, 0.1, 0.1), 1000, 500);
        assert_eq!((x, y, side), (850, 0, 150), "moved in from the corner");
        assert_eq!(around(rect(0.0, 0.0, 1.0, 1.0), 300, 200), (50, 0, 200));
        assert_eq!(around(rect(0.5, 0.5, 0.0, 0.0), 1, 1), (0, 0, 1));
    }

    #[test]
    fn a_cut_out_shows_the_face_and_nothing_far_from_it() {
        let folder = Folder::new("cut-out");
        let mut picture = RgbImage::from_pixel(400, 300, image::Rgb([0, 0, 200]));
        for (_, _, pixel) in picture
            .enumerate_pixels_mut()
            .filter(|(x, y, _)| (100..200).contains(x) && (100..200).contains(y))
        {
            *pixel = image::Rgb([200, 0, 0]);
        }
        let path = folder.0.join("a.png");
        picture.save(&path).unwrap();
        let spot = Spot {
            photo: PhotoKey::of(&path).unwrap(),
            rect: Rect {
                x: 0.25,
                y: 1.0 / 3.0,
                width: 0.25,
                height: 1.0 / 3.0,
            },
        };
        let cut = cut_out(&path, &spot, 50).unwrap();
        assert_eq!(cut.dimensions(), (50, 50));
        assert_eq!(cut.get_pixel(25, 25).0, [200, 0, 0]);
        assert_eq!(cut.get_pixel(1, 1).0, [0, 0, 200]);
        assert!(cut_out(&folder.0.join("gone.png"), &spot, 50).is_err());
    }
}
