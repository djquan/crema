/// Scene-referred linear RGB with Rec.709 primaries, row-major, one `[r, g, b]` per pixel.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 3]>,
}

impl LinearImage {
    /// `None` unless `pixels.len() == width * height`.
    pub fn new(width: u32, height: u32, pixels: Vec<[f32; 3]>) -> Option<LinearImage> {
        let expected = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
        (pixels.len() == expected).then_some(LinearImage {
            width,
            height,
            pixels,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_matching_length() {
        let img = LinearImage::new(3, 2, vec![[0.5; 3]; 6]).expect("6 pixels for 3x2");
        assert_eq!((img.width, img.height, img.pixels.len()), (3, 2, 6));
        assert!(LinearImage::new(0, 0, Vec::new()).is_some());
    }

    #[test]
    fn rejects_length_mismatch() {
        assert_eq!(LinearImage::new(3, 2, vec![[0.0; 3]; 5]), None);
        assert_eq!(LinearImage::new(3, 2, vec![[0.0; 3]; 7]), None);
        assert_eq!(LinearImage::new(0, 5, vec![[0.0; 3]; 1]), None);
    }
}
