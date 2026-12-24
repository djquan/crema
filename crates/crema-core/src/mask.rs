use serde::{Deserialize, Serialize};

use crate::edit::is_default;
use crate::{Area, Enhance, Tone, WhiteBalance};

/// The parts of the picture that get adjustments of their own, applied in order after the
/// edits of the whole picture.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Masks {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub list: Vec<Mask>,
}

impl Masks {
    /// How many masks a render applies. Any past them are kept but do nothing.
    pub const MOST: usize = 16;
}

/// Where an adjustment applies, and what it does there.
///
/// Positions are fractions of the upright picture's width and height before crop, turn, and
/// straighten, so a mask stays on what it was put on. Lengths are fractions of the
/// picture's long side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub enabled: bool,
    /// Adjusts everything but the shape.
    #[serde(default, skip_serializing_if = "is_default")]
    pub inverted: bool,
    pub shape: MaskShape,
    #[serde(default, skip_serializing_if = "is_default")]
    pub white_balance: WhiteBalance,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tone: Tone,
    #[serde(default, skip_serializing_if = "is_default")]
    pub enhance: Enhance,
}

impl Mask {
    /// A mask over `shape` that changes nothing yet.
    pub fn new(shape: MaskShape) -> Mask {
        Mask {
            enabled: true,
            inverted: false,
            shape,
            white_balance: WhiteBalance::default(),
            tone: Tone::default(),
            enhance: Enhance::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskShape {
    Linear(LinearGradient),
    Radial(RadialGradient),
    Brush(Brush),
    /// A part of the picture found by looking at it.
    Area(Area),
}

/// Full on the far side of `full`, fading to nothing at `none`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinearGradient {
    pub full: [f32; 2],
    pub none: [f32; 2],
}

/// Full inside an ellipse, fading to nothing at its edge.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RadialGradient {
    pub center: [f32; 2],
    /// Half the ellipse's width and height before `angle_deg` turns it.
    pub radius: [f32; 2],
    /// Clockwise.
    #[serde(default, skip_serializing_if = "is_default")]
    pub angle_deg: f32,
    /// 0 to 1, how much of the way from the center to the edge the fade takes.
    pub feather: f32,
}

/// Paint, stroke over stroke.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Brush {
    pub strokes: Vec<Stroke>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    /// Takes paint away instead of adding it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub erase: bool,
    pub radius: f32,
    /// 0 to 1, how much of the radius the soft edge takes.
    pub feather: f32,
    /// 0 to 1, how much one pass adds.
    pub strength: f32,
    pub points: Vec<[f32; 2]>,
}

fn yes() -> bool {
    true
}

fn is_yes(value: &bool) -> bool {
    *value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_mask_changes_nothing_and_is_on() {
        let mask = Mask::new(MaskShape::Brush(Brush::default()));
        assert!(mask.enabled && !mask.inverted);
        assert_eq!(mask.tone, Tone::default());
        assert_eq!(mask.enhance, Enhance::default());
        assert_eq!(mask.white_balance, WhiteBalance::default());
    }
}
