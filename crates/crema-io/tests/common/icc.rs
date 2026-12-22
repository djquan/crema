//! Matrix profiles built tag by tag, with the colorants the spaces' own profiles store: the
//! published primaries under D50.

pub const DISPLAY_P3: [[f64; 3]; 3] = [
    [0.515_12, 0.241_20, -0.001_05],
    [0.291_98, 0.692_25, 0.041_89],
    [0.157_10, 0.066_57, 0.784_07],
];

pub const ADOBE_RGB: [[f64; 3]; 3] = [
    [0.609_74, 0.311_11, 0.019_47],
    [0.205_28, 0.625_67, 0.060_87],
    [0.149_19, 0.063_22, 0.744_57],
];

/// Adobe RGB (1998)'s gamma, 2 + 51/256, as its profile's `curv` stores it.
pub fn adobe_curve() -> Vec<u8> {
    gamma(563)
}

/// A `curv` of one gamma, in 256ths.
pub fn gamma(in_256ths: u16) -> Vec<u8> {
    let mut curve = b"curv\0\0\0\0\0\0\0\x01".to_vec();
    curve.extend(in_256ths.to_be_bytes());
    curve
}

/// sRGB's curve, which Display P3 shares, as a `para` of type 3.
pub fn srgb_curve() -> Vec<u8> {
    para(3, &[2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.040_45])
}

pub fn para(kind: u16, numbers: &[f64]) -> Vec<u8> {
    let mut curve = b"para\0\0\0\0".to_vec();
    curve.extend(kind.to_be_bytes());
    curve.extend([0; 2]);
    curve.extend(numbers.iter().flat_map(|&v| fixed(v)));
    curve
}

fn fixed(v: f64) -> [u8; 4] {
    ((v * 65536.0).round() as i32).to_be_bytes()
}

/// A display profile of a `space` such as `RGB `, with a curve for each channel.
pub fn profile(space: &[u8; 4], colorants: [[f64; 3]; 3], curves: [&[u8]; 3]) -> Vec<u8> {
    let xyz = colorants.map(|colorant| {
        let mut tag = b"XYZ \0\0\0\0".to_vec();
        tag.extend(colorant.iter().flat_map(|&v| fixed(v)));
        tag
    });
    let names = [b"rXYZ", b"gXYZ", b"bXYZ", b"rTRC", b"gTRC", b"bTRC"];
    let values = xyz.iter().map(Vec::as_slice).chain(curves);
    let mut table = 6_u32.to_be_bytes().to_vec();
    let mut data = Vec::new();
    for (name, value) in names.into_iter().zip(values) {
        table.extend(name);
        table.extend((128 + 4 + 6 * 12 + data.len() as u32).to_be_bytes());
        table.extend((value.len() as u32).to_be_bytes());
        data.extend(value);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    let mut out = vec![0; 128];
    out[8..12].copy_from_slice(&0x0400_0000_u32.to_be_bytes());
    out[12..16].copy_from_slice(b"mntr");
    out[16..20].copy_from_slice(space);
    out[20..24].copy_from_slice(b"XYZ ");
    out[36..40].copy_from_slice(b"acsp");
    out.extend(table);
    out.extend(data);
    let len = out.len() as u32;
    out[..4].copy_from_slice(&len.to_be_bytes());
    out
}
