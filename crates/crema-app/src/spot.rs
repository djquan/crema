//! The spot tool: which spot is in hand, where the circles lie on screen, and what dragging
//! one does. Like the mask tool, every change goes to the history at once.

use crema_core::Spot;
use crema_pipeline::Pyramid;

use crate::mask::Screen;

/// How close to the middle of a small circle, in logical pixels, a press grabs it.
const REACH: f32 = 9.0;
/// A spot and its source closer than this, in radii, share what is to be covered.
const APART: f64 = 2.2;
/// The last fraction still inside a picture.
const LAST: f32 = 1.0 - f32::EPSILON;

/// The open spot panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpotSession {
    pub selected: Option<usize>,
}

/// What the next spot covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tip {
    /// In the picture's long sides.
    pub radius: f32,
    /// Draw the circles of the spots there are.
    pub circles: bool,
}

impl Default for Tip {
    fn default() -> Tip {
        Tip {
            radius: 0.008,
            circles: true,
        }
    }
}

/// Where a radius sits on its slider, 0 to 1, which moves on a log scale.
pub fn size_position(radius: f32) -> f32 {
    let (least, most) = Spot::RADII;
    (radius / least).ln() / (most / least).ln()
}

/// The radius with its slider at `t`.
pub fn size_at(t: f32) -> f32 {
    let (least, most) = Spot::RADII;
    (least * (most / least).powf(t)).clamp(least, most)
}

/// `radius` a step larger or smaller.
pub fn stepped(radius: f32, larger: bool) -> f32 {
    let by = if larger { 1.25 } else { 0.8 };
    (radius * by).clamp(Spot::RADII.0, Spot::RADII.1)
}

/// What a drag on the picture holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    /// The spot, with its source beside it.
    Place,
    Source,
}

/// A spot's two circles on screen, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circles {
    pub place: (f32, f32),
    pub source: (f32, f32),
    pub radius: f32,
}

/// The circles of `spot`, or `None` for one a render ignores.
pub fn circles(spot: &Spot, screen: &Screen) -> Option<Circles> {
    spot.is_sound().then(|| Circles {
        place: screen.on_screen(spot.at.map(f64::from)),
        source: screen.on_screen(spot.from.map(f64::from)),
        radius: spot.radius * screen.long_side(),
    })
}

impl Circles {
    /// How far from the middle of either circle a press grabs it.
    pub fn reach(&self) -> f32 {
        self.radius.max(REACH)
    }

    fn holds(&self, center: (f32, f32), at: (f32, f32)) -> bool {
        (center.0 - at.0).hypot(center.1 - at.1) <= self.reach()
    }
}

/// What a press at `at` takes hold of: a circle of the selected spot, or else the spot
/// whose middle is nearest among those it lies in.
pub fn grip_at(
    spots: &[Spot],
    selected: Option<usize>,
    screen: &Screen,
    at: (f32, f32),
) -> Option<(usize, Grip)> {
    let of = |index: usize| circles(spots.get(index)?, screen);
    if let Some((index, c)) = selected.and_then(|i| Some((i, of(i)?))) {
        if c.holds(c.place, at) {
            return Some((index, Grip::Place));
        }
        if c.holds(c.source, at) {
            return Some((index, Grip::Source));
        }
    }
    let far = |c: &Circles| (c.place.0 - at.0).hypot(c.place.1 - at.1);
    (0..spots.len())
        .filter_map(|index| Some((index, of(index)?)))
        .filter(|(_, c)| c.holds(c.place, at))
        .min_by(|(_, a), (_, b)| far(a).total_cmp(&far(b)))
        .map(|(index, _)| (index, Grip::Place))
}

/// A spot at `at`, covered from where Crema finds best, or `None` beside the picture.
pub fn fresh(at: [f64; 2], radius: f32, picture: &Pyramid) -> Option<Spot> {
    let at = at.map(|v| v as f32);
    at.iter().all(|v| (0.0..1.0).contains(v)).then(|| Spot {
        at,
        from: picture.source_for(at, radius),
        radius,
    })
}

/// `spot` after a drag of `grip` from one source fraction to another. Neither circle's
/// middle leaves the picture.
pub fn dragged(spot: &Spot, grip: Grip, from: [f64; 2], to: [f64; 2]) -> Spot {
    let moved = |p: [f32; 2]| -> [f32; 2] {
        std::array::from_fn(|i| (p[i] + (to[i] - from[i]) as f32).clamp(0.0, LAST))
    };
    Spot {
        at: match grip {
            Grip::Place => moved(spot.at),
            Grip::Source => spot.at,
        },
        from: moved(spot.from),
        ..*spot
    }
}

/// `spot` with another radius, covered from elsewhere if the two circles now touch.
pub fn resized(spot: &Spot, radius: f32, picture: &Pyramid) -> Spot {
    let (width, height) = picture.size();
    let sides = [f64::from(width), f64::from(height)];
    let away = |i: usize| f64::from(spot.from[i] - spot.at[i]) * sides[i];
    let apart = away(0).hypot(away(1)) >= APART * f64::from(radius) * sides[0].max(sides[1]);
    Spot {
        from: if apart {
            spot.from
        } else {
            picture.source_for(spot.at, radius)
        },
        radius,
        ..*spot
    }
}
