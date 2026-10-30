//! The edit panel as data: its sections in order, and every slider as a `Knob` that knows
//! its range, its step, how it reads and writes `EditParams`, and how it prints.

use crema_core::{Aspect, CropRect, EditParams, Geometry};
use crema_pipeline::BAND_CENTERS;

/// The module `$section` edits, borrowed as `$borrow` and bound to `$m` for `$body`.
macro_rules! section_module {
    ($section:expr, $e:expr, $m:ident => $body:expr, $($borrow:tt)+) => {
        match $section {
            Section::Crop => {
                let $m = $($borrow)+ $e.geometry;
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
        }
    };
}

/// One accordion section, in the order `EditParams::enabled` lists the modules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Crop,
    WhiteBalance,
    Tone,
    Enhance,
    Detail,
    Levels,
    Curves,
    Hsl,
    BlackWhite,
    SplitToning,
    Vignette,
}

impl Section {
    pub const ALL: [Section; 11] = [
        Section::Crop,
        Section::WhiteBalance,
        Section::Tone,
        Section::Enhance,
        Section::Detail,
        Section::Levels,
        Section::Curves,
        Section::Hsl,
        Section::BlackWhite,
        Section::SplitToning,
        Section::Vignette,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn title(self) -> &'static str {
        match self {
            Section::Crop => "Crop & Rotate",
            Section::WhiteBalance => "White Balance",
            Section::Tone => "Tone",
            Section::Enhance => "Enhance",
            Section::Detail => "Detail",
            Section::Levels => "Levels",
            Section::Curves => "Curves",
            Section::Hsl => "HSL",
            Section::BlackWhite => "Black & White",
            Section::SplitToning => "Split Toning",
            Section::Vignette => "Vignette",
        }
    }

    /// How scripts name it.
    pub fn name(self) -> &'static str {
        match self {
            Section::Crop => "crop",
            Section::WhiteBalance => "wb",
            Section::Tone => "tone",
            Section::Enhance => "enhance",
            Section::Detail => "detail",
            Section::Levels => "levels",
            Section::Curves => "curves",
            Section::Hsl => "hsl",
            Section::BlackWhite => "bw",
            Section::SplitToning => "split",
            Section::Vignette => "vignette",
        }
    }

    pub fn parse(name: &str) -> Option<Section> {
        Section::ALL.into_iter().find(|s| s.name() == name)
    }

    pub fn enabled(self, e: &EditParams) -> bool {
        section_module!(self, e, m => m.enabled, &)
    }

    pub fn set_enabled(self, e: &mut EditParams, on: bool) {
        section_module!(self, e, m => m.enabled = on, &mut);
    }

    /// Back to the module's defaults, unchecked.
    pub fn reset(self, e: &mut EditParams) {
        section_module!(self, e, m => *m = Default::default(), &mut);
    }

    /// The sliders the section shows. HSL shows the selected band's four.
    pub fn knobs(self, hsl_band: u8) -> Vec<Knob> {
        use Knob::*;
        match self {
            Section::Crop => vec![Straighten],
            Section::WhiteBalance => vec![Temperature, Tint],
            Section::Tone => vec![Exposure, Highlights, Shadows, Midtones, Recovery],
            Section::Enhance => vec![Deepen, Lighten, Contrast, Saturation, Vibrancy],
            Section::Detail => vec![Clarity, Sharpen],
            Section::Levels => vec![Black, White, Gamma],
            Section::Curves => Vec::new(),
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
/// serves both without cloning the edits to read one value.
macro_rules! knob_field {
    ($knob:expr, $e:expr, $($borrow:tt)+) => {{
        use Knob::*;
        match $knob {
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
        }
    }};
}

impl Knob {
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
            Clarity | Sharpen => Section::Detail,
            Black | White | Gamma => Section::Levels,
            Hsl(..) => Section::Hsl,
            Mix(_) => Section::BlackWhite,
            HighlightHue | HighlightSaturation | ShadowHue | ShadowSaturation | Balance => {
                Section::SplitToning
            }
            Amount | Midpoint | Roundness | Feather => Section::Vignette,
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
        }
    }

    /// `tone.exposure`, `hsl.blue.saturation`, `bw.red`, as scripts write them.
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
            _ => self.spec().label.to_lowercase().replace(' ', "_"),
        };
        format!("{}.{field}", self.section().name())
    }

    pub fn parse(name: &str) -> Option<Knob> {
        Knob::all().into_iter().find(|k| k.name() == name)
    }

    fn slot(self, e: &mut EditParams) -> &mut f32 {
        knob_field!(self, e, &mut)
    }

    pub fn get(self, e: &EditParams) -> f32 {
        *knob_field!(self, e, &)
    }

    /// Stores `value` clamped to the knob's range and checks its section, since moving a
    /// slider means wanting its effect.
    pub fn set(self, e: &mut EditParams, value: f32) {
        let spec = self.spec();
        let value = if value.is_finite() {
            value.clamp(spec.min, spec.max)
        } else {
            self.get(&EditParams::default())
        };
        *self.slot(e) = value;
        self.section().set_enabled(e, true);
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

/// Crop presets. `Free` takes the crop off; the others crop to the largest centered
/// rectangle of that shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AspectChoice {
    Free,
    Original,
    Ratio(u16, u16),
}

impl AspectChoice {
    pub const ALL: [AspectChoice; 7] = [
        AspectChoice::Free,
        AspectChoice::Original,
        AspectChoice::Ratio(1, 1),
        AspectChoice::Ratio(4, 3),
        AspectChoice::Ratio(3, 2),
        AspectChoice::Ratio(16, 9),
        AspectChoice::Ratio(5, 4),
    ];

    pub fn label(self) -> String {
        match self {
            AspectChoice::Free => "Free".into(),
            AspectChoice::Original => "Original".into(),
            AspectChoice::Ratio(w, h) => format!("{w}:{h}"),
        }
    }

    pub fn of(geometry: &Geometry) -> AspectChoice {
        match geometry.aspect {
            Aspect::Free => AspectChoice::Free,
            Aspect::Original => AspectChoice::Original,
            Aspect::Fixed { width, height } => AspectChoice::Ratio(width, height),
        }
    }

    /// Sets the aspect and its centered crop on a frame of `width` by `height`, the size
    /// after rotation and straightening. A ratio follows the frame's orientation, so 3:2
    /// on a portrait frame crops to 2:3.
    pub fn apply(self, geometry: &mut Geometry, width: u32, height: u32) {
        let (aspect, ratio) = match self {
            AspectChoice::Free => (Aspect::Free, None),
            AspectChoice::Original => (Aspect::Original, None),
            AspectChoice::Ratio(w, h) => {
                let (w, h) = (f32::from(w), f32::from(h));
                let r = if (width >= height) == (w >= h) {
                    w / h
                } else {
                    h / w
                };
                (
                    Aspect::Fixed {
                        width: w as u16,
                        height: h as u16,
                    },
                    Some(r),
                )
            }
        };
        geometry.aspect = aspect;
        geometry.crop = ratio.and_then(|r| {
            if width == 0 || height == 0 {
                return None;
            }
            let frame = width as f32 / height as f32;
            let (cw, ch) = if r < frame {
                (r / frame, 1.0)
            } else {
                (1.0, frame / r)
            };
            Some(CropRect {
                x: (1.0 - cw) / 2.0,
                y: (1.0 - ch) / 2.0,
                width: cw,
                height: ch,
            })
        });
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
            section.set_enabled(&mut e, true);
            let mut expected = [false; 11];
            expected[i] = true;
            assert_eq!(e.enabled(), expected, "{section:?}");
            assert!(section.enabled(&e));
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
        assert_eq!(all.len(), 1 + 2 + 5 + 5 + 2 + 3 + 32 + 8 + 5 + 4);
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

    #[test]
    fn aspect_presets_crop_the_largest_centered_rectangle() {
        let mut g = Geometry::default();
        AspectChoice::Ratio(1, 1).apply(&mut g, 300, 200);
        let crop = g.crop.unwrap();
        assert!((crop.width * 300.0 - 200.0).abs() < 1e-3 && crop.height == 1.0);
        assert!((crop.x - (1.0 - crop.width) / 2.0).abs() < 1e-6 && crop.y == 0.0);
        assert_eq!(AspectChoice::of(&g), AspectChoice::Ratio(1, 1));

        AspectChoice::Ratio(16, 9).apply(&mut g, 300, 200);
        let crop = g.crop.unwrap();
        assert!((crop.width * 300.0 / (crop.height * 200.0) - 16.0 / 9.0).abs() < 1e-3);
        assert_eq!(crop.width, 1.0);

        AspectChoice::Ratio(3, 2).apply(&mut g, 200, 300);
        let crop = g.crop.unwrap();
        assert!(
            (crop.width * 200.0 / (crop.height * 300.0) - 2.0 / 3.0).abs() < 1e-3,
            "a portrait frame takes 2:3"
        );
        AspectChoice::Free.apply(&mut g, 200, 300);
        assert_eq!((g.crop, g.aspect), (None, Aspect::Free));
    }
}
