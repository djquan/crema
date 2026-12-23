//! Animals: D-FINE finds them and names their species.

use std::sync::Arc;

use image::RgbImage;
use image::imageops::{self, FilterType};
use rten::{Model, ThreadPool};

use crate::net::{Net, planes};
use crate::rect::keep_best;
use crate::{Rect, Species, VisionError};

const SIDE: u32 = 640;
/// How many things the detector was taught to name, and the first of the ten animals.
const CLASSES: usize = 80;
const FIRST_ANIMAL: usize = 14;
/// The animals in the detector's order.
const ORDER: [Species; 10] = [
    Species::Bird,
    Species::Cat,
    Species::Dog,
    Species::Horse,
    Species::Sheep,
    Species::Cow,
    Species::Elephant,
    Species::Bear,
    Species::Zebra,
    Species::Giraffe,
];
/// Finds something in 97.6% of 1672 pictures of dogs and in none of 1527 pictures of people. A
/// pine tree is still a bear at 0.67, but 0.7 would lose another 4% of the dogs.
const LEAST_SCORE: f32 = 0.6;
const MOST_OVERLAP: f32 = 0.7;

/// An animal, in pixels of the picture it was found in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Animal {
    pub species: Species,
    pub rect: Rect,
    pub score: f32,
}

pub(crate) struct Finder {
    net: Net,
    outputs: [String; 2],
}

impl Finder {
    pub fn load(bytes: Vec<u8>) -> Result<Finder, VisionError> {
        Ok(Finder {
            net: Net::new("animal detection", Model::load(bytes))?,
            outputs: ["logits", "pred_boxes"].map(String::from),
        })
    }

    pub fn find(
        &self,
        picture: &RgbImage,
        pool: &Arc<ThreadPool>,
    ) -> Result<Vec<Animal>, VisionError> {
        let shown = imageops::resize(picture, SIDE, SIDE, FilterType::Triangle);
        let input = planes(&shown, [0, 1, 2], |_, value| value / 255.0);
        let outputs = self.net.run(&input, &self.outputs, pool)?;
        let found = decode(&outputs[0], &outputs[1])
            .into_iter()
            .map(|animal| Animal {
                rect: animal
                    .rect
                    .scaled(picture.width() as f32, picture.height() as f32),
                ..animal
            })
            .collect();
        Ok(keep_best(found, MOST_OVERLAP, |a| (a.rect, a.score)))
    }
}

/// The animals in the detector's answer, boxed in fractions of the picture. An object it
/// takes more for something else, such as a toy, is not one.
fn decode(logits: &[f32], boxes: &[f32]) -> Vec<Animal> {
    let (logits, _) = logits.as_chunks::<CLASSES>();
    let (boxes, _) = boxes.as_chunks::<4>();
    logits
        .iter()
        .zip(boxes)
        .filter_map(|(logits, b)| {
            let (class, logit) = logits
                .iter()
                .copied()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(&b.1))?;
            let score = 1.0 / (1.0 + (-logit).exp());
            let species = *ORDER.get(class.checked_sub(FIRST_ANIMAL)?)?;
            (score >= LEAST_SCORE).then_some(Animal {
                species,
                rect: Rect {
                    x: b[0] - b[2] / 2.0,
                    y: b[1] - b[3] / 2.0,
                    width: b[2],
                    height: b[3],
                },
                score,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(class: usize, logit: f32) -> Vec<f32> {
        let mut logits = vec![-6.0; CLASSES];
        logits[class] = logit;
        logits
    }

    #[test]
    fn a_dog_is_named_and_boxed() {
        let found = decode(&answer(16, 2.0), &[0.5, 0.4, 0.2, 0.6]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].species, Species::Dog);
        assert!((found[0].score - 0.8808).abs() < 1e-3);
        let r = found[0].rect;
        assert!((r.x - 0.4).abs() < 1e-6 && (r.y - 0.1).abs() < 1e-6);
    }

    #[test]
    fn people_things_and_doubtful_animals_are_left_out() {
        let at = [0.5, 0.5, 0.1, 0.1];
        assert!(decode(&answer(0, 5.0), &at).is_empty(), "a person");
        assert!(decode(&answer(77, 5.0), &at).is_empty(), "a teddy bear");
        assert!(decode(&answer(15, -0.1), &at).is_empty(), "a doubtful cat");
        let mut toy = answer(77, 3.0);
        toy[16] = 1.0;
        assert!(decode(&toy, &at).is_empty(), "more a toy than a dog");
    }

    #[test]
    fn every_animal_the_detector_knows_has_its_species() {
        for (i, species) in ORDER.into_iter().enumerate() {
            let found = decode(&answer(FIRST_ANIMAL + i, 3.0), &[0.5; 4]);
            assert_eq!(found[0].species, species);
        }
        assert_eq!(ORDER.len(), Species::ALL.len());
    }
}
