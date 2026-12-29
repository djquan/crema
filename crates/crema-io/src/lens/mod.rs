//! Lens correction from the data a camera writes into its files: distortion, dark corners,
//! and color fringing, undone in one warp of the developed picture.
//!
//! Every maker's data parses into a [`Profile`]: for each of red, green, and blue, how far
//! from the optical center a pixel's light really landed compared with where it belongs, by
//! radius, and the gain that restores light lost toward the corners. A [`Correction`] places
//! a profile on a picture and does the work.
//!
//! ```text
//!   output pixel q ──► zoom about the center ──► radius ρ over the farthest corner
//!        │                                        │
//!        │            source = center + (q - center) · scale_c(ρ)     one per channel
//!        ▼                                        │
//!   gain(green's source radius) × bicubic read of the developed picture at the source
//! ```

mod sony;

use rayon::prelude::*;

use crate::decode::Region;
use crate::opcode::WarpRectilinear;

pub(crate) use sony::sony_profile;

/// A function of the radius `r`, 0 at the optical center and 1 at the corner of the frame
/// farthest from it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Curve {
    /// Values at evenly spaced radii from 0 to 1, joined by straight lines. At least two.
    Knots(Vec<f64>),
    /// `k0 + k1 r² + k2 r⁴ + k3 r⁶`, as DNG's WarpRectilinear writes it.
    Even([f64; 4]),
}

impl Curve {
    fn at(&self, r: f64) -> f64 {
        match self {
            Curve::Knots(knots) => {
                let last = knots.len() - 1;
                let x = r.clamp(0.0, 1.0) * last as f64;
                let i = (x as usize).min(last - 1);
                knots[i] + (knots[i + 1] - knots[i]) * (x - i as f64)
            }
            Curve::Even([k0, k1, k2, k3]) => {
                let q = r * r;
                k0 + q * (k1 + q * (k2 + q * k3))
            }
        }
    }

    /// 1 at every radius.
    fn is_flat(&self) -> bool {
        (0..=SAMPLES).all(|i| self.at(i as f64 / SAMPLES as f64) == 1.0)
    }

    fn is_sound(&self) -> bool {
        match self {
            Curve::Knots(knots) => knots.len() >= 2 && knots.iter().all(|k| k.is_finite()),
            Curve::Even(k) => k.iter().all(|k| k.is_finite()),
        }
    }
}

/// What a camera's data says about its lens, before it is placed on a picture.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Profile {
    /// For red, green, and blue, the distance from the center to where a pixel's light
    /// landed on the sensor over the distance it belongs at, by radius.
    pub scale: [Curve; 3],
    /// The gain that restores the light the lens lost, by the radius it fell at.
    pub gain: Option<Curve>,
    /// The optical center, as fractions of the frame.
    pub centre: (f64, f64),
    pub frame: Frame,
}

/// The rectangle a profile's radius and center are measured in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Frame {
    /// The picture shown, as a Sony camera describes it.
    Picture,
    /// The active area of the sensor, as a DNG's opcodes do. The default crop shown may lie
    /// inside it.
    ActiveArea,
}

/// What a lens correction changes in a picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    pub distortion: bool,
    pub dark_corners: bool,
    pub fringing: bool,
}

impl Parts {
    pub fn any(self) -> bool {
        self.distortion || self.dark_corners || self.fringing
    }
}

impl Profile {
    /// A warp that treats every plane alike when the opcode gives one, and each its own
    /// when it gives three.
    pub(crate) fn of_warp(warp: &WarpRectilinear) -> Profile {
        let plane = |i: usize| Curve::Even(warp.radial[i.min(warp.radial.len() - 1)]);
        Profile {
            scale: [plane(0), plane(1), plane(2)],
            gain: None,
            centre: warp.centre,
            frame: Frame::ActiveArea,
        }
    }

    fn parts(&self) -> Parts {
        let [red, green, blue] = &self.scale;
        Parts {
            distortion: !green.is_flat(),
            dark_corners: self.gain.as_ref().is_some_and(|gain| !gain.is_flat()),
            fringing: red != green || blue != green,
        }
    }

    /// A region at least as large as the one a correction by this profile reads to make
    /// `region`, wherever that lies in the picture. Its position is not meant.
    pub(crate) fn most_read(&self, region: Region) -> Region {
        if !self.scale.iter().all(Curve::is_sound) {
            return region;
        }
        // Along the radius a step in the picture reads a step of the slope of r · scale(r),
        // and across it one of scale(r). The zoom only shrinks both.
        let radius = |i: usize| i as f64 / SAMPLES as f64;
        let source = |curve: &Curve, i: usize| radius(i) * curve.at(radius(i));
        let steps = self.scale.iter().flat_map(|curve| {
            (0..SAMPLES).flat_map(move |i| {
                let slope = (source(curve, i + 1) - source(curve, i)) * SAMPLES as f64;
                [slope, curve.at(radius(i)), curve.at(radius(i + 1))]
            })
        });
        let (least, most) = steps.fold((1.0f64, 1.0f64), |(least, most), step| {
            (least.min(step), most.max(step))
        });
        let (width, height) = (f64::from(region.width), f64::from(region.height));
        let slant = (most - least) / 2.0;
        let side =
            |along: f64, across: f64| (along * most + across * slant + 2.0 * REACH).ceil() as u32;
        Region {
            width: side(width, height),
            height: side(height, width),
            ..region
        }
    }

    /// The same profile for a picture with no color, which fringing cannot touch.
    pub(crate) fn monochrome(mut self) -> Profile {
        self.scale = [
            self.scale[1].clone(),
            self.scale[1].clone(),
            self.scale[1].clone(),
        ];
        self
    }
}

/// The picture a correction lands on, in pixels of the whole picture: its size, where it sits
/// in the frame the profile's radius is measured in, and that frame's size. A Sony picture
/// is its own frame; a DNG's frame is the active area its opcode describes, which can be
/// larger than the default crop shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placement {
    pub frame: (f64, f64),
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

/// A lattice of pixels in the whole picture's pixel coordinates: pixel `(i, j)` is centered at
/// `(x + (i + 0.5) step.0, y + (j + 0.5) step.1)`. A picture developed at half size has a step
/// of 2.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Grid {
    pub x: f64,
    pub y: f64,
    pub step: (f64, f64),
    pub width: usize,
    pub height: usize,
}

impl Grid {
    /// A `width` by `height` image of the whole `picture`.
    pub(crate) fn whole(picture: (f64, f64), width: usize, height: usize) -> Grid {
        Grid {
            x: 0.0,
            y: 0.0,
            step: (
                picture.0 / width.max(1) as f64,
                picture.1 / height.max(1) as f64,
            ),
            width,
            height,
        }
    }

    /// `region` of the picture at its own resolution.
    pub(crate) fn of_region(region: Region) -> Grid {
        Grid {
            x: f64::from(region.x),
            y: f64::from(region.y),
            step: (1.0, 1.0),
            width: region.width as usize,
            height: region.height as usize,
        }
    }
}

/// Steps along a radius, or along each side of the picture, that checks sample.
const SAMPLES: usize = 1024;
/// The least and most a pixel's source may be from its own distance to the center.
const SCALE_RANGE: (f64, f64) = (0.5, 2.0);
/// The most light a correction may add or remove, as a multiple.
const GAIN_RANGE: (f64, f64) = (0.25, 8.0);
/// Steps of the squared radius a warp tabulates its curves at.
const TABLE: usize = 4096;
/// Pixels past a read position that a bicubic kernel reaches, with one to spare.
const REACH: f64 = 3.0;

/// A profile placed on a picture, with the zoom that keeps every pixel's source inside the
/// picture.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Correction {
    profile: Profile,
    place: Placement,
    /// The optical center, in frame pixels.
    centre: (f64, f64),
    /// The distance from the center to the farthest corner of the frame.
    far: f64,
    zoom: f64,
}

impl Correction {
    /// `None` when `profile` or `place` is not finite or not sane, when a pixel's source
    /// would fold back or lie past half or twice its distance, or when the profile changes
    /// nothing.
    pub(crate) fn new(profile: Profile, place: Placement) -> Option<Correction> {
        let finite = [
            place.frame.0,
            place.frame.1,
            place.left,
            place.top,
            place.width,
            place.height,
            profile.centre.0,
            profile.centre.1,
        ]
        .iter()
        .all(|v| v.is_finite());
        let inside = place.left >= 0.0
            && place.top >= 0.0
            && place.width > 0.0
            && place.height > 0.0
            && place.left + place.width <= place.frame.0
            && place.top + place.height <= place.frame.1
            && (0.0..=1.0).contains(&profile.centre.0)
            && (0.0..=1.0).contains(&profile.centre.1);
        let curves = profile.scale.iter().chain(profile.gain.as_ref());
        if !finite || !inside || !curves.into_iter().all(Curve::is_sound) {
            return None;
        }
        let centre = (
            profile.centre.0 * place.frame.0,
            profile.centre.1 * place.frame.1,
        );
        let far = [0.0, place.frame.0]
            .iter()
            .flat_map(|x| [0.0, place.frame.1].map(|y| (x - centre.0).hypot(y - centre.1)))
            .fold(0.0, f64::max);
        let mut correction = Correction {
            profile,
            place,
            centre,
            far,
            zoom: 1.0,
        };
        if !correction.is_sane() || correction.is_neutral() {
            return None;
        }
        correction.zoom = correction.fill_zoom()?;
        Some(correction)
    }

    /// Every scale in range, and each radius's source farther out than the one inside it.
    fn is_sane(&self) -> bool {
        let radii = || (0..=SAMPLES).map(|i| i as f64 / SAMPLES as f64);
        let scales_hold =
            self.profile.scale.iter().all(|curve| {
                radii().all(|r| (SCALE_RANGE.0..=SCALE_RANGE.1).contains(&curve.at(r)))
            });
        let no_fold = self.profile.scale.iter().all(|curve| {
            let mut last = -1.0;
            radii().all(|r| {
                let source = r * curve.at(r);
                let grows = source > last;
                last = source;
                grows
            })
        });
        let gain_holds = self.profile.gain.as_ref().is_none_or(|gain| {
            radii().all(|r| (GAIN_RANGE.0..=GAIN_RANGE.1).contains(&gain.at(r)))
        });
        self.far > 0.0 && scales_hold && no_fold && gain_holds
    }

    fn is_neutral(&self) -> bool {
        self.profile.scale.iter().all(Curve::is_flat)
            && self.profile.gain.as_ref().is_none_or(Curve::is_flat)
    }

    /// What this correction changes.
    pub(crate) fn parts(&self) -> Parts {
        self.profile.parts()
    }

    /// Where the output pixel at `(x, y)` of the picture reads channel `c` when the picture
    /// is zoomed by `zoom`, in picture pixels.
    fn source(&self, zoom: f64, c: usize, x: f64, y: f64) -> (f64, f64) {
        let (dx, dy) = self.offset(zoom, x, y);
        let scale = self.profile.scale[c].at(dx.hypot(dy) / self.far);
        self.at(dx * scale, dy * scale)
    }

    /// The offset from the optical center of the picture point `(x, y)`, zoomed.
    fn offset(&self, zoom: f64, x: f64, y: f64) -> (f64, f64) {
        (
            (x + self.place.left - self.centre.0) * zoom,
            (y + self.place.top - self.centre.1) * zoom,
        )
    }

    /// The picture point at offset `(dx, dy)` from the optical center.
    fn at(&self, dx: f64, dy: f64) -> (f64, f64) {
        (
            self.centre.0 + dx - self.place.left,
            self.centre.1 + dy - self.place.top,
        )
    }

    /// The largest zoom at most 1 with every pixel of the picture reading inside it, so no
    /// corner is left without light. Barrel distortion reads inward and needs none; a
    /// pincushion one reads outward at the corners and is zoomed in to the same extent, as
    /// raw converters do. `None` when even half would not do.
    fn fill_zoom(&self) -> Option<f64> {
        let (width, height) = (self.place.width, self.place.height);
        let reads_inside = |zoom: f64, x: f64, y: f64| {
            (0..3).all(|c| {
                let (sx, sy) = self.source(zoom, c, x, y);
                (0.0..=width).contains(&sx) && (0.0..=height).contains(&sy)
            })
        };
        let mut zoom = 1.0;
        for i in 0..=SAMPLES {
            let t = i as f64 / SAMPLES as f64;
            let edges = [
                (t * width, 0.0),
                (t * width, height),
                (0.0, t * height),
                (width, t * height),
            ];
            for (x, y) in edges {
                if reads_inside(zoom, x, y) {
                    continue;
                }
                let (mut low, mut high) = (SCALE_RANGE.0, zoom);
                if !reads_inside(low, x, y) {
                    return None;
                }
                for _ in 0..40 {
                    let mid = (low + high) / 2.0;
                    if reads_inside(mid, x, y) {
                        low = mid;
                    } else {
                        high = mid;
                    }
                }
                zoom = low;
            }
        }
        Some(zoom)
    }

    /// The part of the picture a decode must hold to correct `region`, bounded by where its
    /// boundary reads from: the warp keeps the picture's shape, so what lies inside the
    /// boundary reads from inside its image.
    pub(crate) fn needs(&self, region: Region) -> Region {
        let (w, h) = (self.place.width, self.place.height);
        let (rx, ry) = (f64::from(region.x), f64::from(region.y));
        let (rw, rh) = (f64::from(region.width), f64::from(region.height));
        if region.width == 0 || region.height == 0 {
            return region;
        }
        let mut low = (f64::MAX, f64::MAX);
        let mut high = (f64::MIN, f64::MIN);
        let mut read = |x: f64, y: f64| {
            for c in 0..3 {
                let (sx, sy) = self.source(self.zoom, c, x, y);
                low = (low.0.min(sx), low.1.min(sy));
                high = (high.0.max(sx), high.1.max(sy));
            }
        };
        for i in 0..region.width {
            let x = rx + f64::from(i) + 0.5;
            read(x, ry + 0.5);
            read(x, ry + rh - 0.5);
        }
        for j in 0..region.height {
            let y = ry + f64::from(j) + 0.5;
            read(rx + 0.5, y);
            read(rx + rw - 0.5, y);
        }
        let first = |v: f64, limit: f64| (v - REACH).floor().clamp(0.0, limit) as u32;
        let last = |v: f64, limit: f64| (v + REACH).ceil().clamp(0.0, limit) as u32;
        let (x0, y0) = (first(low.0, w), first(low.1, h));
        let (x1, y1) = (last(high.0, w), last(high.1, h));
        Region {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        }
    }

    /// `source`, a picture's pixels on the lattice `from`, read onto the lattice `to`, each
    /// channel at its own place, with the dark corners lifted. Reads past the edge of
    /// `source` take its edge. `None` when `source` is not the size `from` says.
    pub(crate) fn apply(&self, source: &[[f32; 3]], from: Grid, to: Grid) -> Option<Vec<[f32; 3]>> {
        if source.len() != from.width.checked_mul(from.height)?
            || from.width == 0
            || from.height == 0
        {
            return None;
        }
        let mut out = vec![[0.0f32; 3]; to.width.checked_mul(to.height)?];
        self.warp_rows(&self.table(), source, from, to, 0, &mut out);
        Some(out)
    }

    /// A whole picture has the same lattice on both sides. Keep each output band
    /// until the following band has finished reading its original pixels.
    pub(crate) fn apply_whole(&self, pixels: &mut Vec<[f32; 3]>, grid: Grid) {
        if pixels.is_empty() || grid.width.checked_mul(grid.height) != Some(pixels.len()) {
            return;
        }
        let table = self.table();
        let rows = self.band_rows(&table, grid);
        if rows >= grid.height.div_ceil(2) {
            let mut out = vec![[0.0; 3]; pixels.len()];
            self.warp_rows(&table, pixels, grid, grid, 0, &mut out);
            *pixels = out;
            return;
        }
        let copy = |dst: &mut [[f32; 3]], src: &[[f32; 3]]| {
            dst.par_chunks_mut(32 * 1024)
                .zip(src.par_chunks(32 * 1024))
                .for_each(|(out, data)| out.copy_from_slice(data));
        };
        let count = rows * grid.width;
        let mut previous = vec![[0.0; 3]; count];
        let mut current = vec![[0.0; 3]; count];
        for start in (0..pixels.len()).step_by(count) {
            let len = count.min(pixels.len() - start);
            self.warp_rows(
                &table,
                pixels,
                grid,
                grid,
                start / grid.width,
                &mut current[..len],
            );
            if start > 0 {
                copy(&mut pixels[start - count..start], &previous);
            }
            if start + len == pixels.len() {
                copy(&mut pixels[start..], &current[..len]);
                break;
            }
            std::mem::swap(&mut previous, &mut current);
        }
    }

    /// Bound the vertical displacement of every channel by the farthest row
    /// times the largest scale change. Allow for interpolation and bicubic taps.
    fn band_rows(&self, table: &[[f32; 4]], grid: Grid) -> usize {
        let centre = self.centre.1 - self.place.top;
        let distance = centre.abs().max((self.place.height - centre).abs()) / grid.step.1;
        let change = table
            .iter()
            .flat_map(|row| &row[..3])
            .map(|&k| (self.zoom * f64::from(k) - 1.0).abs())
            .fold(0.0, f64::max);
        let reach = distance * (change + 4.0 * f64::from(f32::EPSILON)) + REACH;
        // Give rayon enough independent rows even for a mild correction.
        (reach.ceil() as usize).max(512)
    }

    fn warp_rows(
        &self,
        table: &[[f32; 4]],
        source: &[[f32; 3]],
        from: Grid,
        to: Grid,
        start: usize,
        out: &mut [[f32; 3]],
    ) {
        let [red, green, blue] = &self.profile.scale;
        let fringing = red != green || blue != green;
        let per_step = (1.0 / from.step.0, 1.0 / from.step.1);
        let source = source.as_flattened();
        let per_square = (TABLE as f64) / (self.far * self.far);
        out.par_chunks_mut(to.width.max(1))
            .enumerate()
            .for_each(|(j, row)| {
                let y = to.y + ((start + j) as f64 + 0.5) * to.step.1;
                for (i, pixel) in row.iter_mut().enumerate() {
                    let x = to.x + (i as f64 + 0.5) * to.step.0;
                    let (dx, dy) = self.offset(self.zoom, x, y);
                    let [red, green, blue, gain] = between(table, (dx * dx + dy * dy) * per_square);
                    let taps = |scale: f32| {
                        let (sx, sy) = self.at(dx * f64::from(scale), dy * f64::from(scale));
                        Taps::at(
                            (sx - from.x) * per_step.0 - 0.5,
                            (sy - from.y) * per_step.1 - 0.5,
                        )
                    };
                    let taps = if fringing {
                        [taps(red), taps(green), taps(blue)]
                    } else {
                        [taps(green); 3]
                    };
                    *pixel = std::array::from_fn(|c| taps[c].read(source, from, c) * gain);
                }
            });
    }

    /// Each channel's scale and the gain, at `TABLE + 1` even steps of the squared radius,
    /// in which lens curves are nearly straight.
    fn table(&self) -> Vec<[f32; 4]> {
        (0..=TABLE)
            .map(|i| {
                let radius = (i as f64 / TABLE as f64).sqrt();
                let [red, green, blue] = [0, 1, 2].map(|c| self.profile.scale[c].at(radius));
                let gain = self.profile.gain.as_ref();
                let gain = gain.map_or(1.0, |gain| gain.at(radius * green));
                [red, green, blue, gain].map(|v| v as f32)
            })
            .collect()
    }
}

/// `table` at the fractional index `at`, joined by straight lines.
fn between(table: &[[f32; 4]], at: f64) -> [f32; 4] {
    let i = (at as usize).min(table.len() - 2);
    let t = (at - i as f64).min(1.0) as f32;
    let (a, b) = (&table[i], &table[i + 1]);
    std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)
}

/// Catmull-Rom weights for the four samples around a position `t` past the second.
fn weights(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    ]
}

/// Where a bicubic read lands: its first row and column, and the weights from there on.
#[derive(Clone, Copy)]
struct Taps {
    left: i64,
    top: i64,
    across: [f32; 4],
    down: [f32; 4],
}

impl Taps {
    /// At the continuous pixel index `(u, v)`.
    fn at(u: f64, v: f64) -> Taps {
        let ((left, across), (top, down)) = (split(u), split(v));
        Taps {
            left: left - 1,
            top: top - 1,
            across: weights(across),
            down: weights(down),
        }
    }

    /// Channel `c` of `source`, whose samples lie on `grid`, never below 0.
    #[inline(always)]
    fn read(&self, source: &[f32], grid: Grid, c: usize) -> f32 {
        let inside = self.left >= 0
            && self.top >= 0
            && self.left + 4 <= grid.width as i64
            && self.top + 4 <= grid.height as i64;
        if !inside {
            return self.read_at_edge(source, grid, c);
        }
        let first = (self.top as usize * grid.width + self.left as usize) * 3 + c;
        let mut sum = 0.0;
        for (i, down) in self.down.iter().enumerate() {
            let at = first + i * grid.width * 3;
            let row = &source[at..at + 10];
            let [a, b, c, d] = self.across;
            sum += down * (a * row[0] + b * row[3] + c * row[6] + d * row[9]);
        }
        sum.max(0.0)
    }

    /// The same, taking the edge pixel for any beyond it.
    #[cold]
    fn read_at_edge(&self, source: &[f32], grid: Grid, c: usize) -> f32 {
        let pixel = |v: i64, size: usize| v.clamp(0, size as i64 - 1) as usize;
        let mut sum = 0.0;
        for (y, down) in (self.top..).zip(self.down) {
            let row = pixel(y, grid.height) * grid.width;
            for (x, across) in (self.left..).zip(self.across) {
                sum += down * across * source[(row + pixel(x, grid.width)) * 3 + c];
            }
        }
        sum.max(0.0)
    }
}

/// The whole and the fractional part of `at`. `f64::floor` is a library call on the oldest
/// x86-64 the build allows, which costs more than the rest of a read.
fn split(at: f64) -> (i64, f32) {
    let cut = at as i64;
    let whole = cut - i64::from(cut as f64 > at);
    (whole, (at - whole as f64) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 400;
    const H: usize = 300;

    fn picture() -> Placement {
        Placement {
            frame: (W as f64, H as f64),
            left: 0.0,
            top: 0.0,
            width: W as f64,
            height: H as f64,
        }
    }

    fn profile(radial: [f64; 4]) -> Profile {
        let curve = Curve::Even(radial);
        Profile {
            scale: [curve.clone(), curve.clone(), curve],
            gain: None,
            centre: (0.5, 0.5),
            frame: Frame::Picture,
        }
    }

    fn whole() -> Grid {
        Grid::whole((W as f64, H as f64), W, H)
    }

    /// The farthest corner of the frame from its center, the unit of radius.
    fn far() -> f64 {
        (W as f64 / 2.0).hypot(H as f64 / 2.0)
    }

    /// A grid of Gaussian lines, `spacing` ideal pixels apart, as a lens with `radial` makes
    /// of it: the picture holds the ideal grid at the place each of its pixels is the lens's
    /// image of.
    fn lens_picture(radial: [f64; 4], spacing: f64) -> Vec<[f32; 3]> {
        let (cx, cy) = (W as f64 / 2.0, H as f64 / 2.0);
        let curve = Curve::Even(radial);
        let line = |v: f64, centre: f64| {
            let d = (v - centre + spacing / 2.0).rem_euclid(spacing) - spacing / 2.0;
            (-d * d / (2.0 * 1.2 * 1.2)).exp()
        };
        let mut pixels = Vec::with_capacity(W * H);
        for j in 0..H {
            for i in 0..W {
                let (dx, dy) = (i as f64 + 0.5 - cx, j as f64 + 0.5 - cy);
                let seen = dx.hypot(dy);
                // The ideal radius whose lens image is `seen`.
                let (mut low, mut high) = (0.0, seen * 2.0);
                for _ in 0..60 {
                    let mid = (low + high) / 2.0;
                    if mid * curve.at(mid / far()) < seen {
                        low = mid;
                    } else {
                        high = mid;
                    }
                }
                let ideal = (low + high) / 2.0;
                let k = if seen > 0.0 { ideal / seen } else { 1.0 };
                let v = line((dx * k) + cx, cx).max(line((dy * k) + cy, cy)) as f32;
                pixels.push([v, v, v]);
            }
        }
        pixels
    }

    /// Where along `row` the intensity peak nearest `expected` lies, to a fraction of a pixel.
    fn peak(values: impl Fn(usize) -> f32, len: usize, expected: f64) -> f64 {
        let first = (expected - 7.0).max(0.0) as usize;
        let last = ((expected + 7.0) as usize).min(len - 1);
        let (mut sum, mut moment) = (0.0, 0.0);
        for i in first..=last {
            let v = f64::from(values(i));
            sum += v;
            moment += v * (i as f64 + 0.5);
        }
        moment / sum
    }

    #[test]
    fn a_grid_warped_by_a_known_lens_comes_back_straight_within_half_a_pixel() {
        for radial in [
            [1.0, 0.04, 0.0, 0.0],
            [1.0, -0.05, 0.01, 0.0],
            [1.0, 0.02, 0.03, -0.02],
        ] {
            let spacing = 40.0;
            let source = lens_picture(radial, spacing);
            let correction = Correction::new(profile(radial), picture()).unwrap();
            let out = correction.apply(&source, whole(), whole()).unwrap();
            let zoom = correction.zoom;
            let (cx, cy) = (W as f64 / 2.0, H as f64 / 2.0);
            let mut worst = 0.0f64;
            for k in -4..=4 {
                let ideal_x = cx + f64::from(k) * spacing;
                let ideal_y = cy + f64::from(k) * spacing;
                let (x, y) = (cx + (ideal_x - cx) / zoom, cy + (ideal_y - cy) / zoom);
                for row in [12, 77, 130, 223, 288] {
                    if (4.0..W as f64 - 4.0).contains(&x) {
                        let got = peak(|i| out[row * W + i][1], W, x);
                        worst = worst.max((got - x).abs());
                    }
                }
                for col in [12, 111, 180, 301, 388] {
                    if (4.0..H as f64 - 4.0).contains(&y) {
                        let got = peak(|j| out[j * W + col][1], H, y);
                        worst = worst.max((got - y).abs());
                    }
                }
            }
            assert!(worst < 0.5, "{radial:?}: a line is {worst:.3} px off");
        }
    }

    #[test]
    fn the_zoom_keeps_every_edge_pixel_reading_inside_the_picture() {
        for radial in [
            [1.0, 0.04, 0.0, 0.0],
            [1.0, -0.05, 0.0, 0.0],
            [1.0, 0.1, -0.05, 0.0],
        ] {
            let correction = Correction::new(profile(radial), picture()).unwrap();
            for i in 0..=100 {
                let (t, u) = (f64::from(i) / 100.0, W as f64 * f64::from(i) / 100.0);
                for (x, y) in [
                    (u, 0.0),
                    (u, H as f64),
                    (0.0, t * H as f64),
                    (W as f64, t * H as f64),
                ] {
                    for c in 0..3 {
                        let (sx, sy) = correction.source(correction.zoom, c, x, y);
                        assert!(
                            (-1e-6..=W as f64 + 1e-6).contains(&sx)
                                && (-1e-6..=H as f64 + 1e-6).contains(&sy),
                            "{radial:?} reads ({sx}, {sy}) for ({x}, {y})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_pincushion_lens_is_zoomed_in_until_its_corners_read_inside_and_a_barrel_one_is_not() {
        let pincushion = Correction::new(profile([1.0, 0.04, 0.0, 0.0]), picture()).unwrap();
        let zoom = pincushion.zoom;
        assert!(
            zoom < 1.0 && (zoom * (1.0 + 0.04 * zoom * zoom) - 1.0).abs() < 1e-9,
            "{zoom}"
        );
        let barrel = Correction::new(profile([1.0, -0.05, 0.0, 0.0]), picture()).unwrap();
        assert_eq!(barrel.zoom, 1.0);
    }

    #[test]
    fn data_that_folds_overshoots_or_is_not_a_number_leaves_the_picture_alone() {
        let bad: [[f64; 4]; 6] = [
            [f64::NAN, 0.0, 0.0, 0.0],
            [1.0, f64::INFINITY, 0.0, 0.0],
            [1.0, 1.0e300, 0.0, 0.0],
            [1.0, 0.0, 0.0, 9.0],
            [1.0, -1.5, 0.0, 0.0],
            [0.0, 0.0, 0.0, 0.0],
        ];
        for radial in bad {
            assert_eq!(
                Correction::new(profile(radial), picture()),
                None,
                "{radial:?}"
            );
        }
        let one_knot = Profile {
            scale: [
                Curve::Knots(vec![1.0]),
                Curve::Knots(vec![1.0, 1.1]),
                Curve::Knots(vec![1.0, 1.1]),
            ],
            ..profile([1.0, 0.0, 0.0, 0.0])
        };
        assert_eq!(Correction::new(one_knot, picture()), None);
        let wild_gain = Profile {
            gain: Some(Curve::Knots(vec![1.0, 1.0e12])),
            ..profile([1.0, 0.01, 0.0, 0.0])
        };
        assert_eq!(Correction::new(wild_gain, picture()), None);
        let off_frame = Placement {
            left: -1.0,
            ..picture()
        };
        assert_eq!(
            Correction::new(profile([1.0, 0.01, 0.0, 0.0]), off_frame),
            None
        );
        let off_centre = Profile {
            centre: (f64::NAN, 0.5),
            ..profile([1.0, 0.01, 0.0, 0.0])
        };
        assert_eq!(Correction::new(off_centre, picture()), None);
    }

    #[test]
    fn the_table_a_warp_reads_agrees_with_the_curves_it_was_made_from() {
        let knots = |step: f64| Curve::Knots((0..16).map(|i| 1.0 + step * f64::from(i)).collect());
        let mut profile = profile([1.0, 0.03, -0.02, 0.01]);
        profile.scale[0] = knots(0.002);
        profile.gain = Some(knots(0.02));
        let correction = Correction::new(profile, picture()).unwrap();
        let table = correction.table();
        // A picture whose corner is this many pixels from its center.
        let corner = 6000.0;
        for i in 0..=5000 {
            let radius = f64::from(i) / 5000.0;
            let got = between(&table, radius * radius * TABLE as f64).map(f64::from);
            let exact = [0, 1, 2].map(|c| correction.profile.scale[c].at(radius));
            for (got, exact) in got.iter().zip(exact) {
                assert!((got - exact).abs() * radius * corner < 0.02, "at {radius}");
            }
            let gain = correction.profile.gain.as_ref().unwrap();
            assert!((got[3] - gain.at(radius * exact[1])).abs() < 2e-3);
        }
    }

    #[test]
    fn a_flat_color_keeps_its_color_to_the_very_edge() {
        let color = [0.2, 0.5, 0.8];
        let mut profile = profile([1.0, 0.04, 0.0, 0.0]);
        profile.scale[0] = Curve::Even([1.0, 0.041, 0.0, 0.0]);
        let correction = Correction::new(profile, picture()).unwrap();
        let out = correction
            .apply(&vec![color; W * H], whole(), whole())
            .unwrap();
        for pixel in out {
            assert!(
                (0..3).all(|c| (pixel[c] - color[c]).abs() < 1e-5),
                "{pixel:?}"
            );
        }
    }

    #[test]
    fn data_that_changes_nothing_is_no_correction() {
        assert_eq!(
            Correction::new(profile([1.0, 0.0, 0.0, 0.0]), picture()),
            None
        );
        let flat = Profile {
            scale: [
                Curve::Knots(vec![1.0; 16]),
                Curve::Knots(vec![1.0; 16]),
                Curve::Knots(vec![1.0; 16]),
            ],
            gain: Some(Curve::Knots(vec![1.0; 16])),
            ..profile([1.0, 0.0, 0.0, 0.0])
        };
        assert_eq!(Correction::new(flat, picture()), None);
    }

    #[test]
    fn dark_corners_are_lifted_by_the_gain_at_their_radius_and_the_center_is_not() {
        let lifted = Profile {
            scale: profile([1.0, 0.0, 0.0, 0.0]).scale,
            gain: Some(Curve::Knots(vec![1.0, 1.0, 1.5])),
            ..profile([1.0, 0.0, 0.0, 0.0])
        };
        let correction = Correction::new(lifted, picture()).unwrap();
        let flat = vec![[0.2f32; 3]; W * H];
        let out = correction.apply(&flat, whole(), whole()).unwrap();
        assert!((out[(H / 2) * W + W / 2][0] - 0.2).abs() < 1e-6);
        let corner = out[0][1];
        assert!((corner - 0.2 * 1.5).abs() < 0.005, "{corner}");
        assert!(out[0][0] == out[0][1] && out[0][1] == out[0][2]);
    }

    #[test]
    fn the_gain_is_the_one_where_the_light_fell_not_where_it_belongs() {
        let both = Profile {
            gain: Some(Curve::Knots(vec![1.0, 2.0])),
            ..profile([1.0, -0.3, 0.0, 0.0])
        };
        let correction = Correction::new(both, picture()).unwrap();
        let out = correction
            .apply(&vec![[0.2f32; 3]; W * H], whole(), whole())
            .unwrap();
        // The corner reads at 0.7 of its own radius.
        assert!((out[0][1] - 0.2 * 1.7).abs() < 0.005, "{:?}", out[0]);
    }

    #[test]
    fn red_and_blue_are_read_where_their_own_curves_say() {
        let radial = |k1: f64| Curve::Even([1.0, k1, 0.0, 0.0]);
        let fringed = Profile {
            scale: [radial(0.02), radial(0.0), radial(-0.02)],
            gain: None,
            centre: (0.5, 0.5),
            frame: Frame::Picture,
        };
        let correction = Correction::new(fringed, picture()).unwrap();
        let (x, y) = (3.5, 3.5);
        let green = correction.source(correction.zoom, 1, x, y);
        let red = correction.source(correction.zoom, 0, x, y);
        let blue = correction.source(correction.zoom, 2, x, y);
        let (cx, cy) = (W as f64 / 2.0, H as f64 / 2.0);
        let from_centre = |p: (f64, f64)| (p.0 - cx).hypot(p.1 - cy);
        assert!(from_centre(red) > from_centre(green));
        assert!(from_centre(blue) < from_centre(green));
    }

    #[test]
    fn each_channel_of_a_corrected_picture_comes_from_where_its_own_curve_reads() {
        let radial = |k1: f64| Curve::Even([1.0, k1, 0.0, 0.0]);
        let fringed = Profile {
            scale: [radial(0.04), radial(0.0), radial(-0.04)],
            gain: None,
            centre: (0.5, 0.5),
            frame: Frame::Picture,
        };
        let correction = Correction::new(fringed, picture()).unwrap();
        let ramp: Vec<[f32; 3]> = (0..W * H)
            .map(|i| [((i % W) as f32 + 0.5) / W as f32; 3])
            .collect();
        let out = correction.apply(&ramp, whole(), whole()).unwrap();
        let (x, y) = (W - 60, H / 2);
        let pixel = out[y * W + x];
        for (c, got) in pixel.into_iter().enumerate() {
            let (sx, _) = correction.source(correction.zoom, c, x as f64 + 0.5, y as f64 + 0.5);
            let want = sx as f32 / W as f32;
            assert!(
                (got - want).abs() < 1e-3,
                "channel {c}: {got} against {want}"
            );
        }
        assert!(pixel[0] > pixel[1] && pixel[1] > pixel[2], "{pixel:?}");
    }

    #[test]
    fn the_region_a_correction_needs_holds_everything_its_pixels_read() {
        let radial = [1.0, 0.04, 0.02, 0.0];
        let correction = Correction::new(profile(radial), picture()).unwrap();
        for (x, y, width, height) in [
            (0, 0, 50, 40),
            (350, 260, 50, 40),
            (190, 140, 30, 25),
            (0, 0, 400, 300),
            (10, 200, 1, 1),
        ] {
            let region = Region {
                x,
                y,
                width,
                height,
            };
            let need = correction.needs(region);
            for j in 0..height {
                for i in 0..width {
                    for c in 0..3 {
                        let (sx, sy) = correction.source(
                            correction.zoom,
                            c,
                            f64::from(x + i) + 0.5,
                            f64::from(y + j) + 0.5,
                        );
                        let (u, v) = ((sx - 0.5).floor() as i64, (sy - 0.5).floor() as i64);
                        let held = |lo: i64, hi: i64, from: u32, len: u32, edge: i64| {
                            let (lo, hi) = (lo.clamp(0, edge), hi.clamp(0, edge));
                            lo >= i64::from(from) && hi < i64::from(from + len)
                        };
                        assert!(
                            held(u - 1, u + 2, need.x, need.width, W as i64 - 1)
                                && held(v - 1, v + 2, need.y, need.height, H as i64 - 1),
                            "{region:?} reads ({sx}, {sy}) outside {need:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_part_of_the_picture_is_the_same_pixels_as_in_the_whole() {
        let radial = [1.0, 0.04, 0.02, 0.0];
        let source = lens_picture(radial, 30.0);
        let correction = Correction::new(profile(radial), picture()).unwrap();
        let all = correction.apply(&source, whole(), whole()).unwrap();
        for (x, y, width, height) in [
            (0u32, 0u32, 60u32, 50u32),
            (340, 250, 60, 50),
            (150, 120, 100, 60),
        ] {
            let region = Region {
                x,
                y,
                width,
                height,
            };
            let need = correction.needs(region);
            let from_rows: Vec<[f32; 3]> = (need.y..need.y + need.height)
                .flat_map(|j| {
                    let row = j as usize * W;
                    source[row + need.x as usize..row + (need.x + need.width) as usize].to_vec()
                })
                .collect();
            let part = correction
                .apply(&from_rows, Grid::of_region(need), Grid::of_region(region))
                .unwrap();
            for j in 0..height as usize {
                for i in 0..width as usize {
                    let want = all[(y as usize + j) * W + x as usize + i];
                    let got = part[j * width as usize + i];
                    assert!(
                        got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-5),
                        "{region:?} at ({i}, {j}): {got:?} against {want:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn correcting_bands_preserves_every_sample_even_across_the_last_short_band() {
        let mut lens = profile([1.0, -0.18, 0.0, 0.0]);
        lens.scale[0] = Curve::Even([1.0, 0.05, 0.0, 0.0]);
        lens.scale[2] = Curve::Even([1.0, -0.08, 0.0, 0.0]);
        lens.gain = Some(Curve::Knots(vec![1.0, 1.0, 1.3]));
        lens.centre = (0.43, 0.63);
        let place = Placement {
            frame: (510.0, 2600.0),
            left: 13.0,
            top: 55.0,
            width: 441.0,
            height: 2007.0,
        };
        for profile in [lens, profile([1.0, 0.04, 0.0, 0.0])] {
            let correction = Correction::new(profile, place).unwrap();
            for height in [4099, 2048, 2007, 1004, 513, 256, 1] {
                let grid = Grid::whole((place.width, place.height), 67, height);
                let mut pixels: Vec<_> = (0..grid.width * height)
                    .map(|i| {
                        let v = (i % 997) as f32 / 997.0;
                        [v, 1.0 - v, v * v]
                    })
                    .collect();
                let expected = correction.apply(&pixels, grid, grid).unwrap();
                let original = pixels.as_ptr();
                correction.apply_whole(&mut pixels, grid);
                if height >= 2007 {
                    assert_eq!(pixels.as_ptr(), original);
                }
                assert_eq!(pixels, expected, "{height} rows");
            }
        }
    }

    #[test]
    fn a_picture_that_is_not_the_size_its_lattice_says_is_refused() {
        let correction = Correction::new(profile([1.0, 0.04, 0.0, 0.0]), picture()).unwrap();
        let mut short = vec![[0.5f32; 3]; W * H - 1];
        assert_eq!(correction.apply(&short, whole(), whole()), None);
        let original = short.clone();
        correction.apply_whole(&mut short, whole());
        assert_eq!(short, original);
        assert_eq!(
            correction.apply(
                &[],
                Grid {
                    width: 0,
                    height: 0,
                    ..whole()
                },
                whole()
            ),
            None
        );
    }

    #[test]
    fn a_smaller_development_of_the_picture_is_the_same_picture_shrunk() {
        let radial = [1.0, 0.04, 0.0, 0.0];
        let source = lens_picture(radial, 40.0);
        let correction = Correction::new(profile(radial), picture()).unwrap();
        let full = correction.apply(&source, whole(), whole()).unwrap();
        let half: Vec<[f32; 3]> = (0..H / 2)
            .flat_map(|j| (0..W / 2).map(move |i| (i, j)))
            .map(|(i, j)| {
                let mut sum = [0.0f32; 3];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let p = source[(2 * j + dy) * W + 2 * i + dx];
                    (0..3).for_each(|c| sum[c] += p[c] / 4.0);
                }
                sum
            })
            .collect();
        let small = Grid::whole((W as f64, H as f64), W / 2, H / 2);
        let out = correction.apply(&half, small, small).unwrap();
        let mut worst = 0.0f32;
        for j in 0..H / 2 {
            for i in 0..W / 2 {
                let mut shrunk = 0.0;
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    shrunk += full[(2 * j + dy) * W + 2 * i + dx][1] / 4.0;
                }
                worst = worst.max((out[j * (W / 2) + i][1] - shrunk).abs());
            }
        }
        assert!(worst < 0.2, "{worst}");
    }
}
