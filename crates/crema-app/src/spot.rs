//! The spot tool: which spot is in hand, where the circles lie on screen, and what dragging
//! one does. Like the mask tool, every change goes to the history at once.

use crema_core::Spot;
use crema_pipeline::Pyramid;

use crate::mask::Screen;

/// How far past a circle, in logical pixels, a press still grabs it, and the least reach of a
/// tiny one. More would keep two specks beside each other from both being clicked.
const SLACK: f32 = 2.0;
const LEAST_REACH: f32 = 5.0;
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
    /// `None` until Crema has chosen it.
    pub source: Option<(f32, f32)>,
    pub radius: f32,
}

/// The circles of `spot`, or `None` for one a render ignores.
pub fn circles(spot: &Spot, screen: &Screen) -> Option<Circles> {
    spot.is_sound().then(|| Circles {
        place: screen.on_screen(spot.at.map(f64::from)),
        source: spot.from.map(|from| screen.on_screen(from.map(f64::from))),
        radius: spot.radius * screen.long_side(),
    })
}

impl Circles {
    /// How far from the middle of either circle a press grabs it.
    pub fn reach(&self) -> f32 {
        (self.radius + SLACK).max(LEAST_REACH)
    }

    /// How far `at` is from `middle`, one of the circles' middles, if a press there grabs it.
    fn far(&self, middle: (f32, f32), at: (f32, f32)) -> Option<f32> {
        let far = (middle.0 - at.0).hypot(middle.1 - at.1);
        (far <= self.reach()).then_some(far)
    }
}

/// What a press at `at` takes hold of: the circle whose middle is nearest among those it
/// lies in. Only the selected spot shows its source, and it goes first where two are as near.
pub fn grip_at(
    spots: &[Spot],
    selected: Option<usize>,
    screen: &Screen,
    at: (f32, f32),
) -> Option<(usize, Grip)> {
    let of = |index: usize| Some((index, circles(spots.get(index)?, screen)?));
    let place = |(index, c): (usize, Circles)| Some((c.far(c.place, at)?, index, Grip::Place));
    let source = |(index, c): (usize, Circles)| Some((c.far(c.source?, at)?, index, Grip::Source));
    let own = selected.and_then(of);
    own.and_then(place)
        .into_iter()
        .chain(own.and_then(source))
        .chain((0..spots.len()).filter_map(of).filter_map(place))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, index, grip)| (index, grip))
}

/// A spot at `at`, covered from where Crema finds best, or `None` beside the picture.
pub fn fresh(at: [f64; 2], radius: f32, picture: &Pyramid) -> Option<Spot> {
    let at = at.map(|v| v as f32);
    at.iter().all(|v| (0.0..1.0).contains(v)).then(|| Spot {
        at,
        from: Some(picture.source_for(at, radius)),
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
        from: spot.from.map(moved),
        ..*spot
    }
}

/// `spot` with another radius. If the two circles now touch, its source moves straight away
/// from it, or is chosen again where that leaves the picture.
pub fn resized(spot: &Spot, radius: f32, picture: &Pyramid) -> Spot {
    let (width, height) = picture.size();
    let sides = [f64::from(width), f64::from(height)];
    let least = APART * f64::from(radius) * sides[0].max(sides[1]);
    let apart = |from: [f32; 2]| -> Option<[f32; 2]> {
        let away: [f64; 2] = std::array::from_fn(|i| f64::from(from[i] - spot.at[i]) * sides[i]);
        let distance = away[0].hypot(away[1]);
        if distance >= least {
            return Some(from);
        }
        let moved: [f32; 2] =
            std::array::from_fn(|i| spot.at[i] + (away[i] * least / distance / sides[i]) as f32);
        moved
            .iter()
            .all(|v| (0.0..1.0).contains(v))
            .then_some(moved)
    };
    let from = spot.from.and_then(apart);
    Spot {
        from: from.or_else(|| Some(picture.source_for(spot.at, radius))),
        radius,
        ..*spot
    }
}
