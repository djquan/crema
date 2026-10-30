/// How to turn the stored pixels upright, as EXIF tag 0x0112 encodes it. `Rotate90` (EXIF 6)
/// means the stored image is shown turned 90 degrees clockwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Orientation {
    #[default]
    Normal,
    FlipHorizontal,
    Rotate180,
    FlipVertical,
    Transpose,
    Rotate90,
    Transverse,
    Rotate270,
}

impl Orientation {
    /// Unknown and out-of-range values read as `Normal`, the EXIF default.
    pub fn from_exif(value: u32) -> Orientation {
        match value {
            2 => Orientation::FlipHorizontal,
            3 => Orientation::Rotate180,
            4 => Orientation::FlipVertical,
            5 => Orientation::Transpose,
            6 => Orientation::Rotate90,
            7 => Orientation::Transverse,
            8 => Orientation::Rotate270,
            _ => Orientation::Normal,
        }
    }

    /// Showing the picture upright swaps its width and height.
    pub fn transposes(self) -> bool {
        matches!(
            self,
            Orientation::Transpose
                | Orientation::Rotate90
                | Orientation::Transverse
                | Orientation::Rotate270
        )
    }

    /// The stored pixel that shows at `(x, y)` of the upright picture, for a picture stored
    /// `width` by `height`.
    #[inline]
    pub fn stored_at(self, x: usize, y: usize, width: usize, height: usize) -> (usize, usize) {
        let (w, h) = (width, height);
        match self {
            Orientation::Normal => (x, y),
            Orientation::FlipHorizontal => (w - 1 - x, y),
            Orientation::Rotate180 => (w - 1 - x, h - 1 - y),
            Orientation::FlipVertical => (x, h - 1 - y),
            Orientation::Transpose => (y, x),
            Orientation::Rotate90 => (y, h - 1 - x),
            Orientation::Transverse => (w - 1 - y, h - 1 - x),
            Orientation::Rotate270 => (w - 1 - y, x),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_maps_every_exif_value() {
        let all: Vec<Orientation> = (1..=8).map(Orientation::from_exif).collect();
        assert_eq!(
            all,
            vec![
                Orientation::Normal,
                Orientation::FlipHorizontal,
                Orientation::Rotate180,
                Orientation::FlipVertical,
                Orientation::Transpose,
                Orientation::Rotate90,
                Orientation::Transverse,
                Orientation::Rotate270,
            ]
        );
        assert_eq!(Orientation::from_exif(0), Orientation::Normal);
        assert_eq!(Orientation::from_exif(9), Orientation::Normal);
    }
}
