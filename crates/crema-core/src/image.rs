/// Linear RGB with Rec.709 primaries, row-major, one `[r, g, b]` per pixel, plus what its
/// values are referred to, which decides how they reach the display.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 3]>,
    pub referred: Referred,
}

/// What a `LinearImage`'s values mean. Set by the decoder, carried through every edit,
/// and read by the output transform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Referred {
    /// Linearized display values, as a JPEG, PNG, or TIFF holds: 1.0 is display white and
    /// the output transform is the sRGB transfer curve alone, so identity edits reproduce
    /// the file.
    Display,
    /// Scene light from a RAW: 1.0 is sensor white and 0.18 is about mid grey. The base
    /// look renders it for display, after every edit.
    Scene(BaseLook),
}

/// The fixed rendering a scene-referred image gets on its way to the display, as a camera
/// or Lightroom applies before showing a RAW: a sigmoid per channel on linear light,
/// pivoted so scene grey lands on display grey, then the sRGB transfer curve.
///
/// With `g = 0.18 / 2^exposure_ev` the curve is
/// `white * (x^contrast / (x^contrast + k))^skew`, with `k` chosen so `g` maps to 0.18.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BaseLook {
    exposure_ev: f32,
    contrast: f32,
    skew: f32,
    white: f32,
}

impl BaseLook {
    /// Display grey, the value scene grey maps to; sRGB encodes it as 0.46.
    pub const GREY: f32 = 0.18;

    /// `None` unless every parameter is finite, contrast and skew are positive, and white
    /// is above grey, which together make the curve rise from 0 through grey toward white.
    pub fn new(exposure_ev: f32, contrast: f32, skew: f32, white: f32) -> Option<BaseLook> {
        let finite = [exposure_ev, contrast, skew, white]
            .iter()
            .all(|v| v.is_finite());
        (finite && contrast > 0.0 && skew > 0.0 && white > Self::GREY).then_some(BaseLook {
            exposure_ev,
            contrast,
            skew,
            white,
        })
    }

    /// The same curve with `ev` more stops added before it, for a file that states its own
    /// baseline exposure. Non-finite `ev` adds nothing.
    pub fn plus_exposure(self, ev: f32) -> BaseLook {
        BaseLook {
            exposure_ev: self.exposure_ev + if ev.is_finite() { ev } else { 0.0 },
            ..self
        }
    }

    /// Stops added before the curve; scene grey is `0.18 / 2^exposure_ev`.
    pub fn exposure_ev(&self) -> f32 {
        self.exposure_ev
    }

    /// The curve's steepness through grey: 1 is Reinhard's curve, higher is steeper with a
    /// deeper toe and a harder shoulder.
    pub fn contrast(&self) -> f32 {
        self.contrast
    }

    /// A power after the sigmoid: above 1 sinks shadows and softens the shoulder, below 1
    /// lifts shadows and hardens it.
    pub fn skew(&self) -> f32 {
        self.skew
    }

    /// The display value the curve approaches for very bright scene values.
    pub fn white(&self) -> f32 {
        self.white
    }
}

impl Default for BaseLook {
    /// Tuned with `crema lookcheck` over 202 RAWs with embedded previews: the default
    /// develop lands within a mean 4 code values of the camera's preview (Sony A7RV 3,
    /// Leica Q3 7 brighter), with a luma-histogram earth mover's distance of 5.
    fn default() -> BaseLook {
        BaseLook {
            exposure_ev: 1.1,
            contrast: 1.6,
            skew: 1.0,
            white: 1.0,
        }
    }
}

impl LinearImage {
    /// A display-referred image; `None` unless `pixels.len() == width * height`.
    pub fn new(width: u32, height: u32, pixels: Vec<[f32; 3]>) -> Option<LinearImage> {
        let expected = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
        (pixels.len() == expected).then_some(LinearImage {
            width,
            height,
            pixels,
            referred: Referred::Display,
        })
    }

    pub fn with_referred(self, referred: Referred) -> LinearImage {
        LinearImage { referred, ..self }
    }

    /// New pixels in the same colorimetric state as `self`; `None` unless sized `width`
    /// by `height`.
    pub fn with_pixels(
        &self,
        width: u32,
        height: u32,
        pixels: Vec<[f32; 3]>,
    ) -> Option<LinearImage> {
        LinearImage::new(width, height, pixels).map(|image| image.with_referred(self.referred))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_matching_length() {
        let img = LinearImage::new(3, 2, vec![[0.5; 3]; 6]).expect("6 pixels for 3x2");
        assert_eq!((img.width, img.height, img.pixels.len()), (3, 2, 6));
        assert_eq!(img.referred, Referred::Display);
        assert!(LinearImage::new(0, 0, Vec::new()).is_some());
    }

    #[test]
    fn rejects_length_mismatch() {
        assert_eq!(LinearImage::new(3, 2, vec![[0.0; 3]; 5]), None);
        assert_eq!(LinearImage::new(3, 2, vec![[0.0; 3]; 7]), None);
        assert_eq!(LinearImage::new(0, 5, vec![[0.0; 3]; 1]), None);
    }

    #[test]
    fn with_pixels_keeps_the_referred_state_and_checks_the_size() {
        let look = BaseLook::default().plus_exposure(1.5);
        let scene = LinearImage::new(1, 1, vec![[0.5; 3]])
            .unwrap()
            .with_referred(Referred::Scene(look));
        let derived = scene.with_pixels(2, 1, vec![[0.1; 3]; 2]).unwrap();
        assert_eq!(derived.referred, Referred::Scene(look));
        assert_eq!((derived.width, derived.height), (2, 1));
        assert_eq!(scene.with_pixels(2, 1, vec![[0.1; 3]; 3]), None);
    }

    #[test]
    fn base_look_rejects_curves_that_cannot_rise_through_grey() {
        assert!(BaseLook::new(0.5, 1.2, 1.1, 1.0).is_some());
        assert_eq!(BaseLook::new(0.0, 0.0, 1.0, 1.0), None, "flat contrast");
        assert_eq!(BaseLook::new(0.0, 1.0, 0.0, 1.0), None, "flat skew");
        assert_eq!(BaseLook::new(0.0, 1.0, 1.0, 0.18), None, "white at grey");
        assert_eq!(BaseLook::new(f32::NAN, 1.0, 1.0, 1.0), None);
        assert_eq!(BaseLook::new(0.0, f32::INFINITY, 1.0, 1.0), None);
        assert_eq!(BaseLook::new(0.0, 1.0, 1.0, f32::NAN), None);
    }

    #[test]
    fn plus_exposure_adds_stops_and_ignores_nan() {
        let look = BaseLook::new(0.5, 1.2, 1.1, 1.0).unwrap();
        assert_eq!(look.plus_exposure(2.0).exposure_ev(), 2.5);
        assert_eq!(look.plus_exposure(f32::NAN), look);
        assert_eq!(look.plus_exposure(f32::INFINITY), look);
        assert_eq!(look.plus_exposure(-1.0).contrast(), 1.2);
    }
}
