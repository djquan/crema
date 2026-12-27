//! Develop Bayer mosaics and linear RAWs at the requested resolution.

use super::{Extent, Region, dim_u32};
use rawler::RawImage;
use rawler::formats::tiff::Rational;
use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
use rawler::imgop::sensor::bayer::ppg::PPGDemosaic;
use rawler::imgop::sensor::bayer::superpixel::Superpixel3Channel;
use rawler::imgop::sensor::{Demosaic, SensorType};
use rawler::imgop::{Dim2, Point, Rect};
use rawler::pixarray::{Color2D, PixF32};
use rawler::rawimage::{CFAConfig, RawImageData, RawPhotometricInterpretation};
use rayon::prelude::*;

/// The first half of rawler's default develop, to three colors a pixel as the sensor saw
/// them: rescale to the white level, demosaic, crop.
const SENSOR_COLORS: &[ProcessingStep] = &[
    ProcessingStep::Rescale,
    ProcessingStep::Demosaic,
    ProcessingStep::FujiRotate,
    ProcessingStep::CropActiveArea,
    ProcessingStep::CropDefault,
];

/// The second half, less its sRGB gamma: as-shot white balance and the camera matrix to
/// linear sRGB primaries.
const TRUE_COLORS: &[ProcessingStep] = &[ProcessingStep::WhiteBalance, ProcessingStep::Calibrate];

/// `region` of the picture `full` shows, as a sensor rectangle at least a pixel big.
fn sensor_rect(full: Rect, region: Region) -> Rect {
    let (w, h) = (dim_u32(full.d.w).max(1), dim_u32(full.d.h).max(1));
    let region = Region {
        x: region.x.min(w - 1),
        y: region.y.min(h - 1),
        width: region.width.max(1),
        height: region.height.max(1),
    }
    .within(w, h);
    Rect::new(
        Point::new(full.p.x + region.x as usize, full.p.y + region.y as usize),
        Dim2::new(region.width as usize, region.height as usize),
    )
}

pub(super) fn develop(
    mut raw: RawImage,
    full: Rect,
    extent: Extent,
) -> rawler::Result<Intermediate> {
    let factor = extent.factor(dim_u32(full.d.w), dim_u32(full.d.h));
    if !matches!(raw.photometric, RawPhotometricInterpretation::Cfa(_)) {
        let (rect, factor) = match extent {
            Extent::Region(region) => (sensor_rect(full, region), 1),
            _ => (full, factor),
        };
        return develop_in_strips(cut_linear(raw, rect, factor)?);
    }
    if let Some(half) = HalfSize::of(&raw, extent, full) {
        return half.develop(raw);
    }
    let shown = match extent {
        Extent::Region(region) => sensor_rect(full, region),
        _ => full,
    };
    if is_plain_bayer(&raw) {
        return develop_bayer(raw, shown);
    }
    if matches!(extent, Extent::Region(_)) {
        raw.active_area = Some(shown);
        raw.crop_area = None;
    }
    let sensor = RawDevelop::new_with(SENSOR_COLORS).develop_intermediate(&raw)?;
    true_colors(sensor, raw)
}

/// The rectangle `shown` of a Bayer RAW, as `SENSOR_COLORS` develops it but without the
/// copies of the whole sensor that rawler makes between the steps.
fn develop_bayer(mut raw: RawImage, shown: Rect) -> rawler::Result<Intermediate> {
    /// The demosaic fills the outermost pixels from fewer neighbors, and the next ones from
    /// those, so it is given this many more on each side where the sensor has them.
    const MARGIN: usize = 8;
    let sensor = Rect::new(Point::default(), raw.dim());
    let end = |r: &Rect| (r.p.x + r.d.w, r.p.y + r.d.h);
    let holds = |outer: &Rect, inner: &Rect| {
        let (last, inner_last) = (end(outer), end(inner));
        outer.p.x <= inner.p.x
            && outer.p.y <= inner.p.y
            && inner_last.0 <= last.0
            && inner_last.1 <= last.1
    };
    if !holds(&sensor, &shown) {
        return Err("the picture runs off the sensor".into());
    }
    let bounds = raw
        .active_area
        .filter(|active| holds(&sensor, active) && holds(active, &shown))
        .unwrap_or(sensor);
    let corner = Point::new(
        shown.p.x.saturating_sub(MARGIN).max(bounds.p.x),
        shown.p.y.saturating_sub(MARGIN).max(bounds.p.y),
    );
    let ((right, bottom), limit) = (end(&shown), end(&bounds));
    let seen = Rect::new(
        corner,
        Dim2::new(
            (right + MARGIN).min(limit.0) - corner.x,
            (bottom + MARGIN).min(limit.1) - corner.y,
        ),
    );
    let (mosaic, config) = scaled_mosaic(&mut raw)?;
    let mut rgb = PPGDemosaic::new().demosaic(&mosaic, &config.cfa, &config.colors, seen);
    drop(mosaic);
    let inner = Point::new(shown.p.x - corner.x, shown.p.y - corner.y);
    cut_in_place(&mut rgb, Rect::new(inner, shown.d));
    true_colors(Intermediate::ThreeColor(rgb), raw)
}

/// The samples of a mosaic from black 0 to white 1, taken out of `raw`, and its pattern.
fn scaled_mosaic(raw: &mut RawImage) -> rawler::Result<(PixF32, CFAConfig)> {
    let RawPhotometricInterpretation::Cfa(config) = raw.photometric.clone() else {
        unreachable!("only a mosaic is asked for its samples");
    };
    let scaled = matches!(raw.data, RawImageData::Float(_))
        && raw.blacklevel.as_vec().iter().all(|v| *v == 0.0)
        && raw.whitelevel.as_vec().iter().all(|v| *v == 1.0);
    if !scaled {
        raw.apply_scaling()?;
    }
    let data = std::mem::replace(&mut raw.data, RawImageData::Float(Vec::new()));
    let RawImageData::Float(samples) = data else {
        unreachable!("apply_scaling leaves a mosaic as floats");
    };
    let mosaic = PixF32::new_with(samples, raw.width, raw.height);
    Ok((mosaic, config))
}

/// `rect` of `picture`, without holding both.
fn cut_in_place(picture: &mut Color2D<f32, 3>, rect: Rect) {
    if rect.d == picture.dim() {
        return;
    }
    for y in 0..rect.d.h {
        let from = (rect.p.y + y) * picture.width + rect.p.x;
        picture
            .data
            .copy_within(from..from + rect.d.w, y * rect.d.w);
    }
    picture.data.truncate(rect.d.w * rect.d.h);
    (picture.width, picture.height) = (rect.d.w, rect.d.h);
}

/// White balances `sensor`, developed from `raw`, and turns it to linear sRGB, with blown
/// highlights restored in between. A strip at a time and in place, so that it holds no
/// second copy.
fn true_colors(sensor: Intermediate, mut raw: RawImage) -> rawler::Result<Intermediate> {
    /// Every thread holds a few copies of the strip it develops, so strips that fit its cache
    /// also keep what they hold small on a processor with many cores.
    const STRIP: usize = (128 << 10) / size_of::<[f32; 3]>();
    raw.photometric = RawPhotometricInterpretation::LinearRaw;
    raw.active_area = None;
    raw.crop_area = None;
    raw.data = RawImageData::Float(Vec::new());
    let develop = RawDevelop::new_with(TRUE_COLORS);
    let strip = |samples: Vec<f32>, cpp: usize| {
        let mut strip = raw.clone();
        (strip.width, strip.height, strip.cpp) = (samples.len() / cpp, 1, cpp);
        strip.data = RawImageData::Float(samples);
        develop.develop_intermediate(&strip)
    };
    let mut rgb = match sensor {
        Intermediate::Monochrome(_) => return Ok(sensor),
        Intermediate::FourColor(pixels) => {
            let (width, height) = (pixels.width, pixels.height);
            let mut developed = strip(pixels.data.into_flattened(), 4)?;
            if let Intermediate::ThreeColor(rgb) = &mut developed {
                (rgb.width, rgb.height) = (width, height);
            }
            return Ok(developed);
        }
        Intermediate::ThreeColor(rgb) => rgb,
    };
    let gains = match raw.wb_coeffs {
        [r, g, b, _] if [r, g, b].iter().all(|v| *v > 0.0) => [r, g, b],
        _ => [1.0; 3],
    };
    rgb.data.par_chunks_mut(STRIP).try_for_each(|part| {
        part.iter_mut().for_each(|p| *p = restore_blown(*p, gains));
        let Intermediate::ThreeColor(done) = strip(part.as_flattened().to_vec(), 3)? else {
            unreachable!("three colors stay three");
        };
        part.copy_from_slice(&done.data);
        Ok::<_, rawler::RawlerError>(())
    })?;
    Ok(Intermediate::ThreeColor(rgb))
}

/// Raises the channels of a sensor pixel that hit white, whose true values are unknown but
/// no lower, to what the others suggest. White balance `gains` would otherwise turn a full
/// sensor's 1, 1, 1 into pink. A pixel blown in every channel comes out neutral.
fn restore_blown(pixel: [f32; 3], gains: [f32; 3]) -> [f32; 3] {
    /// Where a sample starts to count as blown, and where it fully does.
    const BLOWN: (f32, f32) = (0.95, 0.99);
    let blown = pixel.map(|v| ((v - BLOWN.0) / (BLOWN.1 - BLOWN.0)).clamp(0.0, 1.0));
    if blown == [0.0; 3] {
        return pixel;
    }
    let seen: [f32; 3] = std::array::from_fn(|i| pixel[i] * gains[i]);
    let brightest = seen[0].max(seen[1]).max(seen[2]);
    let all_blown = blown[0].min(blown[1]).min(blown[2]);
    std::array::from_fn(|i| {
        let (a, b) = ((i + 1) % 3, (i + 2) % 3);
        let (sure_a, sure_b) = (1.0 - blown[a], 1.0 - blown[b]);
        let sure = (seen[a] * sure_a + seen[b] * sure_b) / (sure_a + sure_b).max(1.0);
        let guess = sure.max((seen[a] + seen[b]) / 2.0);
        let raised = seen[i] + blown[i] * (guess - seen[i]).max(0.0);
        (raised + all_blown * (brightest - raised)) / gains[i]
    })
}

/// Bytes of floats a linear RAW develops at a time. macOS's allocator keeps up to 64 freed
/// blocks each, so strips this small leave it holding a hundred megabytes; strips of tens of
/// megabytes left it holding 3 GB of a 202 MP panorama after the decode was done.
const STRIP_BYTES: usize = 2 << 20;

/// The develop of a linear RAW, a strip of rows at a time. Every step it takes on a linear
/// RAW works pixel by pixel, so the strips join into exactly the whole develop,
/// while rawler's three working copies of the image shrink to copies of one strip.
fn develop_in_strips(mut raw: RawImage) -> rawler::Result<Intermediate> {
    let develop = |raw: RawImage| {
        let sensor = RawDevelop::new_with(SENSOR_COLORS).develop_intermediate(&raw)?;
        true_colors(sensor, raw)
    };
    let row = raw.width * raw.cpp;
    let strip_rows = (STRIP_BYTES / (row * size_of::<f32>()).max(1)).max(1);
    if raw.height <= strip_rows {
        return develop(raw);
    }
    let data = std::mem::replace(&mut raw.data, RawImageData::Float(Vec::new()));
    let (width, height) = (raw.width, raw.height);
    let pixels = width * height;
    let mut rgb: Vec<[f32; 3]> = Vec::with_capacity(if raw.cpp == 1 { 0 } else { pixels });
    let mut gray: Vec<f32> = Vec::with_capacity(if raw.cpp == 1 { pixels } else { 0 });
    for top in (0..height).step_by(strip_rows) {
        let rows = strip_rows.min(height - top);
        let span = top * row..(top + rows) * row;
        let mut strip = raw.clone();
        strip.height = rows;
        strip.data = match &data {
            RawImageData::Integer(d) => RawImageData::Integer(d[span].to_vec()),
            RawImageData::Float(d) => RawImageData::Float(d[span].to_vec()),
        };
        match develop(strip)? {
            Intermediate::ThreeColor(part) => rgb.extend(part.into_inner()),
            Intermediate::Monochrome(part) => gray.extend(part.into_inner()),
            Intermediate::FourColor(_) => unreachable!("Calibrate maps four colors to three"),
        }
    }
    Ok(if gray.is_empty() {
        Intermediate::ThreeColor(Color2D::new_with(rgb, width, height))
    } else {
        Intermediate::Monochrome(PixF32::new_with(gray, width, height))
    })
}

/// A linear RAW's `rect`, scaled to black 0 and white 1 and averaged over `factor`×`factor`
/// blocks, edge blocks over the samples they have. rawler would scale and copy the whole
/// sensor in floats, then cut it; this reads each sample once and holds only the result.
/// rawler also never cuts a linear RAW's active area itself, and places the default crop as
/// if it had; cutting here leaves it nothing to cut.
fn cut_linear(mut raw: RawImage, rect: Rect, factor: u32) -> rawler::Result<RawImage> {
    let whole = Rect::new(Point::default(), raw.dim());
    if rect == whole && factor == 1 && raw.crop_area.is_none() && raw.active_area.is_none() {
        return Ok(raw);
    }
    let cpp = raw.cpp;
    let black = raw.blacklevel.as_vec();
    let white = raw.whitelevel.as_vec();
    let level = |c: usize| {
        let at = |levels: &[f32]| levels.get(c).or(levels.first()).copied().unwrap_or(0.0);
        let (b, w) = (at(&black), at(&white));
        (b, 1.0 / (w - b))
    };
    let levels: Vec<(f32, f32)> = (0..cpp).map(level).collect();
    let f = factor.max(1) as usize;
    let (width, height) = (rect.d.w.div_ceil(f), rect.d.h.div_ceil(f));
    let out = match &raw.data {
        RawImageData::Integer(data) => average(data, raw.width, cpp, &levels, rect, f),
        RawImageData::Float(data) => average(data, raw.width, cpp, &levels, rect, f),
    };
    raw.data = RawImageData::Float(out);
    (raw.width, raw.height) = (width, height);
    raw.blacklevel
        .levels
        .iter_mut()
        .for_each(|x| *x = Rational::new(0, 1));
    raw.whitelevel.0.iter_mut().for_each(|x| *x = 1);
    raw.active_area = None;
    raw.crop_area = None;
    Ok(raw)
}

/// `cut_linear`'s averaging over samples of any type, a row of blocks per task.
fn average<T: Copy + Into<f32> + Sync>(
    data: &[T],
    sensor_width: usize,
    cpp: usize,
    levels: &[(f32, f32)],
    rect: Rect,
    f: usize,
) -> Vec<f32> {
    let width = rect.d.w.div_ceil(f);
    let height = rect.d.h.div_ceil(f);
    let mut out = vec![0.0f32; width * height * cpp];
    out.par_chunks_mut((width * cpp).max(1))
        .enumerate()
        .for_each(|(by, row)| {
            let ys = rect.p.y + by * f..rect.p.y + ((by + 1) * f).min(rect.d.h);
            for bx in 0..width {
                let xs = rect.p.x + bx * f..rect.p.x + ((bx + 1) * f).min(rect.d.w);
                let n = (ys.len() * xs.len()) as f32;
                for (c, &(black, scale)) in levels.iter().enumerate() {
                    let mut sum = 0.0;
                    for y in ys.clone() {
                        let line = &data[(y * sensor_width + xs.start) * cpp..];
                        for x in 0..xs.len() {
                            sum += (line[x * cpp + c].into() - black).max(0.0) * scale;
                        }
                    }
                    row[bx * cpp + c] = sum / n;
                }
            }
        });
    out
}

pub(super) fn is_plain_bayer(raw: &RawImage) -> bool {
    let RawPhotometricInterpretation::Cfa(config) = &raw.photometric else {
        return false;
    };
    let bayer = config.cfa.is_rgb() && config.sensor == SensorType::Bayer;
    bayer && raw.cpp == 1 && raw.fuji_rotation_width.is_none()
}

/// Whether a `width` by `height` picture shrunk to `extent` can come from half of its pixels
/// each way.
pub(super) fn halves(extent: Extent, width: u32, height: u32) -> bool {
    match extent {
        Extent::Full | Extent::Region(_) => false,
        Extent::LongEdge(edge) => width.max(height) / 2 >= edge,
        Extent::Pixels { .. } => extent.factor(width, height) >= 2,
    }
}

/// A Bayer RAW developed at half size: each 2×2 block of the default crop becomes one pixel
/// (rawler's superpixel demosaic), and the same white balance and camera matrix follow on a
/// quarter of the pixels.
#[derive(Clone, Copy)]
struct HalfSize {
    crop: Rect,
}

impl HalfSize {
    /// `None` when `raw` is not a plain Bayer mosaic or `extent` keeps it whole. A long
    /// edge shrinks at half size only when half the picture still reaches it, so the
    /// result is as sharp as a full develop shrunk the same way.
    fn of(raw: &RawImage, extent: Extent, crop: Rect) -> Option<HalfSize> {
        let (w, h) = (dim_u32(crop.d.w), dim_u32(crop.d.h));
        (is_plain_bayer(raw) && halves(extent, w, h)).then_some(HalfSize { crop })
    }

    fn develop(self, mut raw: RawImage) -> rawler::Result<Intermediate> {
        let (mosaic, config) = scaled_mosaic(&mut raw)?;
        let rgb =
            Superpixel3Channel::new().demosaic(&mosaic, &config.cfa, &config.colors, self.crop);
        drop(mosaic);
        true_colors(Intermediate::ThreeColor(rgb), raw)
    }
}

#[cfg(test)]
mod tests;
