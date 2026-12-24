//! Finding the sky or the subject of a picture. A model finds the subject; this shows it the
//! picture and fits its answer. The sky is found here:
//!
//! ```text
//!   top rows --flood over smooth pixels--> a first guess
//!                                              |
//!                 +----------------------------+
//!                 v                            |
//!   colors of sky and of what is below it --> flood again (a few rounds)
//!                                              |
//!                                 fitted to the picture's edges
//! ```

use std::collections::VecDeque;

use crema_core::{Area, AreaKind, EditParams, LinearImage, Rotation};

use crate::{OutputSpec, RenderOutput, render};

/// The long side of the maps made here.
const MAP_SIDE: u32 = 1024;
/// The long side of a subject's map. Hair and fur are finer than the edge of a sky.
const SUBJECT_SIDE: u32 = 1536;
/// How far a subject's edge may move onto one of the picture. The model puts it within a pixel
/// or two of its own map.
const SUBJECT_RADIUS: usize = 4;
/// The least share of the picture that is worth calling its subject.
const LEAST_AREA: f64 = 0.001;
/// The long side the sky is looked for at. Clouds and leaves are small there.
const LOOK_SIDE: u32 = 256;
/// The least share of the picture that is worth calling a sky.
const LEAST: f64 = 0.01;
const ROUNDS: usize = 4;

/// A picture as its display shows it: brightness, then blue and red against it, 0 to 1 and
/// about 0.
struct Look {
    width: usize,
    height: usize,
    pixels: Vec<[f32; 3]>,
}

impl Look {
    fn new(picture: &LinearImage, edits: &EditParams, side: u32) -> Look {
        Look::of(&render(picture, edits, OutputSpec::LongEdge(side)))
    }

    fn of(shown: &RenderOutput) -> Look {
        let pixels = shown.rgba8.as_chunks::<4>().0.iter().map(|p| {
            let [r, g, b] = [p[0], p[1], p[2]].map(|v| f32::from(v) / 255.0);
            let y = 0.299 * r + 0.587 * g + 0.114 * b;
            [y, 0.564 * (b - y), 0.713 * (r - y)]
        });
        Look {
            width: shown.width as usize,
            height: shown.height as usize,
            pixels: pixels.collect(),
        }
    }

    fn turned(&self, rotation: Rotation) -> Look {
        let (pixels, width, height) = turned(&self.pixels, self.width, self.height, rotation);
        Look {
            width,
            height,
            pixels,
        }
    }

    /// How fast the picture changes at each pixel, the most over its three channels.
    fn change(&self) -> Vec<f32> {
        let (w, h) = (self.width, self.height);
        let mut change = vec![0.0; w * h];
        for y in 0..h {
            for x in 0..w {
                let at = |x: usize, y: usize| self.pixels[y * w + x];
                let across = (at(x.saturating_sub(1), y), at((x + 1).min(w - 1), y));
                let down = (at(x, y.saturating_sub(1)), at(x, (y + 1).min(h - 1)));
                change[y * w + x] = (0..3)
                    .map(|c| (across.1[c] - across.0[c]).hypot(down.1[c] - down.0[c]))
                    .fold(0.0, f32::max);
            }
        }
        change
    }
}

/// Whether light of this color could be a daytime sky's: blue, or bright and nearly gray.
fn could_be_sky([y, blue, red]: [f32; 3]) -> bool {
    let clear = blue > 0.025 && red < 0.0 && y > 0.2;
    let cloudy = y > 0.6 && blue > -0.02 && red.abs() < 0.03;
    clear || cloudy
}

/// The places reached from the top rows by steps onto places where `open` holds.
fn flood(w: usize, h: usize, open: impl Fn(usize) -> bool) -> Vec<bool> {
    let top = w * (h / 32).max(1);
    let mut reached: Vec<bool> = (0..w * h).map(|at| at < top && open(at)).collect();
    let mut next: VecDeque<usize> = (0..top).filter(|at| reached[*at]).collect();
    while let Some(at) = next.pop_front() {
        let (x, y) = (at % w, at / w);
        let beside = [
            (x > 0).then(|| at - 1),
            (x + 1 < w).then(|| at + 1),
            (y > 0).then(|| at - w),
            (y + 1 < h).then(|| at + w),
        ];
        for to in beside.into_iter().flatten() {
            if !reached[to] && open(to) {
                reached[to] = true;
                next.push_back(to);
            }
        }
    }
    reached
}

/// How often each color comes up among some pixels, blurred so that a color between two that
/// do comes up too.
struct Colors(Vec<f32>);

const BINS: [usize; 3] = [24, 32, 32];

impl Colors {
    fn bin(pixel: [f32; 3]) -> usize {
        let place = |v: f32, n: usize| ((v * n as f32) as usize).min(n - 1);
        let y = place(pixel[0], BINS[0]);
        let blue = place(pixel[1] * 1.4 + 0.5, BINS[1]);
        let red = place(pixel[2] * 1.4 + 0.5, BINS[2]);
        (y * BINS[1] + blue) * BINS[2] + red
    }

    fn new(look: &Look, belongs: impl Fn(usize) -> bool) -> Colors {
        let mut counts = vec![0.0_f32; BINS.iter().product()];
        let mut all = 0.0;
        for (at, pixel) in look.pixels.iter().enumerate() {
            if belongs(at) {
                counts[Colors::bin(*pixel)] += 1.0;
                all += 1.0;
            }
        }
        for (step, n) in [
            (1, BINS[2]),
            (BINS[2], BINS[1]),
            (BINS[1] * BINS[2], BINS[0]),
        ] {
            for _ in 0..2 {
                let before = counts.clone();
                for (at, count) in counts.iter_mut().enumerate() {
                    let i = at / step % n;
                    let low = if i > 0 { before[at - step] } else { 0.0 };
                    let high = if i + 1 < n { before[at + step] } else { 0.0 };
                    *count = 0.25 * low + 0.5 * before[at] + 0.25 * high;
                }
            }
        }
        for count in &mut counts {
            *count /= f32::max(all, 1.0);
        }
        Colors(counts)
    }

    fn of(&self, pixel: [f32; 3]) -> f32 {
        self.0[Colors::bin(pixel)]
    }
}

/// `from`, which is `w` by `h`, turned clockwise, and its size then.
fn turned<T: Copy>(from: &[T], w: usize, h: usize, rotation: Rotation) -> (Vec<T>, usize, usize) {
    let (tw, th) = match rotation {
        Rotation::Deg0 | Rotation::Deg180 => (w, h),
        Rotation::Deg90 | Rotation::Deg270 => (h, w),
    };
    let turned = (0..w * h).map(|at| {
        let (x, y) = (at % tw, at / tw);
        let (x, y) = match rotation {
            Rotation::Deg0 => (x, y),
            Rotation::Deg90 => (y, h - 1 - x),
            Rotation::Deg180 => (w - 1 - x, h - 1 - y),
            Rotation::Deg270 => (w - 1 - y, x),
        };
        from[y * w + x]
    });
    (turned.collect(), tw, th)
}

/// The edits of `edits` that decide how a picture is looked at, apart from how it is turned.
fn shown(edits: &EditParams) -> EditParams {
    EditParams {
        white_balance: edits.white_balance.clone(),
        tone: edits.tone.clone(),
        ..EditParams::default()
    }
}

/// How `edits` turn a picture, and the turn that undoes it.
fn turns(edits: &EditParams) -> (Rotation, Rotation) {
    match edits.geometry.params.rotation {
        _ if !edits.geometry.enabled => (Rotation::Deg0, Rotation::Deg0),
        Rotation::Deg0 => (Rotation::Deg0, Rotation::Deg0),
        Rotation::Deg90 => (Rotation::Deg90, Rotation::Deg270),
        Rotation::Deg180 => (Rotation::Deg180, Rotation::Deg180),
        Rotation::Deg270 => (Rotation::Deg270, Rotation::Deg90),
    }
}

/// The sky of `picture` as `edits` turn and expose it, or `None` when it shows none that
/// reaches its top. A plain bright wall can pass for one.
pub fn find_sky(picture: &LinearImage, edits: &EditParams) -> Option<Area> {
    if picture.width == 0 || picture.height == 0 {
        return None;
    }
    let seen = shown(edits);
    let (up, back) = turns(edits);
    let look = Look::new(picture, &seen, LOOK_SIDE).turned(up);
    let sky = sky_of(&look)?;
    let (sky, w, h) = turned(&sky, look.width, look.height, back);
    let rough: Vec<f32> = sky.iter().map(|&on| f32::from(u8::from(on))).collect();
    let guide = Look::new(picture, &seen, MAP_SIDE);
    let radius = (guide.width.max(guide.height) / 85).max(2);
    fitted(AreaKind::Sky, &guide, &rough, (w, h), radius)
}

/// A picture as its display shows it.
pub struct Shown {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// A map of how much each place belongs to something, 0 to 1, as rows from the top.
pub struct Found {
    pub width: usize,
    pub height: usize,
    pub share: Vec<f32>,
}

/// What `picture` is of as `edits` turn and expose it, or `None` when nothing stands out.
/// `cut` finds it in the picture as shown, upright, and its map may have any size.
pub fn find_subject<E>(
    picture: &LinearImage,
    edits: &EditParams,
    cut: impl FnOnce(Shown) -> Result<Found, E>,
) -> Result<Option<Area>, E> {
    if picture.width == 0 || picture.height == 0 {
        return Ok(None);
    }
    let seen = shown(edits);
    let (up, back) = turns(edits);
    let shown = render(picture, &seen, OutputSpec::LongEdge(SUBJECT_SIDE));
    let guide = Look::of(&shown);
    let (rgb, width, height) = turned(
        shown.rgba8.as_chunks::<4>().0,
        guide.width,
        guide.height,
        up,
    );
    let rgb = rgb.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let found = cut(Shown {
        width: width as u32,
        height: height as u32,
        rgb,
    })?;
    let (share, w, h) = turned(&found.share, found.width, found.height, back);
    Ok(fitted(
        AreaKind::Subject,
        &guide,
        &share,
        (w, h),
        SUBJECT_RADIUS,
    ))
}

/// Which pixels are sky.
fn sky_of(look: &Look) -> Option<Vec<bool>> {
    let (w, h) = (look.width, look.height);
    let all = (w * h) as f64;
    let change = look.change();
    let skyish = |at: usize| could_be_sky(look.pixels[at]);
    let count = |sky: &[bool]| sky.iter().filter(|s| **s).count() as f64;
    let mut sky = flood(w, h, |at| change[at] < 0.06 && skyish(at));
    for _ in 0..ROUNDS {
        if count(&sky) < LEAST * all {
            return None;
        }
        // The lowest sky near each column is where what is below the sky starts.
        let lowest: Vec<usize> = (0..w)
            .map(|x| (0..h).rev().find(|y| sky[y * w + x]).map_or(0, |y| y + 1))
            .collect();
        let near = w / 12;
        let edge: Vec<usize> = (0..w)
            .map(|x| {
                let around = &lowest[x.saturating_sub(near)..(x + near + 1).min(w)];
                around.iter().copied().max().unwrap_or(0)
            })
            .collect();
        let inside = Colors::new(look, |at| sky[at]);
        let below = Colors::new(look, |at| {
            at / w >= edge[at % w] + 2 || (!sky[at] && !skyish(at))
        });
        let scores: Vec<f32> = (0..w * h)
            .map(|at| {
                // Water below can have the sky's very colors, so what lies above the edge is
                // taken for sky unless its color speaks clearly against it.
                let deep = (at / w).saturating_sub(edge[at % w]) as f32;
                let above = if deep == 0.0 { 8.0 } else { 1.0 };
                let likely = above * if skyish(at) { 1.0 } else { 0.1 };
                let likely = likely * (-deep / (0.15 * h as f32)).exp();
                let pixel = look.pixels[at];
                // The floor stands for the colors that came up in neither.
                let floor = 1e-5;
                let (a, b) = (likely * (inside.of(pixel) + floor), below.of(pixel) + floor);
                a / (a + b)
            })
            .collect();
        sky = flood(w, h, |at| scores[at] > 0.5 && change[at] < 0.35);
        // Holes the flood cannot reach, such as those between branches.
        for at in 0..w * h {
            sky[at] |= at / w < edge[at % w] && scores[at] > 0.75;
        }
    }
    let held = count(&sky);
    let share = |of: &dyn Fn(usize) -> bool| {
        (0..w * h).filter(|&at| sky[at] && of(at)).count() as f64 / held
    };
    let top = (0..w).filter(|x| sky[*x] || sky[x + w * (h / 32)]).count() as f64 / w as f64;
    let sure = held >= LEAST * all
        && share(&skyish) > 0.9
        && share(&|at| change[at] < 0.04) > 0.6
        && top > 0.4;
    sure.then_some(sky)
}

/// The area that `rough`, `w` by `h`, marks, with its edges moved onto those of the picture
/// that are within `radius` pixels of `guide`. This is the guided filter of He, Sun, and Tang:
/// around every pixel the map is taken to follow the picture's color in a straight line.
fn fitted(
    of: AreaKind,
    guide: &Look,
    rough: &[f32],
    (w, h): (usize, usize),
    radius: usize,
) -> Option<Area> {
    let (gw, gh) = (guide.width, guide.height);
    let rough = enlarged(rough, (w, h), (gw, gh));
    let alpha: Vec<u8> = follow(guide, &rough, radius, 2e-4)
        .iter()
        .map(|v| (((v - 0.15) / 0.7).clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    let held: u64 = alpha.iter().map(|v| u64::from(*v)).sum();
    if (held as f64) < LEAST_AREA * 255.0 * alpha.len() as f64 {
        return None;
    }
    Area::new(of, gw as u32, gh as u32, &alpha)
}

fn enlarged(from: &[f32], (w, h): (usize, usize), (gw, gh): (usize, usize)) -> Vec<f32> {
    let between = |i: usize, n: usize, of: usize| {
        let v = ((i as f32 + 0.5) * n as f32 / of as f32 - 0.5).clamp(0.0, (n - 1) as f32);
        let low = v as usize;
        (low, (low + 1).min(n - 1), v - low as f32)
    };
    let mut out = Vec::with_capacity(gw * gh);
    for y in 0..gh {
        let (y0, y1, fy) = between(y, h, gh);
        for x in 0..gw {
            let (x0, x1, fx) = between(x, w, gw);
            let row = |y: usize| from[y * w + x0] * (1.0 - fx) + from[y * w + x1] * fx;
            out.push(row(y0) * (1.0 - fy) + row(y1) * fy);
        }
    }
    out
}

/// The mean of the square around each place.
fn mean(values: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    let line = |from: &[f32], n: usize, step: usize, start: usize, out: &mut [f32]| {
        let mut sum: f64 = (0..radius.min(n))
            .map(|i| f64::from(from[start + i * step]))
            .sum();
        for i in 0..n {
            if i + radius < n {
                sum += f64::from(from[start + (i + radius) * step]);
            }
            if i > radius {
                sum -= f64::from(from[start + (i - radius - 1) * step]);
            }
            let count = (i + radius).min(n - 1) + 1 - i.saturating_sub(radius);
            out[start + i * step] = (sum / count as f64) as f32;
        }
    };
    let mut across = vec![0.0; w * h];
    for y in 0..h {
        line(values, w, 1, y * w, &mut across);
    }
    let mut out = vec![0.0; w * h];
    for x in 0..w {
        line(&across, h, w, x, &mut out);
    }
    out
}

/// `map` as a straight line of the guide's color around every pixel. `least` is how much the
/// colors have to differ to count as an edge.
fn follow(guide: &Look, map: &[f32], radius: usize, least: f32) -> Vec<f32> {
    let (w, h) = (guide.width, guide.height);
    let mean = |values: &dyn Fn(usize) -> f32| {
        mean(&(0..w * h).map(values).collect::<Vec<_>>(), w, h, radius)
    };
    let i = |c: usize| move |at: usize| guide.pixels[at][c];
    let mi = [mean(&i(0)), mean(&i(1)), mean(&i(2))];
    let mp = mean(&|at| map[at]);
    let mip = [0, 1, 2].map(|c| mean(&|at| guide.pixels[at][c] * map[at]));
    let pairs = [(0, 0), (0, 1), (0, 2), (1, 1), (1, 2), (2, 2)];
    let mii = pairs.map(|(a, b)| mean(&|at| guide.pixels[at][a] * guide.pixels[at][b]));
    let mut slope = [vec![0.0; w * h], vec![0.0; w * h], vec![0.0; w * h]];
    let mut offset = vec![0.0; w * h];
    for at in 0..w * h {
        let v: [f32; 6] =
            std::array::from_fn(|k| mii[k][at] - mi[pairs[k].0][at] * mi[pairs[k].1][at]);
        let (a, b, c, d, e, f) = (v[0] + least, v[1], v[2], v[3] + least, v[4], v[5] + least);
        let cov: [f32; 3] = std::array::from_fn(|k| mip[k][at] - mi[k][at] * mp[at]);
        let inverse = [d * f - e * e, c * e - b * f, b * e - c * d];
        let det = a * inverse[0] + b * inverse[1] + c * inverse[2];
        let s = [
            (inverse[0] * cov[0] + inverse[1] * cov[1] + inverse[2] * cov[2]) / det,
            (inverse[1] * cov[0] + (a * f - c * c) * cov[1] + (b * c - a * e) * cov[2]) / det,
            (inverse[2] * cov[0] + (b * c - a * e) * cov[1] + (a * d - b * b) * cov[2]) / det,
        ];
        offset[at] = mp[at] - (0..3).map(|k| s[k] * mi[k][at]).sum::<f32>();
        for k in 0..3 {
            slope[k][at] = s[k];
        }
    }
    let slope = slope.map(|s| mean(&|at| s[at]));
    let offset = mean(&|at| offset[at]);
    (0..w * h)
        .map(|at| {
            offset[at]
                + (0..3)
                    .map(|k| slope[k][at] * guide.pixels[at][k])
                    .sum::<f32>()
        })
        .collect()
}
