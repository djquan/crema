use std::borrow::Cow;
use std::sync::OnceLock;

use crema_core::{LinearImage, Referred};
use rayon::prelude::*;

use crate::color::encode;
use crate::look;
use crate::lut::SqrtLut;

/// Counts of display-encoded 8-bit values per channel, over the rendered pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Histogram {
    pub channels: [[u32; 256]; 3],
}

impl Histogram {
    fn empty() -> Histogram {
        Histogram {
            channels: [[0; 256]; 3],
        }
    }

    fn add(&mut self, other: &Histogram) {
        for (a, b) in self.channels.iter_mut().zip(&other.channels) {
            a.iter_mut().zip(b).for_each(|(x, y)| *x += y);
        }
    }
}

/// One bit per pixel, set where any channel comes out white, 255 of 255, on output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipMask {
    width: u32,
    height: u32,
    words_per_row: usize,
    bits: Vec<u64>,
}

impl ClipMask {
    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Panics when `(x, y)` is outside the mask.
    pub fn is_clipped(&self, x: u32, y: u32) -> bool {
        assert!(
            x < self.width && y < self.height,
            "({x}, {y}) outside {}x{}",
            self.width,
            self.height
        );
        let word = self.bits[y as usize * self.words_per_row + x as usize / 64];
        word >> (x % 64) & 1 == 1
    }

    pub fn count(&self) -> usize {
        self.bits.iter().map(|w| w.count_ones() as usize).sum()
    }
}

/// The sRGB-encoded value in 0 to 1 of a display-referred value. Negative and NaN input
/// give 0, and anything at or above 1 gives 1.
fn display_lut() -> &'static SqrtLut<1> {
    static LUT: OnceLock<SqrtLut<1>> = OnceLock::new();
    LUT.get_or_init(|| SqrtLut::bake(1.0, |x| [encode(x)]))
}

/// The output transform the image's referred state calls for, as a table over its values.
fn transfer(referred: Referred) -> Cow<'static, SqrtLut<1>> {
    match referred {
        Referred::Display => Cow::Borrowed(display_lut()),
        Referred::Scene(look) => Cow::Owned(look::transfer(&look, encode)),
    }
}

/// Encoded values from here up round to 255 in 8 bits.
const WHITE: f32 = 254.5 / 255.0;

pub struct Encoded<T> {
    pub samples: Vec<T>,
    pub histogram: Histogram,
    pub clipped: ClipMask,
}

/// Encodes to `C` samples per pixel: RGB, then `alpha` when `C` is 4. `paint` gets each
/// encoded pixel and whether it clipped, after the histogram counted it.
fn finish<T: Copy + Send + Sync, const C: usize>(
    image: &LinearImage,
    quantize: impl Fn(f32) -> T + Sync,
    bin: impl Fn(T) -> usize + Sync,
    alpha: T,
    paint: impl Fn(&mut [T; C], bool) + Sync,
) -> Encoded<T> {
    let (w, h) = (image.width as usize, image.height as usize);
    let words_per_row = w.div_ceil(64);
    let mut samples = vec![alpha; w * h * C];
    let mut bits = vec![0u64; words_per_row * h];
    let transfer = transfer(image.referred);
    // Partial histograms are boxed: rayon nests stolen jobs on a worker's stack, and 3 KB
    // values in every frame overflowed the 2 MB worker stack in unoptimized builds.
    let histogram = if w == 0 || h == 0 {
        Histogram::empty()
    } else {
        let total = samples
            .par_chunks_mut(w * C)
            .zip(bits.par_chunks_mut(words_per_row))
            .zip(image.pixels.par_chunks(w))
            .fold(
                || Box::new(Histogram::empty()),
                |mut hist, ((out, mask), row)| {
                    for (x, (o, p)) in out.as_chunks_mut::<C>().0.iter_mut().zip(row).enumerate() {
                        let encoded = p.map(|v| transfer.sample(v)[0]);
                        for c in 0..3 {
                            let q = quantize(encoded[c]);
                            o[c] = q;
                            hist.channels[c][bin(q)] += 1;
                        }
                        let clipped = encoded.iter().any(|v| *v >= WHITE);
                        mask[x / 64] |= u64::from(clipped) << (x % 64);
                        paint(o, clipped);
                    }
                    hist
                },
            )
            .reduce(
                || Box::new(Histogram::empty()),
                |mut a, b| {
                    a.add(&b);
                    a
                },
            );
        *total
    };
    Encoded {
        samples,
        histogram,
        clipped: ClipMask {
            width: image.width,
            height: image.height,
            words_per_row,
            bits,
        },
    }
}

/// Warning colors painted over the picture when `mark_clipping` is on: red where a
/// channel clips to white, blue where all three encode to black.
const CLIP_HIGH: [u8; 3] = [255, 40, 40];
const CLIP_LOW: [u8; 3] = [40, 110, 255];
const CLIP_ALPHA: u32 = 200;

fn mark(o: &mut [u8; 4], clipped: bool) {
    let color = if clipped {
        CLIP_HIGH
    } else if o[..3] == [0, 0, 0] {
        CLIP_LOW
    } else {
        return;
    };
    for (v, c) in o.iter_mut().zip(color) {
        *v = ((u32::from(c) * CLIP_ALPHA + u32::from(*v) * (255 - CLIP_ALPHA) + 127) / 255) as u8;
    }
}

pub fn rgba8(image: &LinearImage, mark_clipping: bool) -> Encoded<u8> {
    let paint = |o: &mut [u8; 4], clipped: bool| {
        if mark_clipping {
            mark(o, clipped);
        }
    };
    finish::<u8, 4>(
        image,
        |v| (v * 255.0 + 0.5) as u8,
        usize::from,
        u8::MAX,
        paint,
    )
}

fn quantize16(v: f32) -> u16 {
    (v * 65535.0 + 0.5) as u16
}

pub fn pixels16(image: &LinearImage) -> Vec<u16> {
    let transfer = transfer(image.referred);
    let mut samples = vec![0; image.pixels.len() * 3];
    samples
        .par_chunks_exact_mut(3)
        .zip(&image.pixels)
        .for_each(|(out, pixel)| {
            out.copy_from_slice(&pixel.map(|v| quantize16(transfer.sample(v)[0])));
        });
    samples
}

pub fn rgb16(image: &LinearImage) -> Encoded<u16> {
    finish::<u16, 3>(
        image,
        quantize16,
        |q| ((u32::from(q) * 255 + 32767) / 65535) as usize,
        0,
        |_, _| {},
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(v: f32) -> f32 {
        display_lut().sample(v)[0]
    }

    #[test]
    fn display_lut_matches_exact_transfer() {
        for i in 0..=200_000 {
            let x = i as f32 / 200_000.0;
            let exact = encode(f64::from(x));
            assert!(
                (f64::from(display(x)) - exact).abs() < 0.2 / 65535.0,
                "x = {x}"
            );
        }
        assert_eq!(display(-1.0), 0.0);
        assert_eq!(display(f32::NAN), 0.0);
        assert_eq!(display(1.0), 1.0);
        assert_eq!(display(7.0), 1.0);
    }

    #[test]
    fn a_scene_referred_image_is_encoded_through_its_look() {
        let look = crema_core::BaseLook::new(1.0, 1.3, 1.1, 1.0).unwrap();
        let values = [0.0, 0.01, 0.09, 0.18, 0.5, 1.0, 3.0];
        let img = LinearImage::new(values.len() as u32, 1, values.map(|v| [v; 3]).to_vec())
            .unwrap()
            .with_referred(Referred::Scene(look));
        let out = rgb16(&img);
        for (i, v) in values.iter().enumerate() {
            let exact = encode(look::apply(&look, f64::from(*v)));
            let got = f64::from(out.samples[i * 3]) / 65535.0;
            assert!(
                (got - exact).abs() <= 1.0 / 65535.0,
                "{v}: {got} vs {exact}"
            );
        }
        assert_eq!(out.samples[0], 0);
        assert_eq!(
            out.clipped.count(),
            0,
            "the look holds every one below white"
        );
    }

    #[test]
    fn sixteen_bit_bins_agree_with_eight_bit_rounding() {
        for v in 0..=255u32 {
            let q16 = (v * 65535 / 255) as u16;
            assert_eq!((u32::from(q16) * 255 + 32767) / 65535, v);
        }
    }

    #[test]
    fn clipping_marks_paint_blown_and_crushed_pixels_and_leave_the_histogram_alone() {
        let img = LinearImage::new(3, 1, vec![[0.0; 3], [0.2, 0.3, 0.4], [1.0, 0.5, 0.5]]).unwrap();
        let plain = rgba8(&img, false);
        let marked = rgba8(&img, true);
        assert_eq!(marked.histogram, plain.histogram);
        assert_eq!(marked.clipped, plain.clipped);
        assert_eq!(
            marked.samples[4..8],
            plain.samples[4..8],
            "an unclipped pixel is untouched"
        );
        assert_eq!(
            marked.samples[..4],
            [31, 86, 200, 255],
            "crushed shadows go blue"
        );
        let want: Vec<u8> = (0..3)
            .map(|c| {
                ((u32::from(CLIP_HIGH[c]) * 200 + u32::from(plain.samples[8 + c]) * 55 + 127) / 255)
                    as u8
            })
            .collect();
        assert_eq!(marked.samples[8..11], want[..], "blown highlights go red");
        assert_eq!(marked.samples[11], 255, "alpha stays opaque");
    }

    #[test]
    fn empty_image_encodes_to_nothing() {
        let img = LinearImage::new(0, 4, Vec::new()).unwrap();
        let out = rgba8(&img, true);
        assert!(out.samples.is_empty());
        assert_eq!(out.clipped.count(), 0);
        assert_eq!(out.histogram, Histogram::empty());
    }
}
