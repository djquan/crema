//! Measures a preview for culling: what it looks like, for telling a burst from a different
//! scene, and how steep its edges are, for telling the sharp frame from the soft one.
//!
//! Sharpness is read from edges, not from detail. An edge's acuity is its steepest slope over
//! its height, in edges per pixel of width, so a change of exposure or contrast leaves it as
//! it was, and noise is not an edge: it has no height. A picture of soft skin and a picture
//! of gravel can be compared only with themselves, which is what a burst is.

use crema_core::cull::{Acuity, COLOR_SIDE, GRID, LOOK_SIDE, Look, Measure, Shot, encode};

/// The longest side that is measured. A larger preview is averaged down, which also takes
/// some of its noise.
pub const MOST_EDGE: usize = 2048;
/// The shortest long side a preview may have for its sharpness to be judged. Smaller ones
/// are the camera's thumbnails, on which a focus miss is a few pixels.
pub const LEAST_EDGE: usize = 900;
/// How far from an edge its height is taken, each way, in pixels.
const REACH: usize = 5;
/// How far along an edge it is averaged, each way, in pixels.
const TANGENT: usize = 2;
/// The smallest height of an edge, as a fraction of white.
const LEAST_HEIGHT: f32 = 0.06;
/// How many times the noise an edge's height must be.
const HEIGHT_PER_NOISE: f32 = 6.0;
/// The slope below which a pixel is not looked at as an edge.
const LEAST_SLOPE: f32 = 0.01;
/// How many of the edge pixels are measured: one in this many, picked by a fixed scatter so
/// that no direction of edge is favoured. Reading them all costs most of the time and tells
/// no more about a cell that has hundreds.
const ONE_IN: u32 = 3;
/// How many measured edge pixels a cell needs for its sharpness to be told.
const LEAST_EDGES: usize = 8;
/// Which edge of a cell stands for it, in eighths from the softest to the sharpest.
const KEPT_EIGHTH: usize = 5;

/// Measures an upright preview of `width` by `height` pixels in `rgb`, 8 bits a channel,
/// or `None` when `rgb` is not that.
pub fn measure(rgb: &[u8], width: usize, height: usize, shot: Option<Shot>) -> Option<Measure> {
    if width == 0 || height == 0 || width.checked_mul(height)?.checked_mul(3)? != rgb.len() {
        return None;
    }
    let reduced = Reduced::of(rgb, width, height);
    if reduced.width.max(reduced.height) > usize::from(u16::MAX) {
        return None;
    }
    let acuity = (reduced.width.max(reduced.height) >= LEAST_EDGE)
        .then(|| acuity(&reduced.luma, reduced.width, reduced.height));
    Some(Measure {
        shot,
        size: (reduced.width as u16, reduced.height as u16),
        look: reduced.look(),
        acuity,
    })
}

/// A preview averaged down to `MOST_EDGE`, as brightness, with the color of each cell of
/// the look's grid.
struct Reduced {
    width: usize,
    height: usize,
    luma: Vec<f32>,
    color: [[f32; COLOR_SIDE * COLOR_SIDE]; 2],
}

impl Reduced {
    fn of(rgb: &[u8], width: usize, height: usize) -> Reduced {
        let k = width.max(height).div_ceil(MOST_EDGE).min(width).min(height);
        let (w, h) = ((width / k).max(1), (height / k).max(1));
        let mut luma = vec![0.0f32; w * h];
        let mut color = [[0.0f32; COLOR_SIDE * COLOR_SIDE]; 2];
        let mut counts = [0.0f32; COLOR_SIDE * COLOR_SIDE];
        let area = (k * k) as f32;
        for y in 0..h * k {
            let row = &rgb[y * width * 3..(y * width + w * k) * 3];
            let cell_y = y / k * COLOR_SIDE / h;
            for (x, pixel) in row.as_chunks::<3>().0.iter().enumerate() {
                let (r, g, b) = (
                    f32::from(pixel[0]) / 255.0,
                    f32::from(pixel[1]) / 255.0,
                    f32::from(pixel[2]) / 255.0,
                );
                let y_ = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                luma[y / k * w + x / k] += y_ / area;
                let cell = cell_y * COLOR_SIDE + x / k * COLOR_SIDE / w;
                color[0][cell] += b - y_;
                color[1][cell] += r - y_;
                counts[cell] += 1.0;
            }
        }
        for plane in &mut color {
            for (sum, count) in plane.iter_mut().zip(counts) {
                *sum /= count.max(1.0);
            }
        }
        Reduced {
            width: w,
            height: h,
            luma,
            color,
        }
    }

    fn look(&self) -> Look {
        let mut look = [0u8; LOOK_SIDE * LOOK_SIDE + 2 * COLOR_SIDE * COLOR_SIDE];
        let (light, color) = look.split_at_mut(LOOK_SIDE * LOOK_SIDE);
        for (cy, row) in light.as_chunks_mut::<LOOK_SIDE>().0.iter_mut().enumerate() {
            let (y0, y1) = span(cy, LOOK_SIDE, self.height);
            for (cx, cell) in row.iter_mut().enumerate() {
                let (x0, x1) = span(cx, LOOK_SIDE, self.width);
                let sum: f32 = (y0..y1)
                    .map(|y| {
                        self.luma[y * self.width + x0..y * self.width + x1]
                            .iter()
                            .sum::<f32>()
                    })
                    .sum();
                let mean = sum / ((x1 - x0) * (y1 - y0)) as f32;
                *cell = (mean * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        let (blue, red) = color.split_at_mut(COLOR_SIDE * COLOR_SIDE);
        for (stored, plane) in [blue, red].into_iter().zip(&self.color) {
            for (cell, &mean) in stored.iter_mut().zip(plane) {
                *cell = (128.0 + mean * 135.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        Look(look)
    }
}

/// The pixels `cell` of `cells` covers in a side of `len`, at least one.
fn span(cell: usize, cells: usize, len: usize) -> (usize, usize) {
    let start = cell * len / cells;
    (start, ((cell + 1) * len / cells).max(start + 1).min(len))
}

/// How steep the edges are in each cell of the picture.
fn acuity(luma: &[f32], width: usize, height: usize) -> Acuity {
    let edge = REACH + TANGENT + 2;
    if width <= 2 * edge || height <= 2 * edge {
        return Acuity([0; GRID * GRID]);
    }
    let soft = smoothed(luma, width, height);
    let noise = noise(&soft, width, height);
    let height_least = LEAST_HEIGHT.max(HEIGHT_PER_NOISE * noise);
    let slope_least = LEAST_SLOPE.max(4.0 * noise);
    let mut slope = vec![(0.0f32, 0.0f32, 0.0f32); width * height];
    for y in 1..height - 1 {
        for x in 1..width - 1 {
            let gx = (soft[y * width + x + 1] - soft[y * width + x - 1]) / 2.0;
            let gy = (soft[(y + 1) * width + x] - soft[(y - 1) * width + x]) / 2.0;
            slope[y * width + x] = (gx, gy, gx.hypot(gy));
        }
    }
    let mut cells: Vec<Vec<u8>> = vec![Vec::new(); GRID * GRID];
    for y in edge..height - edge {
        for x in edge..width - edge {
            let (gx, gy, g) = slope[y * width + x];
            if g < slope_least {
                continue;
            }
            let (dx, dy) = (gx / g, gy / g);
            // Only the steepest pixel across an edge stands for it.
            let beyond = |sign: f32| {
                let nx = (x as f32 + sign * dx).round() as usize;
                let ny = (y as f32 + sign * dy).round() as usize;
                slope[ny * width + nx].2
            };
            if g < beyond(1.0) || g <= beyond(-1.0) {
                continue;
            }
            if !scatter(x, y).is_multiple_of(ONE_IN) {
                continue;
            }
            let profile = profile(&soft, width, x as f32, y as f32, dx, dy);
            let (low, high) = profile
                .iter()
                .fold((f32::MAX, f32::MIN), |(l, h), &v| (l.min(v), h.max(v)));
            let rise = high - low;
            if rise < height_least {
                continue;
            }
            let middle = REACH;
            let steepest = (middle - 1..=middle + 1)
                .map(|t| (profile[t + 1] - profile[t - 1]).abs() / 2.0)
                .fold(0.0, f32::max);
            let cell = (y * GRID / height) * GRID + x * GRID / width;
            cells[cell].push(encode((steepest / rise).min(0.5)));
        }
    }
    let mut stored = [0u8; GRID * GRID];
    for (out, mut edges) in stored.iter_mut().zip(cells) {
        if edges.len() >= LEAST_EDGES {
            let at = (edges.len() - 1) * KEPT_EIGHTH / 8;
            *out = *edges.select_nth_unstable(at).1;
        }
    }
    Acuity(stored)
}

/// A number that looks random and is the same for the same pixel.
fn scatter(x: usize, y: usize) -> u32 {
    let mixed = (x as u32).wrapping_mul(0x9e37_79b1) ^ (y as u32).wrapping_mul(0x85eb_ca77);
    (mixed ^ mixed >> 15).wrapping_mul(0x2c1b_3c6d) >> 16
}

/// The picture across an edge at `(x, y)` whose direction of steepest change is `(dx, dy)`,
/// one value a pixel from `REACH` before it to `REACH` after, each the mean of the picture
/// along the edge for `TANGENT` pixels each way, which takes the noise down.
fn profile(soft: &[f32], width: usize, x: f32, y: f32, dx: f32, dy: f32) -> [f32; 2 * REACH + 1] {
    let mut out = [0.0f32; 2 * REACH + 1];
    for (t, value) in out.iter_mut().enumerate() {
        let across = t as f32 - REACH as f32;
        let mut sum = 0.0;
        for k in -(TANGENT as i32)..=TANGENT as i32 {
            let along = k as f32;
            sum += sample(
                soft,
                width,
                x + across * dx - along * dy,
                y + across * dy + along * dx,
            );
        }
        *value = sum / (2 * TANGENT + 1) as f32;
    }
    out
}

/// The picture with each pixel averaged with its neighbours, a quarter, a half, a quarter
/// each way. This holds off most of the noise of a camera that does not take it out itself.
fn smoothed(luma: &[f32], width: usize, height: usize) -> Vec<f32> {
    let mut across = vec![0.0f32; luma.len()];
    for y in 0..height {
        let row = &luma[y * width..(y + 1) * width];
        for x in 0..width {
            let (left, right) = (row[x.saturating_sub(1)], row[(x + 1).min(width - 1)]);
            across[y * width + x] = 0.25 * left + 0.5 * row[x] + 0.25 * right;
        }
    }
    let mut out = vec![0.0f32; luma.len()];
    for y in 0..height {
        let (above, below) = (y.saturating_sub(1), (y + 1).min(height - 1));
        for x in 0..width {
            out[y * width + x] = 0.25 * across[above * width + x]
                + 0.5 * across[y * width + x]
                + 0.25 * across[below * width + x];
        }
    }
    out
}

/// How much noise `soft` holds, as the spread of its flattest parts: the median size of the
/// response of a mask that flat ground and slopes both give nothing, over the 6 that white
/// noise is multiplied by, and by 0.6745 for what a median of a bell is.
fn noise(soft: &[f32], width: usize, height: usize) -> f32 {
    const BINS: usize = 4096;
    const TOP: f32 = 0.5;
    let mut counts = vec![0u32; BINS];
    let mut total = 0u32;
    for y in (1..height - 1).step_by(2) {
        for x in (1..width - 1).step_by(2) {
            let at = |dx: usize, dy: usize| soft[(y + dy - 1) * width + x + dx - 1];
            let response = at(0, 0) + at(2, 0) + at(0, 2) + at(2, 2)
                - 2.0 * (at(1, 0) + at(0, 1) + at(2, 1) + at(1, 2))
                + 4.0 * at(1, 1);
            let bin = ((response.abs() / TOP) * BINS as f32) as usize;
            counts[bin.min(BINS - 1)] += 1;
            total += 1;
        }
    }
    let mut seen = 0;
    for (bin, &count) in counts.iter().enumerate() {
        seen += count;
        if seen * 2 >= total {
            return (bin as f32 + 0.5) / BINS as f32 * TOP / 0.6745 / 6.0;
        }
    }
    0.0
}

/// The picture at a point between pixels, by the four around it.
fn sample(soft: &[f32], width: usize, x: f32, y: f32) -> f32 {
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let at = |x: usize, y: usize| soft[y * width + x];
    let top = at(x0, y0) * (1.0 - fx) + at(x0 + 1, y0) * fx;
    let bottom = at(x0, y0 + 1) * (1.0 - fx) + at(x0 + 1, y0 + 1) * fx;
    top * (1.0 - fy) + bottom * fy
}

#[cfg(test)]
mod tests;
