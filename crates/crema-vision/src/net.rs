//! Running a model.

use std::sync::Arc;

use image::RgbImage;
use rten::{Model, NodeId, RunOptions, ThreadPool, Value, ValueOrView};
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, Tensor};

use crate::VisionError;

/// A value inside a model, by its name.
pub(crate) type Named = (String, NdTensor<f32, 4>);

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
        let wanted = if names.is_empty() {
            self.model.output_ids().to_vec()
        } else {
            self.ids(names)?
        };
        let given = vec![(self.model.input_ids()[0], input.view().into())];
        let outputs = self.floats(given, &wanted, pool)?;
        Ok(outputs.into_iter().map(|t| t.to_vec()).collect())
    }

    /// The values called `names`, worked out from those in `known`. Either may be anywhere in
    /// the model, and only the steps between them run.
    pub fn between(
        &self,
        known: &[Named],
        names: &[String],
        pool: &Arc<ThreadPool>,
    ) -> Result<Vec<NdTensor<f32, 4>>, VisionError> {
        let given = known
            .iter()
            .map(|(name, value)| Ok((self.id(name)?, value.view().into())))
            .collect::<Result<_, _>>()?;
        self.floats(given, &self.ids(names)?, pool)?
            .into_iter()
            .map(|value| {
                let shape = value.shape().to_vec();
                value
                    .try_into()
                    .map_err(|_| self.failed(format!("it has a value of shape {shape:?}")))
            })
            .collect()
    }

    fn failed(&self, reason: impl ToString) -> VisionError {
        VisionError::Run {
            model: self.name,
            reason: reason.to_string(),
        }
    }

    fn id(&self, name: &str) -> Result<NodeId, VisionError> {
        self.model.node_id(name).map_err(|e| self.failed(e))
    }

    fn ids(&self, names: &[String]) -> Result<Vec<NodeId>, VisionError> {
        names.iter().map(|name| self.id(name)).collect()
    }

    fn floats(
        &self,
        given: Vec<(NodeId, ValueOrView)>,
        wanted: &[NodeId],
        pool: &Arc<ThreadPool>,
    ) -> Result<Vec<Tensor<f32>>, VisionError> {
        let options = RunOptions::default().with_thread_pool(Some(pool.clone()));
        self.model
            .run(given, wanted, Some(options))
            .map_err(|e| self.failed(e))?
            .into_iter()
            .map(|value| match value {
                Value::FloatTensor(t) => Ok(t),
                _ => Err(self.failed("its answer is not in floats")),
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
