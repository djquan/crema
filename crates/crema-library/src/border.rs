//! A solid border added around an export, outside the image.

use std::fmt;

use crema_io::Rgb16Image;

/// A border's width in tenths of a percent of the image's long edge, from 0.5% to 10%.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct BorderWidth(u16);

impl BorderWidth {
    pub const MIN: BorderWidth = BorderWidth(5);
    pub const MAX: BorderWidth = BorderWidth(100);

    pub fn new(permille: u16) -> Option<BorderWidth> {
        (Self::MIN.0..=Self::MAX.0)
            .contains(&permille)
            .then_some(BorderWidth(permille))
    }

    /// A percent to a tenth, written as whole digits and at most one decimal: `2`, `2.5`.
    pub fn parse_percent(text: &str) -> Option<BorderWidth> {
        let (whole, tenth) = match text.trim().split_once('.') {
            Some((whole, tenth)) => (whole, tenth),
            None => (text.trim(), "0"),
        };
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(whole) || !digits(tenth) || tenth.len() != 1 || whole.len() > 3 {
            return None;
        }
        let permille = whole.parse::<u16>().ok()? * 10 + tenth.parse::<u16>().ok()?;
        BorderWidth::new(permille)
    }

    pub fn permille(self) -> u16 {
        self.0
    }

    /// The border's thickness on an image whose long edge is `long_edge` pixels: rounded
    /// half up, and never less than one pixel.
    pub fn pixels(self, long_edge: u32) -> u32 {
        let pixels = (u64::from(long_edge) * u64::from(self.0) + 500) / 1000;
        u32::try_from(pixels).unwrap_or(u32::MAX).max(1)
    }
}

impl fmt::Display for BorderWidth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}%", self.0 / 10, self.0 % 10)
    }
}

impl TryFrom<u16> for BorderWidth {
    type Error = String;

    fn try_from(permille: u16) -> Result<BorderWidth, String> {
        BorderWidth::new(permille).ok_or_else(|| {
            format!("a border width is 5 to 100 tenths of a percent, not {permille}")
        })
    }
}

impl From<BorderWidth> for u16 {
    fn from(width: BorderWidth) -> u16 {
        width.0
    }
}

/// An sRGB color, eight bits a channel, written `#rrggbb`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Srgb8(pub [u8; 3]);

impl Srgb8 {
    pub const BLACK: Srgb8 = Srgb8([0, 0, 0]);
    pub const WHITE: Srgb8 = Srgb8([255, 255, 255]);
    pub const GRAY: Srgb8 = Srgb8([128, 128, 128]);

    /// `rrggbb`, with or without a leading `#`, in either case.
    pub fn parse(text: &str) -> Option<Srgb8> {
        let hex = text.trim();
        let hex = hex.strip_prefix('#').unwrap_or(hex);
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Srgb8([channel(0)?, channel(2)?, channel(4)?]))
    }

    /// The same color at sixteen bits, which narrows back to exactly these eight.
    pub fn to_rgb16(self) -> [u16; 3] {
        self.0.map(|v| u16::from(v) * 257)
    }
}

impl fmt::Display for Srgb8 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

impl TryFrom<String> for Srgb8 {
    type Error = String;

    fn try_from(text: String) -> Result<Srgb8, String> {
        Srgb8::parse(&text).ok_or_else(|| format!("a color is #rrggbb, not {text:?}"))
    }
}

impl From<Srgb8> for String {
    fn from(color: Srgb8) -> String {
        color.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Border {
    pub width: BorderWidth,
    pub color: Srgb8,
}

impl Default for Border {
    fn default() -> Border {
        Border {
            width: BorderWidth(20),
            color: Srgb8::WHITE,
        }
    }
}

impl Border {
    pub(crate) fn dimensions(self, width: u32, height: u32) -> Option<(u32, u32)> {
        let extra = self.width.pixels(width.max(height)).checked_mul(2)?;
        Some((width.checked_add(extra)?, height.checked_add(extra)?))
    }
}

/// `image` framed by `border` on all four sides, so each dimension grows by twice the
/// border's thickness. The thickness is a share of `image`'s own long edge.
/// Returns `None` when the frame exceeds the export memory budget.
pub fn add_border(image: Rgb16Image, border: Border) -> Option<Rgb16Image> {
    let width = image.width() as usize;
    let (w, h) = border.dimensions(image.width(), image.height())?;
    let samples = (w as usize).checked_mul(h as usize)?.checked_mul(3)?;
    if samples.checked_mul(2)? > crate::export::MAX_OUTPUT_BYTES {
        return None;
    }
    let thickness = (w as usize - width) / 2;
    let full_row = border.color.to_rgb16().repeat(w as usize);
    let side = &full_row[..thickness * 3];
    let mut framed = image.into_samples();
    framed.try_reserve_exact(samples - framed.len()).ok()?;
    framed.resize(samples, 0);

    // Each row moves right and down. Moving the last row first keeps unread rows intact.
    for y in (0..h as usize).rev() {
        let start = y * full_row.len();
        let end = start + full_row.len();
        if y < thickness || y >= h as usize - thickness {
            framed[start..end].copy_from_slice(&full_row);
        } else {
            let src = (y - thickness) * width * 3;
            framed.copy_within(src..src + width * 3, start + side.len());
            framed[start..start + side.len()].copy_from_slice(side);
            framed[end - side.len()..end].copy_from_slice(side);
        }
    }
    Rgb16Image::new(w, h, framed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `width` x `height` image whose every sample is distinct and nonzero, so a shifted,
    /// dropped, or overwritten pixel shows up.
    fn numbered(width: u32, height: u32) -> Rgb16Image {
        let samples = (1..=width * height * 3).map(|i| i as u16).collect();
        Rgb16Image::new(width, height, samples).unwrap()
    }

    fn pixel(image: &Rgb16Image, x: u32, y: u32) -> [u16; 3] {
        let at = ((y * image.width() + x) * 3) as usize;
        image.samples()[at..at + 3].try_into().unwrap()
    }

    fn width(permille: u16) -> BorderWidth {
        BorderWidth::new(permille).unwrap()
    }

    #[test]
    fn the_border_grows_each_dimension_by_twice_its_thickness() {
        for (w, h, permille, thickness) in [
            (200, 100, 50, 10),
            (100, 200, 50, 10),
            (1000, 10, 5, 5),
            (1000, 1000, 100, 100),
            (333, 20, 15, 5),
            (150, 150, 5, 1),
            (50, 30, 5, 1),
            (1, 1, 100, 1),
        ] {
            let border = Border {
                width: width(permille),
                color: Srgb8::GRAY,
            };
            assert_eq!(
                border.width.pixels(w.max(h)),
                thickness,
                "{w}x{h} at {permille}"
            );
            let out = add_border(numbered(w, h), border).unwrap();
            assert_eq!(
                (out.width(), out.height()),
                (w + 2 * thickness, h + 2 * thickness),
                "{w}x{h} at {permille}"
            );
        }
    }

    #[test]
    fn the_edges_are_the_color_and_the_inside_is_the_image_untouched() {
        for (w, h, permille) in [
            (40, 25, 100),
            (1, 1, 5),
            (1, 300, 100),
            (299, 1, 100),
            (33, 127, 5),
            (193, 112, 15),
        ] {
            check_pixels(w, h, permille);
        }
    }

    fn check_pixels(w: u32, h: u32, permille: u16) {
        let image = numbered(w, h);
        let color = Srgb8([18, 52, 86]);
        let out = add_border(
            image.clone(),
            Border {
                width: width(permille),
                color,
            },
        )
        .unwrap();
        let t = width(permille).pixels(w.max(h));
        assert_eq!((out.width(), out.height()), (w + 2 * t, h + 2 * t));
        let fill = [18 * 257, 52 * 257, 86 * 257];
        for y in 0..out.height() {
            for x in 0..out.width() {
                let inside = (t..t + w).contains(&x) && (t..t + h).contains(&y);
                let expected = if inside {
                    pixel(&image, x - t, y - t)
                } else {
                    fill
                };
                assert_eq!(pixel(&out, x, y), expected, "({x}, {y})");
            }
        }
    }

    #[test]
    fn framing_a_thin_strip_cannot_exceed_the_export_budget() {
        let border = Border {
            width: BorderWidth::MAX,
            color: Srgb8::WHITE,
        };
        for (w, h) in [(50_000, 1), (1, 50_000)] {
            let strip = Rgb16Image::new(w, h, vec![0; 150_000]).unwrap();
            assert!(add_border(strip, border).is_none());
        }
    }

    #[test]
    fn widths_run_from_half_a_percent_to_ten() {
        assert_eq!(BorderWidth::new(4), None);
        assert_eq!(BorderWidth::new(5), Some(BorderWidth::MIN));
        assert_eq!(BorderWidth::new(100), Some(BorderWidth::MAX));
        assert_eq!(BorderWidth::new(101), None);
        for (text, permille) in [
            ("0.5", 5),
            ("2", 20),
            (" 7.3 ", 73),
            ("10", 100),
            ("10.0", 100),
        ] {
            assert_eq!(
                BorderWidth::parse_percent(text),
                Some(width(permille)),
                "{text}"
            );
        }
        for bad in [
            "",
            "0.4",
            "10.1",
            "2.55",
            "-1",
            "wide",
            "NaN",
            "inf",
            "1e9",
            "1e1",
            ".5",
            "2.",
            "+2",
            "9.99999999999",
            "2.50",
            "0x5",
            "2 .5",
            "２",
        ] {
            assert_eq!(BorderWidth::parse_percent(bad), None, "{bad:?}");
        }
        assert_eq!(width(5).to_string(), "0.5%");
        assert_eq!(width(20).to_string(), "2.0%");
        assert_eq!(width(100).to_string(), "10.0%");
    }

    #[test]
    fn colors_parse_from_hex_and_widen_exactly() {
        assert_eq!(Srgb8::parse("#1a2B3c"), Some(Srgb8([0x1a, 0x2b, 0x3c])));
        assert_eq!(Srgb8::parse(" ffffff "), Some(Srgb8::WHITE));
        for bad in [
            "", "#", "#fff", "#12345", "#1234567", "#gg0000", "##000000", "+10000",
        ] {
            assert_eq!(Srgb8::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Srgb8([0x1a, 0x2b, 0x3c]).to_string(), "#1a2b3c");
        assert_eq!(Srgb8::GRAY.to_rgb16(), [32896; 3]);
        assert_eq!(Srgb8::WHITE.to_rgb16(), [65535; 3]);
    }

    #[test]
    fn a_border_round_trips_through_toml_and_rejects_bad_values() {
        let border = Border {
            width: width(35),
            color: Srgb8([1, 2, 255]),
        };
        let text = toml::to_string(&border).unwrap();
        assert_eq!(text, "width = 35\ncolor = \"#0102ff\"\n");
        assert_eq!(toml::from_str::<Border>(&text).unwrap(), border);
        assert_eq!(
            toml::from_str::<Border>("width = 35").unwrap(),
            Border {
                width: width(35),
                ..Border::default()
            },
            "a missing field takes its default"
        );
        for bad in [
            "width = 4\ncolor = \"#000000\"",
            "width = 101\ncolor = \"#000000\"",
            "width = 20\ncolor = \"black\"",
        ] {
            assert!(toml::from_str::<Border>(bad).is_err(), "{bad}");
        }
    }
}
