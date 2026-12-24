//! Noise reduction. A picture is cleaned once, as decoded, and the sliders blend the original
//! with the cleaned one. A blend is linear, so shrinking, turning, or cropping before it or
//! after it gives the same pixels: every zoom shows what an export holds.
//!
//! ```text
//!   plane --smooth--> level 1 --smooth--> level 2 ...
//!     |                 |
//!     +---- detail -----+   kept where it stands out from the noise measured there
//! ```
//!
//! How strong the noise is comes from the picture itself: what is left of the finest detail in
//! its calmest places, by brightness. No table of cameras is needed.

use std::ops::Range;

use crema_core::{LinearImage, Noise};
use rayon::prelude::*;

use crate::{Window, param};

const LEVELS: usize = 5;
/// Pixels cleaned at a time, besides the rows around them. A strip is worked on in about
/// fourteen floats a pixel, so this and not the picture's height bounds the memory.
const STRIP: usize = 4 << 20;
/// How far from a pixel its cleaned value reads: every smoothing, then the two averages of
/// the last level. A part this much bigger on each side cleans the same as the whole.
pub const CLEAN_REACH: u32 = {
    let smoothing = 2 * ((1 << LEVELS) - 1);
    let averages = 2 * (AVERAGE << (LEVELS - 1));
    (smoothing + averages) as u32
};
/// Radius of the average that judges a detail, in steps of its level.
const AVERAGE: usize = 2;
/// The same for the finest level, where the fewest samples tell detail from noise.
const FINEST_AVERAGE: [usize; 3] = [3, 4, 4];
/// How many times the expected noise a neighborhood must hold before any of it is kept. Fine
/// color is seldom real, so it has to stand out more.
const DOUBT: [f32; 3] = [1.2, 1.5, 1.5];
/// How much noise the second look, at what the first one kept, still allows for.
const SECOND_DOUBT: f32 = 0.5;
/// The most noise a level may hold next to the finest one, as spread. A demosaic leaves these
/// shares of a sensor's noise, a little more in color. A picture full of leaves has as much
/// detail in its calmest places as a noisy one, but not at the finest level.
const SHARE: [[f32; LEVELS]; 3] = [
    [1.0, 0.37, 0.17, 0.085, 0.042],
    [1.0, 0.86, 0.53, 0.29, 0.15],
    [1.0, 0.86, 0.53, 0.29, 0.15],
];
/// Levels whose noise is measured. The blocks of coarser ones would be too few to be calm.
const MEASURED: usize = 3;
/// The longest side of the part of a picture its noise is measured in.
const SAMPLE: u32 = 4096;
/// Side of the blocks noise is measured in, at the finest level.
const BLOCK: usize = 16;
/// Blocks brighter than this are left out: near white, noise is squeezed or cut off.
const BRIGHTEST: f32 = 0.8;
/// Blocks with a larger share of still pixels than this are left out. Noise makes few.
const MOST_STILL: f32 = 0.125;
/// Detail this many times the power of the noise is kept whole, so more counts as this. A
/// lamp next to a dark wall would otherwise drown the wall's noise in rounding.
const CLEAR: f32 = 1e4;

/// Brightness, then red and blue against green. Green has the least noise of the three, and
/// the sum of the weights is one, so grey stays grey.
fn split([r, g, b]: [f32; 3]) -> [f32; 3] {
    [0.25 * (r + 2.0 * g + b), r - g, b - g]
}

/// `v` as something that can be averaged with its neighbors. A file of floats may hold
/// anything.
fn tame(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(-1e3, 1e3) }
}

fn join([y, u, v]: [f32; 3]) -> [f32; 3] {
    let g = y - 0.25 * (u + v);
    [u + g, g, v + g]
}

/// Variance of the noise as a straight line over brightness: read noise, then light itself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Line {
    floor: f32,
    slope: f32,
}

impl Line {
    fn at(self, brightness: f32) -> f32 {
        (self.floor + self.slope * brightness.max(0.0)).max(1e-12)
    }

    fn times(self, k: f32) -> Line {
        Line {
            floor: self.floor * k,
            slope: self.slope * k,
        }
    }

    fn least(self, other: Line) -> Line {
        const TYPICAL: f32 = 0.1;
        if self.at(TYPICAL) < other.at(TYPICAL) {
            self
        } else {
            other
        }
    }
}

/// How strong a picture's noise is at each level, for each plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseProfile([[Line; 3]; LEVELS]);

impl NoiseProfile {
    /// The part of a `size` picture its noise is measured in. Always the middle, so a picture
    /// read a part at a time is cleaned as one read whole.
    pub fn sample((width, height): (u32, u32)) -> Window {
        let (w, h) = (width.min(SAMPLE), height.min(SAMPLE));
        Window {
            x: (width - w) / 2,
            y: (height - h) / 2,
            width: w,
            height: h,
        }
    }

    /// The noise in `image`, the `sample` part of a picture.
    pub fn measure(image: &LinearImage) -> NoiseProfile {
        measure(image, Window::whole(image.width, image.height))
    }
}

/// Whether `noise` changes a picture.
pub fn has_effect(noise: &Noise) -> bool {
    param::fraction(noise.grain) != 0.0 || param::fraction(noise.color) != 0.0
}

/// The whole picture `image` with its noise taken out as far as Crema can.
pub fn clean(image: &LinearImage) -> LinearImage {
    let sample = NoiseProfile::sample((image.width, image.height));
    clean_part(image, &measure(image, sample))
}

/// `clean` of a part of the picture `profile` was measured in. It is right `CLEAN_REACH`
/// inside the part's edges, and up to those that are the picture's own.
pub fn clean_part(image: &LinearImage, profile: &NoiseProfile) -> LinearImage {
    if image.pixels.is_empty() {
        return image.clone();
    }
    clean_by(image, profile, rows_in(STRIP, image.width))
}

/// How many rows `width` wide make up about `pixels`.
fn rows_in(pixels: usize, width: u32) -> usize {
    (pixels / (width as usize).max(1)).max(CLEAN_REACH as usize)
}

/// Peak pixel storage during noise reduction, including the source.
pub fn clean_bytes((width, height): (u32, u32)) -> u64 {
    let pixels = u64::from(width) * u64::from(height);
    let rows = rows_in(STRIP, width) + 2 * CLEAN_REACH as usize;
    let strip = u64::from(width) * (height as usize).min(rows) as u64;
    // Source and result, plus three planes each of signal, kept detail, detail and
    // gain, a second pass, its scratch and a row buffer for each parallel band.
    let cleaning = 24 * pixels + 60 * strip;

    let sample = NoiseProfile::sample((width, height));
    let block = BLOCK << (MEASURED - 1);
    let rows = rows_in(STRIP, sample.width).next_multiple_of(block) + 4 * ((1 << MEASURED) - 1);
    let strip = u64::from(sample.width) * (sample.height as usize).min(rows) as u64;
    // Eight float planes, still pixels and the retained block statistics.
    let measuring = 12 * pixels + 36 * strip + u64::from(sample.width) * u64::from(sample.height);
    cleaning.max(measuring)
}

fn clean_by(image: &LinearImage, profile: &NoiseProfile, strip: usize) -> LinearImage {
    let (w, h) = (image.width as usize, image.height as usize);
    let mut pixels = Vec::with_capacity(w * h);
    let mut spare = Spare::default();
    for top in (0..h).step_by(strip) {
        let rows = top..(top + strip).min(h);
        clean_rows(image, profile, rows, &mut spare, &mut pixels);
    }
    image
        .with_pixels(image.width, image.height, pixels)
        .expect("as many pixels as before")
}

/// Appends `rows` of `image`, cleaned, to `out`.
fn clean_rows(
    image: &LinearImage,
    profile: &NoiseProfile,
    rows: Range<usize>,
    spare: &mut Spare,
    out: &mut Vec<[f32; 3]>,
) {
    let all = Window::whole(image.width, image.height);
    let mut strip = Strip::cut(image, all, rows.clone(), CLEAN_REACH as usize);
    let mut kept: [Vec<f32>; 3] = std::array::from_fn(|_| vec![0.0; strip.w * strip.h]);
    for (level, lines) in profile.0.iter().enumerate() {
        let details = strip.next_level(level, spare);
        let brightness = &strip.planes[0];
        // The power of a plane's detail around each pixel, in units of the noise expected.
        let power = |plane: usize, gain: Option<&[f32]>, spare: &mut Spare| {
            let mut power = spare.take(details[plane].len());
            power.par_iter_mut().enumerate().for_each(|(i, p)| {
                let d = details[plane][i] * gain.map_or(1.0, |gain| gain[i]);
                *p = (d * d / lines[plane].at(brightness[i])).min(CLEAR);
            });
            let radius = match level {
                0 => FINEST_AVERAGE[plane],
                _ => AVERAGE << level,
            };
            average(&mut power, spare, strip.w, strip.h, radius);
            power
        };
        let mut gains = [0, 1, 2].map(|plane| power(plane, None, spare));
        // Red and blue speckle comes from one sensor, so both are judged as one.
        let [_, u, v] = &mut gains;
        u.par_iter_mut().zip(v.par_iter_mut()).for_each(|(u, v)| {
            *u = 0.5 * (*u + *v);
            *v = *u;
        });
        for (gain, doubt) in gains.iter_mut().zip(DOUBT) {
            gain.par_iter_mut()
                .for_each(|p| *p = ((*p - doubt) / p.max(doubt)).max(0.0));
        }
        for plane in 0..3 {
            let second = power(plane, Some(&gains[plane]), spare);
            kept[plane]
                .par_iter_mut()
                .zip(&details[plane])
                .zip(&second)
                .for_each(|((k, d), p)| *k += d * p / (p + SECOND_DOUBT));
            spare.give(second);
        }
        details.into_iter().chain(gains).for_each(|p| spare.give(p));
    }
    let from = strip.above * strip.w;
    out.par_extend(
        (from..from + rows.len() * strip.w)
            .into_par_iter()
            .map(|i| join(std::array::from_fn(|c| strip.planes[c][i] + kept[c][i]))),
    );
}

/// Buffers used again rather than freed: a level needs a dozen.
#[derive(Default)]
struct Spare(Vec<Vec<f32>>);

impl Spare {
    /// A buffer of `len` numbers left over from anything.
    fn take(&mut self, len: usize) -> Vec<f32> {
        let mut buffer = self.0.pop().unwrap_or_default();
        buffer.reserve_exact(len.saturating_sub(buffer.len()));
        buffer.resize(len, 0.0);
        buffer
    }

    fn give(&mut self, buffer: Vec<f32>) {
        self.0.push(buffer);
    }
}

/// Some rows of a picture as planes, with `above` more rows over them.
struct Strip {
    w: usize,
    h: usize,
    above: usize,
    planes: [Vec<f32>; 3],
}

impl Strip {
    /// `rows` of the `part` of `image`, and the `reach` rows of it above and below them.
    fn cut(image: &LinearImage, part: Window, rows: Range<usize>, reach: usize) -> Strip {
        let from = rows.start.saturating_sub(reach);
        let to = (rows.end + reach).min(part.height as usize);
        let (w, h) = (part.width as usize, to - from);
        let across = image.width as usize;
        let start = (part.y as usize + from) * across + part.x as usize;
        let plane = |c: usize| {
            let mut plane = vec![0.0; w * h];
            plane.par_chunks_mut(w).enumerate().for_each(|(y, out)| {
                let row = &image.pixels[start + y * across..][..w];
                for (o, pixel) in out.iter_mut().zip(row) {
                    *o = split(pixel.map(tame))[c];
                }
            });
            plane
        };
        Strip {
            w,
            h,
            above: rows.start - from,
            planes: std::array::from_fn(plane),
        }
    }

    /// Smooths the planes by one level and hands back what that took away.
    fn next_level(&mut self, level: usize, spare: &mut Spare) -> [Vec<f32>; 3] {
        let (w, h) = (self.w, self.h);
        self.planes.each_mut().map(|plane| {
            let soft = smooth(plane, spare, w, h, 1 << level);
            let mut detail = std::mem::replace(plane, soft);
            detail
                .par_iter_mut()
                .zip(&*plane)
                .for_each(|(d, soft)| *d -= soft);
            detail
        })
    }
}

/// `i` folded back into `0..n` at the edges.
fn mirrored(i: isize, n: usize) -> usize {
    let last = n as isize - 1;
    let i = i.abs();
    (if i > last { 2 * last - i } else { i }).clamp(0, last) as usize
}

/// A cubic B-spline over samples `step` apart, across and then down.
fn smooth(plane: &[f32], spare: &mut Spare, w: usize, h: usize, step: usize) -> Vec<f32> {
    const WEIGHTS: [f32; 3] = [0.375, 0.25, 0.0625];
    let mix =
        |[a, b, c, d, e]: [f32; 5]| WEIGHTS[0] * c + WEIGHTS[1] * (b + d) + WEIGHTS[2] * (a + e);
    let mut wide = spare.take(w * h);
    wide.par_chunks_mut(w)
        .zip(plane.par_chunks(w))
        .for_each(|(out, row)| {
            let far = (2 * step).min(w);
            let edge = |x: usize| {
                let at = |k: isize| row[mirrored(x as isize + k * step as isize, w)];
                mix([at(-2), at(-1), at(0), at(1), at(2)])
            };
            for x in (0..far).chain(w.saturating_sub(far).max(far)..w) {
                out[x] = edge(x);
            }
            if w > 2 * far {
                let taps: [&[f32]; 5] = std::array::from_fn(|k| &row[k * step..]);
                let inner = &mut out[far..w - far];
                for (i, o) in inner.iter_mut().enumerate() {
                    *o = mix(taps.map(|t| t[i]));
                }
            }
        });
    let mut out = spare.take(w * h);
    out.par_chunks_mut(w).enumerate().for_each(|(y, out)| {
        let rows: [&[f32]; 5] = std::array::from_fn(|k| {
            let at = mirrored(y as isize + (k as isize - 2) * step as isize, h);
            &wide[at * w..(at + 1) * w]
        });
        for (x, o) in out.iter_mut().enumerate() {
            *o = mix(rows.map(|r| r[x]));
        }
    });
    spare.give(wide);
    out
}

/// The mean of `plane` over a square of `radius` around each sample.
fn average(plane: &mut [f32], spare: &mut Spare, w: usize, h: usize, radius: usize) {
    let mut wide = spare.take(w * h);
    crate::local::box_pass(plane, &mut wide, w, h, radius);
    spare.give(wide);
}

/// A block of the picture at one level of one plane: how bright it is, and the mean square of
/// its detail.
#[derive(Clone, Copy, Debug)]
struct Patch {
    brightness: f32,
    power: f32,
}

fn measure(image: &LinearImage, part: Window) -> NoiseProfile {
    // A strip of no pixels has no rows to share out.
    let h = if part.width == 0 {
        0
    } else {
        part.height as usize
    };
    // Strips of whole blocks of every level.
    let tallest = BLOCK << (MEASURED - 1);
    let strip = rows_in(STRIP, part.width).next_multiple_of(tallest);
    let reach = 2 * ((1 << MEASURED) - 1);
    let mut patches: [[Vec<Patch>; 3]; MEASURED] = Default::default();
    let mut spare = Spare::default();
    for top in (0..h).step_by(strip) {
        let rows = top..(top + strip).min(h);
        let mut cut = Strip::cut(image, part, rows.clone(), reach);
        let still = still_pixels(image, part, rows.clone());
        for (level, patches) in patches.iter_mut().enumerate() {
            let details = cut.next_level(level, &mut spare);
            for (patches, detail) in patches.iter_mut().zip(details) {
                patches.extend(blocks(&cut, &detail, &still, BLOCK << level));
                spare.give(detail);
            }
        }
    }
    let share = |level: usize, plane: usize| SHARE[plane][level].powi(2);
    let finest: [Line; 3] = patches[0].each_mut().map(|patches| envelope(patches));
    let mut last = finest;
    NoiseProfile(std::array::from_fn(|level| {
        last = std::array::from_fn(|plane| match level {
            0 => finest[plane],
            _ if level < MEASURED => {
                envelope(&mut patches[level][plane]).least(finest[plane].times(share(level, plane)))
            }
            _ => last[plane].times(share(level, plane) / share(level - 1, plane)),
        });
        last
    }))
}

/// Which pixels in `rows` of the `part` of `image` say nothing about its noise: a channel cut
/// off at black or white, or a color no different from the four around it. A drawn border, a
/// crushed night, or a flat fill would otherwise pass for the calmest place of a noisy picture.
fn still_pixels(image: &LinearImage, part: Window, rows: Range<usize>) -> Vec<bool> {
    let (w, h) = (part.width as usize, part.height as usize);
    let across = image.width as usize;
    let start = part.y as usize * across + part.x as usize;
    let at = |x: usize, y: usize| image.pixels[start + y * across + x];
    (rows.start * w..rows.end * w)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let pixel = at(x, y);
            pixel.iter().any(|v| *v == 0.0 || *v >= 1.0)
                || (at(x.saturating_sub(1), y) == pixel
                    && at((x + 1).min(w - 1), y) == pixel
                    && at(x, y.saturating_sub(1)) == pixel
                    && at(x, (y + 1).min(h - 1)) == pixel)
        })
        .collect()
}

/// The whole `block`-sided blocks in the rows a strip is about that can tell of noise, where
/// `still` says which pixels of those rows cannot.
fn blocks(cut: &Strip, detail: &[f32], still: &[bool], block: usize) -> Vec<Patch> {
    let (across, down) = (cut.w / block, still.len() / cut.w / block);
    (0..across * down)
        .into_par_iter()
        .filter_map(|i| {
            let (x, y) = (i % across * block, i / across * block);
            let quiet = (y..y + block)
                .flat_map(|row| &still[row * cut.w + x..][..block])
                .filter(|still| **still)
                .count();
            if quiet as f32 > MOST_STILL * (block * block) as f32 {
                return None;
            }
            let y = cut.above + y;
            let (mut brightness, mut power) = (0.0f64, 0.0f64);
            for row in y..y + block {
                for at in row * cut.w + x..row * cut.w + x + block {
                    brightness += f64::from(cut.planes[0][at]);
                    power += f64::from(detail[at]).powi(2);
                }
            }
            let n = (block * block) as f64;
            Some(Patch {
                brightness: (brightness / n) as f32,
                power: (power / n) as f32,
            })
        })
        .filter(|p| p.brightness < BRIGHTEST && p.power.is_finite())
        .collect()
}

/// The noise in `patches`: a line under the calmest of them at each brightness. Too few to
/// tell means no noise.
fn envelope(patches: &mut [Patch]) -> Line {
    const FEWEST: usize = 64;
    const BINS: usize = 12;
    if patches.len() < FEWEST {
        return Line::default();
    }
    patches.sort_unstable_by(|a, b| a.brightness.total_cmp(&b.brightness));
    let bins = BINS.min(patches.len() / 32).max(1);
    let points: Vec<(f64, f64)> = (0..bins)
        .map(|i| {
            let part = &patches[i * patches.len() / bins..(i + 1) * patches.len() / bins];
            let sum: f64 = part.iter().map(|p| f64::from(p.brightness)).sum();
            let mut powers: Vec<f32> = part.iter().map(|p| p.power).collect();
            powers.sort_unstable_by(f32::total_cmp);
            let calm = f64::from(powers[powers.len() / 10]);
            ((sum / part.len() as f64).max(0.0), calm)
        })
        .collect();
    let mut kept = points.clone();
    let mut line = fit(&kept);
    // Brightnesses at which nothing is calm lie above the line and would pull it up.
    for _ in 0..6 {
        let under: Vec<(f64, f64)> = points
            .iter()
            .copied()
            .filter(|(x, y)| *y < 1.3 * (line.0 + line.1 * x))
            .collect();
        if under.len() < 3 || under == kept {
            break;
        }
        kept = under;
        line = fit(&kept);
    }
    Line {
        floor: line.0 as f32,
        slope: line.1 as f32,
    }
}

/// The floor and slope, neither below zero, nearest to `points` by relative distance.
fn fit(points: &[(f64, f64)]) -> (f64, f64) {
    let mut sums = [0.0f64; 5];
    for (x, y) in points {
        let weight = 1.0 / (y * y).max(1e-24);
        for (sum, v) in sums.iter_mut().zip([1.0, *x, *y, x * x, x * y]) {
            *sum += weight * v;
        }
    }
    let [n, x, y, xx, xy] = sums;
    let spread = n * xx - x * x;
    let slope = if spread > 1e-9 * n * xx {
        ((n * xy - x * y) / spread).max(0.0)
    } else {
        0.0
    };
    let floor = (y - slope * x) / n;
    if floor >= 0.0 {
        (floor, slope)
    } else {
        (0.0, xy / xx)
    }
}

/// Takes `noise`'s share of the way from `pixel` to `cleaned`, grain and color apart.
pub fn blend(noise: &Noise) -> impl Fn([f32; 3], [f32; 3]) -> [f32; 3] + Sync + use<> {
    let grain = param::fraction(noise.grain) as f32;
    let color = param::fraction(noise.color) as f32;
    move |pixel, cleaned| {
        let away = split(std::array::from_fn(|c| cleaned[c] - pixel[c]));
        let step = join([away[0] * grain, away[1] * color, away[2] * color]);
        std::array::from_fn(|c| pixel[c] + step[c])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise of a known line on a slope of brightness.
    fn grainy(w: u32, h: u32, line: Line) -> LinearImage {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut unit = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as f32 / (1u64 << 24) as f32
        };
        let pixels = (0..w * h)
            .map(|i| {
                let v = 0.02 + 0.6 * (i % w) as f32 / w as f32;
                let bell = (0..12).map(|_| unit()).sum::<f32>() - 6.0;
                [v + line.at(v).sqrt() * bell; 3]
            })
            .collect();
        LinearImage::new(w, h, pixels).unwrap()
    }

    #[test]
    fn noise_reduction_prices_the_whole_source_and_only_the_active_strip() {
        let square = clean_bytes((1024, 1024));
        assert!(square >= 80 << 20);
        let camera = clean_bytes((9504, 6336));
        let pictures = 24 * 9504 * 6336;
        assert!(camera > pictures + 56 * STRIP as u64);
        assert!(camera < pictures + 60 * 9504 * 1000);
        assert!(clean_bytes((6336, 9504)) < camera);
    }

    #[test]
    fn the_noise_is_measured_as_strong_as_it_is_dark_and_bright() {
        let line = Line {
            floor: 1e-4,
            slope: 2e-3,
        };
        let image = grainy(1200, 900, line);
        let found = NoiseProfile::measure(&image).0[0][0];
        // What the first smoothing takes away of noise that differs from pixel to pixel.
        let share = 0.79;
        for brightness in [0.05, 0.3, 0.6] {
            let ratio = found.at(brightness) / (share * line.at(brightness));
            // The calmest tenth of the blocks reads a little low, which keeps detail.
            assert!((0.7..1.1).contains(&ratio), "{brightness}: {ratio}");
        }
    }

    #[test]
    fn leaves_do_not_read_as_coarse_noise() {
        // Blobs a few pixels wide everywhere, so no place is calm.
        let blobs = |x: u32, y: u32| {
            let wave = |v: u32, period: f32| (v as f32 * std::f32::consts::TAU / period).sin();
            0.3 + 0.1 * wave(x, 9.0) * wave(y, 11.0)
        };
        let noise = Line {
            floor: 1e-5,
            slope: 1e-4,
        };
        let mut image = grainy(800, 800, noise);
        for (i, pixel) in image.pixels.iter_mut().enumerate() {
            let (x, y) = (i as u32 % 800, i as u32 / 800);
            *pixel = pixel.map(|v| v + blobs(x, y));
        }
        let NoiseProfile(levels) = NoiseProfile::measure(&image);
        let most = levels[0][0].at(0.3) * SHARE[0][2].powi(2);
        assert!(levels[2][0].at(0.3) <= 1.001 * most);
    }

    #[test]
    fn the_height_of_the_strips_does_not_show() {
        let image = grainy(
            300,
            700,
            Line {
                floor: 1e-4,
                slope: 1e-3,
            },
        );
        let profile = NoiseProfile::measure(&image);
        let whole = clean_by(&image, &profile, 700);
        for strip in [126, 200, 333] {
            let strips = clean_by(&image, &profile, strip);
            let off = whole.pixels.iter().zip(&strips.pixels);
            let worst = off.map(|(a, b)| (a[1] - b[1]).abs()).fold(0.0, f32::max);
            assert!(worst < 1e-5, "{strip}: {worst}");
        }
    }

    #[test]
    fn planes_join_back_into_the_pixel_they_came_from() {
        for pixel in [[0.1, 0.5, 0.9], [1.0, 1.0, 1.0], [-0.1, 0.0, 3.0]] {
            let back = join(split(pixel));
            assert!(
                (0..3).all(|c| (back[c] - pixel[c]).abs() < 1e-6),
                "{back:?}"
            );
        }
        assert_eq!(split([0.4; 3]), [0.4, 0.0, 0.0]);
    }
}
