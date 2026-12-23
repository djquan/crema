use image::{Rgb, RgbImage};

/// A turn, a scale, and a move, from the points of a small picture to those of a large one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Similarity {
    /// The scale times the cosine and the sine of the turn.
    a: f32,
    b: f32,
    dx: f32,
    dy: f32,
}

impl Similarity {
    /// The one that takes `from` closest to `to` by least squares. `None` when the points of
    /// either are all in one place.
    pub fn between(from: &[[f32; 2]], to: &[[f32; 2]]) -> Option<Similarity> {
        let n = from.len().min(to.len()) as f32;
        let mean = |points: &[[f32; 2]]| {
            let sum = points
                .iter()
                .fold([0.0, 0.0], |s, p| [s[0] + p[0], s[1] + p[1]]);
            [sum[0] / n, sum[1] / n]
        };
        let (f, t) = (mean(from), mean(to));
        let (mut dot, mut cross, mut spread) = (0.0, 0.0, 0.0);
        for (p, q) in from.iter().zip(to) {
            let (px, py) = (p[0] - f[0], p[1] - f[1]);
            let (qx, qy) = (q[0] - t[0], q[1] - t[1]);
            dot += px * qx + py * qy;
            cross += px * qy - py * qx;
            spread += px * px + py * py;
        }
        let (a, b) = (dot / spread, cross / spread);
        let scale = a.hypot(b);
        (scale.is_finite() && scale > 0.0).then_some(Similarity {
            a,
            b,
            dx: t[0] - a * f[0] + b * f[1],
            dy: t[1] - b * f[0] - a * f[1],
        })
    }

    /// One that only scales and moves, taking a square of `side` onto `size` from `corner`.
    pub fn onto(side: f32, corner: [f32; 2], size: f32) -> Similarity {
        Similarity {
            a: size / side,
            b: 0.0,
            dx: corner[0],
            dy: corner[1],
        }
    }

    fn apply(self, x: f32, y: f32) -> [f32; 2] {
        [
            self.a * x - self.b * y + self.dx,
            self.b * x + self.a * y + self.dy,
        ]
    }

    /// The square of `side` pixels this takes onto part of `picture`, black outside it. Each
    /// pixel averages all of the picture it covers, so a large face shrinks without speckle.
    pub fn cut(self, picture: &RgbImage, side: u32) -> RgbImage {
        let steps = (self.a.hypot(self.b).ceil() as u32).clamp(1, 64);
        let share = 1.0 / steps as f32;
        RgbImage::from_fn(side, side, |x, y| {
            let mut sum = [0.0f32; 3];
            for j in 0..steps {
                for i in 0..steps {
                    let at = self.apply(
                        x as f32 + (i as f32 + 0.5) * share,
                        y as f32 + (j as f32 + 0.5) * share,
                    );
                    let value = sample(picture, at[0] - 0.5, at[1] - 0.5);
                    for (sum, value) in sum.iter_mut().zip(value) {
                        *sum += value;
                    }
                }
            }
            Rgb(sum.map(|v| (v * share * share).round() as u8))
        })
    }
}

/// `picture` between its pixel centers, by the four around the point.
fn sample(picture: &RgbImage, x: f32, y: f32) -> [f32; 3] {
    let (left, top) = (x.floor(), y.floor());
    let (fx, fy) = (x - left, y - top);
    let mut out = [0.0; 3];
    for (dx, wx) in [(0.0, 1.0 - fx), (1.0, fx)] {
        for (dy, wy) in [(0.0, 1.0 - fy), (1.0, fy)] {
            let (px, py) = (left + dx, top + dy);
            if px < 0.0 || py < 0.0 {
                continue;
            }
            if let Some(pixel) = picture.get_pixel_checked(px as u32, py as u32) {
                for (out, &value) in out.iter_mut().zip(&pixel.0) {
                    *out += wx * wy * f32::from(value);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turned_and_scaled_set_of_points_is_found_again() {
        let from = [[10.0, 10.0], [40.0, 12.0], [25.0, 30.0], [15.0, 50.0]];
        let (turn, scale) = (0.6f32, 3.5f32);
        let to = from.map(|[x, y]: [f32; 2]| {
            [
                scale * (turn.cos() * x - turn.sin() * y) + 7.0,
                scale * (turn.sin() * x + turn.cos() * y) - 4.0,
            ]
        });
        let found = Similarity::between(&from, &to).unwrap();
        for (p, q) in from.iter().zip(&to) {
            let at = found.apply(p[0], p[1]);
            assert!((at[0] - q[0]).abs() < 1e-3 && (at[1] - q[1]).abs() < 1e-3);
        }
    }

    #[test]
    fn points_in_one_place_have_no_transform() {
        let spread = [[0.0, 0.0], [1.0, 0.0]];
        let same = [[5.0, 5.0]; 2];
        assert!(Similarity::between(&same, &spread).is_none());
        assert!(Similarity::between(&spread, &same).is_none());
    }

    #[test]
    fn a_cut_at_full_size_copies_the_pixels() {
        let picture = RgbImage::from_fn(20, 20, |x, y| Rgb([x as u8 * 10, y as u8 * 10, 7]));
        let cut = Similarity::onto(8.0, [5.0, 6.0], 8.0).cut(&picture, 8);
        for (x, y, pixel) in cut.enumerate_pixels() {
            assert_eq!(pixel, picture.get_pixel(x + 5, y + 6));
        }
    }

    #[test]
    fn a_shrunk_checkerboard_turns_grey_instead_of_speckled() {
        let picture = RgbImage::from_fn(80, 80, |x, y| Rgb([((x + y) % 2 * 255) as u8; 3]));
        let cut = Similarity::onto(10.0, [0.0, 0.0], 80.0).cut(&picture, 10);
        for (x, y, pixel) in cut.enumerate_pixels() {
            if (1..9).contains(&x) && (1..9).contains(&y) {
                assert!(
                    (i32::from(pixel.0[0]) - 127).abs() <= 1,
                    "{x} {y} {pixel:?}"
                );
            }
        }
    }

    #[test]
    fn a_cut_past_the_edge_is_black_there() {
        let picture = RgbImage::from_pixel(10, 10, Rgb([200; 3]));
        let cut = Similarity::onto(10.0, [-5.0, 0.0], 10.0).cut(&picture, 10);
        assert_eq!(cut.get_pixel(2, 5).0, [0; 3]);
        assert_eq!(cut.get_pixel(7, 5).0, [200; 3]);
    }
}
