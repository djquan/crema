//! The names the user gave to people and pets, in `people.toml`. This is their work and
//! cannot be found again, so a file this version does not understand is never written over.
//!
//! A face is remembered as a place in a photo, not by a model's vector, so names outlive a
//! change of model.

use std::collections::HashSet;
#[cfg(test)]
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crema_vision::{Kind, Rect, Species};
use serde::{Deserialize, Serialize};

use crate::sightings::PhotoKey;
use crate::{UnknownSettings, private_dir};

const VERSION: u32 = 1;
/// How far two boxes must overlap to be the same face found by two models.
const SAME_FACE: f32 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PersonId(pub u64);

/// Who can have a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Being {
    Person,
    Cat,
    Dog,
}

impl Being {
    pub fn of(kind: Kind) -> Option<Being> {
        match kind {
            Kind::Person => Some(Being::Person),
            Kind::Animal(Species::Cat) => Some(Being::Cat),
            Kind::Animal(Species::Dog) => Some(Being::Dog),
            Kind::Animal(_) => None,
        }
    }
}

/// A face, or an animal, at a place in a photo.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spot {
    pub photo: PhotoKey,
    #[serde(rename = "at", with = "corners")]
    pub rect: Rect,
}

impl Spot {
    /// The same for the same spot only, to look one up by.
    pub fn key(&self) -> (PhotoKey, [u32; 4]) {
        let Rect {
            x,
            y,
            width,
            height,
        } = self.rect;
        (self.photo, [x, y, width, height].map(f32::to_bits))
    }

    pub fn is(&self, other: &Spot) -> bool {
        self.photo == other.photo && self.rect.overlap(other.rect) >= SAME_FACE
    }
}

/// Look up large batches by photo while keeping the user's order in the saved lists.
enum Matches<'a> {
    Few(&'a [Spot]),
    ByPhoto(Vec<&'a Spot>),
}

impl<'a> Matches<'a> {
    fn new(spots: &'a [Spot]) -> Self {
        if spots.len() <= 64 {
            return Self::Few(spots);
        }
        let mut sorted: Vec<_> = spots.iter().collect();
        sorted.sort_unstable_by_key(|s| s.photo);
        Self::ByPhoto(sorted)
    }

    fn remove_from(&self, saved: &mut Vec<Spot>) {
        match self {
            Self::Few([]) => {}
            Self::Few([one]) => saved.retain(|s| !one.is(s)),
            Self::Few(spots) => saved.retain(|s| !spots.iter().any(|n| n.is(s))),
            Self::ByPhoto(sorted) => saved.retain(|s| {
                let first = sorted.partition_point(|n| n.photo < s.photo);
                !sorted[first..]
                    .iter()
                    .take_while(|n| n.photo == s.photo)
                    .any(|n| n.is(s))
            }),
        }
    }
}

mod corners {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(rect: &Rect, serializer: S) -> Result<S::Ok, S::Error> {
        [rect.x, rect.y, rect.width, rect.height].serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Rect, D::Error> {
        let [x, y, width, height] = Deserialize::deserialize(deserializer)?;
        let rect = Rect {
            x,
            y,
            width,
            height,
        };
        if !rect.is_fraction() {
            return Err(serde::de::Error::custom("invalid face position"));
        }
        Ok(rect)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub id: PersonId,
    pub name: String,
    pub being: Being,
    /// Where the user said it is them.
    #[serde(default)]
    pub confirmed: Vec<Spot>,
    /// Where the user said it is not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<Spot>,
    #[serde(flatten)]
    pub unknown: UnknownSettings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct People {
    version: u32,
    #[serde(default, rename = "person")]
    all: Vec<Person>,
    #[serde(flatten)]
    unknown: UnknownSettings,
}

#[derive(Debug, thiserror::Error)]
pub enum PeopleError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{} could not be read, so names are left as they are: {reason}", path.display())]
    Unreadable { path: PathBuf, reason: String },
    #[error("could not encode the names: {0}")]
    Encode(#[from] toml::ser::Error),
}

impl Default for People {
    fn default() -> People {
        People {
            version: VERSION,
            all: Vec::new(),
            unknown: UnknownSettings::default(),
        }
    }
}

impl People {
    pub fn load(path: &Path) -> Result<People, PeopleError> {
        let unreadable = |reason: String| PeopleError::Unreadable {
            path: path.to_path_buf(),
            reason,
        };
        let text = match private_dir::read_text(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(People::default()),
            read => read.map_err(|e| unreadable(e.to_string()))?,
        };
        let people: People = toml::from_str(&text).map_err(|e| unreadable(e.message().into()))?;
        if people.version > VERSION {
            return Err(unreadable("a newer Crema wrote it".into()));
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for person in people.all() {
            if person.id.0 == 0 || !ids.insert(person.id) {
                return Err(unreadable("invalid or duplicate person ID".into()));
            }
            let name = person.name.trim().to_lowercase();
            if name.is_empty() || !names.insert((person.being, name)) {
                return Err(unreadable("blank or duplicate name".into()));
            }
        }
        Ok(people)
    }

    pub fn save(&self, path: &Path) -> Result<(), PeopleError> {
        let text = toml::to_string(self)?;
        let io_error = |source| PeopleError::Io {
            path: path.to_path_buf(),
            source,
        };
        private_dir::write_text(path, &text).map_err(io_error)
    }

    pub fn all(&self) -> &[Person] {
        &self.all
    }

    pub fn get(&self, id: PersonId) -> Option<&Person> {
        self.all.iter().find(|p| p.id == id)
    }

    /// Says that `spots` are the `being` called `name`, who may be new. A face has one name
    /// within its kind. People and pets can overlap in the same photo.
    pub fn name(&mut self, being: Being, name: &str, spots: &[Spot]) -> Option<PersonId> {
        let name = name.trim();
        if name.is_empty() || !spots.iter().all(|s| s.rect.is_fraction()) {
            return None;
        }
        let id = if let Some(id) = self.called(being, name) {
            id
        } else {
            let last = self.all.iter().map(|p| p.id.0).max().unwrap_or(0);
            let id = PersonId(last.checked_add(1)?);
            self.all.push(Person {
                id,
                name: name.to_owned(),
                being,
                confirmed: Vec::new(),
                refused: Vec::new(),
                unknown: UnknownSettings::default(),
            });
            id
        };
        let named = Matches::new(spots);
        for person in self.all.iter_mut().filter(|p| p.being == being) {
            named.remove_from(&mut person.confirmed);
            if person.id == id {
                named.remove_from(&mut person.refused);
                person.confirmed.extend(spots);
            }
        }
        Some(id)
    }

    /// Says that `spot` is not `id`.
    pub fn refuse(&mut self, id: PersonId, spot: Spot) {
        if spot.rect.is_fraction()
            && let Some(person) = self.all.iter_mut().find(|p| p.id == id)
        {
            person.confirmed.retain(|s| !s.is(&spot));
            if !person.refused.iter().any(|s| s.is(&spot)) {
                person.refused.push(spot);
            }
        }
    }

    /// Calls `id` something else. A name already taken joins the two, and the one who had it
    /// stays. A blank name or conflicting unknown fields leave both records intact.
    pub fn rename(&mut self, id: PersonId, name: &str) -> Option<PersonId> {
        let name = name.trim();
        let being = self.get(id)?.being;
        if name.is_empty() {
            return None;
        }
        match self.called(being, name).filter(|&other| other != id) {
            Some(other) => {
                let unknown = self.get(other)?.unknown.merged(&self.get(id)?.unknown)?;
                let at = self.all.iter().position(|p| p.id == id)?;
                let mut gone = self.all.remove(at);
                let kept = self.all.iter_mut().find(|p| p.id == other)?;
                kept.unknown = unknown;
                // The user has now said both are one, which outweighs an older refusal.
                if !kept.refused.is_empty() {
                    Matches::new(&gone.confirmed).remove_from(&mut kept.refused);
                }
                if !gone.refused.is_empty() {
                    Matches::new(&kept.confirmed).remove_from(&mut gone.refused);
                    Matches::new(&kept.refused).remove_from(&mut gone.refused);
                }
                kept.refused.extend(gone.refused);
                kept.confirmed.extend(gone.confirmed);
                Some(other)
            }
            None => {
                self.all.iter_mut().find(|p| p.id == id)?.name = name.to_owned();
                Some(id)
            }
        }
    }

    /// Forgets the name and everything said about it.
    pub fn forget(&mut self, id: PersonId) {
        self.all.retain(|p| p.id != id);
    }

    fn called(&self, being: Being, name: &str) -> Option<PersonId> {
        let folded = name.to_lowercase();
        let same = |p: &&Person| p.being == being && p.name.trim().to_lowercase() == folded;
        self.all.iter().find(same).map(|p| p.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir as Folder;

    fn spot(photo: u8, x: f32) -> Spot {
        let photo = PhotoKey::try_from(format!("{photo:02x}").repeat(16)).unwrap();
        let rect = Rect {
            x,
            y: 0.25,
            width: 0.125,
            height: 0.25,
        };
        Spot { photo, rect }
    }

    #[test]
    fn names_are_there_after_a_restart() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new("names");
        let path = folder.0.join("data/people.toml");
        assert_eq!(People::load(&path).unwrap(), People::default());
        let mut people = People::default();
        let ana = people
            .name(Being::Person, " Ana ", &[spot(1, 0.1), spot(2, 0.5)])
            .unwrap();
        people.refuse(ana, spot(3, 0.3));
        people.name(Being::Dog, "Ana", &[spot(4, 0.1)]).unwrap();
        people.save(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        let loaded = People::load(&path).unwrap();
        assert_eq!(loaded, people);
        assert_eq!(loaded.all().len(), 2, "a dog may share a person's name");
        assert_eq!(loaded.get(ana).unwrap().name, "Ana");
    }

    #[test]
    fn an_oversized_file_of_names_is_left_in_place() {
        let folder = Folder::new("large-list");
        let path = folder.0.join("people.toml");
        fs::File::create_new(&path)
            .unwrap()
            .set_len(1 << 30)
            .unwrap();
        let error = People::load(&path).unwrap_err();
        assert!(error.to_string().contains("larger than"));
        assert_eq!(fs::metadata(path).unwrap().len(), 1 << 30);
    }

    #[test]
    fn a_file_that_cannot_be_understood_is_an_error_not_an_empty_list() {
        let folder = Folder::new("newer");
        for text in ["version = 2\n", "version = 1\n[[person]]\nid = 1\n", "?"] {
            let path = folder.photo("people.toml", text.as_bytes());
            let error = People::load(&path).unwrap_err();
            assert!(matches!(error, PeopleError::Unreadable { .. }), "{error}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn ambiguous_names_and_unreadable_face_positions_are_left_untouched() {
        let folder = Folder::new("ambiguous-names");
        let known = "version = 1\n[[person]]\nid = 3\nname = 'Erin'\nbeing = 'person'\n";
        let photo = "00000000000000000000000000000001";
        for extra in [
            "[[person]]\nid = 3\nname = 'Lee'\nbeing = 'dog'".to_owned(),
            "[[person]]\nid = 4\nname = 'ERIN'\nbeing = 'person'".to_owned(),
            "[[person]]\nid = 0\nname = 'Lee'\nbeing = 'cat'".to_owned(),
            "[[person]]\nid = 1\nname = '  '\nbeing = 'cat'".to_owned(),
            format!("confirmed = [{{ photo = '{photo}', at = [nan, 0.1, 0.2, 0.3] }}]"),
            format!("refused = [{{ photo = '{photo}', at = [0.1, 0.1, 0.0, 0.3] }}]"),
            format!("refused = [{{ photo = '{photo}', at = [0.1, 0.9, 0.2, 0.3] }}]"),
            format!(
                "confirmed = [{{ photo = '{photo}', at = [0.1, 0.2, 0.2, 0.3], future = true }}]"
            ),
        ] {
            let text = format!("{known}{extra}\n");
            let path = folder.photo("people.toml", text.as_bytes());
            let error = People::load(&path).unwrap_err();
            assert!(matches!(error, PeopleError::Unreadable { .. }), "{error}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn merging_names_keeps_unrecognized_fields_or_refuses_a_conflict() {
        let folder = Folder::new("merge-details");
        for conflict in [false, true] {
            let other = if conflict {
                "color = 'red'"
            } else {
                "born = 2022"
            };
            let text = format!(
                "version = 1
[[person]]
id = 1
name = 'Ana'
being = 'cat'
color = 'blue'
[[person]]
id = 2
name = 'Anna'
being = 'cat'
{other}
"
            );
            let path = folder.photo("people.toml", text.as_bytes());
            let mut names = People::load(&path).unwrap();
            let original = names.clone();
            let renamed = names.rename(PersonId(2), "Ana");
            if conflict {
                assert_eq!(renamed, None);
                assert_eq!(names, original);
                assert_eq!(fs::read_to_string(path).unwrap(), text);
            } else {
                assert_eq!(renamed, Some(PersonId(1)));
                names.save(&path).unwrap();
                assert_eq!(People::load(&path).unwrap(), names);
                let saved = fs::read_to_string(path).unwrap();
                assert!(saved.contains("born = 2022") && saved.contains("color = \"blue\""));
            }
        }
    }

    #[test]
    fn what_a_later_version_adds_is_kept() {
        let text = "version = 1\ncolor = \"red\"\n\n[[person]]\nid = 7\nname = \"Bo\"\nbeing = \"cat\"\nconfirmed = []\nborn = 2019\n";
        let people: People = toml::from_str(text).unwrap();
        let again = toml::to_string(&people).unwrap();
        assert!(again.contains("born = 2019") && again.contains("color = \"red\""));
        let mut people = people;
        assert_eq!(people.name(Being::Cat, "New", &[]), Some(PersonId(8)));
    }

    #[test]
    fn naming_with_a_known_name_adds_to_them_whatever_the_case() {
        let mut people = People::default();
        let first = people.name(Being::Person, "Zoë", &[spot(1, 0.1)]);
        assert_eq!(people.name(Being::Person, "ZOË", &[spot(2, 0.1)]), first);
        assert_eq!(people.all().len(), 1);
        assert_eq!(people.all()[0].confirmed.len(), 2);
        assert_eq!(people.name(Being::Person, "  ", &[spot(3, 0.1)]), None);
        assert_eq!(people.all().len(), 1);
    }

    #[test]
    fn a_face_has_one_name_even_when_a_model_boxes_it_a_little_differently() {
        let mut people = People::default();
        let ana = people.name(Being::Person, "Ana", &[spot(1, 0.5)]).unwrap();
        let bo = people.name(Being::Person, "Bo", &[spot(1, 0.51)]).unwrap();
        assert!(people.get(ana).unwrap().confirmed.is_empty());
        assert_eq!(people.get(bo).unwrap().confirmed, [spot(1, 0.51)]);
        people.name(Being::Person, "Ana", &[spot(1, 0.1)]).unwrap();
        assert_eq!(people.get(bo).unwrap().confirmed.len(), 1, "another face");
    }

    #[test]
    fn naming_a_pet_does_not_erase_a_person_in_the_same_place() {
        let mut people = People::default();
        let person = people
            .name(Being::Person, "Robin", &[spot(1, 0.1)])
            .unwrap();
        let dog = people.name(Being::Dog, "Robin", &[spot(1, 0.11)]).unwrap();
        assert_eq!(people.get(person).unwrap().confirmed, [spot(1, 0.1)]);
        assert_eq!(people.get(dog).unwrap().confirmed, [spot(1, 0.11)]);
    }

    #[test]
    fn confirming_a_group_keeps_other_faces_in_each_photo_in_order() {
        let mut people = People::default();
        let both: Vec<_> = (0..120)
            .flat_map(|i| [spot(i, 0.1), spot(i, 0.6)])
            .collect();
        let ana = people.name(Being::Person, "Ana", &both).unwrap();
        let bo = people.name(Being::Person, "Bo", &[]).unwrap();
        people.refuse(bo, spot(42, 0.12));
        people.refuse(bo, spot(42, 0.61));
        let group: Vec<_> = (0..120).rev().map(|i| spot(i, 0.11)).collect();
        people.name(Being::Person, "Bo", &group).unwrap();
        let remaining: Vec<_> = (0..120).map(|i| spot(i, 0.6)).collect();
        assert_eq!(people.get(ana).unwrap().confirmed, remaining);
        assert_eq!(people.get(bo).unwrap().confirmed, group);
        assert_eq!(people.get(bo).unwrap().refused, [spot(42, 0.61)]);
    }

    #[test]
    fn the_last_word_on_a_face_counts() {
        let mut people = People::default();
        let ana = people.name(Being::Person, "Ana", &[spot(1, 0.5)]).unwrap();
        people.refuse(ana, spot(1, 0.5));
        people.refuse(ana, spot(1, 0.5));
        let refused = people.get(ana).unwrap();
        assert!(refused.confirmed.is_empty() && refused.refused.len() == 1);
        people.name(Being::Person, "Ana", &[spot(1, 0.5)]);
        let confirmed = people.get(ana).unwrap();
        assert!(confirmed.confirmed.len() == 1 && confirmed.refused.is_empty());
    }

    #[test]
    fn renaming_to_a_taken_name_joins_the_two() {
        let mut people = People::default();
        let ana = people.name(Being::Person, "Ana", &[spot(1, 0.5)]).unwrap();
        let anna = people.name(Being::Person, "Anna", &[spot(2, 0.5)]).unwrap();
        people.refuse(ana, spot(2, 0.5));
        people.refuse(ana, spot(3, 0.5));
        people.refuse(anna, spot(3, 0.51));
        people.refuse(anna, spot(1, 0.51));
        assert_eq!(people.rename(anna, "ana"), Some(ana));
        assert_eq!(people.all().len(), 1);
        let joined = people.get(ana).unwrap();
        assert_eq!(joined.confirmed, [spot(1, 0.5), spot(2, 0.5)]);
        assert_eq!(joined.refused, [spot(3, 0.5)]);
        assert_eq!(people.rename(ana, "Ana Maria"), Some(ana));
        assert_eq!(people.rename(ana, "ANA MARIA"), Some(ana));
        assert_eq!(people.get(ana).unwrap().name, "ANA MARIA");
        assert_eq!(people.rename(ana, " "), None);
        people.forget(ana);
        assert!(people.all().is_empty());
    }
}
