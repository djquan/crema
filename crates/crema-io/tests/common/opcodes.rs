//! DNG correction lists in their big-endian wire format.

use super::dng::Tag;

pub fn opcode_list(opcodes: &[(u32, u32, u32, impl AsRef<[u8]>)]) -> Vec<u8> {
    let mut out = (opcodes.len() as u32).to_be_bytes().to_vec();
    for (id, version, flags, params) in opcodes {
        let params = params.as_ref();
        for word in [*id, *version, *flags, params.len() as u32] {
            out.extend(word.to_be_bytes());
        }
        out.extend(params);
    }
    out
}

pub fn opcodes_tag(list: Vec<u8>) -> Tag {
    (51022, 7, list.len() as u32, list)
}

pub struct MapSpec {
    pub area: [u32; 4],
    pub plane: u32,
    pub planes: u32,
    pub pitch: (u32, u32),
    pub points: (u32, u32),
    pub spacing: (f64, f64),
    pub origin: (f64, f64),
    pub map_planes: u32,
    pub gains: Vec<f32>,
}

pub fn gain_map(spec: &MapSpec) -> Vec<u8> {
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
