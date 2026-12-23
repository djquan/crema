//! Cats and dogs: a DINOv2-small taught on 695,000 of them says which one it is.
//!
//! The model is published as weights alone, so the network around them is described here and
//! handed to the runtime as a model that keeps its weights in another file: the published one.

use std::sync::Arc;

use image::RgbImage;
use rten::{ModelOptions, ThreadPool};
use rten_onnx::onnx::{
    AttributeProto, AttributeType, DataLocation, DataType, GraphProto, ModelProto, NodeProto,
    OperatorSetIdProto, StringStringEntryProto, TensorProto, ValueInfoProto,
};
use safetensors::SafeTensors;

use crate::net::{Net, planes};
use crate::warp::Similarity;
use crate::{Embedding, Rect, VisionError};

const NAME: &str = "pet recognition";
/// The side of the picture it takes, and of the patches it cuts that into.
const SIDE: usize = 224;
const PATCH: usize = 14;
const GRID: usize = SIDE / PATCH;
/// The patches a side of the pictures its place table was taught for.
const TAUGHT_GRID: usize = 37;
const WIDTH: usize = 384;
const LAYERS: usize = 12;
const HEADS: usize = 6;
/// One token for the whole picture, then one per patch.
const TOKENS: usize = 1 + GRID * GRID;
const WEIGHTS: &str = "pets.data";
const PLACES: &str = "embeddings.position_embeddings";

const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const SPREAD: [f32; 3] = [0.229, 0.224, 0.225];

pub(crate) struct Reader(Net);

impl Reader {
    pub fn load(weights: Vec<u8>) -> Result<Reader, VisionError> {
        let failed = |e: String| Net::load_error(NAME, e);
        let graph = describe(&weights).map_err(failed)?;
        let model = ModelProto {
            ir_version: Some(10),
            graph: Some(graph),
            opset_import: vec![OperatorSetIdProto {
                version: Some(20),
                ..Default::default()
            }],
            ..Default::default()
        };
        let bytes = model.write_buf().map_err(|e| failed(e.to_string()))?;
        let model = ModelOptions::with_all_ops()
            .external_data(WEIGHTS, weights)
            .load(bytes);
        Net::new(NAME, model).map(Reader)
    }

    /// What tells the animal in `rect` from others.
    pub fn read(
        &self,
        picture: &RgbImage,
        rect: Rect,
        pool: &Arc<ThreadPool>,
    ) -> Result<Embedding, VisionError> {
        let shown = square(picture, rect).cut(picture, SIDE as u32);
        let input = planes(&shown, [0, 1, 2], |channel, value| {
            (value / 255.0 - MEAN[channel]) / SPREAD[channel]
        });
        let outputs = self.0.run(&input, &[], pool)?;
        outputs
            .first()
            .and_then(|vector| Embedding::new(vector))
            .ok_or_else(|| VisionError::Run {
                model: NAME,
                reason: "it gave no answer".into(),
            })
    }
}

/// The square around `rect`, moved inside `picture` as far as it fits.
fn square(picture: &RgbImage, rect: Rect) -> Similarity {
    let side = rect.width.max(rect.height).max(1.0);
    let place = |at: f32, length: f32, limit: u32| {
        let limit = limit as f32;
        let corner = at + (length - side) / 2.0;
        if side >= limit {
            (limit - side) / 2.0
        } else {
            corner.clamp(0.0, limit - side)
        }
    };
    Similarity::onto(
        SIDE as f32,
        [
            place(rect.x, rect.width, picture.width()),
            place(rect.y, rect.height, picture.height()),
        ],
        side,
    )
}

/// The network over the tensors of the safetensors file `weights`.
fn describe(weights: &[u8]) -> Result<GraphProto, String> {
    let (header, metadata) = SafeTensors::read_metadata(weights).map_err(|e| e.to_string())?;
    // An 8-byte length and the header come before the tensors.
    let start = 8 + header;
    let mut net = Builder::default();
    for (name, tensor) in metadata.tensors() {
        let (from, to) = tensor.data_offsets;
        net.graph.initializer.push(TensorProto {
            name: Some(name),
            dims: tensor.shape.iter().map(|&d| d as i64).collect(),
            data_type: Some(DataType::FLOAT),
            data_location: Some(DataLocation::EXTERNAL),
            external_data: [
                ("location", WEIGHTS.to_owned()),
                ("offset", (start + from).to_string()),
                ("length", (to - from).to_string()),
            ]
            .map(|(key, value)| StringStringEntryProto {
                key: Some(key.into()),
                value: Some(value),
            })
            .to_vec(),
            ..Default::default()
        });
    }
    let places = metadata
        .info(PLACES)
        .filter(|t| t.shape == [1, 1 + TAUGHT_GRID * TAUGHT_GRID, WIDTH])
        .and_then(|t| weights.get(start + t.data_offsets.0..start + t.data_offsets.1))
        .ok_or("this is not the pet model Crema knows")?;
    let (places, _) = places.as_chunks::<4>();
    let places: Vec<f32> = places.iter().map(|b| f32::from_le_bytes(*b)).collect();
    let places = net.floats(&[1, TOKENS, WIDTH], places_for_grid(&places));

    net.graph.input.push(ValueInfoProto {
        name: Some("picture".into()),
        ..Default::default()
    });
    let projection = "embeddings.patch_embeddings.projection";
    let x = net.node(
        "Conv",
        &[
            "picture",
            &format!("{projection}.weight"),
            &format!("{projection}.bias"),
        ],
        vec![
            ints("strides", &[PATCH as i64; 2]),
            ints("dilations", &[1; 2]),
            ints("pads", &[0; 4]),
        ],
    );
    let x = net.reshape(&x, &[1, WIDTH, GRID * GRID]);
    let x = net.transpose(&x, &[0, 2, 1]);
    let x = net.node(
        "Concat",
        &["embeddings.cls_token", &x],
        vec![int("axis", 1)],
    );
    let mut x = net.node("Add", &[&x, &places], vec![]);
    for layer in 0..LAYERS {
        x = net.layer(&x, &format!("encoder.layer.{layer}"));
    }
    let x = net.norm(&x, "layernorm");
    let (from, to) = (net.whole(&[0]), net.whole(&[1]));
    let x = net.node("Slice", &[&x, &from, &to, &to], vec![]);
    net.graph.output.push(ValueInfoProto {
        name: Some(x),
        ..Default::default()
    });
    Ok(net.graph)
}

#[derive(Default)]
struct Builder {
    graph: GraphProto,
    names: usize,
}

impl Builder {
    fn name(&mut self) -> String {
        self.names += 1;
        format!("crema.{}", self.names)
    }

    fn node(&mut self, op: &str, inputs: &[&str], attribute: Vec<AttributeProto>) -> String {
        let name = self.name();
        self.graph.node.push(NodeProto {
            name: Some(name.clone()),
            op_type: Some(op.into()),
            input: inputs.iter().map(|&i| i.into()).collect(),
            output: vec![name.clone()],
            attribute,
            ..Default::default()
        });
        name
    }

    fn whole(&mut self, values: &[i64]) -> String {
        let name = self.name();
        self.graph.initializer.push(TensorProto {
            name: Some(name.clone()),
            dims: vec![values.len() as i64],
            data_type: Some(DataType::INT64),
            int64_data: values.to_vec(),
            ..Default::default()
        });
        name
    }

    fn floats(&mut self, shape: &[usize], values: Vec<f32>) -> String {
        let name = self.name();
        self.graph.initializer.push(TensorProto {
            name: Some(name.clone()),
            dims: shape.iter().map(|&d| d as i64).collect(),
            data_type: Some(DataType::FLOAT),
            float_data: values,
            ..Default::default()
        });
        name
    }

    fn reshape(&mut self, x: &str, shape: &[usize]) -> String {
        let shape: Vec<i64> = shape.iter().map(|&d| d as i64).collect();
        let shape = self.whole(&shape);
        self.node("Reshape", &[x, &shape], vec![])
    }

    fn transpose(&mut self, x: &str, order: &[i64]) -> String {
        self.node("Transpose", &[x], vec![ints("perm", order)])
    }

    fn linear(&mut self, x: &str, at: &str) -> String {
        let weight = self.transpose(&format!("{at}.weight"), &[1, 0]);
        let y = self.node("MatMul", &[x, &weight], vec![]);
        self.node("Add", &[&y, &format!("{at}.bias")], vec![])
    }

    fn norm(&mut self, x: &str, at: &str) -> String {
        self.node(
            "LayerNormalization",
            &[x, &format!("{at}.weight"), &format!("{at}.bias")],
            vec![float("epsilon", 1e-6)],
        )
    }

    /// `x` plus `change` by the layer's learned scale.
    fn residual(&mut self, x: &str, change: &str, scale: &str) -> String {
        let change = self.node("Mul", &[change, scale], vec![]);
        self.node("Add", &[x, &change], vec![])
    }

    fn layer(&mut self, x: &str, at: &str) -> String {
        let normal = self.norm(x, &format!("{at}.norm1"));
        let seen = self.attention(&normal, &format!("{at}.attention"));
        let x = self.residual(x, &seen, &format!("{at}.layer_scale1.lambda1"));
        let y = self.norm(&x, &format!("{at}.norm2"));
        let y = self.linear(&y, &format!("{at}.mlp.fc1"));
        let y = self.node("Gelu", &[&y], vec![]);
        let y = self.linear(&y, &format!("{at}.mlp.fc2"));
        self.residual(&x, &y, &format!("{at}.layer_scale2.lambda1"))
    }

    fn attention(&mut self, x: &str, at: &str) -> String {
        const DEPTH: usize = WIDTH / HEADS;
        let mut heads = |part: &str, order: &[i64]| {
            let y = self.linear(x, &format!("{at}.attention.{part}"));
            let y = self.reshape(&y, &[1, TOKENS, HEADS, DEPTH]);
            self.transpose(&y, order)
        };
        let query = heads("query", &[0, 2, 1, 3]);
        let key = heads("key", &[0, 2, 3, 1]);
        let value = heads("value", &[0, 2, 1, 3]);
        let scale = self.floats(&[], vec![(DEPTH as f32).sqrt()]);
        let y = self.node("MatMul", &[&query, &key], vec![]);
        let y = self.node("Div", &[&y, &scale], vec![]);
        let y = self.node("Softmax", &[&y], vec![int("axis", -1)]);
        let y = self.node("MatMul", &[&y, &value], vec![]);
        let y = self.transpose(&y, &[0, 2, 1, 3]);
        let y = self.reshape(&y, &[1, TOKENS, WIDTH]);
        self.linear(&y, &format!("{at}.output.dense"))
    }
}

fn int(name: &str, value: i64) -> AttributeProto {
    AttributeProto {
        name: Some(name.into()),
        i: Some(value),
        r#type: Some(AttributeType::INT),
        ..Default::default()
    }
}

fn ints(name: &str, values: &[i64]) -> AttributeProto {
    AttributeProto {
        name: Some(name.into()),
        ints: values.to_vec(),
        r#type: Some(AttributeType::INTS),
        ..Default::default()
    }
}

fn float(name: &str, value: f32) -> AttributeProto {
    AttributeProto {
        name: Some(name.into()),
        f: Some(value),
        r#type: Some(AttributeType::FLOAT),
        ..Default::default()
    }
}

/// The place table for `GRID` patches a side, from the one for `TAUGHT_GRID`, as the model's
/// own code makes it: cubic, without smoothing first. The runtime's cubic resize is a linear
/// one, so it cannot do this.
fn places_for_grid(taught: &[f32]) -> Vec<f32> {
    let step = TAUGHT_GRID as f32 / GRID as f32;
    let taps: [[(usize, f32); 4]; GRID] = std::array::from_fn(|i| {
        let center = (i as f32 + 0.5) * step - 0.5;
        let left = center.floor();
        [-1.0, 0.0, 1.0, 2.0].map(|offset| {
            let at = (left + offset).clamp(0.0, (TAUGHT_GRID - 1) as f32);
            (at as usize, cubic(center - left - offset))
        })
    });
    let mut places = taught[..WIDTH].to_vec();
    places.resize(TOKENS * WIDTH, 0.0);
    let (cells, _) = places[WIDTH..].as_chunks_mut::<WIDTH>();
    for (cell, out) in cells.iter_mut().enumerate() {
        for (row, down) in taps[cell / GRID] {
            for (column, across) in taps[cell % GRID] {
                let from = &taught[(1 + row * TAUGHT_GRID + column) * WIDTH..][..WIDTH];
                for (out, value) in out.iter_mut().zip(from) {
                    *out += down * across * value;
                }
            }
        }
    }
    places
}

/// The cubic weight at `x` from a sample, with the slope PyTorch uses.
fn cubic(x: f32) -> f32 {
    const A: f32 = -0.75;
    let x = x.abs();
    if x <= 1.0 {
        ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0
    } else if x < 2.0 {
        ((x - 5.0) * x + 8.0) * x * A - 4.0 * A
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_weights_around_any_point_add_up_to_one() {
        for i in 0..=20 {
            let at = i as f32 / 20.0;
            let sum: f32 = [-1.0, 0.0, 1.0, 2.0].iter().map(|o| cubic(at - o)).sum();
            assert!((sum - 1.0).abs() < 1e-6, "{at}: {sum}");
        }
        assert_eq!(cubic(0.0), 1.0);
        assert_eq!(cubic(1.0), 0.0);
    }

    #[test]
    fn a_smooth_place_table_keeps_its_slope_on_the_smaller_grid() {
        let mut taught = vec![0.0; (1 + TAUGHT_GRID * TAUGHT_GRID) * WIDTH];
        taught[..WIDTH].fill(5.0);
        for cell in 0..TAUGHT_GRID * TAUGHT_GRID {
            taught[(1 + cell) * WIDTH] = (cell % TAUGHT_GRID) as f32;
            taught[(1 + cell) * WIDTH + 1] = (cell / TAUGHT_GRID) as f32;
        }
        let places = places_for_grid(&taught);
        assert_eq!(places.len(), TOKENS * WIDTH);
        assert_eq!(places[..WIDTH], taught[..WIDTH], "the whole-picture token");
        // This cubic bends a straight line a little between samples.
        for cell in 0..GRID * GRID {
            let (row, column) = (cell / GRID, cell % GRID);
            let want = |i: usize| (i as f32 + 0.5) * TAUGHT_GRID as f32 / GRID as f32 - 0.5;
            let at = &places[(1 + cell) * WIDTH..];
            if (1..GRID - 1).contains(&row) && (1..GRID - 1).contains(&column) {
                assert!((at[0] - want(column)).abs() < 0.1, "column {column}");
                assert!((at[1] - want(row)).abs() < 0.1, "row {row}");
            }
        }
    }

    #[test]
    fn a_long_dog_is_shown_whole_with_what_is_around_it() {
        let picture = RgbImage::new(400, 300);
        let rect = Rect {
            x: 100.0,
            y: 200.0,
            width: 200.0,
            height: 80.0,
        };
        let side = SIDE as f32;
        assert_eq!(
            square(&picture, rect),
            Similarity::onto(side, [100.0, 100.0], 200.0),
            "moved up from the bottom edge"
        );
        let wide = Rect {
            width: 400.0,
            x: 0.0,
            ..rect
        };
        assert_eq!(
            square(&picture, wide),
            Similarity::onto(side, [0.0, -50.0], 400.0),
            "centered with bars when it cannot fit"
        );
    }

    #[test]
    fn a_file_that_is_not_the_pet_model_is_refused() {
        for bytes in [vec![], vec![0; 100], b"not a model at all".to_vec()] {
            let error = Reader::load(bytes).err().expect("refused").to_string();
            assert!(error.contains("pet recognition"), "{error}");
        }
    }
}
