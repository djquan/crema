//! Finds people and animals in a picture and tells individuals apart, on this machine only.
//! It takes pixels and model bytes and touches neither the disk nor the network.

mod animals;
mod embedding;
mod faces;
mod group;
mod net;
mod pets;
mod rect;
mod subject;
mod warp;

use std::sync::Arc;

use image::RgbImage;
use rten::ThreadPool;

pub use embedding::Embedding;
pub use faces::FaceModel;
pub use group::{Grouping, Known, Thresholds, group};
pub use rect::Rect;

/// The long edge pictures are best shown to [`Eyes::look`] at. Faces in a group photo are
/// lost in a smaller one, and a larger one is shrunk to this.
pub const LOOK_EDGE: u32 = 1600;

#[derive(Debug, thiserror::Error)]
pub enum VisionError {
    #[error("the {model} model could not be loaded: {reason}")]
    Load { model: &'static str, reason: String },
    #[error("the {model} model failed: {reason}")]
    Run { model: &'static str, reason: String },
}

/// The kinds of animal the detector knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Species {
    Cat,
    Dog,
    Bird,
    Horse,
    Sheep,
    Cow,
    Elephant,
    Bear,
    Zebra,
    Giraffe,
}

impl Species {
    pub const ALL: [Species; 10] = [
        Species::Cat,
        Species::Dog,
        Species::Bird,
        Species::Horse,
        Species::Sheep,
        Species::Cow,
        Species::Elephant,
        Species::Bear,
        Species::Zebra,
        Species::Giraffe,
    ];

    /// Whether the pet model was taught to tell individuals of this species apart.
    pub fn has_individuals(self) -> bool {
        matches!(self, Species::Cat | Species::Dog)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Person,
    Animal(Species),
}

/// One face or animal in a picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Sighting {
    pub kind: Kind,
    /// Where it is, in fractions of the upright picture.
    pub rect: Rect,
    /// How sure the detector is, 0 to 1.
    pub score: f32,
    /// What tells this individual from others. `None` for an animal known only by species,
    /// and for a face too small to recognize.
    pub embedding: Option<Embedding>,
}

/// The bytes of the models for people: the detector and the recognizer.
pub struct PeopleModels {
    pub detector: Vec<u8>,
    pub recognizer: Vec<u8>,
    pub recognizer_kind: FaceModel,
}

/// The bytes of the models for animals: the detector and the recognizer of cats and dogs.
pub struct PetModels {
    pub detector: Vec<u8>,
    pub recognizer: Vec<u8>,
}

/// The loaded models. Holds up to half a gigabyte, so load it for a batch and drop it after.
pub struct Eyes {
    faces: Option<(faces::Finder, faces::Reader)>,
    animals: Option<(animals::Finder, pets::Reader)>,
    pool: Arc<ThreadPool>,
}

impl Eyes {
    /// Loads whichever models are given. Runs use at most `threads` threads.
    pub fn open(
        people: Option<PeopleModels>,
        pets: Option<PetModels>,
        threads: usize,
    ) -> Result<Eyes, VisionError> {
        let faces = people
            .map(|m| {
                Ok::<_, VisionError>((
                    faces::Finder::load(&m.detector)?,
                    faces::Reader::load(m.recognizer_kind, m.recognizer)?,
                ))
            })
            .transpose()?;
        let animals = pets
            .map(|m| {
                Ok::<_, VisionError>((
                    animals::Finder::load(m.detector)?,
                    pets::Reader::load(m.recognizer)?,
                ))
            })
            .transpose()?;
        Ok(Eyes {
            faces,
            animals,
            pool: Arc::new(ThreadPool::with_num_threads(threads.max(1))),
        })
    }

    /// Everyone in `picture`, which must be upright: people first, each kind by falling score.
    pub fn look(&self, picture: &RgbImage) -> Result<Vec<Sighting>, VisionError> {
        let mut seen = Vec::new();
        if picture.width() == 0 || picture.height() == 0 {
            return Ok(seen);
        }
        if let Some((finder, reader)) = &self.faces {
            for face in finder.find(picture, &self.pool)? {
                let rect = face.rect.fraction_of(picture);
                if !rect.is_fraction() || !face.score.is_finite() {
                    continue;
                }
                seen.push(Sighting {
                    kind: Kind::Person,
                    rect,
                    score: face.score,
                    embedding: reader.read(picture, &face, &self.pool)?,
                });
            }
        }
        if let Some((finder, reader)) = &self.animals {
            for animal in finder.find(picture, &self.pool)? {
                let rect = animal.rect.fraction_of(picture);
                if !rect.is_fraction() || !animal.score.is_finite() {
                    continue;
                }
                let embedding = if animal.species.has_individuals() {
                    Some(reader.read(picture, animal.rect, &self.pool)?)
                } else {
                    None
                };
                seen.push(Sighting {
                    kind: Kind::Animal(animal.species),
                    rect,
                    score: animal.score,
                    embedding,
                });
            }
        }
        Ok(seen)
    }
}

/// The loaded model that cuts out what a picture is of. A cut takes up to 2 GB for a few
/// seconds.
pub struct Cutter {
    finder: subject::Finder,
    pool: Arc<ThreadPool>,
}

impl Cutter {
    /// Loads the model. Runs use at most `threads` threads.
    pub fn open(model: Vec<u8>, threads: usize) -> Result<Cutter, VisionError> {
        Ok(Cutter {
            finder: subject::Finder::load(model)?,
            pool: Arc::new(ThreadPool::with_num_threads(threads.max(1))),
        })
    }

    /// The sides of the map that `cut` makes.
    pub const SIDE: u32 = subject::SIDE;

    /// How much each place of `picture`, which must be upright, belongs to its subject, 0 to
    /// 1, as the rows of a square map stretched over it.
    pub fn cut(&self, picture: &RgbImage) -> Result<Vec<f32>, VisionError> {
        self.finder.find(picture, &self.pool)
    }
}
