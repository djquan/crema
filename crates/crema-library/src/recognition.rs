//! Looks at the photos for faces and animals, and works out who is who.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crema_core::{Asset, group_into_assets};
use crema_vision::{Embedding, Eyes, Kind, LOOK_EDGE, Species, Thresholds, group};

use crate::models::{PeopleModel, Recognition};
use crate::people::{Being, People, PersonId, Spot};
use crate::scan::{Root, walk};
use crate::sightings::{PhotoKey, PhotoKeys, Sightings, Subject};
use crate::thumbs::unedited;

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

    fn lacks(&self, subject: Subject, key: PhotoKey) -> bool {
        self.seen
            .iter()
            .any(|(s, seen)| *s == subject && seen.get(key).is_none())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    /// Photos that could not be read. They are tried again the next time.
    pub failed: usize,
}

/// Looks at every photo under `roots` that `index` lacks, with the models in `eyes`, telling
/// `progress` after each. Stops early once `cancel` is set; the next call goes on from there.
/// `index` is held only between photos.
pub fn look_through(
    index: &Mutex<Index>,
    eyes: &[(Subject, Eyes)],
    roots: &[Root],
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> io::Result<Progress> {
    let mut assets = Vec::new();
    for listing in walk(roots) {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Progress::default());
        }
        // The library scan reports folders that cannot be listed.
        if let Ok(listing) = listing {
            assets.extend(group_into_assets(listing.files));
        }
    }
    let mut at = Progress {
        total: assets.len(),
        ..Progress::default()
    };
    progress(at);
    for asset in &assets {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if !look(index, eyes, asset)? {
            at.failed += 1;
        }
        at.done += 1;
        progress(at);
    }
    Ok(at)
}

/// Looks at one photo. `false` when it could not be read; an error when what was seen could
/// not be saved, which would fail for every other photo too.
fn look(index: &Mutex<Index>, eyes: &[(Subject, Eyes)], asset: &Asset) -> io::Result<bool> {
    let path = asset.primary().path();
    let Ok(key) = locked(index).keys.key(path) else {
        return Ok(false);
    };
    let wanted: Vec<_> = {
        let index = locked(index);
        eyes.iter()
            .filter(|(subject, _)| index.lacks(*subject, key))
            .collect()
    };
    if wanted.is_empty() {
        return Ok(true);
    }
    let Ok(picture) = unedited(asset, LOOK_EDGE) else {
        return Ok(false);
    };
    for (subject, eyes) in wanted {
        // The models run on whatever a file holds, and one bad photo must not end the scan.
        let Ok(Ok(found)) = catch_unwind(AssertUnwindSafe(|| eyes.look(&picture))) else {
            return Ok(false);
        };
        let mut index = locked(index);
        if let Some((_, seen)) = index.seen.iter_mut().find(|(s, _)| s == subject) {
            seen.insert(key, found)?;
        }
    }
    Ok(true)
}

/// Both files are whole after every step, so a holder that panicked left nothing half done.
fn locked(index: &Mutex<Index>) -> MutexGuard<'_, Index> {
    index.lock().unwrap_or_else(PoisonError::into_inner)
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
    pub fn of(index: &Index, people: &People, paths: impl IntoIterator<Item = PathBuf>) -> Cast {
        let mut cast = Cast::default();
        for path in paths {
            if let Some(key) = index.keys.known(&path) {
                cast.paths.entry(key).or_default().push(path);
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
            said.iter()
                .filter_map(|s| {
                    let near = in_photo.get(&s.photo)?.iter().copied();
                    near.filter(|&i| self.spots[i].is(s)).max_by(|&a, &b| {
                        let overlap = |i: usize| self.spots[i].rect.overlap(s.rect);
                        overlap(a).total_cmp(&overlap(b))
                    })
                })
                .collect()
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
fn limits(subject: Subject) -> Thresholds {
    match subject {
        // SFace's authors take two faces for one person from 0.363. A group compares many
        // pairs, so a chance likeness is far more frequent and the bar is higher.
        Subject::People(PeopleModel::Small) => Thresholds {
            name: 0.45,
            join: 0.45,
            lead: 0.05,
        },
        Subject::People(PeopleModel::Large) => Thresholds {
            name: 0.4,
            join: 0.4,
            lead: 0.05,
        },
        Subject::Pets => Thresholds {
            name: 0.6,
            join: 0.65,
            lead: 0.05,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sightings::tests::{Folder, sighting};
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
        let before = Cast::of(&index, &people, paths.clone());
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
        let cast = Cast::of(&index, &people, paths.clone());
        assert_eq!(cast.known.len(), 1);
        assert_eq!(
            (cast.known[0].id, &cast.known[0].confirmed),
            (id, &vec![ana])
        );
        assert_eq!(cast.known[0].alike.len(), 1);
        assert_eq!(cast.known[0].alike[0].photo, key(1));
        assert_eq!(cast.strangers.len(), 2, "the dog and the other person");

        people.refuse(id, cast.known[0].alike[0]);
        let cast = Cast::of(&index, &people, paths);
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
        let cast = Cast::of(&index, &People::default(), paths);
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
        let cast = Cast::of(&index, &People::default(), paths.clone());
        assert_eq!(cast.strangers[0].spots.len(), 2, "a copy is the same photo");
        assert_eq!(cast.paths.len(), 2);
        assert_eq!(cast.paths.values().map(Vec::len).sum::<usize>(), 3);
        paths.remove(1);
        let cast = Cast::of(&index, &People::default(), paths);
        assert!(
            cast.strangers.is_empty(),
            "seen in one photo of the library"
        );
    }

    #[test]
    fn a_scan_counts_photos_it_cannot_read_and_goes_on() {
        let folder = Folder::new("scan");
        let photos = folder.0.join("photos");
        std::fs::create_dir(&photos).unwrap();
        image::RgbImage::new(64, 48)
            .save(photos.join("a.png"))
            .unwrap();
        std::fs::write(photos.join("b.jpg"), b"not a photo").unwrap();
        let roots = [Root {
            path: photos,
            subfolders: true,
        }];
        let index = Mutex::new(Index::open(&folder.0.join("data"), &wanted()).unwrap());
        let nothing = Eyes::open(None, None, 1).unwrap();
        let eyes = [(Subject::Pets, nothing)];
        let mut told = Vec::new();
        let go = AtomicBool::new(false);
        let end = look_through(&index, &eyes, &roots, &go, |p| told.push(p)).unwrap();
        let whole = Progress {
            done: 2,
            total: 2,
            failed: 1,
        };
        assert_eq!(end, whole);
        assert_eq!(told.len(), 3);
        assert_eq!(locked(&index).seen[1].1.iter().count(), 1);

        go.store(true, Ordering::Relaxed);
        let end = look_through(&index, &eyes, &roots, &go, |_| {}).unwrap();
        assert_eq!(end.done, 0, "cancelled");
    }
}
