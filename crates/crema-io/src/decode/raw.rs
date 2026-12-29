//! Inspect and price the sensor before unpacking, then apply the camera corrections.

mod develop;

use super::{
    DecodeError, Decoded, Extent, LensCorrection, Permit, Region,
    budget::{GATE, MOST_PIXELS, MOST_SAMPLES_PER_PIXEL, TOO_LARGE},
    checks::picture_cut_short,
    colour::make_finite,
    dim_u32, stored_extent, tiff_damage,
};
use crate::exif::{self, ExifSummary};
use crate::lens::{Correction, Frame, Grid, Placement, Profile, sony_profile};
use crate::opcode::{Shading, Target, shading, warp};
use crate::untrusted::open_regular;
use crema_core::{BaseLook, LinearImage, Referred};
use develop::{develop, halves, is_plain_bayer};
use rawler::RawImage;
use rawler::decoders::{Decoder, FormatHint, RawDecodeParams, WellKnownIFD};
use rawler::formats::tiff::{IFD, Value};
use rawler::imgop::develop::Intermediate;
use rawler::imgop::{Dim2, Point, Rect};
use rawler::rawimage::{RawImageData, RawPhotometricInterpretation};
use rawler::rawsource::RawSource;
use rawler::tags::{DngTag, TiffCommonTag};
use rayon::prelude::*;
use std::path::Path;

pub(crate) fn open_raw(path: &Path) -> Result<RawSource, DecodeError> {
    // rawler maps the file by its name, so a name swapped after the check is opened as it is.
    open_regular(path)
        .and_then(|_| RawSource::new(path))
        .map_err(|source| DecodeError::Io {
            path: path.to_path_buf(),
            source,
        })
}

/// rawler's decoder for `source`, once its IFDs are known to be safe to parse (see
/// [`tiff_damage`]).
pub(crate) fn raw_decoder(
    path: &Path,
    source: &RawSource,
) -> Result<Box<dyn Decoder>, DecodeError> {
    if let Some(reason) = tiff_damage(source.reader()) {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason,
        });
    }
    rawler::get_decoder(source).map_err(|e| raw_error(path, e))
}

/// What a RAW's sensor data unpacks to, read from the file's tables before it is unpacked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sensor {
    pixels: u64,
    samples_per_pixel: u64,
    kind: SensorKind,
    /// The size of the picture it shows, as stored.
    picture: (u32, u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SensorKind {
    Linear,
    Bayer,
    /// A mosaic with no half-size develop, such as X-Trans.
    OtherMosaic,
}

impl Sensor {
    fn read(decoder: &dyn Decoder, source: &RawSource) -> Result<Sensor, DecodeError> {
        let error = |e| raw_error(source.path(), e);
        // Only a DNG has this IFD, and only a DNG would unpack its picture for a dummy.
        if let Some(ifd) = decoder.ifd(WellKnownIFD::Raw).map_err(error)? {
            let picture = exif::dng_dimensions(&ifd).map_err(|reason| DecodeError::Damaged {
                path: source.path().to_owned(),
                reason,
            })?;
            return Ok(Sensor::of_dng(&ifd, picture));
        }
        let raw = decoder
            .raw_image(source, &RawDecodeParams::default(), true)
            .map_err(error)?;
        let picture = picture_rect(&raw).d;
        Ok(Sensor {
            pixels: raw.width as u64 * raw.height as u64,
            samples_per_pixel: raw.cpp as u64,
            kind: match &raw.photometric {
                RawPhotometricInterpretation::Cfa(_) if is_plain_bayer(&raw) => SensorKind::Bayer,
                RawPhotometricInterpretation::Cfa(_) => SensorKind::OtherMosaic,
                _ => SensorKind::Linear,
            },
            picture: (dim_u32(picture.w), dim_u32(picture.h)),
        })
    }

    fn of_dng(ifd: &IFD, picture: (usize, usize)) -> Sensor {
        const CFA: usize = 32803;
        let number = |tag: u16, index| ifd.get_entry(tag).map(|entry| entry.force_usize(index));
        let size = |tag: TiffCommonTag| number(tag as u16, 0).unwrap_or(0) as u64;
        let repeat = |index| number(TiffCommonTag::CFARepeatPatternDim as u16, index);
        Sensor {
            pixels: size(TiffCommonTag::ImageWidth)
                .saturating_mul(size(TiffCommonTag::ImageLength)),
            samples_per_pixel: size(TiffCommonTag::SamplesPerPixel),
            kind: match number(TiffCommonTag::PhotometricInt as u16, 0) {
                Some(CFA) if (repeat(0), repeat(1)) == (Some(2), Some(2)) => SensorKind::Bayer,
                Some(CFA) => SensorKind::OtherMosaic,
                _ => SensorKind::Linear,
            },
            picture: (dim_u32(picture.0), dim_u32(picture.1)),
        }
    }

    /// The bytes a decode of `extent` holds at its peak besides the file. With a lens
    /// correction, a region is developed as wide as the correction reads.
    fn cost(&self, extent: Extent, correction: Option<&Profile>) -> u64 {
        let Some(profile) = correction else {
            return self.develop_cost(extent);
        };
        let develops = match extent {
            Extent::Region(region) => Extent::Region(profile.most_read(region)),
            whole => whole,
        };
        self.develop_cost(develops) + self.correction_cost(extent)
    }

    /// Correction runs before the last resize. Mosaics are still whole or half size.
    fn correction_cost(&self, extent: Extent) -> u64 {
        let (w, h) = self.picture;
        let shown = match extent {
            Extent::Region(r) => u64::from(r.width) * u64::from(r.height),
            _ => {
                let factor = match self.kind {
                    SensorKind::Linear => extent.factor(w, h),
                    SensorKind::Bayer if halves(extent, w, h) => 2,
                    _ => 1,
                };
                self.blocks(factor)
            }
        };
        shown.min(self.pixels) * 12
    }

    fn blocks(&self, factor: u32) -> u64 {
        let (w, h) = self.picture;
        (u64::from(w.div_ceil(factor)) * u64::from(h.div_ceil(factor))).min(self.pixels)
    }

    /// The bytes a develop of `extent` holds at its peak besides the file: the samples in 16
    /// bits and in floats, rawler's own working copies, and the picture in floats. The peak
    /// resident size, less the file and the 20 MB a process starts at, came to these bytes a
    /// sensor pixel:
    ///
    /// ```text
    ///                       full   shrunk to 512   a 512 pixel square
    ///   24 MP ARW             16              10                    6
    ///   16 MP ORF             18              12                    6
    ///   12 MP linear DNG      17               6                    6
    /// ```
    ///
    /// None of those files has a lens shading map, which adds another copy in floats.
    fn develop_cost(&self, extent: Extent) -> u64 {
        let (width, height) = self.picture;
        let pixels = self.pixels;
        let samples = pixels * self.samples_per_pixel;
        let region = match extent {
            Extent::Region(r) => Some((u64::from(r.width) * u64::from(r.height)).min(pixels)),
            _ => None,
        };
        let factor = extent.factor(width, height);
        match (self.kind, region) {
            (SensorKind::Linear, None) if factor == 1 => samples * 4 + pixels * 12,
            (SensorKind::Linear, None) => samples * 6 + self.blocks(factor) * 16,
            (SensorKind::Linear, Some(shown)) => samples * 6 + shown * 16,
            (SensorKind::Bayer, Some(shown)) => pixels * 8 + shown * 28,
            (SensorKind::Bayer, None) if halves(extent, width, height) => pixels * 14,
            (SensorKind::Bayer, None) => pixels * 20,
            (SensorKind::OtherMosaic, Some(shown)) => pixels * 14 + shown * 28,
            (SensorKind::OtherMosaic, None) => pixels * 34,
        }
    }
}

pub(crate) fn raw_error(path: &Path, source: rawler::RawlerError) -> DecodeError {
    DecodeError::Raw {
        path: path.to_path_buf(),
        source,
    }
}

/// Takes out the part of a DNG's black level that it gives by row and column of the active
/// area, which rawler does not read. Adobe's converter gives many Canon files their whole
/// black level this way. White counts from the highest black, as the DNG specification has
/// it. A list that does not fit the active area is ignored.
fn subtract_black_deltas(raw: &mut RawImage, ifd: &IFD) {
    let area = raw
        .active_area
        .unwrap_or(Rect::new(Point::default(), raw.dim()));
    let (width, cpp) = (raw.width, raw.cpp);
    if area.p.x + area.d.w > width || area.p.y + area.d.h > raw.height {
        return;
    }
    let deltas = |tag: DngTag, len: usize| -> Option<Vec<f32>> {
        let value = &ifd.get_entry(tag)?.value;
        let read = |i| value.get_f32(i).ok().flatten().filter(|v| v.is_finite());
        (value.count() == len).then(|| (0..len).map(read).collect())?
    };
    let rows = deltas(DngTag::BlackLevelDeltaV, area.d.h);
    let columns = deltas(DngTag::BlackLevelDeltaH, area.d.w);
    let RawImageData::Integer(data) = &mut raw.data else {
        return;
    };
    if (rows.is_none() && columns.is_none()) || data.len() != width * raw.height * cpp {
        return;
    }
    let rows = rows.unwrap_or_else(|| vec![0.0; area.d.h]);
    let columns = columns.unwrap_or_else(|| vec![0.0; area.d.w]);
    data.par_chunks_mut(width * cpp)
        .skip(area.p.y)
        .zip(&rows)
        .for_each(|(line, row)| {
            let line = &mut line[area.p.x * cpp..];
            for (pixel, column) in line.chunks_mut(cpp).zip(&columns) {
                for sample in pixel {
                    *sample = (f32::from(*sample) - row - column).round() as u16;
                }
            }
        });
    let highest = |deltas: &[f32]| deltas.iter().copied().fold(f32::MIN, f32::max);
    let highest = highest(&rows) + highest(&columns);
    for white in &mut raw.whitelevel.0 {
        *white = (*white as f32 - highest).round() as u32;
    }
}

/// Scaling a sample to black 0 and white 1 divides by the distance between them, so a RAW
/// without one could only develop to NaN.
fn has_tonal_range(raw: &RawImage) -> bool {
    let highest_black = raw.blacklevel.as_vec().into_iter().fold(0.0, f32::max);
    let lowest_white = raw.whitelevel.as_vec().into_iter().fold(f32::MAX, f32::min);
    highest_black < lowest_white
}

/// rawler's demosaic takes 6 from each side unchecked and reads its neighbors through raw
/// pointers, so on a mosaic smaller than that it reads memory that is not the picture's.
fn mosaic_too_small(raw: &RawImage) -> bool {
    const LEAST: usize = 6;
    let small = |size: Dim2| size.w.min(size.h) < LEAST;
    let mosaic = matches!(raw.photometric, RawPhotometricInterpretation::Cfa(_));
    mosaic && (small(raw.dim()) || raw.active_area.is_some_and(|area| small(area.d)))
}

pub(super) fn decode_raw(
    path: &Path,
    extent: Extent,
    lens: LensCorrection,
) -> Result<(Decoded, Permit), DecodeError> {
    let source = open_raw(path)?;
    if let Some(reason) = picture_cut_short(source.reader()) {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason,
        });
    }
    let decoder = raw_decoder(path, &source)?;
    let sensor = Sensor::read(decoder.as_ref(), &source)?;
    if sensor.pixels > MOST_PIXELS || sensor.samples_per_pixel > MOST_SAMPLES_PER_PIXEL {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason: TOO_LARGE,
        });
    }
    let profile = lens_profile(decoder.as_ref(), &source);
    let correcting = profile.as_ref().filter(|_| lens == LensCorrection::On);
    let cost = sensor.cost(extent, correcting) + source.buf().len() as u64;
    let permit = GATE.admit(cost);
    let params = RawDecodeParams::default();
    let mut raw = decoder
        .raw_image(&source, &params, false)
        .map_err(|e| raw_error(path, e))?;
    if let Some(ifd) = decoder.ifd(WellKnownIFD::Raw).ok().flatten() {
        subtract_black_deltas(&mut raw, &ifd);
    }
    if !has_tonal_range(&raw) {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason: "its white level is not above its black level",
        });
    }
    if mosaic_too_small(&raw) {
        return Err(DecodeError::Damaged {
            path: path.to_path_buf(),
            reason: "its picture is too small to develop",
        });
    }
    let summary = exif::from_raw(decoder.as_ref(), &source, exif::Frame::of(&raw))
        .map_err(|e| raw_error(path, e))?;
    drop(source);
    correct_shading(&mut raw, &shading_opcodes(decoder.as_ref()))
        .map_err(|e| raw_error(path, e))?;

    let full = picture_rect(&raw);
    let extent = stored_extent(
        extent,
        summary.orientation,
        (dim_u32(full.d.w), dim_u32(full.d.h)),
    );
    let correction = profile.and_then(|profile| placed(profile, &raw, full));
    let lens_parts = correction
        .as_ref()
        .map(Correction::parts)
        .unwrap_or_default();
    let correction = correction.filter(|_| lens == LensCorrection::On);
    let (develops, corrected_region) = match (&correction, extent) {
        (Some(correction), Extent::Region(region)) if region.width > 0 && region.height > 0 => {
            (Extent::Region(correction.needs(region)), Some(region))
        }
        _ => (extent, None),
    };
    let developed = develop(raw, full, develops).map_err(|e| raw_error(path, e))?;
    let make = summary.camera.as_ref().map(|c| c.make.as_str());
    let look = BaseLook::default()
        .plus_exposure(baseline_exposure_ev(decoder.as_ref()) + maker_rendering_ev(make));
    let mut image = match developed {
        Intermediate::ThreeColor(rgb) => {
            LinearImage::new(dim_u32(rgb.width), dim_u32(rgb.height), rgb.into_inner())
        }
        Intermediate::Monochrome(gray) => LinearImage::new(
            dim_u32(gray.width),
            dim_u32(gray.height),
            gray.into_inner().into_iter().map(|v| [v; 3]).collect(),
        ),
        Intermediate::FourColor(_) => unreachable!("Calibrate maps four colors to three"),
    }
    .expect("rawler's develop holds width × height pixels")
    .with_referred(Referred::Scene(look));
    make_finite(image.pixels.as_flattened_mut());
    if let Some(correction) = &correction {
        let picture = (full.d.w as f64, full.d.h as f64);
        image = corrected(correction, image, picture, develops, corrected_region);
    }
    let dimensions = match extent {
        Extent::Full => Some((image.width, image.height)),
        _ => summary.dimensions,
    };
    Ok((
        Decoded {
            exif: ExifSummary {
                dimensions,
                ..summary
            },
            image,
            damage: None,
            lens: lens_parts,
        },
        permit,
    ))
}

/// The profile in a RAW's own data, when its maker's format is one Crema reads.
fn lens_profile(decoder: &dyn Decoder, source: &RawSource) -> Option<Profile> {
    match decoder.format_hint() {
        FormatHint::ARW => sony_profile(source),
        FormatHint::DNG => {
            let ifd = decoder.ifd(WellKnownIFD::Raw).ok().flatten()?;
            let list = opcode_list(&ifd, DngTag::OpcodeList3)?;
            warp(list).map(|warp| Profile::of_warp(&warp))
        }
        _ => None,
    }
}

/// `profile` on the picture `full` that `raw` shows, or `None` when it cannot be placed.
fn placed(profile: Profile, raw: &RawImage, full: Rect) -> Option<Correction> {
    let monochrome =
        raw.cpp == 1 && !matches!(raw.photometric, RawPhotometricInterpretation::Cfa(_));
    let frame = match profile.frame {
        Frame::Picture => full,
        Frame::ActiveArea => raw
            .active_area
            .unwrap_or(Rect::new(Point::default(), raw.dim())),
    };
    let profile = if monochrome {
        profile.monochrome()
    } else {
        profile
    };
    Correction::new(
        profile,
        Placement {
            frame: (frame.d.w as f64, frame.d.h as f64),
            left: full.p.x as f64 - frame.p.x as f64,
            top: full.p.y as f64 - frame.p.y as f64,
            width: full.d.w as f64,
            height: full.d.h as f64,
        },
    )
}

/// `image`, a develop of `developed`, with `correction` applied: all of the picture, or
/// `region` of it, which `developed` is the wider region the correction reads. The image as
/// it came when it is not the size the develop was asked for.
fn corrected(
    correction: &Correction,
    mut image: LinearImage,
    picture: (f64, f64),
    developed: Extent,
    region: Option<Region>,
) -> LinearImage {
    let (from, to) = match (developed, region) {
        (Extent::Region(wide), Some(region)) => (Grid::of_region(wide), Grid::of_region(region)),
        _ => {
            let whole = Grid::whole(picture, image.width as usize, image.height as usize);
            correction.apply_whole(&mut image.pixels, whole);
            return image;
        }
    };
    let Some(pixels) = correction.apply(&image.pixels, from, to) else {
        return image;
    };
    LinearImage::new(dim_u32(to.width), dim_u32(to.height), pixels)
        .expect("the correction returns width * height pixels")
        .with_referred(image.referred)
}

/// The sensor rectangle the developed picture shows: the default crop, else the active
/// area, else the whole sensor. A linear RAW whose rectangle runs off its sensor shows the
/// whole sensor, as rawler develops it.
fn picture_rect(raw: &RawImage) -> Rect {
    let whole = Rect::new(Point::default(), raw.dim());
    let rect = raw.crop_area.or(raw.active_area).unwrap_or(whole);
    let inside = rect.p.x + rect.d.w <= raw.width && rect.p.y + rect.d.h <= raw.height;
    match raw.photometric {
        RawPhotometricInterpretation::Cfa(_) => rect,
        _ if inside => rect,
        _ => whole,
    }
}

/// Applies the file's shading opcodes to the scaled sensor data. Scaling leaves black at 0 and
/// white at 1, so the develop's own rescale passes the corrected data through unchanged; a
/// RAW without corrections stays unscaled and is not held twice as floats. OpcodeList3
/// describes the demosaiced image; on a mosaic each site takes the correction of its own
/// color's plane, which matches it wherever the correction is smooth, as lens shading is.
fn correct_shading(raw: &mut RawImage, corrections: &[(Stage, Shading)]) -> rawler::Result<()> {
    if corrections.is_empty() {
        return Ok(());
    }
    raw.apply_scaling()?;
    let area = raw
        .active_area
        .unwrap_or(Rect::new(Point::default(), raw.dim()));
    let cfa = match &raw.photometric {
        RawPhotometricInterpretation::Cfa(config) => Some(config.cfa.clone()),
        _ => None,
    };
    let (width, cpp) = (raw.width, raw.cpp);
    let RawImageData::Float(data) = &mut raw.data else {
        unreachable!("apply_scaling leaves floats");
    };
    let fits = area.p.x + area.d.w <= width
        && area.p.y + area.d.h <= raw.height
        && data.len() == width * raw.height * cpp;
    if !fits {
        return Ok(());
    }
    for (stage, shading) in corrections {
        let target = Target {
            data: &mut *data,
            width,
            cpp,
            origin: (area.p.x, area.p.y),
            size: (area.d.w, area.d.h),
        };
        match (&cfa, stage) {
            (Some(cfa), Stage::Demosaiced) => shading.apply(target, |row, col, _| {
                cfa.color_at(area.p.y + row, area.p.x + col)
            }),
            (Some(_), Stage::Mosaic) => shading.apply(target, |_, _, _| 0),
            (None, _) => shading.apply(target, |_, _, sample| sample),
        }
    }
    Ok(())
}

/// Which image an opcode list describes: OpcodeList2 the mosaic, one plane, before
/// demosaicing; OpcodeList3 the image after it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Mosaic,
    Demosaiced,
}

fn shading_opcodes(decoder: &dyn Decoder) -> Vec<(Stage, Shading)> {
    let Some(ifd) = decoder.ifd(WellKnownIFD::Raw).ok().flatten() else {
        return Vec::new();
    };
    [
        (DngTag::OpcodeList2, Stage::Mosaic),
        (DngTag::OpcodeList3, Stage::Demosaiced),
    ]
    .into_iter()
    .filter_map(|(tag, stage)| {
        let bytes = opcode_list(&ifd, tag)?;
        Some(shading(bytes).into_iter().map(move |s| (stage, s)))
    })
    .flatten()
    .collect()
}

/// The bytes of the opcode list at `tag`.
fn opcode_list(ifd: &IFD, tag: DngTag) -> Option<&[u8]> {
    match &ifd.get_entry(tag)?.value {
        Value::Undefined(bytes) | Value::Byte(bytes) => Some(bytes),
        _ => None,
    }
}

/// How far a maker's own rendering sits from the base look once the file's BaselineExposure
/// is applied. The base look is tuned to Sony's and Leica's previews; Apple renders its DNGs
/// darker by an amount that does not depend on BaselineExposure (`crema lookcheck` over
/// iPhone 15 and 17 Pro Max DNGs from BaselineExposure 0.02 to 2.65 EV, main and telephoto:
/// best fit -0.9 EV, mean luma within 3 code values of Apple's preview).
fn maker_rendering_ev(make: Option<&str>) -> f32 {
    match make {
        Some("Apple") => -0.9,
        _ => 0.0,
    }
}

/// DNG's BaselineExposure: how far the file's own rendering raises exposure, added to the
/// base look's. An iPhone stores up to +2.7 EV here for a dim scene; ignoring it leaves those
/// files that much too dark.
fn baseline_exposure_ev(decoder: &dyn Decoder) -> f32 {
    decoder
        .ifd(WellKnownIFD::Root)
        .ok()
        .flatten()
        .and_then(|root| {
            root.get_entry(DngTag::BaselineExposure)
                .and_then(|entry| entry.value.get_f32(0).ok().flatten())
        })
        .filter(|ev| ev.is_finite())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests;
