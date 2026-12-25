use image::RgbImage;

/// A box by its top left corner and size, in pixels or in fractions of a picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    /// A nonempty box inside the upright picture, in fractions of its size.
    pub fn is_fraction(self) -> bool {
        let axis = |start: f32, length: f32| {
            start >= 0.0 && start + length > start && start + length <= 1.0
        };
        axis(self.x, self.width) && axis(self.y, self.height)
    }

    pub fn area(self) -> f32 {
        self.width.max(0.0) * self.height.max(0.0)
    }

    /// The area both cover over the area either covers: 1 for the same box, 0 for apart.
    pub fn overlap(self, other: Rect) -> f32 {
        let width = (self.x + self.width).min(other.x + other.width) - self.x.max(other.x);
        let height = (self.y + self.height).min(other.y + other.height) - self.y.max(other.y);
        if width <= 0.0 || height <= 0.0 {
            return 0.0;
        }
        let both = width * height;
        both / (self.area() + other.area() - both)
    }

    pub(crate) fn scaled(self, x: f32, y: f32) -> Rect {
        Rect {
            x: self.x * x,
            y: self.y * y,
            width: self.width * x,
            height: self.height * y,
        }
    }

    /// A pixel box as fractions of `picture`, cut to its edges.
    pub(crate) fn fraction_of(self, picture: &RgbImage) -> Rect {
        let r = self.scaled(1.0 / picture.width() as f32, 1.0 / picture.height() as f32);
        let (x, y) = (r.x.clamp(0.0, 1.0), r.y.clamp(0.0, 1.0));
        Rect {
            x,
            y,
            width: (r.x + r.width).clamp(x, 1.0) - x,
            height: (r.y + r.height).clamp(y, 1.0) - y,
        }
    }
}

/// Keeps the best scoring of boxes that overlap by more than `limit`, best first.
pub(crate) fn keep_best<T>(
    mut found: Vec<T>,
    limit: f32,
    key: impl Fn(&T) -> (Rect, f32),
) -> Vec<T> {
    found.sort_by(|a, b| key(b).1.total_cmp(&key(a).1));
    let mut kept: Vec<T> = Vec::new();
    for item in found {
        if kept.iter().all(|k| key(k).0.overlap(key(&item).0) <= limit) {
            kept.push(item);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn overlap_is_the_shared_part_of_both_boxes() {
        let a = rect(0.0, 0.0, 2.0, 2.0);
        assert_eq!(a.overlap(a), 1.0);
        assert!((a.overlap(rect(1.0, 0.0, 2.0, 2.0)) - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(a.overlap(rect(2.0, 0.0, 2.0, 2.0)), 0.0);
        assert_eq!(a.overlap(rect(5.0, 5.0, 1.0, 1.0)), 0.0);
        assert_eq!(rect(1.0, 1.0, 0.0, 0.0).overlap(a), 0.0);
    }

    #[test]
    fn one_face_found_twice_is_kept_once_at_its_best_score() {
        let found = vec![
            (rect(0.0, 0.0, 10.0, 10.0), 0.7),
            (rect(1.0, 1.0, 10.0, 10.0), 0.9),
            (rect(50.0, 0.0, 10.0, 10.0), 0.6),
        ];
        let kept = keep_best(found, 0.3, |&f| f);
        assert_eq!(kept.iter().map(|k| k.1).collect::<Vec<_>>(), [0.9, 0.6]);
    }

    #[test]
    fn a_box_past_the_edge_is_cut_to_the_picture() {
        let picture = RgbImage::new(100, 50);
        let cut = rect(-10.0, 40.0, 30.0, 30.0).fraction_of(&picture);
        assert!(cut.x == 0.0 && (cut.y - 0.8).abs() < 1e-6);
        assert!((cut.width - 0.2).abs() < 1e-6 && (cut.height - 0.2).abs() < 1e-6);
        let gone = rect(200.0, 200.0, 5.0, 5.0).fraction_of(&picture);
        assert_eq!(gone.area(), 0.0);
    }
}
