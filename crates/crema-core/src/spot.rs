use serde::{Deserialize, Serialize};

/// Small things taken out of the picture, in order: each sees what those before it left.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spots {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub list: Vec<Spot>,
}

impl Spots {
    /// How many spots a render takes out. Any past them are kept but do nothing.
    pub const MOST: usize = 200;
}

/// A disc covered with the texture of another one, matched in color to what is around it.
///
/// Positions are fractions of the upright picture's width and height before crop, turn, and
/// straighten, so a spot stays on what it was put on. Lengths are fractions of the
/// picture's long side.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    /// The middle of the disc to cover.
    pub at: [f32; 2],
    /// The middle of the disc the texture comes from.
    pub from: [f32; 2],
    pub radius: f32,
}

impl Spot {
    /// The smallest and the largest radius a render accepts.
    pub const RADII: (f32, f32) = (0.0005, 0.1);

    /// Whether a render takes it out. A damaged sidecar can hold one that it ignores.
    pub fn is_sound(&self) -> bool {
        let inside = |p: [f32; 2]| p.iter().all(|v| (0.0..1.0).contains(v));
        let (least, most) = Spot::RADII;
        inside(self.at) && inside(self.from) && (least..=most).contains(&self.radius)
    }
}
