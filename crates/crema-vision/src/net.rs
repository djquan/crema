//! Running a model.

use std::sync::Arc;

use image::RgbImage;
use rten::{Model, RunOptions, ThreadPool, Value};
use rten_tensor::NdTensor;
use rten_tensor::prelude::*;

use crate::VisionError;

pub(crate) struct Net {
    name: &'static str,
    model: Model,
}

impl Net {
    pub fn new(
        name: &'static str,
        model: Result<Model, rten::LoadError>,
    ) -> Result<Net, VisionError> {
        match model {
            Ok(model) if model.input_ids().len() == 1 => Ok(Net { name, model }),
            Ok(_) => Err(Net::load_error(name, "it takes more than one picture")),
            Err(e) => Err(Net::load_error(name, e)),
        }
    }

    pub fn load_error(model: &'static str, reason: impl ToString) -> VisionError {
        VisionError::Load {
            model,
            reason: reason.to_string(),
        }
    }

    /// The model's outputs for `input`, each as a flat list, in the order of `names` or, when
    /// that is empty, its own.
    pub fn run(
        &self,
        input: &NdTensor<f32, 4>,
        names: &[String],
        pool: &Arc<ThreadPool>,
    ) -> Result<Vec<Vec<f32>>, VisionError> {
        let failed = |reason: String| VisionError::Run {
            model: self.name,
            reason,
        };
        let wanted = if names.is_empty() {
            self.model.output_ids().to_vec()
        } else {
            names
                .iter()
                .map(|name| self.model.node_id(name))
                .collect::<Result<_, _>>()
                .map_err(|e| failed(e.to_string()))?
        };
        let options = RunOptions::default().with_thread_pool(Some(pool.clone()));
        self.model
            .run(
                vec![(self.model.input_ids()[0], input.view().into())],
                &wanted,
                Some(options),
            )
            .map_err(|e| failed(e.to_string()))?
            .into_iter()
            .map(|value| match value {
                Value::FloatTensor(t) => Ok(t.to_vec()),
                _ => Err(failed("its answer is not in floats".into())),
            })
            .collect()
    }
}

/// `picture` as the one-picture batch a model takes, a plane per channel in the order
/// `channels` names, each value through `scale`.
pub(crate) fn planes(
    picture: &RgbImage,
    channels: [usize; 3],
    scale: impl Fn(usize, f32) -> f32,
) -> NdTensor<f32, 4> {
    let (width, height) = (picture.width() as usize, picture.height() as usize);
    let mut data = Vec::with_capacity(3 * width * height);
    for channel in channels {
        data.extend(
            picture
                .as_raw()
                .as_chunks::<3>()
                .0
                .iter()
                .map(|pixel| scale(channel, f32::from(pixel[channel]))),
        );
    }
    NdTensor::from_data([1, 3, height, width], data)
}
