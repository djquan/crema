use std::sync::OnceLock;

use crema_core::{EditParams, LinearImage};

use crate::resample::resize;
use crate::{OutputSpec, frame_size, on_viewer};

/// The decoded image plus proxies at 1/2, 1/4, and 1/8 scale, largest first. The decoded
/// image may itself be a shrunk copy of a picture too big to hold whole; `size` is the
/// picture's own.
#[derive(Clone, Debug)]
pub struct Pyramid {
    levels: Vec<LinearImage>,
    draft: OnceLock<LinearImage>,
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
        Pyramid {
            levels,
            draft: OnceLock::new(),
            size,
        }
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

    /// A smaller source for a moving preview when even the last regular level
    /// has twice the pixels needed along both axes. Keep it out of full renders,
    /// white balance sampling and spot selection.
    pub fn draft_proxy(&self, edits: &EditParams, frame: (u32, u32)) -> Option<&LinearImage> {
        let last = self.levels.last()?;
        let (w, h) = (last.width.div_ceil(2), last.height.div_ceil(2));
        let (width, height) = frame_size(w, h, edits, OutputSpec::Full);
        if width < frame.0 || height < frame.1 || (w, h) == (last.width, last.height) {
            return None;
        }
        Some(self.draft.get_or_init(|| on_viewer(|| resize(last, w, h))))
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
    fn a_draft_is_built_once_only_if_the_turned_picture_covers_the_frame() {
        let p = Pyramid::build(flat(1601, 800, 0.5));
        let mut edits = EditParams::default();
        edits.geometry.enabled = true;
        edits.geometry.params.rotation = crema_core::Rotation::Deg90;
        assert!(p.draft_proxy(&edits, (51, 100)).is_none());
        assert!(p.draft_proxy(&edits, (50, 102)).is_none());
        assert!(p.draft.get().is_none());
        let draft = p.draft_proxy(&edits, (50, 101)).unwrap();
        assert_eq!((draft.width, draft.height), (101, 50));
        assert!(std::ptr::eq(
            draft,
            p.draft_proxy(&edits, (40, 65)).unwrap()
        ));
        assert_eq!(p.covering(50, 40).width, 201);
        edits.geometry.params.straighten_deg = 20.0;
        assert!(p.draft_proxy(&edits, (50, 101)).is_none());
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
