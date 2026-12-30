use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::{Masks, Spots};

/// The whole non-destructive edit of one asset, one module per panel section. The default
/// is the unedited picture: every module disabled but the lens correction, every parameter
/// neutral. Modules equal to their default are not serialized, and missing fields
/// deserialize to their defaults, so a stored edit holds only what changed and documents
/// written by older versions still load.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditParams {
    #[serde(skip_serializing_if = "is_default")]
    pub geometry: Module<Geometry>,
    #[serde(skip_serializing_if = "is_default")]
    pub lens: Lens,
    #[serde(skip_serializing_if = "is_default")]
    pub white_balance: Module<WhiteBalance>,
    #[serde(skip_serializing_if = "is_default")]
    pub tone: Module<Tone>,
    #[serde(skip_serializing_if = "is_default")]
    pub enhance: Module<Enhance>,
    #[serde(skip_serializing_if = "is_default")]
    pub noise: Module<Noise>,
    #[serde(skip_serializing_if = "is_default")]
    pub spots: Module<Spots>,
    #[serde(skip_serializing_if = "is_default")]
    pub detail: Module<Detail>,
    #[serde(skip_serializing_if = "is_default")]
    pub levels: Module<Levels>,
    #[serde(skip_serializing_if = "is_default")]
    pub curves: Module<Curves>,
    #[serde(skip_serializing_if = "is_default")]
    pub hsl: Module<Hsl>,
    #[serde(skip_serializing_if = "is_default")]
    pub black_white: Module<BlackWhite>,
    #[serde(skip_serializing_if = "is_default")]
    pub split_toning: Module<SplitToning>,
    #[serde(skip_serializing_if = "is_default")]
    pub vignette: Module<Vignette>,
    #[serde(skip_serializing_if = "is_default")]
    pub masks: Module<Masks>,
}

impl EditParams {
    /// The stored name of each module, in panel order. A stored edit holds one table per
    /// module under these keys; anything else in it belongs to a newer Crema and is kept as
    /// it is when a module is rewritten.
    pub const MODULE_KEYS: [&str; 15] = [
        "geometry",
        "lens",
        "white_balance",
        "tone",
        "enhance",
        "noise",
        "spots",
        "detail",
        "levels",
        "curves",
        "hsl",
        "black_white",
        "split_toning",
        "vignette",
        "masks",
    ];

    /// Each module's enable checkbox, in panel order.
    pub fn enabled(&self) -> [bool; 15] {
        [
            self.geometry.enabled,
            self.lens.enabled,
            self.white_balance.enabled,
            self.tone.enabled,
            self.enhance.enabled,
            self.noise.enabled,
            self.spots.enabled,
            self.detail.enabled,
            self.levels.enabled,
            self.curves.enabled,
            self.hsl.enabled,
            self.black_white.enabled,
            self.split_toning.enabled,
            self.vignette.enabled,
            self.masks.enabled,
        ]
    }

    /// False when every checkbox is at its unedited setting (all off, the lens on), so the
    /// picture is the one the camera's own preview stands for and rendering leaves it as
    /// decoded.
    pub fn any_enabled(&self) -> bool {
        static DEFAULTS: LazyLock<[bool; 15]> = LazyLock::new(|| EditParams::default().enabled());
        self.enabled() != *DEFAULTS
    }
}

pub(crate) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// The lens correction a RAW's own data describes: distortion, dark corners, and color
/// fringing undone when it is decoded. It has no parameters, and is on unless switched off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lens {
    pub enabled: bool,
}

impl Default for Lens {
    fn default() -> Self {
        Lens { enabled: true }
    }
}

/// A panel section with its enable checkbox. Disabling keeps the parameters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Module<T> {
    pub enabled: bool,
    pub params: T,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Geometry {
    pub rotation: Rotation,
    /// Degrees clockwise, -45 to 45. The frame shrinks to keep corners filled.
    pub straighten_deg: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop: Option<CropRect>,
    pub aspect: Aspect,
}

/// Clockwise quarter turns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

/// A crop in fractions of the rotated image's width and height.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CropRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl CropRect {
    /// The crop, or `None` when it has no finite position or no positive size, as a
    /// sidecar any app can write may hold. It may reach past the frame: a crop of a
    /// straightened picture can.
    pub fn normalized(self) -> Option<CropRect> {
        let finite = [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite());
        (finite && self.width > 0.0 && self.height > 0.0).then_some(self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aspect {
    #[default]
    Free,
    Original,
    Fixed {
        width: u16,
        height: u16,
    },
}

/// A chromatic adaptation on top of the as-shot white balance. 6500 K with no tint is
/// treated as the working space's own white point, so the default changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WhiteBalance {
    /// The light the scene is taken to be lit by, 2000 K to 25000 K. Lower corrects bluer.
    pub temperature_k: f32,
    /// -1 to 1. Positive corrects toward magenta, negative toward green.
    pub tint: f32,
}

impl Default for WhiteBalance {
    fn default() -> WhiteBalance {
        WhiteBalance {
            temperature_k: 6500.0,
            tint: 0.0,
        }
    }
}

/// Sliders are -1 to 1 (shown as -100 to 100) unless noted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tone {
    /// Stops, -5 to 5.
    pub exposure_ev: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub midtones: f32,
    /// 0 to 1. Rolls values up to two stops over white back into range.
    pub recovery: f32,
}

/// Sliders are -1 to 1 (shown as -100 to 100) unless noted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Enhance {
    /// 0 to 1.
    pub deepen: f32,
    /// 0 to 1.
    pub lighten: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub vibrancy: f32,
}

/// How much of the noise found in the picture is taken out, 0 to 1 each. The default is what
/// switching noise reduction on starts with: all of the color speckle, which nobody wants,
/// and half of the grain, which keeps skin and fur from looking like plastic.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Noise {
    pub grain: f32,
    pub color: f32,
}

impl Default for Noise {
    fn default() -> Noise {
        Noise {
            grain: 0.5,
            color: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Detail {
    /// -1 to 1. Negative softens local contrast.
    pub clarity: f32,
    /// 0 to 1.
    pub sharpen: f32,
}

/// Points on the display-encoded 0 to 1 scale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Levels {
    pub black: f32,
    pub white: f32,
    /// 0.1 to 10. Above 1 brightens the midtones.
    pub gamma: f32,
}

impl Default for Levels {
    fn default() -> Levels {
        Levels {
            black: 0.0,
            white: 1.0,
            gamma: 1.0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Curves {
    pub rgb: Curve,
    pub red: Curve,
    pub green: Curve,
    pub blue: Curve,
}

/// Control points for a monotone cubic, display-encoded 0 to 1 on both axes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    pub points: Vec<CurvePoint>,
}

impl Default for Curve {
    fn default() -> Curve {
        Curve {
            points: vec![CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 1.0, y: 1.0 }],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CurvePoint {
    pub x: f32,
    pub y: f32,
}

/// Bands in hue order: red, orange, yellow, green, aqua, blue, purple, magenta.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hsl {
    pub bands: [HslBand; 8],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HslBand {
    /// -1 to 1, a shift of up to 30 degrees.
    pub hue: f32,
    /// -1 to 1. -1 removes the band's color.
    pub saturation: f32,
    /// -1 to 1, up to one stop.
    pub luminance: f32,
    /// 0.05 to 2. At 1 the band fades out exactly where its neighbors peak.
    pub range: f32,
}

impl Default for HslBand {
    fn default() -> HslBand {
        HslBand {
            hue: 0.0,
            saturation: 0.0,
            luminance: 0.0,
            range: 1.0,
        }
    }
}

/// Per-hue weights for the grey mix, in the same band order as `Hsl`. Each is -1 to 1, up
/// to one stop darker or brighter for colors of that hue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlackWhite {
    pub mix: [f32; 8],
}

/// Hues in degrees, saturations 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SplitToning {
    pub highlight_hue: f32,
    pub highlight_saturation: f32,
    pub shadow_hue: f32,
    pub shadow_saturation: f32,
    /// -1 to 1. Positive gives more of the tonal range to the highlight tint.
    pub balance: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Vignette {
    /// -1 to 1, up to two stops at the corners. Negative darkens.
    pub amount: f32,
    /// 0 to 1, the distance from center as a fraction of the half-diagonal.
    pub midpoint: f32,
    /// 0 to 1, from an ellipse matching the frame to a circle.
    pub roundness: f32,
    /// 0 to 1, the width of the falloff.
    pub feather: f32,
}

impl Default for Vignette {
    fn default() -> Vignette {
        Vignette {
            amount: 0.0,
            midpoint: 0.5,
            roundness: 0.0,
            feather: 0.5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crop_without_a_finite_positive_size_is_no_crop() {
        let past = CropRect {
            x: -0.1,
            y: 0.2,
            width: 1.2,
            height: 0.5,
        };
        assert_eq!(
            past.normalized(),
            Some(past),
            "a crop of a straightened picture may reach past the frame"
        );
        for (x, y, width, height) in [
            (0.1, 0.2, f32::NAN, 0.25),
            (0.1, 0.2, 0.5, f32::NEG_INFINITY),
            (f32::INFINITY, 0.2, 0.5, 0.5),
            (0.1, f32::NAN, 0.5, 0.5),
            (5.0, 5.0, 0.0, 0.0),
            (0.8, 0.8, -0.6, -0.6),
            (0.1, 0.1, 0.5, 0.0),
        ] {
            let crop = CropRect {
                x,
                y,
                width,
                height,
            };
            assert_eq!(crop.normalized(), None, "{crop:?}");
        }
    }

    fn edited() -> EditParams {
        let mut edits = EditParams {
            geometry: Module {
                enabled: true,
                params: Geometry {
                    rotation: Rotation::Deg270,
                    straighten_deg: -1.5,
                    crop: Some(CropRect {
                        x: 0.1,
                        y: 0.2,
                        width: 0.5,
                        height: 0.25,
                    }),
                    aspect: Aspect::Fixed {
                        width: 3,
                        height: 2,
                    },
                },
            },
            tone: Module {
                enabled: true,
                params: Tone {
                    exposure_ev: 0.7,
                    ..Tone::default()
                },
            },
            ..EditParams::default()
        };
        edits.white_balance.params.temperature_k = 5200.0;
        edits
            .curves
            .params
            .red
            .points
            .insert(1, CurvePoint { x: 0.5, y: 0.6 });
        edits.hsl.params.bands[5].saturation = -0.4;
        edits.black_white.enabled = true;
        edits.black_white.params.mix[0] = 0.3;
        edits.vignette.params.amount = -0.2;
        edits
    }

    #[test]
    fn default_disables_every_module() {
        let mut every_module_but_the_lens = [false; 15];
        every_module_but_the_lens[1] = true;
        assert_eq!(EditParams::default().enabled(), every_module_but_the_lens);
        assert!(!EditParams::default().any_enabled());
    }

    #[test]
    fn the_lens_is_on_in_an_unedited_picture_and_switching_it_off_is_an_edit() {
        let mut edits = EditParams::default();
        assert!(edits.lens.enabled);
        assert!(!edits.any_enabled());
        edits.lens.enabled = false;
        assert!(edits.any_enabled());
        edits.tone.enabled = true;
        edits.lens.enabled = true;
        assert!(edits.any_enabled());
    }

    #[test]
    fn a_switched_off_lens_is_stored_and_an_on_one_is_not() {
        let mut edits = EditParams::default();
        assert_eq!(toml::to_string(&edits).unwrap(), "");
        edits.lens.enabled = false;
        let text = toml::to_string(&edits).unwrap();
        assert_eq!(text, "[lens]\nenabled = false\n");
        assert_eq!(toml::from_str::<EditParams>(&text).unwrap(), edits);
        assert!(
            toml::from_str::<EditParams>("[tone]\nenabled = true\n")
                .unwrap()
                .lens
                .enabled
        );
        assert!(
            toml::from_str::<EditParams>("[lens]\n")
                .unwrap()
                .lens
                .enabled
        );
    }

    #[test]
    fn any_enabled_follows_the_checkboxes_not_the_parameters() {
        let mut edits = EditParams::default();
        edits.tone.params.exposure_ev = 2.0;
        assert!(!edits.any_enabled());
        edits.vignette.enabled = true;
        assert!(edits.any_enabled());
        assert_eq!(edits.enabled().iter().filter(|e| **e).count(), 2);
        assert!(edits.enabled()[13]);
    }

    #[test]
    fn default_parameters_are_neutral() {
        let edits = EditParams::default();
        assert_eq!(edits.geometry.params.rotation, Rotation::Deg0);
        assert_eq!(edits.geometry.params.straighten_deg, 0.0);
        assert_eq!(edits.geometry.params.crop, None);
        assert_eq!(
            edits.white_balance.params,
            WhiteBalance {
                temperature_k: 6500.0,
                tint: 0.0
            }
        );
        assert_eq!(edits.tone.params.exposure_ev, 0.0);
        assert_eq!(
            edits.levels.params,
            Levels {
                black: 0.0,
                white: 1.0,
                gamma: 1.0
            }
        );
        for curve in [&edits.curves.params.rgb, &edits.curves.params.red] {
            assert_eq!(
                curve.points,
                vec![CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 1.0, y: 1.0 }]
            );
        }
        assert!(
            edits
                .hsl
                .params
                .bands
                .iter()
                .all(|b| b.hue == 0.0 && b.saturation == 0.0 && b.luminance == 0.0)
        );
        assert_eq!(edits.vignette.params.amount, 0.0);
    }

    #[test]
    fn module_keys_are_the_stored_table_names_in_panel_order() {
        let mut every_module = EditParams::default();
        every_module.geometry.enabled = true;
        every_module.white_balance.enabled = true;
        every_module.tone.enabled = true;
        every_module.enhance.enabled = true;
        every_module.noise.enabled = true;
        every_module.spots.enabled = true;
        every_module.detail.enabled = true;
        every_module.levels.enabled = true;
        every_module.curves.enabled = true;
        every_module.hsl.enabled = true;
        every_module.black_white.enabled = true;
        every_module.split_toning.enabled = true;
        every_module.vignette.enabled = true;
        every_module.masks.enabled = true;
        assert_eq!(every_module.enabled(), [true; 15]);
        every_module.lens.enabled = false;
        let table = toml::Table::try_from(&every_module).unwrap();
        let mut keys: Vec<&str> = table.keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut expected = EditParams::MODULE_KEYS.to_vec();
        expected.sort_unstable();
        assert_eq!(keys, expected);
    }

    #[test]
    fn default_round_trips_through_toml() {
        let text = toml::to_string(&EditParams::default()).unwrap();
        assert_eq!(
            toml::from_str::<EditParams>(&text).unwrap(),
            EditParams::default()
        );
    }

    #[test]
    fn edits_round_trip_through_toml() {
        let edits = edited();
        let text = toml::to_string(&edits).unwrap();
        assert_eq!(toml::from_str::<EditParams>(&text).unwrap(), edits);
    }

    #[test]
    fn default_edits_encode_to_nothing() {
        assert_eq!(toml::to_string(&EditParams::default()).unwrap(), "");
    }

    #[test]
    fn only_changed_modules_are_encoded() {
        let mut edits = EditParams::default();
        edits.tone.enabled = true;
        edits.tone.params.exposure_ev = 1.0;
        let text = toml::to_string(&edits).unwrap();
        assert_eq!(
            text,
            "[tone]\nenabled = true\n\n[tone.params]\nexposure_ev = 1.0\nhighlights = 0.0\nshadows = 0.0\nmidtones = 0.0\nrecovery = 0.0\n"
        );
        assert_eq!(toml::from_str::<EditParams>(&text).unwrap(), edits);
    }

    #[test]
    fn disabled_module_with_changed_params_is_kept() {
        let mut edits = EditParams::default();
        edits.vignette.params.amount = -0.3;
        let text = toml::to_string(&edits).unwrap();
        assert!(text.starts_with("[vignette]\nenabled = false\n"), "{text}");
        assert!(!text.contains("[tone]"), "{text}");
        assert_eq!(toml::from_str::<EditParams>(&text).unwrap(), edits);
    }

    #[test]
    fn heavily_edited_round_trip_skips_untouched_modules() {
        let edits = edited();
        let text = toml::to_string(&edits).unwrap();
        for untouched in ["[enhance]", "[detail]", "[levels]", "[split_toning]"] {
            assert!(!text.contains(untouched), "{untouched} in {text}");
        }
        for touched in [
            "[geometry]",
            "[white_balance]",
            "[tone]",
            "[curves]",
            "[hsl]",
            "[black_white]",
            "[vignette]",
        ] {
            assert!(text.contains(touched), "{touched} missing from {text}");
        }
        assert_eq!(toml::from_str::<EditParams>(&text).unwrap(), edits);
    }

    #[test]
    fn missing_fields_take_defaults() {
        assert_eq!(
            toml::from_str::<EditParams>("").unwrap(),
            EditParams::default()
        );

        let partial: EditParams =
            toml::from_str("[tone]\nenabled = true\n[tone.params]\nexposure_ev = 1.0\n").unwrap();
        let mut expected = EditParams::default();
        expected.tone.enabled = true;
        expected.tone.params.exposure_ev = 1.0;
        assert_eq!(partial, expected);
    }
}
