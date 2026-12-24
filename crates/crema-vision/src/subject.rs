//! Cutting out what a picture is of, with BiRefNet.
//!
//! The model's last two blocks each look at the picture through four deformable
//! convolutions, which read it at places the model shifts. The file spells these out as steps
//! that take gigabytes. Here the reading is done directly instead, between runs of the parts of
//! the model around it:
//!
//! ```text
//!   picture --> model up to a block --> features, shifts, weights
//!                                                 |
//!                                       `Reading::points`, a strip at a time
//!                                                 |
//!               model from there on <-- the model's own convolution
//! ```

use std::sync::Arc;

use image::RgbImage;
use image::imageops::{FilterType, resize};
use rayon::prelude::*;
use rten::{Model, ThreadPool};
use rten_tensor::NdTensor;
use rten_tensor::prelude::*;

use crate::VisionError;
use crate::net::{Named, Net, planes};

const NAME: &str = "subject";
/// The model takes pictures of this size only.
pub(crate) const SIDE: u32 = 1024;
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const DEVIATION: [f32; 3] = [0.229, 0.224, 0.225];

/// The channels a deformable convolution reads.
const READ: usize = 64;
/// The deformable convolutions of a block, each with the side of its kernel.
const LAYERS: [(&str, usize); 4] = [
    ("aspp1", 1),
    ("aspp_deforms.0", 1),
    ("aspp_deforms.1", 3),
    ("aspp_deforms.2", 7),
];
/// How many rows of points are read at a time.
const STRIP: usize = 64;

pub(crate) struct Finder {
    net: Net,
    input: String,
    output: String,
}

impl Finder {
    pub fn load(bytes: Vec<u8>) -> Result<Finder, VisionError> {
        Ok(Finder {
            net: Net::new(NAME, Model::load(bytes))?,
            input: "input_image".into(),
            output: "output_image".into(),
        })
    }

    /// How much each place of `picture` belongs to its subject, 0 to 1, as the rows of a map
    /// `SIDE` by `SIDE`.
    pub fn find(
        &self,
        picture: &RgbImage,
        pool: &Arc<ThreadPool>,
    ) -> Result<Vec<f32>, VisionError> {
        let mut known = vec![(self.input.clone(), shown(picture))];
        let lateral = "/decoder/lateral_block2/conv/Conv_output_0";
        self.pass(2, &[lateral], &mut known, pool)?;
        self.pass(1, &[], &mut known, pool)?;
        // Taken on its own so that all of the above is let go of before the largest step.
        let last = ["/decoder/decoder_block1/conv_out/Conv_output_0".to_string()];
        let made = self.net.between(&known, &last, pool)?;
        known.truncate(1);
        known.extend(last.into_iter().zip(made));
        let map = self
            .net
            .between(&known, std::slice::from_ref(&self.output), pool)?;
        Ok(map[0].iter().map(|v| sigmoid(*v)).collect())
    }

    /// Adds to `known` what the model needs to go on after the deformable convolutions of
    /// `block`, and the values named in `also`.
    fn pass(
        &self,
        block: usize,
        also: &[&str],
        known: &mut Vec<Named>,
        pool: &Arc<ThreadPool>,
    ) -> Result<(), VisionError> {
        let block = format!("/decoder/decoder_block{block}");
        let mut wanted = vec![format!("{block}/relu_in/Relu_output_0")];
        for (layer, _) in LAYERS {
            let conv = format!("{block}/dec_att/{layer}/atrous_conv");
            wanted.push(format!("{conv}/offset_conv/Conv_output_0"));
            wanted.push(format!("{conv}/Mul_output_0"));
        }
        wanted.extend(also.iter().map(|name| (*name).to_string()));
        let mut found = self.net.between(known, &wanted, pool)?;
        let carried = found.split_off(1 + 2 * LAYERS.len());
        for ((layer, kernel), maps) in LAYERS.into_iter().zip(found[1..].chunks(2)) {
            let reading = Reading::new(&found[0], kernel, &maps[0], &maps[1]);
            let read = format!("{block}/dec_att/{layer}/atrous_conv/Reshape_20_output_0");
            let summed = format!("{block}/dec_att/{layer}/bn/BatchNormalization_output_0");
            let points = pool.run(|| reading.points());
            let mut made =
                self.net
                    .between(&[(read, points)], std::slice::from_ref(&summed), pool)?;
            known.push((summed, made.swap_remove(0)));
        }
        known.push((wanted.swap_remove(0), found.swap_remove(0)));
        known.extend(also.iter().map(|name| (*name).to_string()).zip(carried));
        Ok(())
    }
}

/// `picture` as the model takes it.
fn shown(picture: &RgbImage) -> NdTensor<f32, 4> {
    let small = resize(picture, SIDE, SIDE, FilterType::Triangle);
    planes(&small, [0, 1, 2], |channel, value| {
        (value / 255.0 - MEAN[channel]) / DEVIATION[channel]
    })
}

fn sigmoid(v: f32) -> f32 {
    1.0 / (1.0 + (-v).exp())
}

/// What a deformable convolution reads: at every place, `kernel` by `kernel` points near it,
/// each shifted and weighted.
struct Reading {
    /// The features with a border of zeros, all channels of a place together.
    from: Vec<[f32; READ]>,
    border: usize,
    width: usize,
    height: usize,
    kernel: usize,
    /// For each point of the kernel, a map of how far down it is shifted, and one of how far
    /// to the right.
    shifts: Vec<f32>,
    /// For each point of the kernel, a map of its weight.
    weights: Vec<f32>,
}

impl Reading {
    fn new(
        features: &NdTensor<f32, 4>,
        kernel: usize,
        shifts: &NdTensor<f32, 4>,
        weights: &NdTensor<f32, 4>,
    ) -> Reading {
        let [_, _, height, width] = features.shape();
        let border = (kernel / 2).max(1);
        let wide = width + 2 * border;
        let mut from = vec![[0.0; READ]; wide * (height + 2 * border)];
        for y in 0..height {
            for x in 0..width {
                from[(y + border) * wide + x + border] =
                    std::array::from_fn(|channel| features[[0, channel, y, x]]);
            }
        }
        Reading {
            from,
            border,
            width,
            height,
            kernel,
            shifts: shifts.to_vec(),
            weights: weights.to_vec(),
        }
    }

    /// The channels at a point of the bordered features, between places mixed from the four
    /// around it. Beyond the border its nearest place counts.
    fn at(&self, y: f32, x: f32) -> [f32; READ] {
        let (wide, high) = (self.width + 2 * self.border, self.height + 2 * self.border);
        let (top, left) = (y.floor(), x.floor());
        let (down, right) = (y - top, x - left);
        let place = |v: f32, n: usize| (v.max(0.0) as usize).min(n - 1);
        let (y0, y1) = (place(top, high), place(top + 1.0, high));
        let (x0, x1) = (place(left, wide), place(left + 1.0, wide));
        let around = [
            (y0, x0, (1.0 - down) * (1.0 - right)),
            (y0, x1, (1.0 - down) * right),
            (y1, x0, down * (1.0 - right)),
            (y1, x1, down * right),
        ];
        let mut mixed = [0.0; READ];
        for (y, x, share) in around {
            for (sum, value) in mixed.iter_mut().zip(&self.from[y * wide + x]) {
                *sum += share * value;
            }
        }
        mixed
    }

    /// Everything read. Each place becomes a square of `kernel` by `kernel`, which the model
    /// then sums up with a plain convolution.
    fn points(&self) -> NdTensor<f32, 4> {
        let (kernel, area) = (self.kernel, self.width * self.height);
        let (wide, high) = (self.width * kernel, self.height * kernel);
        // From a place of the output to the first point of its kernel in the bordered features.
        let first = self.border - kernel / 2;
        let mut planes = vec![0.0; READ * wide * high];
        let mut strip = vec![[0.0; READ]; STRIP * wide];
        for top in (0..high).step_by(STRIP) {
            let strip = &mut strip[..STRIP.min(high - top) * wide];
            strip
                .par_chunks_mut(wide)
                .enumerate()
                .for_each(|(line, out)| {
                    let (row, down) = ((top + line) / kernel, (top + line) % kernel);
                    for (at, out) in out.iter_mut().enumerate() {
                        let (column, across) = (at / kernel, at % kernel);
                        let place = row * self.width + column;
                        let point = down * kernel + across;
                        let y = (row + down + first) as f32 + self.shifts[2 * point * area + place];
                        let x = (column + across + first) as f32
                            + self.shifts[(2 * point + 1) * area + place];
                        let weight = self.weights[point * area + place];
                        *out = self.at(y, x).map(|v| v * weight);
                    }
                });
            let strip = &*strip;
            let parts = planes.par_chunks_mut(wide * high).enumerate();
            parts.for_each(|(channel, plane)| {
                for (out, place) in plane[top * wide..].iter_mut().zip(strip) {
                    *out = place[channel];
                }
            });
        }
        NdTensor::from_data([1, READ, high, wide], planes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 7;
    const HEIGHT: usize = 5;

    /// Features whose value tells where they are: ten times the row, plus the column, and a
    /// hundredth for each channel.
    fn features() -> NdTensor<f32, 4> {
        NdTensor::from_fn([1, READ, HEIGHT, WIDTH], |[_, channel, y, x]| {
            (10 * y + x) as f32 + channel as f32 / 100.0
        })
    }

    /// What is read of `features` with every point shifted by the same amount and weighted by
    /// `weight` of its place in the kernel.
    fn read(kernel: usize, shift: [f32; 2], weight: impl Fn(usize) -> f32) -> NdTensor<f32, 4> {
        let points = kernel * kernel;
        let shifts = NdTensor::from_fn([1, 2 * points, HEIGHT, WIDTH], |[_, i, _, _]| shift[i % 2]);
        let weights = NdTensor::from_fn([1, points, HEIGHT, WIDTH], |[_, i, _, _]| weight(i));
        Reading::new(&features(), kernel, &shifts, &weights).points()
    }

    /// The value of a feature, 0 outside the picture.
    fn value(channel: usize, y: isize, x: isize) -> f32 {
        let inside = (0..HEIGHT as isize).contains(&y) && (0..WIDTH as isize).contains(&x);
        if inside {
            (10 * y + x) as f32 + channel as f32 / 100.0
        } else {
            0.0
        }
    }

    #[test]
    fn unshifted_points_are_the_places_around_each_place_with_zeros_outside() {
        for kernel in [1, 3, 7] {
            let read = read(kernel, [0.0, 0.0], |point| 1.0 + point as f32);
            assert_eq!(read.shape(), [1, READ, HEIGHT * kernel, WIDTH * kernel]);
            for channel in [0, 1, READ - 1] {
                for y in 0..HEIGHT * kernel {
                    for x in 0..WIDTH * kernel {
                        let near = |at: usize| (at / kernel + at % kernel) as isize;
                        let half = (kernel / 2) as isize;
                        let weight = 1.0 + ((y % kernel) * kernel + x % kernel) as f32;
                        let expected = value(channel, near(y) - half, near(x) - half) * weight;
                        let found = read[[0, channel, y, x]];
                        assert!(
                            (found - expected).abs() < 1e-3,
                            "kernel {kernel}, channel {channel}, row {y}, column {x}: {found}, \
                             not {expected}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_shift_goes_down_first_and_mixes_the_four_places_around_a_point() {
        let read = read(1, [1.25, 0.5], |_| 1.0);
        assert!((read[[0, 0, 1, 2]] - (10.0 * 2.25 + 2.5)).abs() < 1e-4);
        assert!((read[[0, 5, 0, 0]] - (12.5 + 0.5 + 0.05)).abs() < 1e-4);
        let last = 0.75 * 0.5 * value(0, 4, 6);
        let read = self::read(1, [0.25, 0.5], |_| 1.0);
        assert!(
            (read[[0, 0, 4, 6]] - last).abs() < 1e-4,
            "past the last place the features fade to 0"
        );
    }

    #[test]
    fn each_place_and_point_has_a_shift_and_a_weight_of_its_own() {
        // Whole steps, so that what is read is one place of the picture.
        let step = |i: usize, y: usize, x: usize| ((i * 2 + y * 3 + x) % 5) as f32 - 2.0;
        let scale = |point: usize, y: usize, x: usize| (1 + point + 10 * y + 100 * x) as f32;
        for kernel in [1, 3, 7] {
            let points = kernel * kernel;
            let shifts =
                NdTensor::from_fn([1, 2 * points, HEIGHT, WIDTH], |[_, i, y, x]| step(i, y, x));
            let weights =
                NdTensor::from_fn([1, points, HEIGHT, WIDTH], |[_, i, y, x]| scale(i, y, x));
            let read = Reading::new(&features(), kernel, &shifts, &weights).points();
            let half = (kernel / 2) as f32;
            for (y, x, point) in (0..HEIGHT)
                .flat_map(|y| (0..WIDTH).map(move |x| (y, x)))
                .flat_map(|(y, x)| (0..points).map(move |point| (y, x, point)))
            {
                let (down, across) = (point / kernel, point % kernel);
                let from_y = (y + down) as f32 - half + step(2 * point, y, x);
                let from_x = (x + across) as f32 - half + step(2 * point + 1, y, x);
                let expected = value(3, from_y as isize, from_x as isize) * scale(point, y, x);
                let found = read[[0, 3, y * kernel + down, x * kernel + across]];
                assert!(
                    (found - expected).abs() < 1e-2 * expected.abs().max(1.0),
                    "kernel {kernel}, place {y} {x}, point {point}: {found}, not {expected}"
                );
            }
        }
    }

    #[test]
    fn a_shift_far_outside_reads_nothing_and_stays_in_bounds() {
        for shift in [-1e9, -40.0, 40.0, 1e9, f32::NAN] {
            for kernel in [1, 3, 7] {
                let read = read(kernel, [shift, shift], |_| 1.0);
                assert!(read.iter().all(|v| *v == 0.0 || v.is_nan()), "{shift}");
            }
        }
    }

    #[test]
    fn a_file_that_is_no_model_is_refused() {
        assert!(matches!(
            Finder::load(b"not a model".to_vec()),
            Err(VisionError::Load { model: NAME, .. })
        ));
    }

    /// Run it with `CREMA_SUBJECT_MODEL=<file> cargo test --release -p crema-vision subject --
    /// --ignored` after a change here or of `rten`.
    #[test]
    #[ignore = "needs the model and 8 GB of memory"]
    fn reading_directly_gives_the_answer_of_the_model_as_published() {
        let file = std::env::var_os("CREMA_SUBJECT_MODEL").expect("the path of the model");
        let finder = Finder::load(std::fs::read(file).unwrap()).unwrap();
        let pool = Arc::new(ThreadPool::with_num_threads(8));
        // A ball on a table, lit from the upper left.
        let picture = RgbImage::from_fn(900, 600, |x, y| {
            let (dx, dy) = ((x as f32 - 420.0) / 170.0, (y as f32 - 330.0) / 170.0);
            let far = dx.hypot(dy);
            let ball = (1.2 - (dx + 0.4).hypot(dy + 0.4)).clamp(0.15, 1.0);
            image::Rgb(if far < 1.0 {
                [
                    (230.0 * ball) as u8,
                    (90.0 * ball) as u8,
                    (40.0 * ball) as u8,
                ]
            } else if y > 400 {
                [120, 100, 80]
            } else {
                [170, 180, 190]
            })
        });
        let map = finder.find(&picture, &pool).unwrap();
        let input = [(finder.input.clone(), shown(&picture))];
        let whole = finder
            .net
            .between(&input, std::slice::from_ref(&finder.output), &pool)
            .unwrap();
        let apart = whole[0]
            .iter()
            .zip(&map)
            .map(|(whole, part)| (sigmoid(*whole) - part).abs())
            .fold(0.0, f32::max);
        assert!(apart < 1e-4, "{apart}");
        let side = SIDE as usize;
        let at = |x: usize, y: usize| map[y * side / 600 * side + x * side / 900];
        assert!(at(420, 330) > 0.9, "the ball is the subject");
        assert!(at(60, 60) < 0.1 && at(850, 560) < 0.1, "the rest is not");
    }
}
