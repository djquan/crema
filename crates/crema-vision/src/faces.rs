//! Faces: YuNet finds them, and SFace or AuraFace says whose they are.

use std::sync::Arc;

use image::RgbImage;
use image::imageops::{self, FilterType};
use rten::{Model, ModelOptions, ThreadPool};
use rten_onnx::onnx::ModelProto;

use crate::net::{Net, planes};
use crate::rect::keep_best;
use crate::warp::Similarity;
use crate::{Embedding, Rect, VisionError};

/// The long edges a picture is searched at. The large one finds the small faces of a group,
/// and the small one the faces that fill the frame.
const EDGES: [u32; 2] = [640, 1280];
/// Sides must divide by this, the detector's coarsest step.
const STEP: u32 = 32;
const STRIDES: [usize; 3] = [8, 16, 32];
const LEAST_SCORE: f32 = 0.7;
const MOST_OVERLAP: f32 = 0.3;
/// Narrower faces, in picture pixels, hold too little to recognise.
const LEAST_WIDTH: f32 = 32.0;

/// The side of the picture a recogniser takes, and where it expects the eyes, the nose, and
/// the corners of the mouth in it.
const SIDE: u32 = 112;
const LANDMARKS: [[f32; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

/// Which recogniser a file holds. They differ in how they take their pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceModel {
    /// Small and fast, 128 values a face.
    SFace,
    /// Large and more exact, 512 values a face.
    AuraFace,
}

/// A face, in pixels of the picture it was found in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Face {
    pub rect: Rect,
    pub score: f32,
    /// The eyes, the nose, and the corners of the mouth, left to right as seen.
    pub landmarks: [[f32; 2]; 5],
}

pub(crate) struct Finder {
    net: Net,
    outputs: Vec<String>,
}

impl Finder {
    pub fn load(bytes: &[u8]) -> Result<Finder, VisionError> {
        const NAME: &str = "face detection";
        let failed = |e: &dyn ToString| Net::load_error(NAME, e.to_string());
        let mut model = ModelProto::parse_buf(bytes).map_err(|e| failed(&e))?;
        // The file says it takes 640 by 640 only, but its layers fit any size.
        if let Some(graph) = &mut model.graph {
            for input in &mut graph.input {
                input.r#type = None;
            }
        }
        let bytes = model.write_buf().map_err(|e| failed(&e))?;
        Ok(Finder {
            net: Net::new(NAME, Model::load(bytes))?,
            outputs: ["cls", "obj", "bbox", "kps"]
                .iter()
                .flat_map(|part| STRIDES.map(|stride| format!("{part}_{stride}")))
                .collect(),
        })
    }

    pub fn find(
        &self,
        picture: &RgbImage,
        pool: &Arc<ThreadPool>,
    ) -> Result<Vec<Face>, VisionError> {
        let long = picture.width().max(picture.height());
        let mut found = Vec::new();
        for (i, edge) in EDGES.into_iter().enumerate() {
            if i > 0 && long <= EDGES[i - 1] {
                break;
            }
            let scale = (edge as f32 / long as f32).min(1.0);
            let shown = padded(picture, scale);
            let outputs = self.net.run(
                &planes(&shown, [2, 1, 0], |_, value| value),
                &self.outputs,
                pool,
            )?;
            found.extend(
                decode(&outputs, shown.width() as usize)
                    .into_iter()
                    .map(|face| face.scaled(1.0 / scale)),
            );
        }
        Ok(keep_best(found, MOST_OVERLAP, |f| (f.rect, f.score)))
    }
}

/// `picture` at `scale`, with black added right and below up to sides the detector takes.
fn padded(picture: &RgbImage, scale: f32) -> RgbImage {
    let size = |side: u32| ((side as f32 * scale).round() as u32).max(1);
    let (width, height) = (size(picture.width()), size(picture.height()));
    let mut shown = RgbImage::new(width.next_multiple_of(STEP), height.next_multiple_of(STEP));
    if (width, height) == picture.dimensions() {
        imageops::replace(&mut shown, picture, 0, 0);
    } else {
        let shrunk = imageops::resize(picture, width, height, FilterType::Triangle);
        imageops::replace(&mut shown, &shrunk, 0, 0);
    }
    shown
}

impl Face {
    fn scaled(self, by: f32) -> Face {
        Face {
            rect: self.rect.scaled(by, by),
            score: self.score,
            landmarks: self.landmarks.map(|p| p.map(|v| v * by)),
        }
    }
}

/// The faces in the detector's answer: for each stride, a score, a box, and landmarks for
/// every cell of a grid over a picture `width` wide.
fn decode(outputs: &[Vec<f32>], width: usize) -> Vec<Face> {
    let mut faces = Vec::new();
    for (i, stride) in STRIDES.into_iter().enumerate() {
        let [class, object, boxes, points] =
            [0, 1, 2, 3].map(|part| &outputs[part * STRIDES.len() + i]);
        let columns = width / stride;
        let step = stride as f32;
        for (cell, (class, object)) in class.iter().zip(object).enumerate() {
            let score = (class.clamp(0.0, 1.0) * object.clamp(0.0, 1.0)).sqrt();
            if score < LEAST_SCORE {
                continue;
            }
            let (column, row) = ((cell % columns) as f32, (cell / columns) as f32);
            let b = &boxes[cell * 4..][..4];
            let (w, h) = (b[2].exp() * step, b[3].exp() * step);
            let p = &points[cell * 10..][..10];
            faces.push(Face {
                rect: Rect {
                    x: (column + b[0]) * step - w / 2.0,
                    y: (row + b[1]) * step - h / 2.0,
                    width: w,
                    height: h,
                },
                score,
                landmarks: [0, 1, 2, 3, 4]
                    .map(|n| [(p[2 * n] + column) * step, (p[2 * n + 1] + row) * step]),
            });
        }
    }
    faces
}

pub(crate) struct Reader {
    net: Net,
    model: FaceModel,
}

impl Reader {
    pub fn load(model: FaceModel, bytes: Vec<u8>) -> Result<Reader, VisionError> {
        let net = Net::new(
            "face recognition",
            ModelOptions::with_all_ops()
                .prepack_weights(true)
                .load(bytes),
        )?;
        Ok(Reader { net, model })
    }

    /// What tells `face` from others, or `None` when it is too small to say.
    pub fn read(
        &self,
        picture: &RgbImage,
        face: &Face,
        pool: &Arc<ThreadPool>,
    ) -> Result<Option<Embedding>, VisionError> {
        if face.rect.width < LEAST_WIDTH {
            return Ok(None);
        }
        let Some(upright) = Similarity::between(&LANDMARKS, &face.landmarks) else {
            return Ok(None);
        };
        let cut = upright.cut(picture, SIDE);
        let input = planes(&cut, [0, 1, 2], |_, value| match self.model {
            // Its first layers scale the pixels.
            FaceModel::SFace => value,
            FaceModel::AuraFace => (value - 127.5) / 127.5,
        });
        let outputs = self.net.run(&input, &[], pool)?;
        Ok(outputs.first().and_then(|vector| Embedding::new(vector)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The detector's answer for a 64 by 32 picture with nothing in it.
    fn nothing() -> Vec<Vec<f32>> {
        [1, 1, 4, 10]
            .iter()
            .flat_map(|&values| STRIDES.map(|s| vec![0.0; (64 / s) * (32 / s) * values]))
            .collect()
    }

    #[test]
    fn a_cell_that_scores_becomes_a_face_where_the_cell_is() {
        let mut outputs = nothing();
        // Stride 16 has 4 columns and 2 rows; cell 6 is column 2 of row 1.
        outputs[1][6] = 1.0;
        outputs[4][6] = 0.81;
        outputs[7][6 * 4..][..4].copy_from_slice(&[0.5, 0.5, 0.0, 2f32.ln()]);
        outputs[10][6 * 10..][..2].copy_from_slice(&[0.25, 0.75]);
        let faces = decode(&outputs, 64);
        assert_eq!(faces.len(), 1);
        let face = faces[0];
        assert!((face.score - 0.9).abs() < 1e-6);
        let r = face.rect;
        assert!(
            (r.x - 32.0).abs() < 1e-4 && (r.y - 8.0).abs() < 1e-4,
            "{r:?}"
        );
        assert!((r.width - 16.0).abs() < 1e-4 && (r.height - 32.0).abs() < 1e-4);
        assert_eq!(face.landmarks[0], [36.0, 28.0]);
    }

    #[test]
    fn an_empty_picture_has_no_faces() {
        assert!(decode(&nothing(), 64).is_empty());
    }

    #[test]
    fn a_picture_is_padded_to_sides_the_detector_takes() {
        let picture = RgbImage::from_pixel(100, 50, image::Rgb([9; 3]));
        let shown = padded(&picture, 1.0);
        assert_eq!(shown.dimensions(), (128, 64));
        assert_eq!(shown.get_pixel(99, 49).0, [9; 3]);
        assert_eq!(shown.get_pixel(100, 0).0, [0; 3]);
        assert_eq!(padded(&picture, 0.5).dimensions(), (64, 32));
    }
}
