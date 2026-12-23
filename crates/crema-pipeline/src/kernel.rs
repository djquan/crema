use crema_core::{
    BlackWhite, Curve, Curves, EditParams, Enhance, Hsl, Levels, LinearImage, Module, SplitToning,
    Tone, WhiteBalance,
};
use rayon::prelude::*;

use crate::color::{self, decode, encode, luma, smoothstep};
use crate::lut::{HueTable, MonotoneCubic, SqrtLut, band_weights, hue_saturation};
use crate::param;

/// The per-pixel stages of an edit, compiled once per edit change. Modules that are
/// disabled, or whose parameters change nothing, produce no op, so the row loop never
/// branches on enablement.
#[derive(Clone, Debug)]
pub struct Kernel {
    ops: Vec<PixelOp>,
}

#[derive(Clone, Debug)]
enum PixelOp {
    Matrix([[f32; 3]; 3]),
    LumaGain(SqrtLut<1>),
    Channels(Box<[SqrtLut<1>; 3]>),
    /// Per hue: cosine and sine of the hue rotation, chroma gain, luminance gain minus 1.
    Hsl(HueTable<4>),
    Chroma {
        saturation: f32,
        vibrancy: f32,
    },
    /// Per hue: grey gain minus 1.
    Mono(HueTable<1>),
    /// Per luminance: the tint added, scaled by luminance.
    SplitTone(SqrtLut<3>),
}

/// Scene luminance a gain table covers; brighter pixels take the last entry's gain.
const LUMA_LUT_MAX: f64 = 64.0;
/// Channel values a levels/curves table covers before it clamps, and the most it outputs.
const CHANNEL_LUT_MAX: f64 = 16.0;

impl Kernel {
    pub fn compile(edits: &EditParams) -> Kernel {
        let tone = active(&edits.tone);
        let enhance = active(&edits.enhance);
        let ops = [
            matrix_op(active(&edits.white_balance), tone),
            tone.and_then(tone_op),
            channels_op(active(&edits.levels), active(&edits.curves)),
            active(&edits.hsl).and_then(hsl_op),
            enhance.and_then(enhance_luma_op),
            enhance.and_then(chroma_op),
            active(&edits.black_white).map(mono_op),
            active(&edits.split_toning).and_then(split_tone_op),
        ];
        Kernel {
            ops: ops.into_iter().flatten().collect(),
        }
    }

    pub fn is_identity(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn apply(&self, image: &mut LinearImage) {
        if self.ops.is_empty() || image.width == 0 {
            return;
        }
        image
            .pixels
            .par_chunks_mut(image.width as usize)
            .for_each(|row| self.apply_row(row));
    }

    pub(crate) fn apply_row(&self, row: &mut [[f32; 3]]) {
        self.ops.iter().for_each(|op| op.apply(row));
    }
}

impl PixelOp {
    fn apply(&self, row: &mut [[f32; 3]]) {
        match self {
            PixelOp::Matrix(m) => {
                for p in row {
                    *p = std::array::from_fn(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2]);
                }
            }
            PixelOp::LumaGain(lut) => {
                for p in row {
                    let [g] = lut.sample(luma(*p));
                    *p = p.map(|v| v * g);
                }
            }
            PixelOp::Channels(luts) => {
                for p in row {
                    *p = std::array::from_fn(|i| luts[i].sample(p[i])[0]);
                }
            }
            PixelOp::Hsl(table) => {
                const INV_SQRT3: f32 = 0.577_350_26;
                for p in row {
                    let y = luma(*p);
                    let (hue, sat) = hue_saturation(*p);
                    let [cos, sin, chroma_gain, luma_gain] = table.sample(hue);
                    let [r, g, b] = *p;
                    let axial = (1.0 - cos) * (r + g + b) / 3.0;
                    let cross = [b - g, r - b, g - r].map(|v| v * INV_SQRT3);
                    let rotated: [f32; 3] =
                        std::array::from_fn(|i| cos * p[i] + sin * cross[i] + axial);
                    let rotated_y = luma(rotated);
                    let scale = 1.0 + luma_gain * sat;
                    *p = rotated.map(|v| (y + chroma_gain * (v - rotated_y)) * scale);
                }
            }
            PixelOp::Chroma {
                saturation,
                vibrancy,
            } => {
                for p in row {
                    let y = luma(*p);
                    let (_, sat) = hue_saturation(*p);
                    let muted = 1.0 - sat;
                    let k = saturation * (1.0 + vibrancy * muted * muted);
                    *p = p.map(|v| y + (v - y) * k);
                }
            }
            PixelOp::Mono(table) => {
                for p in row {
                    let (hue, sat) = hue_saturation(*p);
                    let [gain] = table.sample(hue);
                    *p = [luma(*p) * (1.0 + gain * sat); 3];
                }
            }
            PixelOp::SplitTone(lut) => {
                for p in row {
                    let y = luma(*p);
                    let tint = lut.sample(y);
                    *p = std::array::from_fn(|i| p[i] + y * tint[i]);
                }
            }
        }
    }
}

fn active<T>(module: &Module<T>) -> Option<&T> {
    module.enabled.then_some(&module.params)
}

fn matrix_op(wb: Option<&WhiteBalance>, tone: Option<&Tone>) -> Option<PixelOp> {
    let identity: color::Mat3 =
        std::array::from_fn(|i| std::array::from_fn(|j| f64::from(u8::from(i == j))));
    let wb_matrix = wb
        .map(|wb| {
            let t = param::temperature(wb.temperature_k);
            let tint = param::signed(wb.tint);
            if t == color::NEUTRAL_TEMPERATURE_K && tint == 0.0 {
                identity
            } else {
                color::white_balance_matrix(t, tint)
            }
        })
        .unwrap_or(identity);
    let gain = tone.map_or(1.0, |t| param::exposure(t.exposure_ev).exp2());
    let m = wb_matrix.map(|row| row.map(|v| v * gain));
    (m != identity).then(|| PixelOp::Matrix(m.map(|row| row.map(|v| v as f32))))
}

/// Applies `curve` to luminance in the perceptual encoding and returns the resulting gain.
fn luma_gain_lut(curve: impl Fn(f64) -> f64) -> SqrtLut<1> {
    SqrtLut::bake(LUMA_LUT_MAX, |l| {
        let l = l.max(1e-9);
        [decode(curve(encode(l))) / l]
    })
}

/// Adds `amount * shape(e)` on the display range only, so values above white pass through.
fn bump(e: f64, amount: f64, shape: impl Fn(f64) -> f64) -> f64 {
    if (0.0..=1.0).contains(&e) {
        e + amount * shape(e)
    } else {
        e
    }
}

fn tone_op(tone: &Tone) -> Option<PixelOp> {
    let recovery = param::fraction(tone.recovery);
    let shadows = param::signed(tone.shadows);
    let midtones = param::signed(tone.midtones);
    let highlights = param::signed(tone.highlights);
    if [recovery, shadows, midtones, highlights]
        .iter()
        .all(|v| *v == 0.0)
    {
        return None;
    }
    const KNEE: f64 = 0.5;
    let ceiling = encode(4.0);
    let w = (ceiling - KNEE) / (1.0 - KNEE);
    Some(PixelOp::LumaGain(luma_gain_lut(|e| {
        let e = if e > KNEE {
            let u = (e - KNEE) / (1.0 - KNEE);
            let compressed = KNEE + (1.0 - KNEE) * u * (1.0 + u / (w * w)) / (1.0 + u);
            e + recovery * (compressed - e)
        } else {
            e
        };
        let e = bump(e, shadows, |e| e * (1.0 - e).powi(3));
        let e = bump(e, midtones, |e| e * (1.0 - e));
        bump(e, highlights, |e| e.powi(3) * (1.0 - e))
    })))
}

pub fn curve_fn(curve: &Curve) -> Option<MonotoneCubic> {
    MonotoneCubic::new(
        curve
            .points
            .iter()
            .map(|p| (f64::from(p.x), f64::from(p.y))),
    )
}

fn channels_op(levels: Option<&Levels>, curves: Option<&Curves>) -> Option<PixelOp> {
    if levels.is_none_or(|l| *l == Levels::default())
        && curves.is_none_or(|c| *c == Curves::default())
    {
        return None;
    }
    let (black, white, gamma) = levels.map_or((0.0, 1.0, 1.0), param::levels);
    let apply = |c: Option<&MonotoneCubic>, e: f64| c.map_or(e, |c| c.eval(e));
    let master = curves.and_then(|c| curve_fn(&c.rgb));
    let per_channel = curves.map_or([None, None, None], |c| {
        [&c.red, &c.green, &c.blue].map(curve_fn)
    });
    let luts = per_channel.map(|channel| {
        SqrtLut::bake(CHANNEL_LUT_MAX, |x| {
            let e = ((encode(x) - black) / (white - black))
                .max(0.0)
                .powf(1.0 / gamma);
            [decode(apply(master.as_ref(), apply(channel.as_ref(), e))).min(CHANNEL_LUT_MAX)]
        })
    });
    Some(PixelOp::Channels(Box::new(luts)))
}

fn band_ranges(hsl: &Hsl) -> [f64; 8] {
    hsl.bands.map(|b| param::range(b.range))
}

fn hsl_op(hsl: &Hsl) -> Option<PixelOp> {
    let bands = hsl.bands.map(|b| {
        [
            param::signed(b.hue),
            param::signed(b.saturation),
            param::signed(b.luminance),
        ]
    });
    if bands.iter().flatten().all(|v| *v == 0.0) {
        return None;
    }
    let ranges = band_ranges(hsl);
    Some(PixelOp::Hsl(HueTable::bake(|deg| {
        let w = band_weights(deg, ranges);
        let sum = |k: usize| -> f64 { (0..8).map(|i| w[i] * bands[i][k]).sum() };
        let angle = (sum(0) * param::HSL_MAX_HUE_SHIFT_DEG).to_radians();
        [
            angle.cos(),
            angle.sin(),
            (1.0 + sum(1)).max(0.0),
            sum(2).exp2() - 1.0,
        ]
    })))
}

fn enhance_luma_op(enhance: &Enhance) -> Option<PixelOp> {
    let contrast = param::signed(enhance.contrast);
    let deepen = param::fraction(enhance.deepen);
    let lighten = param::fraction(enhance.lighten);
    if [contrast, deepen, lighten].iter().all(|v| *v == 0.0) {
        return None;
    }
    Some(PixelOp::LumaGain(luma_gain_lut(|e| {
        let e = bump(e, contrast, |e| e * (1.0 - e) * (2.0 * e - 1.0));
        let e = if (0.0..=1.0).contains(&e) {
            e.powf(1.0 + deepen)
        } else {
            e
        };
        if (0.0..=1.0).contains(&e) {
            1.0 - (1.0 - e).powf(1.0 + lighten)
        } else {
            e
        }
    })))
}

fn chroma_op(enhance: &Enhance) -> Option<PixelOp> {
    let saturation = param::signed(enhance.saturation);
    let vibrancy = param::signed(enhance.vibrancy);
    (saturation != 0.0 || vibrancy != 0.0).then_some(PixelOp::Chroma {
        saturation: (1.0 + saturation) as f32,
        vibrancy: vibrancy as f32,
    })
}

fn mono_op(bw: &BlackWhite) -> PixelOp {
    let mix = bw.mix.map(param::signed);
    PixelOp::Mono(HueTable::bake(|deg| {
        let w = band_weights(deg, [1.0; 8]);
        [(0..8).map(|i| w[i] * mix[i]).sum::<f64>().exp2() - 1.0]
    }))
}

/// A zero-luminance chroma direction for a fully saturated hue.
fn hue_chroma(deg: f64) -> [f64; 3] {
    let h = deg.rem_euclid(360.0) / 60.0;
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    let rgb = match h as u32 {
        0 => [1.0, x, 0.0],
        1 => [x, 1.0, 0.0],
        2 => [0.0, 1.0, x],
        3 => [0.0, x, 1.0],
        4 => [x, 0.0, 1.0],
        _ => [1.0, 0.0, x],
    };
    let y = rgb
        .iter()
        .zip(color::LUMA)
        .map(|(v, w)| v * f64::from(w))
        .sum::<f64>();
    rgb.map(|v| v - y)
}

fn split_tone_op(split: &SplitToning) -> Option<PixelOp> {
    let highlight_sat = param::fraction(split.highlight_saturation);
    let shadow_sat = param::fraction(split.shadow_saturation);
    if highlight_sat == 0.0 && shadow_sat == 0.0 {
        return None;
    }
    let highlight = hue_chroma(param::hue_deg(split.highlight_hue))
        .map(|v| v * highlight_sat * param::SPLIT_TONE_STRENGTH);
    let shadow = hue_chroma(param::hue_deg(split.shadow_hue))
        .map(|v| v * shadow_sat * param::SPLIT_TONE_STRENGTH);
    let center = 0.5 - 0.4 * param::signed(split.balance);
    Some(PixelOp::SplitTone(SqrtLut::bake(1.0, |l| {
        let w = smoothstep(center - 0.5, center + 0.5, encode(l));
        std::array::from_fn(|i| w * highlight[i] + (1.0 - w) * shadow[i])
    })))
}
