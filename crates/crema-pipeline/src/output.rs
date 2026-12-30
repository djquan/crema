use std::cell::Cell;
use std::sync::{Arc, LazyLock};

use crema_core::{BaseLook, LinearImage, Referred};
use rayon::prelude::*;

use crate::color::encode;
use crate::lut::SqrtLut;
use crate::{Window, look};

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
static DISPLAY: LazyLock<Arc<SqrtLut<1>>> =
    LazyLock::new(|| Arc::new(SqrtLut::bake(1.0, |x| [encode(x)])));

/// A render worker usually draws many frames of one RAW. Keep only its last curve,
/// since a DNG can have a different baseline exposure for every photo.
fn transfer(referred: Referred) -> Arc<SqrtLut<1>> {
    let Referred::Scene(look) = referred else {
        return Arc::clone(&DISPLAY);
    };
    thread_local! {
        static LAST: Cell<Option<(BaseLook, Arc<SqrtLut<1>>)>> = const { Cell::new(None) };
    }
    LAST.with(|last| {
        let table = match last.take() {
            Some((previous, table)) if previous == look => table,
            _ => Arc::new(look::transfer(&look, encode)),
        };
        last.set(Some((look, Arc::clone(&table))));
        table
    })
}

/// Encoded values from here up round to 255 in 8 bits.
const WHITE: f32 = 254.5 / 255.0;

pub struct Encoded<T> {
    pub samples: Vec<T>,
    pub histogram: Histogram,
    pub clipped: ClipMask,
}

/// Encodes to `C` samples per pixel. `paint` fills any alpha channel and gets each
/// encoded pixel and whether it clipped, after the histogram counted it.
fn finish<T: Copy + Default + Send + Sync, const C: usize>(
    image: &LinearImage,
    window: Window,
    quantize: impl Fn(f32) -> T + Sync,
    bin: impl Fn(T) -> usize + Sync,
    paint: impl Fn(&mut [T; C], bool) + Sync,
) -> Encoded<T> {
    let (w, h) = (window.width as usize, window.height as usize);
    let stride = image.width as usize;
    let left = window.x as usize;
    let start = window.y as usize * stride;
    let words_per_row = w.div_ceil(64);
    let mut samples = vec![T::default(); w * h * C];
    let mut bits = vec![0u64; words_per_row * h];
    let transfer = transfer(image.referred);
    // Partial histograms are boxed: rayon nests stolen jobs on a worker's stack, and 3 KB
    // values in every frame overflowed the 2 MB worker stack in unoptimized builds.
    let histogram = if w == 0 || h == 0 {
        Histogram::empty()
    } else {
        samples
            .par_chunks_mut(w * C)
            .zip(bits.par_chunks_mut(words_per_row))
            .zip(image.pixels[start..start + h * stride].par_chunks(stride))
            .with_min_len(crate::min_rows_per_job(w))
            .fold(
                || Box::new(Histogram::empty()),
                |mut hist, ((out, mask), row)| {
                    let row = &row[left..left + w];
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
            .reduce_with(|mut a, b| {
                a.add(&b);
                a
            })
            .map_or_else(Histogram::empty, |total| *total)
    };
    Encoded {
        samples,
        histogram,
        clipped: ClipMask {
            width: window.width,
            height: window.height,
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

pub fn rgba8(image: &LinearImage, window: Window, mark_clipping: bool) -> Encoded<u8> {
    let paint = |o: &mut [u8; 4], clipped: bool| {
        o[3] = u8::MAX;
        if mark_clipping {
            mark(o, clipped);
        }
    };
    finish::<u8, 4>(
        image,
        window,
        |v| (v * 255.0 + 0.5) as u8,
        usize::from,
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
        Window::whole(image.width, image.height),
        quantize16,
        |q| ((u32::from(q) * 255 + 32767) / 65535) as usize,
        |_, _| {},
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(v: f32) -> f32 {
        DISPLAY.sample(v)[0]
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
    fn switching_cameras_and_display_images_keeps_each_photos_own_curve() {
        let raw = BaseLook::default();
        let darker = raw.plus_exposure(-1.2);
        let values = [0.001, 0.18, 0.75];
        let mut image = LinearImage::new(1, 1, vec![values]).unwrap();
        for look in [
            Some(raw),
            Some(raw),
            Some(darker),
            None,
            Some(darker),
            Some(raw),
        ] {
            image.referred = look.map_or(Referred::Display, Referred::Scene);
            let expected = values.map(|v| {
                let x = f64::from(v);
                let linear = look.map_or(x, |l| look::apply(&l, x));
                encode(linear)
            });
            let out = rgba8(&image, Window::whole(1, 1), false);
            let samples = pixels16(&image);
            assert_eq!(out.samples[3], 255);
            for (i, x) in expected.into_iter().enumerate() {
                let byte = (x * 255.0).round() as u8;
                assert_eq!(out.samples[i], byte);
                assert_eq!(out.histogram.channels[i][usize::from(byte)], 1);
                assert!((f64::from(samples[i]) - x * 65535.0).abs() <= 1.0);
            }
        }
    }

    #[test]
    fn a_scene_referred_image_is_encoded_through_its_look() {
        let look = BaseLook::new(1.0, 1.3, 1.1, 1.0).unwrap();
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
        let plain = rgba8(&img, Window::whole(img.width, img.height), false);
        let marked = rgba8(&img, Window::whole(img.width, img.height), true);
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
        let out = rgba8(&img, Window::whole(img.width, img.height), true);
        assert!(out.samples.is_empty());
        assert_eq!(out.clipped.count(), 0);
        assert_eq!(out.histogram, Histogram::empty());
    }
}
