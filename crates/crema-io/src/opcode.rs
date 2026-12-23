//! The shading corrections in DNG opcode lists: GainMap (opcode 9) and FixVignetteRadial
//! (opcode 3), which a camera leaves for the renderer to apply. A phone's raw data depends
//! on them; an iPhone 17 Pro Max frame is 2 EV or more too dark at its edges without its map.

use rayon::prelude::*;

/// A multiplicative correction of a stage image.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Shading {
    Gain(GainMap),
    Radial(RadialVignette),
}

/// A grid of gains, interpolated bilinearly, that multiplies the samples of planes
/// `plane..plane + planes` inside `area`, on every `row_pitch`-th row and `col_pitch`-th
/// column. Map positions are fractions of the stage image.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GainMap {
    area: Area,
    plane: u32,
    planes: u32,
    row_pitch: u32,
    col_pitch: u32,
    points_v: usize,
    points_h: usize,
    spacing_v: f64,
    spacing_h: f64,
    origin_v: f64,
    origin_h: f64,
    map_planes: usize,
    gains: Vec<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    top: u32,
    left: u32,
    bottom: u32,
    right: u32,
}

/// A gain of `1 + k0 r² + k1 r⁴ + k2 r⁶ + k3 r⁸ + k4 r¹⁰` on every sample, `r` the distance
/// from `center` (fractions of the stage width and height) over the distance to the farthest
/// corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RadialVignette {
    k: [f64; 5],
    center: (f64, f64),
}

/// The radial warp of a lens: for each plane, the distance a pixel reads from the optical
/// center is `k0 + k1 r² + k2 r⁴ + k3 r⁶` times its own, `r` that distance over the distance
/// to the farthest corner. DNG's tangential terms are not carried, and a warp that has any is
/// not one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WarpRectilinear {
    /// One set of coefficients for every plane, or one for each of three.
    pub radial: Vec<[f64; 4]>,
    /// The optical center, as fractions of the stage image.
    pub centre: (f64, f64),
}

impl WarpRectilinear {
    fn parse(params: &[u8]) -> Option<WarpRectilinear> {
        let mut r = Reader(params);
        let planes = r.u32()?;
        if planes != 1 && planes != 3 {
            return None;
        }
        let mut radial = Vec::new();
        for _ in 0..planes {
            let radial_k = [r.f64()?, r.f64()?, r.f64()?, r.f64()?];
            let tangential = [r.f64()?, r.f64()?];
            if tangential != [0.0, 0.0] {
                return None;
            }
            radial.push(radial_k);
        }
        let centre = (r.f64()?, r.f64()?);
        let sane = r.0.is_empty()
            && radial.iter().flatten().all(|k| k.is_finite())
            && (0.0..=1.0).contains(&centre.0)
            && (0.0..=1.0).contains(&centre.1);
        sane.then_some(WarpRectilinear { radial, centre })
    }
}

/// A stage image, `size` (width, height), sitting at `origin` (column, row) in a buffer of
/// `width` pixels per row and `cpp` samples per pixel.
pub(crate) struct Target<'a> {
    pub data: &'a mut [f32],
    pub width: usize,
    pub cpp: usize,
    pub origin: (usize, usize),
    pub size: (usize, usize),
}

impl<'a> Target<'a> {
    /// Each row of the stage image with its samples.
    fn rows(self) -> impl ParallelIterator<Item = (usize, &'a mut [f32])> {
        let start = self.origin.0 * self.cpp;
        let end = start + self.size.0 * self.cpp;
        self.data
            .par_chunks_mut((self.width * self.cpp).max(1))
            .skip(self.origin.1)
            .take(self.size.1)
            .map(move |line| &mut line[start..end])
            .enumerate()
    }
}

const WARP_RECTILINEAR: u32 = 1;
const FIX_VIGNETTE_RADIAL: u32 = 3;
const GAIN_MAP: u32 = 9;

/// The opcodes of a DNG opcode list as their numbers and parameters, in order. `None` for a
/// list that does not parse.
fn opcodes(list: &[u8]) -> Option<Vec<(u32, &[u8])>> {
    let mut reader = Reader(list);
    let count = reader.u32()?;
    let mut found = Vec::new();
    for _ in 0..count {
        let id = reader.u32()?;
        let _version = reader.u32()?;
        let _flags = reader.u32()?;
        let size = usize::try_from(reader.u32()?).ok()?;
        found.push((id, reader.take(size)?));
    }
    Some(found)
}

/// The shading opcodes in a DNG opcode list, in order. Other opcodes are skipped. A list that
/// does not parse yields nothing rather than part of itself.
pub(crate) fn shading(list: &[u8]) -> Vec<Shading> {
    parse_list(list).unwrap_or_default()
}

fn parse_list(list: &[u8]) -> Option<Vec<Shading>> {
    let mut found = Vec::new();
    for (id, params) in opcodes(list)? {
        match id {
            GAIN_MAP => found.push(Shading::Gain(GainMap::parse(params)?)),
            FIX_VIGNETTE_RADIAL => found.push(Shading::Radial(RadialVignette::parse(params)?)),
            _ => {}
        }
    }
    Some(found)
}

/// The first WarpRectilinear in a DNG opcode list. A list that does not parse, and a warp
/// that does not parse, are not a warp. Its flags are not read: an optional opcode is one a
/// reader may skip, and this one is applied.
pub(crate) fn warp(list: &[u8]) -> Option<WarpRectilinear> {
    let (_, params) = opcodes(list)?
        .into_iter()
        .find(|(id, _)| *id == WARP_RECTILINEAR)?;
    WarpRectilinear::parse(params)
}

impl Shading {
    /// `plane_of(row, col, sample)` names the plane a sample of the stage image belongs to:
    /// the CFA color for a mosaic read as the demosaiced image it becomes, else the sample
    /// index.
    pub(crate) fn apply(
        &self,
        target: Target,
        plane_of: impl Fn(usize, usize, usize) -> usize + Sync,
    ) {
        match self {
            Shading::Gain(map) => map.apply(target, plane_of),
            Shading::Radial(vignette) => vignette.apply(target),
        }
    }
}

impl RadialVignette {
    fn parse(params: &[u8]) -> Option<RadialVignette> {
        let mut r = Reader(params);
        let k = [r.f64()?, r.f64()?, r.f64()?, r.f64()?, r.f64()?];
        let center = (r.f64()?, r.f64()?);
        let sane = k.iter().all(|k| k.is_finite()) && center.0.is_finite() && center.1.is_finite();
        sane.then_some(RadialVignette { k, center })
    }

    fn apply(&self, target: Target) {
        let (w, h) = (target.size.0 as f64, target.size.1 as f64);
        let (cx, cy) = (self.center.0 * w, self.center.1 * h);
        let far = |c: f64, n: f64| c.max(n - c);
        let max_sq = far(cx, w).powi(2) + far(cy, h).powi(2);
        if max_sq <= 0.0 {
            return;
        }
        let cpp = target.cpp;
        target.rows().for_each(|(row, samples)| {
            let dy = row as f64 - cy;
            for (col, pixel) in samples.chunks_mut(cpp).enumerate() {
                let dx = col as f64 - cx;
                let r2 = (dx * dx + dy * dy) / max_sq;
                let gain = 1.0 + self.k.iter().rev().fold(0.0, |acc, k| (acc + k) * r2);
                for v in pixel {
                    *v *= gain as f32;
                }
            }
        });
    }
}

impl GainMap {
    fn parse(params: &[u8]) -> Option<GainMap> {
        let mut r = Reader(params);
        let area = Area {
            top: r.u32()?,
            left: r.u32()?,
            bottom: r.u32()?,
            right: r.u32()?,
        };
        let (plane, planes, row_pitch, col_pitch) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
        let points_v = usize::try_from(r.u32()?).ok()?;
        let points_h = usize::try_from(r.u32()?).ok()?;
        let (spacing_v, spacing_h, origin_v, origin_h) = (r.f64()?, r.f64()?, r.f64()?, r.f64()?);
        let map_planes = usize::try_from(r.u32()?).ok()?;
        let n = points_v.checked_mul(points_h)?.checked_mul(map_planes)?;
        if n.checked_mul(4)? != r.0.len() {
            return None;
        }
        let gains = (0..n).map(|_| r.f32()).collect::<Option<Vec<f32>>>()?;
        let sane = area.top < area.bottom
            && area.left < area.right
            && planes > 0
            && row_pitch > 0
            && col_pitch > 0
            && n > 0
            && [spacing_v, spacing_h]
                .iter()
                .all(|s| s.is_finite() && *s > 0.0)
            && [origin_v, origin_h].iter().all(|o| o.is_finite())
            && gains.iter().all(|g| g.is_finite());
        sane.then_some(GainMap {
            area,
            plane,
            planes,
            row_pitch,
            col_pitch,
            points_v,
            points_h,
            spacing_v,
            spacing_h,
            origin_v,
            origin_h,
            map_planes,
            gains,
        })
    }

    fn apply(&self, target: Target, plane_of: impl Fn(usize, usize, usize) -> usize + Sync) {
        let (stage_w, stage_h) = target.size;
        let bottom = (self.area.bottom as usize).min(stage_h);
        let right = (self.area.right as usize).min(stage_w);
        let planes =
            self.plane as usize..(self.plane as usize).saturating_add(self.planes as usize);
        let (top, left) = (self.area.top as usize, self.area.left as usize);
        let cpp = target.cpp;
        target.rows().for_each(|(row, samples)| {
            if !(top..bottom).contains(&row) || !(row - top).is_multiple_of(self.row_pitch as usize)
            {
                return;
            }
            let v = (row as f64 / stage_h as f64 - self.origin_v) / self.spacing_v;
            let (v0, v1, fv) = between(v, self.points_v);
            for col in (left..right).step_by(self.col_pitch as usize) {
                let h = (col as f64 / stage_w as f64 - self.origin_h) / self.spacing_h;
                let (h0, h1, fh) = between(h, self.points_h);
                for sample in 0..cpp {
                    let plane = plane_of(row, col, sample);
                    if !planes.contains(&plane) {
                        continue;
                    }
                    let m = (plane - planes.start).min(self.map_planes - 1);
                    let g = |v: usize, h: usize| {
                        f64::from(self.gains[(v * self.points_h + h) * self.map_planes + m])
                    };
                    let above = g(v0, h0) + (g(v0, h1) - g(v0, h0)) * fh;
                    let below = g(v1, h0) + (g(v1, h1) - g(v1, h0)) * fh;
                    samples[col * cpp + sample] *= (above + (below - above) * fv) as f32;
                }
            }
        });
    }
}

/// The two map points around fractional index `x` and the weight of the second, clamped to
/// the map's edge points.
fn between(x: f64, points: usize) -> (usize, usize, f64) {
    let last = points - 1;
    if x <= 0.0 {
        return (0, 0, 0.0);
    }
    let i = x.floor() as usize;
    if i >= last {
        return (last, last, 0.0);
    }
    (i, i + 1, x - i as f64)
}

/// Big-endian reads off the front of a byte slice, as DNG opcode lists are always written.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(opcodes: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut out = (opcodes.len() as u32).to_be_bytes().to_vec();
        for (id, params) in opcodes {
            for word in [*id, 0x0103_0000, 0, params.len() as u32] {
                out.extend_from_slice(&word.to_be_bytes());
            }
            out.extend_from_slice(params);
        }
        out
    }

    struct MapSpec {
        area: [u32; 4],
        plane: u32,
        planes: u32,
        pitch: (u32, u32),
        points: (u32, u32),
        spacing: (f64, f64),
        origin: (f64, f64),
        map_planes: u32,
        gains: Vec<f32>,
    }

    fn gain_map(spec: &MapSpec) -> Vec<u8> {
        let mut p = Vec::new();
        for word in spec.area {
            p.extend_from_slice(&word.to_be_bytes());
        }
        for word in [
            spec.plane,
            spec.planes,
            spec.pitch.0,
            spec.pitch.1,
            spec.points.0,
            spec.points.1,
        ] {
            p.extend_from_slice(&word.to_be_bytes());
        }
        for value in [spec.spacing.0, spec.spacing.1, spec.origin.0, spec.origin.1] {
            p.extend_from_slice(&value.to_be_bytes());
        }
        p.extend_from_slice(&spec.map_planes.to_be_bytes());
        for g in &spec.gains {
            p.extend_from_slice(&g.to_be_bytes());
        }
        p
    }

    fn radial(k: [f64; 5], center: (f64, f64)) -> Vec<u8> {
        k.iter()
            .chain([center.0, center.1].iter())
            .flat_map(|v| v.to_be_bytes())
            .collect()
    }

    /// A 2×2 map whose points sit on the stage's top-left corner and one stage height and
    /// width past it: gains 1 and 2 on the top row, 3 and 4 below.
    fn corner_map() -> MapSpec {
        MapSpec {
            area: [0, 0, 5, 5],
            plane: 0,
            planes: 1,
            pitch: (1, 1),
            points: (2, 2),
            spacing: (1.0, 1.0),
            origin: (0.0, 0.0),
            map_planes: 1,
            gains: vec![1.0, 2.0, 3.0, 4.0],
        }
    }

    fn only(list: &[u8]) -> Shading {
        let mut found = shading(list);
        assert_eq!(found.len(), 1, "{found:?}");
        found.remove(0)
    }

    #[test]
    fn a_gain_map_interpolates_bilinearly_between_its_points() {
        let map = only(&list(&[(GAIN_MAP, gain_map(&corner_map()))]));
        let mut data = vec![1.0f32; 25];
        map.apply(
            Target {
                data: &mut data,
                width: 5,
                cpp: 1,
                origin: (0, 0),
                size: (5, 5),
            },
            |_, _, _| 0,
        );
        for row in 0..5 {
            for col in 0..5 {
                let want = 1.0 + col as f32 / 5.0 + 2.0 * row as f32 / 5.0;
                let got = data[row * 5 + col];
                assert!((got - want).abs() < 1e-6, "({row}, {col}): {got} vs {want}");
            }
        }
    }

    #[test]
    fn a_gain_map_touches_only_its_area_pitch_and_planes() {
        let spec = MapSpec {
            area: [1, 1, 4, 4],
            plane: 1,
            planes: 1,
            pitch: (2, 2),
            gains: vec![3.0; 4],
            ..corner_map()
        };
        let map = only(&list(&[(GAIN_MAP, gain_map(&spec))]));
        let mut data = vec![1.0f32; 5 * 5 * 3];
        map.apply(
            Target {
                data: &mut data,
                width: 5,
                cpp: 3,
                origin: (0, 0),
                size: (5, 5),
            },
            |_, _, sample| sample,
        );
        for row in 0..5 {
            for col in 0..5 {
                for sample in 0..3 {
                    let hit = [1, 3].contains(&row) && [1, 3].contains(&col) && sample == 1;
                    let want = if hit { 3.0 } else { 1.0 };
                    assert_eq!(
                        data[(row * 5 + col) * 3 + sample],
                        want,
                        "({row}, {col}, {sample})"
                    );
                }
            }
        }
    }

    #[test]
    fn a_mosaic_site_takes_the_gain_of_its_own_color_plane() {
        let spec = MapSpec {
            planes: 3,
            map_planes: 3,
            points: (1, 1),
            gains: vec![2.0, 3.0, 4.0],
            ..corner_map()
        };
        let map = only(&list(&[(GAIN_MAP, gain_map(&spec))]));
        let mut data = vec![1.0f32; 4];
        let rggb = |row: usize, col: usize, _| [[0, 1], [1, 2]][row % 2][col % 2];
        map.apply(
            Target {
                data: &mut data,
                width: 2,
                cpp: 1,
                origin: (0, 0),
                size: (2, 2),
            },
            rggb,
        );
        assert_eq!(data, [2.0, 3.0, 3.0, 4.0]);
    }

    #[test]
    fn the_stage_sits_at_its_origin_in_the_buffer() {
        let map = only(&list(&[(
            GAIN_MAP,
            gain_map(&MapSpec {
                gains: vec![2.0; 4],
                ..corner_map()
            }),
        )]));
        let mut data = vec![1.0f32; 8 * 7];
        map.apply(
            Target {
                data: &mut data,
                width: 8,
                cpp: 1,
                origin: (2, 1),
                size: (5, 5),
            },
            |_, _, _| 0,
        );
        for row in 0..7 {
            for col in 0..8 {
                let inside = (1..6).contains(&row) && (2..7).contains(&col);
                assert_eq!(
                    data[row * 8 + col],
                    if inside { 2.0 } else { 1.0 },
                    "({row}, {col})"
                );
            }
        }
    }

    #[test]
    fn positions_outside_the_map_take_its_edge_gains() {
        let spec = MapSpec {
            points: (1, 2),
            spacing: (0.5, 0.2),
            origin: (0.5, 0.4),
            gains: vec![2.0, 6.0],
            ..corner_map()
        };
        let map = only(&list(&[(GAIN_MAP, gain_map(&spec))]));
        let mut data = vec![1.0f32; 5];
        map.apply(
            Target {
                data: &mut data,
                width: 5,
                cpp: 1,
                origin: (0, 0),
                size: (5, 1),
            },
            |_, _, _| 0,
        );
        assert_eq!(
            data,
            [2.0, 2.0, 2.0, 6.0, 6.0],
            "columns at 0, 0.2 .. 0.8 of the width"
        );
    }

    #[test]
    fn a_radial_vignette_raises_samples_by_distance_from_its_center() {
        let opcode = only(&list(&[(
            FIX_VIGNETTE_RADIAL,
            radial([1.0, 2.0, 0.0, 0.0, 0.0], (1.0 / 3.0, 1.0 / 3.0)),
        )]));
        let mut data = vec![2.0f32; 9 * 2];
        opcode.apply(
            Target {
                data: &mut data,
                width: 3,
                cpp: 2,
                origin: (0, 0),
                size: (3, 3),
            },
            |_, _, _| unreachable!("a radial vignette applies to every plane"),
        );
        let at =
            |row: usize, col: usize| [data[(row * 3 + col) * 2], data[(row * 3 + col) * 2 + 1]];
        assert_eq!(at(1, 1), [2.0; 2], "no gain at the center");
        assert_eq!(at(0, 0), [2.75; 2], "r² = 2/8: 1 + 1/4 + 2/16");
        assert_eq!(at(2, 2), [2.75; 2]);
        assert_eq!(at(1, 0), [2.3125; 2], "r² = 1/8: 1 + 1/8 + 2/64");
    }

    #[test]
    fn other_opcodes_are_skipped_and_the_rest_kept_in_order() {
        let warp = vec![0u8; 100];
        let found = shading(&list(&[
            (1, warp),
            (GAIN_MAP, gain_map(&corner_map())),
            (
                FIX_VIGNETTE_RADIAL,
                radial([0.5, 0.0, 0.0, 0.0, 0.0], (0.5, 0.5)),
            ),
        ]));
        assert!(
            matches!(found[..], [Shading::Gain(_), Shading::Radial(_)]),
            "{found:?}"
        );
    }

    #[test]
    fn a_damaged_list_yields_nothing_and_never_panics() {
        let good = list(&[(GAIN_MAP, gain_map(&corner_map()))]);
        for len in 0..good.len() {
            assert!(shading(&good[..len]).is_empty(), "truncated to {len}");
        }
        let mut huge_count = good.clone();
        huge_count[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(shading(&huge_count).is_empty());
        let mut huge_size = good.clone();
        huge_size[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(shading(&huge_size).is_empty());
        for bad in [
            MapSpec {
                points: (0, 2),
                gains: vec![],
                ..corner_map()
            },
            MapSpec {
                points: (u32::MAX, u32::MAX),
                map_planes: u32::MAX,
                gains: vec![],
                ..corner_map()
            },
            MapSpec {
                gains: vec![1.0, f32::NAN, 1.0, 1.0],
                ..corner_map()
            },
            MapSpec {
                spacing: (0.0, 1.0),
                ..corner_map()
            },
            MapSpec {
                pitch: (0, 1),
                ..corner_map()
            },
            MapSpec {
                planes: 0,
                ..corner_map()
            },
            MapSpec {
                map_planes: 0,
                gains: vec![],
                ..corner_map()
            },
            MapSpec {
                area: [3, 0, 3, 5],
                ..corner_map()
            },
        ] {
            assert!(shading(&list(&[(GAIN_MAP, gain_map(&bad))])).is_empty());
        }
        assert!(
            shading(&list(&[(
                FIX_VIGNETTE_RADIAL,
                radial([f64::INFINITY, 0.0, 0.0, 0.0, 0.0], (0.5, 0.5))
            )]))
            .is_empty()
        );
    }

    fn warp_params(planes: &[[f64; 6]], centre: (f64, f64)) -> Vec<u8> {
        let mut out = (planes.len() as u32).to_be_bytes().to_vec();
        out.extend(planes.iter().flatten().flat_map(|v| v.to_be_bytes()));
        out.extend(centre.0.to_be_bytes());
        out.extend(centre.1.to_be_bytes());
        out
    }

    const PLANE: [f64; 6] = [1.0, 0.02, 0.0, 0.0, 0.0, 0.0];

    #[test]
    fn a_warp_among_other_opcodes_is_found_with_its_coefficients_and_center() {
        let found = warp(&list(&[
            (GAIN_MAP, gain_map(&corner_map())),
            (WARP_RECTILINEAR, warp_params(&[PLANE; 3], (0.4, 0.6))),
            (WARP_RECTILINEAR, warp_params(&[[2.0; 6]], (0.5, 0.5))),
        ]))
        .unwrap();
        assert_eq!(found.radial, vec![[1.0, 0.02, 0.0, 0.0]; 3]);
        assert_eq!(found.centre, (0.4, 0.6));
        assert_eq!(warp(&list(&[(GAIN_MAP, gain_map(&corner_map()))])), None);
    }

    #[test]
    fn a_warp_with_a_tangential_term_or_an_odd_plane_count_is_not_a_warp() {
        let tilted = [1.0, 0.02, 0.0, 0.0, 0.001, 0.0];
        for params in [
            warp_params(&[tilted], (0.5, 0.5)),
            warp_params(&[PLANE; 2], (0.5, 0.5)),
            warp_params(&[], (0.5, 0.5)),
            warp_params(&[PLANE], (1.5, 0.5)),
            warp_params(&[PLANE], (f64::NAN, 0.5)),
            warp_params(&[[1.0, f64::INFINITY, 0.0, 0.0, 0.0, 0.0]], (0.5, 0.5)),
        ] {
            assert_eq!(warp(&list(&[(WARP_RECTILINEAR, params)])), None);
        }
    }

    #[test]
    fn a_damaged_warp_yields_nothing_and_never_panics() {
        let good = list(&[(WARP_RECTILINEAR, warp_params(&[PLANE], (0.5, 0.5)))]);
        for len in 0..good.len() {
            assert_eq!(warp(&good[..len]), None, "truncated to {len}");
        }
        let mut trailing = good.clone();
        trailing[19] += 1;
        trailing.push(0);
        assert_eq!(warp(&trailing), None);
        let mut huge_planes = good;
        huge_planes[20..24].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(warp(&huge_planes), None);
    }
}
