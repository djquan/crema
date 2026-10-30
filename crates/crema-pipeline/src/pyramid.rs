use crema_core::LinearImage;

use crate::resample::resize;

/// The decoded image plus proxies at 1/2, 1/4, and 1/8 scale, largest first. The decoded
/// image may itself be a shrunk copy of a picture too big to hold whole; `size` is the
/// picture's own.
#[derive(Clone, Debug)]
pub struct Pyramid {
    levels: Vec<LinearImage>,
    size: (u32, u32),
}

impl Pyramid {
    pub const LEVELS: usize = 4;

    pub fn build(full: LinearImage) -> Pyramid {
        let size = (full.width, full.height);
        Pyramid::shrunk(full, size)
    }

    /// The pyramid of `top`, a shrunk copy of a picture `size` big.
    pub fn shrunk(top: LinearImage, size: (u32, u32)) -> Pyramid {
        let mut levels = vec![top];
        for _ in 1..Self::LEVELS {
            let prev = levels.last().expect("starts with the full image");
            let half = |n: u32| n.div_ceil(2);
            let next = resize(prev, half(prev.width), half(prev.height));
            levels.push(next);
        }
        Pyramid { levels, size }
    }

    /// The largest level held.
    pub fn top(&self) -> &LinearImage {
        &self.levels[0]
    }

    /// The picture's size, which the top level falls short of when the picture was shrunk.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The top level holds fewer pixels than the picture.
    pub fn is_shrunk(&self) -> bool {
        (self.top().width, self.top().height) != self.size
    }

    /// Level `i` is downscaled by `2^i`.
    pub fn levels(&self) -> &[LinearImage] {
        &self.levels
    }

    /// The smallest level at least `width` by `height`, or the full image when none is.
    /// Sizes are in the source's orientation, before any edit geometry.
    pub fn covering(&self, width: u32, height: u32) -> &LinearImage {
        self.levels
            .iter()
            .rev()
            .find(|l| l.width >= width && l.height >= height)
            .unwrap_or(self.top())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: u32, h: u32, v: f32) -> LinearImage {
        LinearImage::new(w, h, vec![[v; 3]; (w * h) as usize]).unwrap()
    }

    #[test]
    fn levels_halve_rounding_up() {
        let p = Pyramid::build(flat(1001, 64, 0.5));
        let sizes: Vec<(u32, u32)> = p.levels().iter().map(|l| (l.width, l.height)).collect();
        assert_eq!(sizes, [(1001, 64), (501, 32), (251, 16), (126, 8)]);
        assert!(
            p.levels()
                .iter()
                .all(|l| l.pixels.iter().all(|px| (px[0] - 0.5).abs() < 1e-6))
        );
    }

    #[test]
    fn tiny_images_bottom_out_at_one_pixel() {
        let p = Pyramid::build(flat(3, 1, 1.0));
        let sizes: Vec<(u32, u32)> = p.levels().iter().map(|l| (l.width, l.height)).collect();
        assert_eq!(sizes, [(3, 1), (2, 1), (1, 1), (1, 1)]);
    }

    #[test]
    fn covering_picks_the_smallest_sufficient_level() {
        let p = Pyramid::build(flat(800, 600, 0.0));
        assert_eq!(p.covering(100, 75).width, 100);
        assert_eq!(p.covering(101, 75).width, 200);
        assert_eq!(p.covering(200, 151).width, 400);
        assert_eq!(p.covering(400, 300).width, 400);
        assert_eq!(p.covering(401, 1).width, 800);
        assert_eq!(p.covering(5000, 5000).width, 800);
        assert_eq!(p.covering(0, 0).width, 100);
    }
}
