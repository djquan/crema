//! Finds bursts among photos and says which frame of one is sharpest. It works on small
//! numbers measured from each photo's preview, never on pixels, so it is the same for every
//! file format and cheap to run again whenever anything changes.
//!
//! A burst needs both a capture time and a look: frames from one camera, shot close together,
//! that show the same thing. Time alone groups a walk down a street, and looks alone group
//! every photo of the same wall. Crema only suggests; what the user picks is their call.

/// Cells on a side of the grid sharpness is kept in.
pub const GRID: usize = 24;
/// Cells on a side of the grid of brightness a picture's look is kept in.
pub const LOOK_SIDE: usize = 16;
/// Cells on a side of the grid of color.
pub const COLOR_SIDE: usize = 4;
pub const LOOK_LEN: usize = LOOK_SIDE * LOOK_SIDE + 2 * COLOR_SIDE * COLOR_SIDE;

/// Frames from one camera that are further apart than this are not one burst.
pub const MOST_GAP_MS: i64 = 2_000;
/// The most frames one burst holds. A longer run, a time-lapse say, is cut into bursts of
/// this many.
pub const MOST_FRAMES: usize = 48;
/// How alike a frame must look to the one before it, by `Look::alike`, and to the first of
/// its burst, by `Look::shows_view_of`.
pub const LEAST_ALIKE: f32 = 0.85;
/// How far a hand may move the view between the first frame of a burst and any other, in
/// halves of a cell of the grid of brightness: an eighth of the picture. Against the frame
/// before alone, a slow pan joins views that share nothing.
const MOST_DRIFT: i32 = 4;

/// Steps in an octave of the acuity a cell is stored as.
pub const STEPS: f32 = 24.0;
/// The acuity the smallest stored step stands for, in edges per pixel of width.
const LEAST_ACUITY: f32 = 0.02;

/// Frames this close in sharpness cannot be told apart, in octaves of acuity.
pub const TIE_OCTAVES: f32 = 0.15;
/// A frame this far below the sharpest is soft, in octaves of acuity.
pub const SOFT_OCTAVES: f32 = 0.4;
/// A cell this much sharper in one frame than in another is clearly sharper there, in
/// octaves of acuity.
pub const CLEAR_OCTAVES: f32 = 0.3;
/// Touching cells that must all be clearly sharper before a frame is sharper in that part of
/// the picture. Noise and small movements of the camera change cells here and there; focus
/// changes a patch of them.
pub const LEAST_PATCH: usize = 3;
/// How far below the score of its frame a cell may be and still say something where the
/// other frame has no edge at all, in octaves of acuity.
const EDGE_OCTAVES: f32 = 0.5;
/// A face narrower than this, in pixels of the measured picture, is too small to judge.
pub const LEAST_FACE_PX: f32 = 48.0;
/// Cells that must have an edge in them for a frame to be judged by its sharpest regions.
const LEAST_CELLS: usize = 8;
/// How many of the sharpest cells stand for a frame without a face.
const REGION_CELLS: usize = 24;

/// When a photo was taken and by what, as far as its file says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shot {
    /// Milliseconds since 1970 of the wall clock, taken as UTC.
    pub at_ms: i64,
    /// Which camera, by a hash of its make and model that is the same on every run.
    pub camera: u64,
}

/// A small picture of a photo's brightness and color, for telling whether two are of the
/// same thing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Look(pub [u8; LOOK_LEN]);

impl Look {
    /// How alike two looks are, from -1 for opposite pictures to 1 for the same. Brightness
    /// is compared by correlation, so a change of exposure or a little blur or noise does
    /// not matter; color counts for a quarter.
    pub fn alike(&self, other: &Look) -> f32 {
        let (light, color) = self.0.split_at(LOOK_SIDE * LOOK_SIDE);
        let (other_light, other_color) = other.0.split_at(LOOK_SIDE * LOOK_SIDE);
        0.75 * correlation(light, other_light) + 0.25 * correlation(color, other_color)
    }

    /// Whether two looks are of one view, which may have moved by up to `MOST_DRIFT` either
    /// way: whether what both of them show is alike. Each look is read half way toward the
    /// other, so that what reading between cells smooths away is the same in both.
    fn shows_view_of(&self, other: &Look) -> bool {
        if self.alike(other) >= LEAST_ALIKE {
            return true;
        }
        let (light, color) = self.0.split_at(LOOK_SIDE * LOOK_SIDE);
        let (other_light, other_color) = other.0.split_at(LOOK_SIDE * LOOK_SIDE);
        let color = 0.25 * correlation(color, other_color);
        let drifts = -MOST_DRIFT..=MOST_DRIFT;
        drifts.clone().any(|down| {
            drifts.clone().any(|across| {
                let here = moved(light, across, down);
                let there = moved(other_light, -across, -down);
                0.75 * correlation(&here, &there) + color >= LEAST_ALIKE
            })
        })
    }
}

/// A grid of brightness read `across` and `down` quarters of a cell further on, at the cells
/// that stay on the grid when it is read as far the other way too.
fn moved(light: &[u8], across: i32, down: i32) -> Vec<f32> {
    let last = LOOK_SIDE as i32 - 1;
    let inside = |by: i32| {
        let edge = (by.abs() + 3) / 4;
        edge..=last - edge
    };
    let at =
        |x: i32, y: i32| f32::from(light[(y.min(last) * LOOK_SIDE as i32 + x.min(last)) as usize]);
    let split = |cell: i32, by: i32| {
        let quarters = cell * 4 + by;
        (quarters / 4, (quarters % 4) as f32 / 4.0)
    };
    inside(down)
        .flat_map(|y| inside(across).map(move |x| (x, y)))
        .map(|(x, y)| {
            let ((x, right), (y, lower)) = (split(x, across), split(y, down));
            let row = |y| at(x, y) * (1.0 - right) + at(x + 1, y) * right;
            row(y) * (1.0 - lower) + row(y + 1) * lower
        })
        .collect()
}

/// The correlation of two lists of numbers. Two flat ones are alike when they have one level.
fn correlation<T: Copy + Into<f32>>(a: &[T], b: &[T]) -> f32 {
    let n = a.len() as f32;
    let mean = |v: &[T]| v.iter().map(|&x| x.into()).sum::<f32>() / n;
    let (ma, mb) = (mean(a), mean(b));
    let (mut cov, mut va, mut vb) = (0.0, 0.0, 0.0);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (x.into() - ma, y.into() - mb);
        cov += x * y;
        va += x * x;
        vb += y * y;
    }
    // Under two levels of spread, a picture's look is its level.
    let flat = n * 4.0;
    match (va < flat, vb < flat) {
        (true, true) => 1.0 - ((ma - mb).abs() / 16.0).min(1.0),
        (true, false) | (false, true) => 0.0,
        (false, false) => cov / (va * vb).sqrt(),
    }
}

/// How sharp the edges are in each cell of a picture, as `encode` stores it, and 0 where
/// there were too few edges to say.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Acuity(pub [u8; GRID * GRID]);

/// Stores an acuity, edges per pixel of width (a step edge as wide as a pixel has 0.5).
pub fn encode(acuity: f32) -> u8 {
    if !acuity.is_finite() || acuity <= LEAST_ACUITY {
        return 1;
    }
    (1.0 + STEPS * (acuity / LEAST_ACUITY).log2())
        .round()
        .clamp(1.0, 255.0) as u8
}

/// What `encode` stored, in octaves above the least acuity.
fn octaves(cell: u8) -> f32 {
    f32::from(cell - 1) / STEPS
}

/// What was measured of one photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measure {
    pub shot: Option<Shot>,
    /// The upright picture the numbers come from, in pixels.
    pub size: (u16, u16),
    pub look: Look,
    /// `None` when the picture was too small to say how sharp it is.
    pub acuity: Option<Acuity>,
}

/// Groups the photos into bursts, as lists of positions in `measures` in shooting order.
/// A photo with no capture time is never in one, and neither is one alone. A run longer than
/// `MOST_FRAMES` is cut into bursts of that many, so that one page of frames stays small.
pub fn bursts(measures: &[&Measure]) -> Vec<Vec<usize>> {
    let mut timed: Vec<(Shot, usize)> = measures
        .iter()
        .enumerate()
        .filter_map(|(at, m)| Some((m.shot?, at)))
        .collect();
    // Frames of one second share a time, so what they were listed in breaks the tie.
    timed.sort_by_key(|&(shot, at)| (shot.camera, shot.at_ms, at));
    let mut found = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for (shot, at) in timed {
        let look = &measures[at].look;
        let follows = current.last().is_some_and(|&last| {
            let before = measures[last];
            let Some(then) = before.shot else {
                return false;
            };
            then.camera == shot.camera
                && current.len() < MOST_FRAMES
                && shot.at_ms.saturating_sub(then.at_ms) <= MOST_GAP_MS
                && before.size == measures[at].size
                && before.look.alike(look) >= LEAST_ALIKE
                && measures[current[0]].look.shows_view_of(look)
        });
        if !follows && current.len() > 1 {
            found.push(std::mem::take(&mut current));
        } else if !follows {
            current.clear();
        }
        current.push(at);
    }
    if current.len() > 1 {
        found.push(current);
    }
    found
}

/// Where a face is, in fractions of the upright picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// One frame of a burst, as it is to be ranked.
#[derive(Clone, Copy, Debug)]
pub struct Contender<'a> {
    pub measure: &'a Measure,
    /// The faces found in it, when anything has looked.
    pub faces: &'a [Region],
}

/// What a burst was judged by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// How sharp the faces are.
    Faces,
    /// How sharp the sharpest parts of the picture are, which a busy background can win.
    Regions,
}

/// What came of ranking a burst.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The frame at this position is the sharpest by more than the frames can be told apart.
    Suggest(usize),
    /// These frames lead and cannot be told apart.
    Tie(Vec<usize>),
    /// Each of these frames is clearly sharper than another in some part of the picture and
    /// clearly less sharp in another part, so focus moved between them and sharpness cannot
    /// say which of them got the subject.
    Differs(Vec<usize>),
    /// Fewer than two frames could be compared.
    Unjudged,
    /// A frame the answer rested on has left the burst since.
    Gone,
}

/// Why a frame was left out of the comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Its preview was too small to say how sharp it is.
    TooSmall,
    /// Nothing in it had edges to measure.
    NoEdges,
    /// A face was the basis and none was found in it, or one too small.
    NoFace,
}

/// What is said of one frame of a burst.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Sharpest,
    /// Among the sharpest, and not apart from them.
    Tied,
    Fine,
    /// Well below the sharpest of its burst, and nowhere sharper than it.
    Soft,
    /// Focused elsewhere than another frame that may be as good.
    Differs,
    Left(Skip),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ranking {
    pub basis: Basis,
    pub verdict: Verdict,
    /// One per frame, in the frames' order.
    pub marks: Vec<Mark>,
}

impl Ranking {
    /// What still holds once only the frames at the positions `kept`, in order, are left.
    pub fn keep(&mut self, kept: &[usize]) {
        let now = |at: &usize| kept.iter().position(|k| k == at);
        let still = |led: &[usize]| led.iter().filter_map(now).collect::<Vec<usize>>();
        self.marks = kept.iter().map(|&at| self.marks[at]).collect();
        self.verdict = match &self.verdict {
            Verdict::Suggest(best) => now(best).map_or(Verdict::Gone, Verdict::Suggest),
            Verdict::Tie(led) => match still(led) {
                led if led.len() > 1 => Verdict::Tie(led),
                _ => Verdict::Gone,
            },
            Verdict::Differs(led) => match still(led) {
                led if led.len() > 1 => Verdict::Differs(led),
                _ => Verdict::Gone,
            },
            Verdict::Unjudged => Verdict::Unjudged,
            Verdict::Gone => Verdict::Gone,
        };
        if self.verdict == Verdict::Gone {
            for mark in &mut self.marks {
                if matches!(mark, Mark::Tied | Mark::Differs) {
                    *mark = Mark::Fine;
                }
            }
        }
    }
}

/// Ranks the frames of one burst by sharpness. It gives no answer where the frames cannot be
/// told apart, or where focus moved between them: a tie is a result, and so is no result.
pub fn rank(frames: &[Contender]) -> Ranking {
    let (basis, scores) = scores(frames);
    let judged: Vec<(usize, f32)> = scores
        .iter()
        .enumerate()
        .filter_map(|(at, s)| Some((at, *s.as_ref().ok()?)))
        .collect();
    let mut marks: Vec<Mark> = scores
        .iter()
        .map(|s| match s {
            Ok(_) => Mark::Fine,
            Err(skip) => Mark::Left(*skip),
        })
        .collect();
    if judged.len() < 2 {
        return Ranking {
            basis,
            verdict: Verdict::Unjudged,
            marks,
        };
    }
    let &(leader, best) = judged
        .iter()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .expect("two frames were judged");
    let elsewhere: Vec<usize> = match basis {
        // Faces are the subject, so what the rest of the picture does changes nothing.
        Basis::Faces => Vec::new(),
        Basis::Regions => judged
            .iter()
            .filter(|&&(at, score)| {
                focus_moved((frames[leader].measure, best), (frames[at].measure, score))
            })
            .map(|&(at, _)| at)
            .collect(),
    };
    let tied: Vec<usize> = judged
        .iter()
        .filter(|&&(_, s)| s >= best - TIE_OCTAVES)
        .map(|&(at, _)| at)
        .collect();
    for &(at, score) in &judged {
        if score < best - SOFT_OCTAVES && !elsewhere.contains(&at) {
            marks[at] = Mark::Soft;
        }
    }
    let verdict = if !elsewhere.is_empty() {
        let mut apart = elsewhere;
        apart.push(leader);
        apart.sort_unstable();
        for &at in &apart {
            marks[at] = Mark::Differs;
        }
        Verdict::Differs(apart)
    } else if let [only] = tied[..] {
        marks[only] = Mark::Sharpest;
        Verdict::Suggest(only)
    } else {
        for &at in &tied {
            marks[at] = Mark::Tied;
        }
        Verdict::Tie(tied)
    };
    Ranking {
        basis,
        verdict,
        marks,
    }
}

/// How sharp each frame is, in octaves of acuity, and what that was judged by.
pub fn scores(frames: &[Contender]) -> (Basis, Vec<Result<f32, Skip>>) {
    let by_face: Vec<Result<f32, Skip>> = frames.iter().map(face_score).collect();
    // Faces are the basis when two frames have one to compare; then a frame without one is
    // left out, as it may be the one that turned away.
    if by_face.iter().filter(|s| s.is_ok()).count() >= 2 {
        (Basis::Faces, by_face)
    } else {
        (Basis::Regions, frames.iter().map(region_score).collect())
    }
}

/// How sharp the faces of a frame are, in octaves, each face counting by its area.
fn face_score(frame: &Contender) -> Result<f32, Skip> {
    let Some(acuity) = &frame.measure.acuity else {
        return Err(Skip::TooSmall);
    };
    let width = f32::from(frame.measure.size.0);
    let (mut sum, mut area) = (0.0, 0.0);
    for face in frame.faces {
        if face.width * width < LEAST_FACE_PX {
            continue;
        }
        if let Some(score) = within(acuity, face) {
            let weight = face.width * face.height;
            sum += score * weight;
            area += weight;
        }
    }
    if area > 0.0 {
        Ok(sum / area)
    } else {
        Err(Skip::NoFace)
    }
}

/// The sharpness of the cells that `face` mostly covers, the sharper half of them, in
/// octaves. A face smaller than a cell has the cell its middle is in.
fn within(acuity: &Acuity, face: &Region) -> Option<f32> {
    let cell = 1.0 / GRID as f32;
    let overlap = |from: f32, len: f32, at: usize| {
        let start = at as f32 * cell;
        ((from + len).min(start + cell) - from.max(start)).max(0.0) / cell
    };
    let mut cells: Vec<u8> = Vec::new();
    for y in 0..GRID {
        let rows = overlap(face.y, face.height, y);
        for x in 0..GRID {
            if rows * overlap(face.x, face.width, x) >= 0.5 && acuity.0[y * GRID + x] > 0 {
                cells.push(acuity.0[y * GRID + x]);
            }
        }
    }
    if cells.is_empty() {
        let at = |fraction: f32| ((fraction * GRID as f32) as usize).min(GRID - 1);
        let middle =
            acuity.0[at(face.y + face.height / 2.0) * GRID + at(face.x + face.width / 2.0)];
        cells.extend((middle > 0).then_some(middle));
    }
    if cells.is_empty() {
        return None;
    }
    cells.sort_unstable_by(|a, b| b.cmp(a));
    let sharper = &cells[..cells.len().div_ceil(2)];
    Some(sharper.iter().map(|&c| octaves(c)).sum::<f32>() / sharper.len() as f32)
}

/// Whether each of two frames is clearly sharper than the other somewhere, given each with
/// its region score.
fn focus_moved(a: (&Measure, f32), b: (&Measure, f32)) -> bool {
    sharper_patch(a, b) && sharper_patch(b, a)
}

/// Whether `a` is clearly sharper than `b` all over some patch of touching cells. Blur takes
/// edges away altogether, so a cell counts too when `b` has none there and `a` is about as
/// sharp there as it is anywhere. Such cells alone are no patch, since an edge that moved out
/// of a row of cells leaves the same trace.
fn sharper_patch((a, score): (&Measure, f32), (b, _): (&Measure, f32)) -> bool {
    let (Some(a), Some(b)) = (&a.acuity, &b.acuity) else {
        return false;
    };
    let mut sharper: Vec<bool> =
        a.0.iter()
            .zip(&b.0)
            .map(|(&here, &there)| match (here, there) {
                (0, _) => false,
                (here, 0) => octaves(here) >= score - EDGE_OCTAVES,
                (here, there) => octaves(here) - octaves(there) >= CLEAR_OCTAVES,
            })
            .collect();
    (0..sharper.len()).any(|start| {
        let (mut size, mut compared) = (0, false);
        let mut next = vec![start];
        while let Some(at) = next.pop() {
            if !std::mem::take(&mut sharper[at]) {
                continue;
            }
            size += 1;
            compared |= b.0[at] > 0;
            let (x, y) = (at % GRID, at / GRID);
            for y in y.saturating_sub(1)..=(y + 1).min(GRID - 1) {
                for x in x.saturating_sub(1)..=(x + 1).min(GRID - 1) {
                    next.push(y * GRID + x);
                }
            }
        }
        size >= LEAST_PATCH && compared
    })
}

/// How sharp the sharpest parts of a frame are, in octaves.
fn region_score(frame: &Contender) -> Result<f32, Skip> {
    let Some(acuity) = &frame.measure.acuity else {
        return Err(Skip::TooSmall);
    };
    let mut cells: Vec<u8> = acuity.0.iter().copied().filter(|&c| c > 0).collect();
    if cells.len() < LEAST_CELLS {
        return Err(Skip::NoEdges);
    }
    cells.sort_unstable_by(|a, b| b.cmp(a));
    let best = &cells[..cells.len().min(REGION_CELLS)];
    Ok(best.iter().map(|&c| octaves(c)).sum::<f32>() / best.len() as f32)
}

#[cfg(test)]
mod tests;
