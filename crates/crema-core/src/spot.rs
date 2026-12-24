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

    /// The list with every source left open, for the photo it goes onto to choose.
    pub fn unsourced(&self) -> Spots {
        let open = |spot: &Spot| Spot {
            from: None,
            ..*spot
        };
        Spots {
            list: self.list.iter().map(open).collect(),
        }
    }

    /// Whether `other` is this list, with a source where this one leaves it open.
    pub fn is_open_form_of(&self, other: &Spots) -> bool {
        self.list.len() == other.list.len()
            && self.list.iter().zip(&other.list).all(|(open, spot)| {
                let from = open.from.or(spot.from);
                Spot { from, ..*open } == *spot
            })
    }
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
    /// The middle of the disc the texture comes from. `None` leaves it to the picture: Crema
    /// chooses a place once it has the pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<[f32; 2]>,
    pub radius: f32,
}

impl Spot {
    /// The smallest and the largest radius a render accepts.
    pub const RADII: (f32, f32) = (0.0005, 0.1);

    /// Whether a render takes it out. A damaged sidecar can hold one that it ignores.
    pub fn is_sound(&self) -> bool {
        let inside = |p: [f32; 2]| p.iter().all(|v| (0.0..1.0).contains(v));
        let (least, most) = Spot::RADII;
        inside(self.at) && self.from.is_none_or(inside) && (least..=most).contains(&self.radius)
    }
}
