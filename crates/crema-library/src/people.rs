//! The names the user gave to people and pets, in `people.toml`. This is their work and
//! cannot be found again, so a file this version does not understand is never written over.
//!
//! A face is remembered as a place in a photo, not by a model's vector, so names outlive a
//! change of model.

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

mod corners {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(rect: &Rect, serializer: S) -> Result<S::Ok, S::Error> {
        [rect.x, rect.y, rect.width, rect.height].serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Rect, D::Error> {
        let [x, y, width, height] = Deserialize::deserialize(deserializer)?;
        Ok(Rect {
            x,
            y,
            width,
            height,
        })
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

    /// Says that `spots` are the `being` called `name`, who may be new. A spot belongs to one
    /// name, so it leaves any other. `None`, changing nothing, for a blank name.
    pub fn name(&mut self, being: Being, name: &str, spots: &[Spot]) -> Option<PersonId> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let id = self.called(being, name).unwrap_or_else(|| {
            let id = PersonId(self.all.iter().map(|p| p.id.0 + 1).max().unwrap_or(1));
            self.all.push(Person {
                id,
                name: name.to_owned(),
                being,
                confirmed: Vec::new(),
                refused: Vec::new(),
                unknown: UnknownSettings::default(),
            });
            id
        });
        for person in &mut self.all {
            person.confirmed.retain(|s| !spots.iter().any(|n| n.is(s)));
            if person.id == id {
                person.refused.retain(|s| !spots.iter().any(|n| n.is(s)));
                person.confirmed.extend(spots);
            }
        }
        Some(id)
    }

    /// Says that `spot` is not `id`.
    pub fn refuse(&mut self, id: PersonId, spot: Spot) {
        if let Some(person) = self.all.iter_mut().find(|p| p.id == id) {
            person.confirmed.retain(|s| !s.is(&spot));
            if !person.refused.iter().any(|s| s.is(&spot)) {
                person.refused.push(spot);
            }
        }
    }

    /// Calls `id` something else. A name already taken joins the two, and the one who had it
    /// stays. Returns who `id` is now, or `None`, changing nothing, for a blank name.
    pub fn rename(&mut self, id: PersonId, name: &str) -> Option<PersonId> {
        let name = name.trim();
        let being = self.get(id)?.being;
        if name.is_empty() {
            return None;
        }
        match self.called(being, name).filter(|&other| other != id) {
            Some(other) => {
                let at = self.all.iter().position(|p| p.id == id)?;
                let gone = self.all.remove(at);
                let kept = self.all.iter_mut().find(|p| p.id == other)?;
                // The user has now said both are one, which outweighs an older refusal.
                kept.refused
                    .retain(|s| !gone.confirmed.iter().any(|c| c.is(s)));
                let refused = gone.refused.into_iter();
                let refused = refused.filter(|s| !kept.confirmed.iter().any(|c| c.is(s)));
                kept.refused.extend(refused.collect::<Vec<_>>());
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
        let same = |p: &&Person| p.being == being && p.name.to_lowercase() == folded;
        self.all.iter().find(same).map(|p| p.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sightings::tests::Folder;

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
        people.refuse(anna, spot(3, 0.5));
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
