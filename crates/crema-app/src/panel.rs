//! The edit panel as data: its sections in order, and every slider as a `Knob` that knows
//! its range, its step, how it reads and writes `EditParams`, and how it prints.

use crema_core::{EditParams, Mask, MaskShape, Masks};
use crema_pipeline::BAND_CENTERS;

/// The module `$section` edits, borrowed as `$borrow` and bound to `$m` for `$body`.
macro_rules! section_module {
    ($section:expr, $e:expr, $m:ident => $body:expr, $($borrow:tt)+) => {
        match $section {
            Section::Crop => {
                let $m = $($borrow)+ $e.geometry;
                $body
            }
            Section::Lens => {
                let $m = $($borrow)+ $e.lens;
                $body
            }
            Section::WhiteBalance => {
                let $m = $($borrow)+ $e.white_balance;
                $body
            }
            Section::Tone => {
                let $m = $($borrow)+ $e.tone;
                $body
            }
            Section::Enhance => {
                let $m = $($borrow)+ $e.enhance;
                $body
            }
            Section::Noise => {
                let $m = $($borrow)+ $e.noise;
                $body
            }
            Section::Detail => {
                let $m = $($borrow)+ $e.detail;
                $body
            }
            Section::Levels => {
                let $m = $($borrow)+ $e.levels;
                $body
            }
            Section::Curves => {
                let $m = $($borrow)+ $e.curves;
                $body
            }
            Section::Hsl => {
                let $m = $($borrow)+ $e.hsl;
                $body
            }
            Section::BlackWhite => {
                let $m = $($borrow)+ $e.black_white;
                $body
            }
            Section::SplitToning => {
                let $m = $($borrow)+ $e.split_toning;
                $body
            }
            Section::Vignette => {
                let $m = $($borrow)+ $e.vignette;
                $body
            }
            Section::Spots => {
                let $m = $($borrow)+ $e.spots;
                $body
            }
            Section::Masks => {
                let $m = $($borrow)+ $e.masks;
                $body
            }
        }
    };
}

/// One accordion section, in the order `EditParams::enabled` lists the modules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Crop,
    Lens,
    WhiteBalance,
    Tone,
    Enhance,
    Noise,
    Spots,
    Detail,
    Levels,
    Curves,
    Hsl,
    BlackWhite,
    SplitToning,
    Vignette,
    Masks,
}

impl Section {
    pub const ALL: [Section; 15] = [
        Section::Crop,
        Section::Lens,
        Section::WhiteBalance,
        Section::Tone,
        Section::Enhance,
        Section::Noise,
        Section::Spots,
        Section::Detail,
        Section::Levels,
        Section::Curves,
        Section::Hsl,
        Section::BlackWhite,
        Section::SplitToning,
        Section::Vignette,
        Section::Masks,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn title(self) -> &'static str {
        match self {
            Section::Crop => "Crop & Rotate",
            Section::Lens => "Lens Correction",
            Section::WhiteBalance => "White Balance",
            Section::Tone => "Tone",
            Section::Enhance => "Enhance",
            Section::Noise => "Noise Reduction",
            Section::Spots => "Spot Removal",
            Section::Detail => "Detail",
            Section::Levels => "Levels",
            Section::Curves => "Curves",
            Section::Hsl => "HSL",
            Section::BlackWhite => "Black & White",
            Section::SplitToning => "Split Toning",
            Section::Vignette => "Vignette",
            Section::Masks => "Masks",
        }
    }

    /// How scripts name it.
    pub fn name(self) -> &'static str {
        match self {
            Section::Crop => "crop",
            Section::Lens => "lens",
            Section::WhiteBalance => "wb",
            Section::Tone => "tone",
            Section::Enhance => "enhance",
            Section::Noise => "noise",
            Section::Spots => "spots",
            Section::Detail => "detail",
            Section::Levels => "levels",
            Section::Curves => "curves",
            Section::Hsl => "hsl",
            Section::BlackWhite => "bw",
            Section::SplitToning => "split",
            Section::Vignette => "vignette",
            Section::Masks => "masks",
        }
    }

    pub fn parse(name: &str) -> Option<Section> {
        Section::ALL.into_iter().find(|s| s.name() == name)
    }

    pub fn enabled(self, e: &EditParams) -> bool {
        section_module!(self, e, m => m.enabled, &)
    }

    /// Puts `from`'s module for this section, settings and checkbox, into `to`.
    pub fn copy(self, from: &EditParams, to: &mut EditParams) {
        match self {
            Section::Crop => to.geometry = from.geometry.clone(),
            Section::Lens => to.lens = from.lens,
            Section::WhiteBalance => to.white_balance = from.white_balance.clone(),
            Section::Tone => to.tone = from.tone.clone(),
            Section::Enhance => to.enhance = from.enhance.clone(),
            Section::Noise => to.noise = from.noise.clone(),
            Section::Spots => to.spots = from.spots.clone(),
            Section::Detail => to.detail = from.detail.clone(),
            Section::Levels => to.levels = from.levels.clone(),
            Section::Curves => to.curves = from.curves.clone(),
            Section::Hsl => to.hsl = from.hsl.clone(),
            Section::BlackWhite => to.black_white = from.black_white.clone(),
            Section::SplitToning => to.split_toning = from.split_toning.clone(),
            Section::Vignette => to.vignette = from.vignette.clone(),
            Section::Masks => to.masks = from.masks.clone(),
        }
    }

    pub fn set_enabled(self, e: &mut EditParams, on: bool) {
        section_module!(self, e, m => m.enabled = on, &mut);
    }

    /// Back to the module's defaults: unchecked, but the lens, which is checked.
    pub fn reset(self, e: &mut EditParams) {
        section_module!(self, e, m => *m = Default::default(), &mut);
    }

    /// The sliders the section shows. HSL shows the selected band's four.
    pub fn knobs(self, hsl_band: u8) -> Vec<Knob> {
        use Knob::*;
        match self {
            Section::Crop => vec![Straighten],
            Section::Lens => Vec::new(),
            Section::WhiteBalance => vec![Temperature, Tint],
            Section::Tone => vec![Exposure, Highlights, Shadows, Midtones, Recovery],
            Section::Enhance => vec![Deepen, Lighten, Contrast, Saturation, Vibrancy],
            Section::Noise => vec![Grain, ColorSpeckle],
            Section::Detail => vec![Clarity, Sharpen],
            Section::Levels => vec![Black, White, Gamma],
            Section::Spots | Section::Curves | Section::Masks => Vec::new(),
            Section::Hsl => HslPart::ALL
                .iter()
                .map(|&part| Hsl(hsl_band, part))
                .collect(),
            Section::BlackWhite => (0..8).map(Mix).collect(),
            Section::SplitToning => vec![
                HighlightHue,
                HighlightSaturation,
                ShadowHue,
                ShadowSaturation,
                Balance,
            ],
            Section::Vignette => vec![Amount, Midpoint, Roundness, Feather],
        }
    }
}

/// A hue band, centered on its `crema_pipeline::BAND_CENTERS` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Band {
    /// How scripts name it.
    pub name: &'static str,
    pub label: &'static str,
}

/// The bands in the order `Hsl::bands`, `BlackWhite::mix`, and `BAND_CENTERS` use.
pub const BANDS: [Band; 8] = {
    const fn band(name: &'static str, label: &'static str) -> Band {
        Band { name, label }
    }
    [
        band("red", "Red"),
        band("orange", "Orange"),
        band("yellow", "Yellow"),
        band("green", "Green"),
        band("aqua", "Aqua"),
        band("blue", "Blue"),
        band("purple", "Purple"),
        band("magenta", "Magenta"),
    ]
};

/// The band whose center is nearest `hue_deg`.
pub fn nearest_band(hue_deg: f32) -> u8 {
    let distance = |center: f64| {
        let d = (f64::from(hue_deg) - center).rem_euclid(360.0);
        d.min(360.0 - d)
    };
    (0..8u8)
        .min_by(|&a, &b| {
            distance(BAND_CENTERS[a as usize]).total_cmp(&distance(BAND_CENTERS[b as usize]))
        })
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HslPart {
    Hue,
    Saturation,
    Luminance,
    Range,
}

impl HslPart {
    pub const ALL: [HslPart; 4] = [
        HslPart::Hue,
        HslPart::Saturation,
        HslPart::Luminance,
        HslPart::Range,
    ];
}

/// A mask's slider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MaskPart {
    Exposure,
    Highlights,
    Shadows,
    Midtones,
    Contrast,
    Saturation,
    Vibrancy,
    Temperature,
    Tint,
    /// The softness of a radial mask's edge; no other shape has it.
    Feather,
}

/// The field of `$mask` a part moves, borrowed as `$borrow`, or `None` when its shape has
/// none.
macro_rules! mask_field {
    ($part:expr, $mask:expr, $($borrow:tt)+) => {
        Some(match $part {
            MaskPart::Exposure => $($borrow)+ $mask.tone.exposure_ev,
            MaskPart::Highlights => $($borrow)+ $mask.tone.highlights,
            MaskPart::Shadows => $($borrow)+ $mask.tone.shadows,
            MaskPart::Midtones => $($borrow)+ $mask.tone.midtones,
            MaskPart::Contrast => $($borrow)+ $mask.enhance.contrast,
            MaskPart::Saturation => $($borrow)+ $mask.enhance.saturation,
            MaskPart::Vibrancy => $($borrow)+ $mask.enhance.vibrancy,
            MaskPart::Temperature => $($borrow)+ $mask.white_balance.temperature_k,
            MaskPart::Tint => $($borrow)+ $mask.white_balance.tint,
            MaskPart::Feather => match $($borrow)+ $mask.shape {
                MaskShape::Radial(radial) => $($borrow)+ radial.feather,
                _ => return None,
            },
        })
    };
}

impl MaskPart {
    pub const ALL: [MaskPart; 10] = [
        MaskPart::Exposure,
        MaskPart::Highlights,
        MaskPart::Shadows,
        MaskPart::Midtones,
        MaskPart::Contrast,
        MaskPart::Saturation,
        MaskPart::Vibrancy,
        MaskPart::Temperature,
        MaskPart::Tint,
        MaskPart::Feather,
    ];

    /// The whole picture's slider that does the same, whose range and format it shares.
    fn whole(self) -> Knob {
        match self {
            MaskPart::Exposure => Knob::Exposure,
            MaskPart::Highlights => Knob::Highlights,
            MaskPart::Shadows => Knob::Shadows,
            MaskPart::Midtones => Knob::Midtones,
            MaskPart::Contrast => Knob::Contrast,
            MaskPart::Saturation => Knob::Saturation,
            MaskPart::Vibrancy => Knob::Vibrancy,
            MaskPart::Temperature => Knob::Temperature,
            MaskPart::Tint => Knob::Tint,
            MaskPart::Feather => Knob::Feather,
        }
    }

    fn get(self, mask: &Mask) -> Option<f32> {
        fn field(part: MaskPart, mask: &Mask) -> Option<&f32> {
            mask_field!(part, mask, &)
        }
        field(self, mask).copied()
    }

    fn slot(self, mask: &mut Mask) -> Option<&mut f32> {
        mask_field!(self, mask, &mut)
    }

    /// The sliders `mask` has.
    pub fn of(mask: &Mask) -> impl Iterator<Item = MaskPart> {
        MaskPart::ALL
            .into_iter()
            .filter(|part| part.get(mask).is_some())
    }
}

/// One slider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Knob {
    Straighten,
    Temperature,
    Tint,
    Exposure,
    Highlights,
    Shadows,
    Midtones,
    Recovery,
    Deepen,
    Lighten,
    Contrast,
    Saturation,
    Vibrancy,
    Grain,
    ColorSpeckle,
    Clarity,
    Sharpen,
    Black,
    White,
    Gamma,
    /// A band, 0 to 7, and one of its sliders.
    Hsl(u8, HslPart),
    /// The grey mix weight of a band, 0 to 7.
    Mix(u8),
    HighlightHue,
    HighlightSaturation,
    ShadowHue,
    ShadowSaturation,
    Balance,
    Amount,
    Midpoint,
    Roundness,
    Feather,
    /// A slider of the mask at this place in the list.
    Mask(u8, MaskPart),
}

/// How a value prints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// Shown times 100 as a whole number, as `-35`.
    Percent,
    /// Two decimals and `ev`.
    Ev,
    Kelvin,
    Degrees,
    /// Two decimals.
    Plain,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spec {
    pub label: &'static str,
    pub min: f32,
    pub max: f32,
    /// What one press of a stepper adds.
    pub step: f32,
    pub unit: Unit,
    /// The slider moves on a log scale, for ranges spanning a decade or more.
    pub log: bool,
}

const fn spec(label: &'static str, min: f32, max: f32, step: f32, unit: Unit) -> Spec {
    Spec {
        label,
        min,
        max,
        step,
        unit,
        log: false,
    }
}

const SIGNED: (f32, f32) = (-1.0, 1.0);

/// The field a knob reads and writes, borrowed as `$borrow` (`&` or `&mut`), so one table
/// serves both without cloning the edits to read one value. `None` for a mask that is not
/// there.
macro_rules! knob_field {
    ($knob:expr, $e:expr, $($borrow:tt)+) => {{
        use Knob::*;
        Some(match $knob {
            Mask(..) => return None,
            Straighten => $($borrow)+ $e.geometry.params.straighten_deg,
            Temperature => $($borrow)+ $e.white_balance.params.temperature_k,
            Tint => $($borrow)+ $e.white_balance.params.tint,
            Exposure => $($borrow)+ $e.tone.params.exposure_ev,
            Highlights => $($borrow)+ $e.tone.params.highlights,
            Shadows => $($borrow)+ $e.tone.params.shadows,
            Midtones => $($borrow)+ $e.tone.params.midtones,
            Recovery => $($borrow)+ $e.tone.params.recovery,
            Deepen => $($borrow)+ $e.enhance.params.deepen,
            Lighten => $($borrow)+ $e.enhance.params.lighten,
            Contrast => $($borrow)+ $e.enhance.params.contrast,
            Saturation => $($borrow)+ $e.enhance.params.saturation,
            Vibrancy => $($borrow)+ $e.enhance.params.vibrancy,
            Grain => $($borrow)+ $e.noise.params.grain,
            ColorSpeckle => $($borrow)+ $e.noise.params.color,
            Clarity => $($borrow)+ $e.detail.params.clarity,
            Sharpen => $($borrow)+ $e.detail.params.sharpen,
            Black => $($borrow)+ $e.levels.params.black,
            White => $($borrow)+ $e.levels.params.white,
            Gamma => $($borrow)+ $e.levels.params.gamma,
            Hsl(band, part) => {
                let b = $($borrow)+ $e.hsl.params.bands[band as usize % 8];
                match part {
                    HslPart::Hue => $($borrow)+ b.hue,
                    HslPart::Saturation => $($borrow)+ b.saturation,
                    HslPart::Luminance => $($borrow)+ b.luminance,
                    HslPart::Range => $($borrow)+ b.range,
                }
            }
            Mix(band) => $($borrow)+ $e.black_white.params.mix[band as usize % 8],
            HighlightHue => $($borrow)+ $e.split_toning.params.highlight_hue,
            HighlightSaturation => $($borrow)+ $e.split_toning.params.highlight_saturation,
            ShadowHue => $($borrow)+ $e.split_toning.params.shadow_hue,
            ShadowSaturation => $($borrow)+ $e.split_toning.params.shadow_saturation,
            Balance => $($borrow)+ $e.split_toning.params.balance,
            Amount => $($borrow)+ $e.vignette.params.amount,
            Midpoint => $($borrow)+ $e.vignette.params.midpoint,
            Roundness => $($borrow)+ $e.vignette.params.roundness,
            Feather => $($borrow)+ $e.vignette.params.feather,
        })
    }};
}

impl Knob {
    /// Every slider of the picture as a whole.
    pub fn all() -> Vec<Knob> {
        Section::ALL
            .iter()
            .flat_map(|s| match s {
                Section::Hsl => (0..8).flat_map(|b| s.knobs(b)).collect(),
                _ => s.knobs(0),
            })
            .collect()
    }

    pub fn section(self) -> Section {
        use Knob::*;
        match self {
            Straighten => Section::Crop,
            Temperature | Tint => Section::WhiteBalance,
            Exposure | Highlights | Shadows | Midtones | Recovery => Section::Tone,
            Deepen | Lighten | Contrast | Saturation | Vibrancy => Section::Enhance,
            Grain | ColorSpeckle => Section::Noise,
            Clarity | Sharpen => Section::Detail,
            Black | White | Gamma => Section::Levels,
            Hsl(..) => Section::Hsl,
            Mix(_) => Section::BlackWhite,
            HighlightHue | HighlightSaturation | ShadowHue | ShadowSaturation | Balance => {
                Section::SplitToning
            }
            Amount | Midpoint | Roundness | Feather => Section::Vignette,
            Mask(..) => Section::Masks,
        }
    }

    /// The ranges documented on each `crema_core` field.
    pub fn spec(self) -> Spec {
        use Knob::*;
        use Unit::*;
        let (lo, hi) = SIGNED;
        match self {
            Straighten => spec("Straighten", -45.0, 45.0, 0.5, Degrees),
            Temperature => Spec {
                log: true,
                ..spec("Temperature", 2000.0, 25000.0, 100.0, Kelvin)
            },
            Tint => spec("Tint", lo, hi, 0.01, Percent),
            Exposure => spec("Exposure", -5.0, 5.0, 0.05, Ev),
            Highlights => spec("Highlights", lo, hi, 0.01, Percent),
            Shadows => spec("Shadows", lo, hi, 0.01, Percent),
            Midtones => spec("Midtones", lo, hi, 0.01, Percent),
            Recovery => spec("Recovery", 0.0, 1.0, 0.01, Percent),
            Deepen => spec("Deepen", 0.0, 1.0, 0.01, Percent),
            Lighten => spec("Lighten", 0.0, 1.0, 0.01, Percent),
            Contrast => spec("Contrast", lo, hi, 0.01, Percent),
            Saturation => spec("Saturation", lo, hi, 0.01, Percent),
            Vibrancy => spec("Vibrancy", lo, hi, 0.01, Percent),
            Grain => spec("Grain", 0.0, 1.0, 0.01, Percent),
            ColorSpeckle => spec("Color Speckle", 0.0, 1.0, 0.01, Percent),
            Clarity => spec("Clarity", lo, hi, 0.01, Percent),
            Sharpen => spec("Sharpen", 0.0, 1.0, 0.01, Percent),
            Black => spec("Black", 0.0, 1.0, 0.01, Plain),
            White => spec("White", 0.0, 1.0, 0.01, Plain),
            Gamma => Spec {
                log: true,
                ..spec("Gamma", 0.1, 10.0, 0.05, Plain)
            },
            Hsl(_, HslPart::Hue) => spec("Hue", lo, hi, 0.01, Percent),
            Hsl(_, HslPart::Saturation) => spec("Saturation", lo, hi, 0.01, Percent),
            Hsl(_, HslPart::Luminance) => spec("Luminance", lo, hi, 0.01, Percent),
            Hsl(_, HslPart::Range) => spec("Range", 0.05, 2.0, 0.05, Plain),
            Mix(band) => spec(BANDS[band as usize % 8].label, lo, hi, 0.01, Percent),
            HighlightHue => spec("Highlight Hue", 0.0, 360.0, 1.0, Degrees),
            HighlightSaturation => spec("Highlight Saturation", 0.0, 1.0, 0.01, Percent),
            ShadowHue => spec("Shadow Hue", 0.0, 360.0, 1.0, Degrees),
            ShadowSaturation => spec("Shadow Saturation", 0.0, 1.0, 0.01, Percent),
            Balance => spec("Balance", lo, hi, 0.01, Percent),
            Amount => spec("Amount", lo, hi, 0.01, Percent),
            Midpoint => spec("Midpoint", 0.0, 1.0, 0.01, Percent),
            Roundness => spec("Roundness", 0.0, 1.0, 0.01, Percent),
            Feather => spec("Feather", 0.0, 1.0, 0.01, Percent),
            Mask(_, part) => part.whole().spec(),
        }
    }

    /// `tone.exposure`, `hsl.blue.saturation`, `bw.red`, or `masks.0.exposure` for the first
    /// mask, as scripts write them.
    pub fn name(self) -> String {
        let field = match self {
            Knob::Hsl(band, part) => format!(
                "{}.{}",
                BANDS[band as usize % 8].name,
                match part {
                    HslPart::Hue => "hue",
                    HslPart::Saturation => "saturation",
                    HslPart::Luminance => "luminance",
                    HslPart::Range => "range",
                }
            ),
            Knob::Mix(band) => BANDS[band as usize % 8].name.to_string(),
            Knob::Mask(index, _) => {
                format!("{index}.{}", self.spec().label.to_lowercase())
            }
            _ => self.spec().label.to_lowercase().replace(' ', "_"),
        };
        format!("{}.{field}", self.section().name())
    }

    pub fn parse(name: &str) -> Option<Knob> {
        let masks = (0..Masks::MOST as u8)
            .flat_map(|index| MaskPart::ALL.map(|part| Knob::Mask(index, part)));
        Knob::all()
            .into_iter()
            .chain(masks)
            .find(|k| k.name() == name)
    }

    fn slot(self, e: &mut EditParams) -> Option<&mut f32> {
        if let Knob::Mask(index, part) = self {
            return part.slot(e.masks.params.list.get_mut(usize::from(index))?);
        }
        knob_field!(self, e, &mut)
    }

    /// The slider's value, or its default when `e` has no such mask.
    pub fn get(self, e: &EditParams) -> f32 {
        fn field(knob: Knob, e: &EditParams) -> Option<&f32> {
            knob_field!(knob, e, &)
        }
        let Knob::Mask(index, part) = self else {
            return field(self, e).copied().unwrap_or_default();
        };
        let mask = e.masks.params.list.get(usize::from(index));
        mask.and_then(|mask| part.get(mask))
            .unwrap_or_else(|| part.whole().get(&EditParams::default()))
    }

    /// Stores `value` clamped to the knob's range and checks its section, since moving a
    /// slider means wanting its effect. Does nothing to a mask that is not there.
    pub fn set(self, e: &mut EditParams, value: f32) {
        let spec = self.spec();
        let value = if value.is_finite() {
            value.clamp(spec.min, spec.max)
        } else {
            self.get(&EditParams::default())
        };
        let Some(slot) = self.slot(e) else {
            return;
        };
        *slot = value;
        self.section().set_enabled(e, true);
        if let Knob::Mask(index, _) = self {
            e.masks.params.list[usize::from(index)].enabled = true;
        }
    }

    /// Where `value` sits on the slider, 0 to 1.
    pub fn position(self, value: f32) -> f32 {
        let s = self.spec();
        let value = value.clamp(s.min, s.max);
        if s.log {
            (value / s.min).ln() / (s.max / s.min).ln()
        } else {
            (value - s.min) / (s.max - s.min)
        }
    }

    /// The value at slider position `t`, 0 to 1.
    pub fn at_position(self, t: f32) -> f32 {
        let s = self.spec();
        let t = t.clamp(0.0, 1.0);
        if s.log {
            s.min * (s.max / s.min).powf(t)
        } else {
            s.min + (s.max - s.min) * t
        }
    }

    pub fn format(self, value: f32) -> String {
        match self.spec().unit {
            Unit::Percent => {
                let shown = (value * 100.0).round();
                format!("{}", if shown == 0.0 { 0.0 } else { shown })
            }
            Unit::Ev => format!("{value:.2} ev"),
            Unit::Kelvin => format!("{:.0} K", value),
            Unit::Degrees => format!("{value:.1}°"),
            Unit::Plain => format!("{value:.2}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_follow_the_module_order() {
        for (i, section) in Section::ALL.into_iter().enumerate() {
            assert_eq!(section.index(), i);
            let mut e = EditParams::default();
            let mut expected = e.enabled();
            expected[i] = !expected[i];
            section.set_enabled(&mut e, expected[i]);
            assert_eq!(e.enabled(), expected, "{section:?}");
            assert_eq!(section.enabled(&e), expected[i]);
            assert_eq!(Section::parse(section.name()), Some(section));
        }
    }

    #[test]
    fn every_knob_reads_back_what_it_writes_and_enables_its_section() {
        for knob in Knob::all() {
            let s = knob.spec();
            let value = s.min + (s.max - s.min) * 0.3;
            let mut e = EditParams::default();
            knob.set(&mut e, value);
            assert_eq!(knob.get(&e), value, "{knob:?}");
            assert!(knob.section().enabled(&e), "{knob:?}");
            let others = Knob::all()
                .into_iter()
                .filter(|k| *k != knob)
                .filter(|k| k.get(&e) != k.get(&EditParams::default()))
                .collect::<Vec<_>>();
            assert!(others.is_empty(), "{knob:?} also moved {others:?}");
        }
    }

    #[test]
    fn knob_defaults_lie_in_their_ranges() {
        let d = EditParams::default();
        for knob in Knob::all() {
            let s = knob.spec();
            let v = knob.get(&d);
            assert!(s.min <= v && v <= s.max, "{knob:?} default {v}");
            assert!(s.step > 0.0 && s.step < s.max - s.min, "{knob:?}");
        }
    }

    #[test]
    fn set_clamps_and_treats_non_finite_as_default() {
        let mut e = EditParams::default();
        Knob::Exposure.set(&mut e, 9.0);
        assert_eq!(e.tone.params.exposure_ev, 5.0);
        Knob::Temperature.set(&mut e, f32::NAN);
        assert_eq!(e.white_balance.params.temperature_k, 6500.0);
        Knob::Hsl(5, HslPart::Range).set(&mut e, 0.0);
        assert_eq!(e.hsl.params.bands[5].range, 0.05);
    }

    #[test]
    fn names_are_unique_and_parse_back() {
        let all = Knob::all();
        assert_eq!(all.len(), 1 + 2 + 5 + 5 + 2 + 2 + 3 + 32 + 8 + 5 + 4);
        for knob in &all {
            assert_eq!(Knob::parse(&knob.name()), Some(*knob), "{}", knob.name());
        }
        assert_eq!(Knob::parse("tone.exposure"), Some(Knob::Exposure));
        assert_eq!(Knob::parse("wb.temperature"), Some(Knob::Temperature));
        assert_eq!(
            Knob::parse("hsl.blue.saturation"),
            Some(Knob::Hsl(5, HslPart::Saturation))
        );
        assert_eq!(Knob::parse("bw.red"), Some(Knob::Mix(0)));
        assert_eq!(Knob::parse("split.shadow_hue"), Some(Knob::ShadowHue));
        assert_eq!(Knob::parse("tone.nope"), None);
    }

    #[test]
    fn a_masks_sliders_move_only_that_mask() {
        let shape = MaskShape::Radial(crema_core::RadialGradient {
            center: [0.5, 0.5],
            radius: [0.2, 0.2],
            angle_deg: 0.0,
            feather: 0.5,
        });
        let mut two = EditParams::default();
        two.masks.params.list = vec![Mask::new(shape.clone()), Mask::new(shape)];
        for part in MaskPart::ALL {
            let knob = Knob::Mask(1, part);
            assert_eq!(Knob::parse(&knob.name()), Some(knob));
            let s = knob.spec();
            let value = s.min + (s.max - s.min) * 0.3;
            let mut e = two.clone();
            e.masks.params.list[1].enabled = false;
            knob.set(&mut e, value);
            assert_eq!(knob.get(&e), value, "{part:?}");
            assert!(e.masks.enabled && e.masks.params.list[1].enabled);
            assert_eq!(e.masks.params.list[0], two.masks.params.list[0]);
            assert_eq!(e.tone, two.tone, "{part:?} left the whole picture alone");
        }
    }

    #[test]
    fn a_slider_of_a_mask_that_is_not_there_reads_its_default_and_changes_nothing() {
        let mut e = EditParams::default();
        let knob = Knob::Mask(3, MaskPart::Temperature);
        assert_eq!(knob.get(&e), 6500.0);
        knob.set(&mut e, 3000.0);
        assert_eq!(e, EditParams::default());
    }

    #[test]
    fn only_a_radial_mask_has_a_feather_slider() {
        let brush = Mask::new(MaskShape::Brush(crema_core::Brush::default()));
        assert!(!MaskPart::of(&brush).any(|part| part == MaskPart::Feather));
        assert_eq!(MaskPart::of(&brush).count(), 9);
    }

    #[test]
    fn slider_positions_round_trip_on_linear_and_log_scales() {
        for knob in [Knob::Exposure, Knob::Temperature, Knob::Gamma, Knob::Tint] {
            let s = knob.spec();
            assert_eq!(knob.position(s.min), 0.0);
            assert!((knob.position(s.max) - 1.0).abs() < 1e-6);
            for t in [0.0, 0.25, 0.5, 0.9, 1.0] {
                let back = knob.position(knob.at_position(t));
                assert!((back - t).abs() < 1e-4, "{knob:?} {t} -> {back}");
            }
        }
        assert!(
            (Knob::Gamma.at_position(0.5) - 1.0).abs() < 1e-5,
            "gamma 1 sits mid-slider"
        );
    }

    #[test]
    fn values_print_in_their_units() {
        assert_eq!(Knob::Exposure.format(1.0), "1.00 ev");
        assert_eq!(Knob::Contrast.format(-0.35), "-35");
        assert_eq!(Knob::Contrast.format(-0.001), "0");
        assert_eq!(Knob::Temperature.format(5600.0), "5600 K");
        assert_eq!(Knob::Straighten.format(-1.5), "-1.5°");
        assert_eq!(Knob::Gamma.format(1.0), "1.00");
    }

    #[test]
    fn reset_restores_one_module_only() {
        let mut e = EditParams::default();
        Knob::Exposure.set(&mut e, 1.0);
        Knob::Amount.set(&mut e, -0.5);
        Section::Tone.reset(&mut e);
        assert_eq!(e.tone, EditParams::default().tone);
        assert!(e.vignette.enabled);
        assert_eq!(e.vignette.params.amount, -0.5);
    }

    #[test]
    fn the_picker_finds_the_nearest_band() {
        assert_eq!(nearest_band(2.0), 0);
        assert_eq!(nearest_band(355.0), 0);
        assert_eq!(nearest_band(35.0), 1);
        assert_eq!(nearest_band(230.0), 5);
        assert_eq!(nearest_band(290.0), 7);
    }
}
