//! Convert encoded colours to the working space and sanitize floating-point samples.

use std::sync::LazyLock;

use crate::icc::Conversion;
use crema_core::LinearImage;
use image::{DynamicImage, RgbImage};
use rayon::prelude::*;

/// Floating-point files can hold samples that no light has, and one that is not a number, or
/// whose square is infinite, takes every pixel a blur mixes it with along.
pub(super) fn make_finite(samples: &mut [f32]) {
    const BRIGHTEST: f32 = 65_536.0;
    samples.par_iter_mut().for_each(|v| {
        *v = if v.is_nan() {
            0.0
        } else {
            v.clamp(-BRIGHTEST, BRIGHTEST)
        };
    });
}

/// `image` in linear Rec.709, from the space its file says it is in.
pub(super) fn to_linear_image(image: DynamicImage, colour: &Conversion) -> LinearImage {
    let mut linear = match &colour.to_linear {
        Some(tables) => through_tables(image, tables),
        None => srgb_to_linear_image(image),
    };
    if let Some(m) = colour.to_rec709 {
        let m = m.map(|row| row.map(|v| v as f32));
        linear.pixels.par_iter_mut().for_each(|p| {
            *p = m.map(|row| (row[0] * p[0] + row[1] * p[1] + row[2] * p[2]).max(0.0));
        });
    }
    linear
}

/// `image` as 8-bit sRGB, from the space its file says it is in.
pub(super) fn to_srgb8(image: DynamicImage, colour: &Conversion) -> RgbImage {
    if *colour == Conversion::default() {
        return image.into_rgb8();
    }
    let linear = to_linear_image(image, colour);
    let pixels: Vec<_> = linear
        .pixels
        .par_iter()
        .with_min_len(4096)
        .map(|p| p.map(|v| (srgb_oetf(v) * 255.0).round() as u8))
        .collect();
    let bytes = pixels.into_flattened();
    RgbImage::from_raw(linear.width, linear.height, bytes).expect("three bytes a pixel")
}

fn through_tables(image: DynamicImage, tables: &[Vec<f32>; 3]) -> LinearImage {
    let (width, height) = (image.width(), image.height());
    let tables = tables.each_ref().map(Vec::as_slice);
    let pixels = if tables[0].len() == 256 {
        lookup(&image.into_rgb8(), tables)
    } else {
        lookup(&image.into_rgb16(), tables)
    };
    LinearImage::new(width, height, pixels).expect("one pixel for each of the image's")
}

fn lookup<T: Copy + Sync + Into<usize>>(samples: &[T], tables: [&[f32]; 3]) -> Vec<[f32; 3]> {
    samples
        .par_chunks_exact(3)
        .with_min_len(4096)
        .map(|p| [0, 1, 2].map(|c| tables[c][p[c].into()]))
        .collect()
}

fn srgb_to_linear_image(decoded: DynamicImage) -> LinearImage {
    let (width, height) = (decoded.width(), decoded.height());
    let pixels: Vec<[f32; 3]> = match decoded {
        DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_) => decoded
            .into_rgb32f()
            .pixels()
            .map(|p| p.0.map(srgb_eotf))
            .collect(),
        DynamicImage::ImageLuma16(_)
        | DynamicImage::ImageLumaA16(_)
        | DynamicImage::ImageRgb16(_)
        | DynamicImage::ImageRgba16(_) => {
            static SRGB: LazyLock<Vec<f32>> = LazyLock::new(|| {
                (0..=u16::MAX)
                    .map(|v| srgb_eotf(f32::from(v) / 65535.0))
                    .collect()
            });
            lookup(&decoded.into_rgb16(), [SRGB.as_slice(); 3])
        }
        _ => {
            static SRGB: LazyLock<[f32; 256]> =
                LazyLock::new(|| std::array::from_fn(|v| srgb_eotf(v as f32 / 255.0)));
            let table = &*SRGB;
            decoded
                .into_rgb8()
                .par_chunks_exact(3)
                .with_min_len(4096)
                .map(|p| [0, 1, 2].map(|c| table[usize::from(p[c])]))
                .collect()
        }
    };
    LinearImage::new(width, height, pixels).expect("one pixel per decoded pixel")
}

/// The sRGB transfer curve, encoded value to linear light (IEC 61966-2-1).
fn srgb_eotf(encoded: f32) -> f32 {
    if encoded <= 0.040_45 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

/// The other way, for light in 0..=1; what lies outside is brought to its nearest end.
fn srgb_oetf(linear: f32) -> f32 {
    let linear = linear.clamp(0.0, 1.0);
    if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests;
