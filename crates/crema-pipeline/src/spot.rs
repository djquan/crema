//! Takes small things out of a picture: dust, a blemish, litter on a lawn.
//!
//! A spot is covered with the pixels of a place nearby. Those are seldom of quite the same
//! color, so the difference is measured in the ring around the spot and spread smoothly over
//! it, like a drum skin stretched over the ring. On a disc such a skin is a sum of waves
//! around the ring that fade toward the middle, so a few numbers describe it and every zoom
//! gives the same one.

use std::borrow::{Borrow, Cow};

use crema_core::{EditParams, LinearImage, Spot, Spots};
use rayon::prelude::*;

use crate::color::smoothstep;
use crate::resample::resize;
use crate::{Pyramid, Window};

/// The radius where a spot has faded into the picture, next to its own.
const EDGE: f64 = 1.25;
/// The least width of that fade, in pixels.
const LEAST_EDGE: f64 = 0.75;
/// How many waves around the ring the skin follows. More would copy the ring's grain into
/// the spot.
const WAVES: usize = 4;
const TERMS: usize = 1 + 2 * WAVES;
/// How much a wave must explain to be believed, as a share of the ring's pixels.
const DOUBT: f64 = 0.01;

/// A spot in the pixels of a picture.
#[derive(Clone, Copy, Debug)]
struct Disc {
    center: [f64; 2],
    radius: f64,
    outer: f64,
    /// The pixels it can change.
    rect: Window,
    /// From a covered pixel to the one that covers it.
    offset: [i64; 2],
}

impl Disc {
    fn new(spot: &Spot, (width, height): (u32, u32)) -> Option<Disc> {
        if !spot.is_sound() {
            return None;
        }
        let sides = [f64::from(width), f64::from(height)];
        let long = sides[0].max(sides[1]);
        let on = |p: [f32; 2]| -> [f64; 2] { std::array::from_fn(|i| f64::from(p[i]) * sides[i]) };
        let (center, from) = (on(spot.at), on(spot.from?));
        let radius = f64::from(spot.radius) * long;
        let outer = (radius * EDGE).max(radius + LEAST_EDGE);
        let low: [u32; 2] = std::array::from_fn(|i| (center[i] - outer).max(0.0) as u32);
        let high: [u32; 2] =
            std::array::from_fn(|i| ((center[i] + outer).ceil() as u32).min([width, height][i]));
        Some(Disc {
            center,
            radius,
            outer,
            rect: Window {
                x: low[0],
                y: low[1],
                width: high[0] - low[0],
                height: high[1] - low[1],
            },
            offset: std::array::from_fn(|i| (from[i] - center[i]).round() as i64),
        })
    }

    /// The pixel of a `size` picture that covers `(x, y)`; past an edge, the edge's.
    fn covering(&self, (x, y): (u32, u32), size: (u32, u32)) -> (u32, u32) {
        let moved = |v: u32, by: i64, side: u32| (i64::from(v) + by).clamp(0, i64::from(side) - 1);
        (
            moved(x, self.offset[0], size.0) as u32,
            moved(y, self.offset[1], size.1) as u32,
        )
    }

    /// The pixels that cover the disc.
    fn source(&self, size: (u32, u32)) -> Window {
        let r = self.rect;
        let (left, top) = self.covering((r.x, r.y), size);
        let (right, bottom) = self.covering((r.x + r.width - 1, r.y + r.height - 1), size);
        Window {
            x: left,
            y: top,
            width: right + 1 - left,
            height: bottom + 1 - top,
        }
    }

    /// The pixel's place from the center, and how far that is.
    fn place(&self, (x, y): (u32, u32)) -> ([f64; 2], f64) {
        let d = [
            f64::from(x) + 0.5 - self.center[0],
            f64::from(y) + 0.5 - self.center[1],
        ];
        (d, d[0].hypot(d[1]))
    }

    /// The skin's waves at a place `d` from the center.
    fn waves(&self, d: [f64; 2]) -> [f64; TERMS] {
        let (x, y) = (d[0] / self.outer, d[1] / self.outer);
        let mut terms = [1.0; TERMS];
        let (mut re, mut im) = (1.0, 0.0);
        for k in 0..WAVES {
            (re, im) = (re * x - im * y, re * y + im * x);
            terms[1 + 2 * k] = re;
            terms[2 + 2 * k] = im;
        }
        terms
    }
}

/// The spots of a list that change some window of a picture, and all the pixels it takes to
/// make that window.
pub struct Needed {
    discs: Vec<Disc>,
    pub rect: Window,
}

impl Needed {
    /// No spot changes the window.
    pub fn is_untouched(&self) -> bool {
        self.discs.is_empty()
    }
}

/// What it takes to make `window` of a `size` picture without `spots`.
pub fn needed(spots: &[Spot], size: (u32, u32), window: Window) -> Needed {
    let mut reads = vec![window];
    let mut discs = Vec::new();
    for disc in spots.iter().rev().filter_map(|spot| Disc::new(spot, size)) {
        if reads.iter().any(|r| overlap(*r, disc.rect)) {
            reads.extend([disc.rect, disc.source(size)]);
            discs.push(disc);
        }
    }
    discs.reverse();
    Needed {
        discs,
        rect: reads.into_iter().reduce(both).expect("holds the window"),
    }
}

fn overlap(a: Window, b: Window) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

fn both(a: Window, b: Window) -> Window {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Window {
        x,
        y,
        width: (a.x + a.width).max(b.x + b.width) - x,
        height: (a.y + a.height).max(b.y + b.height) - y,
    }
}

/// Takes `needed.discs` out of `image`, which holds `needed.rect` of a `size` picture.
pub fn heal(image: &mut LinearImage, size: (u32, u32), needed: &Needed) {
    for disc in &needed.discs {
        let Some(patch) = patch(image, size, needed.rect, disc) else {
            continue;
        };
        let across = disc.rect.width as usize;
        for (row, y) in patch.chunks(across).zip(disc.rect.y..) {
            let start = index(image, needed.rect, (disc.rect.x, y));
            image.pixels[start..start + across].copy_from_slice(row);
        }
    }
}

fn index(image: &LinearImage, held: Window, (x, y): (u32, u32)) -> usize {
    (y - held.y) as usize * image.width as usize + (x - held.x) as usize
}

/// Between linear light and a scale where texture is about as strong in the dark as in the
/// light.
fn root(v: f32) -> f64 {
    let v = f64::from(v);
    v.abs().sqrt().copysign(v)
}

fn square(v: f64) -> f32 {
    (v * v.abs()) as f32
}

/// The new pixels of `disc.rect`, or `None` when the disc is too small to see.
fn patch(
    image: &LinearImage,
    size: (u32, u32),
    held: Window,
    disc: &Disc,
) -> Option<Vec<[f32; 3]>> {
    let at = |p: (u32, u32)| image.pixels[index(image, held, p)];
    let covering = |p: (u32, u32)| at(disc.covering(p, size));
    let r = disc.rect;
    let rows: Vec<Fit> = (r.y..r.y + r.height)
        .into_par_iter()
        .map(|y| {
            let mut fit = Fit::default();
            for p in (r.x..r.x + r.width).map(|x| (x, y)) {
                let (d, distance) = disc.place(p);
                if (disc.radius..disc.outer).contains(&distance) {
                    let (here, there) = (at(p), covering(p));
                    let off = std::array::from_fn(|c| root(here[c]) - root(there[c]));
                    fit.add(&disc.waves(d), off);
                }
            }
            fit
        })
        .collect();
    let skin = rows
        .into_iter()
        .fold(Fit::default(), Fit::merged)
        .solved()?;
    let mut pixels = vec![[0.0; 3]; r.width as usize * r.height as usize];
    pixels
        .par_chunks_mut(r.width as usize)
        .zip(r.y..r.y + r.height)
        .for_each(|(row, y)| {
            for (out, x) in row.iter_mut().zip(r.x..) {
                let (d, distance) = disc.place((x, y));
                *out = at((x, y));
                let share = 1.0 - smoothstep(disc.radius, disc.outer, distance);
                if share > 0.0 {
                    let there = covering((x, y));
                    let waves = disc.waves(d);
                    *out = std::array::from_fn(|c| {
                        let lift: f64 = waves.iter().zip(&skin).map(|(w, s)| w * s[c]).sum();
                        let new = square(root(there[c]) + lift);
                        out[c] + (new - out[c]) * share as f32
                    });
                }
            }
        });
    Some(pixels)
}

/// Least squares for the skin through the ring's differences.
#[derive(Clone, Default)]
struct Fit {
    count: f64,
    /// The upper half of the waves' products with each other.
    products: [[f64; TERMS]; TERMS],
    sums: [[f64; 3]; TERMS],
}

impl Fit {
    fn add(&mut self, waves: &[f64; TERMS], off: [f64; 3]) {
        self.count += 1.0;
        for i in 0..TERMS {
            for j in i..TERMS {
                self.products[i][j] += waves[i] * waves[j];
            }
            for (sum, off) in self.sums[i].iter_mut().zip(off) {
                *sum += waves[i] * off;
            }
        }
    }

    fn merged(mut self, other: Fit) -> Fit {
        self.count += other.count;
        for i in 0..TERMS {
            for j in i..TERMS {
                self.products[i][j] += other.products[i][j];
            }
            for (sum, more) in self.sums[i].iter_mut().zip(other.sums[i]) {
                *sum += more;
            }
        }
        self
    }

    /// Each wave's strength per channel, by Cholesky's method, or `None` without a ring.
    fn solved(self) -> Option<[[f64; 3]; TERMS]> {
        if self.count == 0.0 {
            return None;
        }
        let mut lower = [[0.0; TERMS]; TERMS];
        for i in 0..TERMS {
            for j in 0..=i {
                let known: f64 = (0..j).map(|k| lower[i][k] * lower[j][k]).sum();
                let left = self.products[j][i] - known;
                lower[i][j] = if i == j {
                    let doubt = if i == 0 { 0.0 } else { DOUBT * self.count };
                    (left + doubt).sqrt()
                } else {
                    left / lower[j][j]
                };
            }
        }
        let mut x = self.sums;
        for c in 0..3 {
            for i in 0..TERMS {
                let known: f64 = (0..i).map(|k| lower[i][k] * x[k][c]).sum();
                x[i][c] = (x[i][c] - known) / lower[i][i];
            }
            for i in (0..TERMS).rev() {
                let known: f64 = (i + 1..TERMS).map(|k| lower[k][i] * x[k][c]).sum();
                x[i][c] = (x[i][c] - known) / lower[i][i];
            }
        }
        Some(x)
    }
}

/// How many pixels a spot's radius should have to judge texture by.
const JUDGED_RADIUS: f64 = 12.0;
/// How far away the places tried lie, in radii.
const DISTANCES: [f64; 5] = [2.6, 3.2, 4.0, 5.2, 7.0];
const DIRECTIONS: usize = 24;
/// How many of the best places tried are then moved to where they fit exactly.
const REFINED: usize = 6;

impl Pyramid {
    /// The middle of the disc best suited to cover the one of `radius` at `at`.
    pub fn source_for(&self, at: [f32; 2], radius: f32) -> [f32; 2] {
        best_source(self.levels(), at, radius)
    }

    /// `edits` with a source for every spot that leaves it open, or `None` when none does.
    pub fn sourced(&self, edits: &EditParams) -> Option<EditParams> {
        has_open(edits).then(|| with_sources(edits, self.levels()))
    }
}

/// `edits` with the sources `Pyramid::sourced` gives them, for a picture held whole.
pub(crate) fn sourced<'e>(image: &LinearImage, edits: Cow<'e, EditParams>) -> Cow<'e, EditParams> {
    if !edits.spots.enabled || !has_open(&edits) {
        return edits;
    }
    let mut smaller: Vec<LinearImage> = Vec::new();
    for _ in 1..Pyramid::LEVELS {
        let last = smaller.last().unwrap_or(image);
        smaller.push(resize(
            last,
            last.width.div_ceil(2),
            last.height.div_ceil(2),
        ));
    }
    let levels: Vec<&LinearImage> = std::iter::once(image).chain(&smaller).collect();
    Cow::Owned(with_sources(&edits, &levels))
}

fn has_open(edits: &EditParams) -> bool {
    let list = &edits.spots.params.list;
    let used = &list[..list.len().min(Spots::MOST)];
    used.iter()
        .any(|spot| spot.from.is_none() && spot.is_sound())
}

fn with_sources<L: Borrow<LinearImage>>(edits: &EditParams, levels: &[L]) -> EditParams {
    let mut edits = edits.clone();
    for spot in edits.spots.params.list.iter_mut().take(Spots::MOST) {
        if spot.from.is_none() && spot.is_sound() {
            spot.from = Some(best_source(levels, spot.at, spot.radius));
        }
    }
    edits
}

/// The source for a spot: looked for on the smallest of `levels` that shows the spot well
/// enough, then moved into its exact place on the larger ones.
fn best_source<L: Borrow<LinearImage>>(levels: &[L], at: [f32; 2], radius: f32) -> [f32; 2] {
    let fine_enough = |level: &L| {
        let level = level.borrow();
        f64::from(radius) * f64::from(level.width.max(level.height)) >= JUDGED_RADIUS
    };
    let coarsest = levels.iter().rposition(fine_enough).unwrap_or(0);
    let first = Judge::new(levels[coarsest].borrow(), at, radius);
    let Some(found) = first.search() else {
        return first.fraction(first.toward_the_middle());
    };
    let mut from = first.fraction(found);
    for level in levels[..coarsest].iter().rev() {
        let judge = Judge::new(level.borrow(), at, radius);
        let start = judge.pixels(from);
        if let Some(score) = judge.score(start) {
            // Half a pixel of the level before is one here.
            from = judge.fraction(judge.refined((score, start), 1.0).1);
        }
    }
    from
}

/// Says how well a disc suits to cover another one of the same picture: it lies inside the
/// picture, continues what is around the spot, and holds nothing that stands out.
struct Judge<'a> {
    image: &'a LinearImage,
    sides: [f64; 2],
    center: [f64; 2],
    r: f64,
    /// Places around a disc and inside it, from its middle.
    ring: Vec<[f64; 2]>,
    inner: Vec<[f64; 2]>,
    here: Vec<[f64; 3]>,
    here_spread: f64,
}

fn around(r: f64, count: usize) -> impl Iterator<Item = [f64; 2]> {
    (0..count).map(move |i| {
        let turn = i as f64 / count as f64 * std::f64::consts::TAU;
        [turn.cos() * r, turn.sin() * r]
    })
}

fn mean(v: &[[f64; 3]]) -> [f64; 3] {
    std::array::from_fn(|c| v.iter().map(|p| p[c]).sum::<f64>() / v.len() as f64)
}

fn spread(v: &[[f64; 3]], middle: [f64; 3]) -> f64 {
    let squares = v
        .iter()
        .flat_map(|p| (0..3).map(move |c| (p[c] - middle[c]).powi(2)));
    (squares.sum::<f64>() / v.len() as f64).sqrt()
}

impl<'a> Judge<'a> {
    fn new(image: &'a LinearImage, at: [f32; 2], radius: f32) -> Judge<'a> {
        let sides = [f64::from(image.width), f64::from(image.height)];
        let r = f64::from(radius) * sides[0].max(sides[1]);
        let mut judge = Judge {
            image,
            sides,
            center: std::array::from_fn(|i| f64::from(at[i]) * sides[i]),
            r,
            ring: [1.1, 1.3, 1.5]
                .into_iter()
                .flat_map(|scale| around(r * scale, 48))
                .collect(),
            inner: [0.15, 0.4, 0.65, 0.9]
                .into_iter()
                .flat_map(|scale| around(r * scale, 6 + (scale * 40.0) as usize))
                .collect(),
            here: Vec::new(),
            here_spread: 0.0,
        };
        judge.here = judge.read(&judge.ring, judge.center);
        judge.here_spread = spread(&judge.here, mean(&judge.here));
        judge
    }

    fn pixels(&self, at: [f32; 2]) -> [f64; 2] {
        std::array::from_fn(|i| f64::from(at[i]) * self.sides[i])
    }

    fn fraction(&self, at: [f64; 2]) -> [f32; 2] {
        std::array::from_fn(|i| (at[i] / self.sides[i]) as f32)
    }

    fn read(&self, places: &[[f64; 2]], from: [f64; 2]) -> Vec<[f64; 3]> {
        let (w, h) = (self.image.width, self.image.height);
        let on = |v: f64, side: u32| (v.max(0.0) as u32).min(side - 1) as usize;
        places
            .iter()
            .map(|p| {
                let (x, y) = (on(from[0] + p[0], w), on(from[1] + p[1], h));
                self.image.pixels[y * w as usize + x].map(root)
            })
            .collect()
    }

    /// The less, the better. `None` where the disc would leave the picture or come too close.
    fn score(&self, from: [f64; 2]) -> Option<f64> {
        let reach = self.r * EDGE;
        let away = (from[0] - self.center[0]).hypot(from[1] - self.center[1]) / self.r;
        let fits = (0..2).all(|i| from[i] >= reach && from[i] <= self.sides[i] - reach);
        if !fits || away < DISTANCES[0] - 1e-6 {
            return None;
        }
        let there = self.read(&self.ring, from);
        let off: Vec<[f64; 3]> = self
            .here
            .iter()
            .zip(&there)
            .map(|(a, b)| std::array::from_fn(|c| a[c] - b[c]))
            .collect();
        let shift = mean(&off);
        let bias = shift.iter().map(|v| v * v).sum::<f64>().sqrt();
        let there_mean = mean(&there);
        let texture = self.here_spread.min(spread(&there, there_mean));
        let stands_out = (spread(&self.read(&self.inner, from), there_mean) - texture).max(0.0);
        let far = (away / DISTANCES[0]).ln().max(0.0);
        Some(spread(&off, shift) + 0.4 * bias + stands_out + 0.12 * (self.here_spread + 0.01) * far)
    }

    /// The middle of the best disc nearby, or `None` when none fits in the picture.
    fn search(&self) -> Option<[f64; 2]> {
        let mut tried: Vec<(f64, [f64; 2])> = DISTANCES
            .into_iter()
            .flat_map(|distance| around(self.r * distance, DIRECTIONS))
            .map(|[dx, dy]| [self.center[0] + dx, self.center[1] + dy])
            .filter_map(|from| Some((self.score(from)?, from)))
            .collect();
        tried.sort_by(|a, b| a.0.total_cmp(&b.0));
        tried
            .into_iter()
            .take(REFINED)
            .map(|start| self.refined(start, self.r / 4.0))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, from)| from)
    }

    /// Walks from `best`, a score and its place, to a better place nearby, in steps of `step`
    /// pixels and then ever smaller ones.
    fn refined(&self, mut best: (f64, [f64; 2]), mut step: f64) -> (f64, [f64; 2]) {
        while step >= 0.5 {
            let next = around(step, 8)
                .map(|[dx, dy]| [best.1[0] + dx, best.1[1] + dy])
                .filter_map(|from| Some((self.score(from)?, from)))
                .min_by(|a, b| a.0.total_cmp(&b.0));
            match next {
                Some(next) if next.0 < best.0 => best = next,
                _ => step /= 2.0,
            }
        }
        best
    }

    /// Where to take texture from when nothing beside the spot fits.
    fn toward_the_middle(&self) -> [f64; 2] {
        let to_middle: [f64; 2] = std::array::from_fn(|i| self.sides[i] / 2.0 - self.center[i]);
        let length = to_middle[0].hypot(to_middle[1]).max(1.0);
        std::array::from_fn(|i| {
            (self.center[i] + to_middle[i] / length * DISTANCES[0] * self.r)
                .clamp(0.0, self.sides[i] - 1.0)
        })
    }
}
