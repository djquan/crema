//! A little-endian DNG with one uncompressed strip, built tag by tag.

/// A tag's number, type, count, and value bytes.
pub type Tag = (u16, u16, u32, Vec<u8>);

pub fn short(tag: u16, values: &[u16]) -> Tag {
    let bytes = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    (tag, 3, values.len() as u32, bytes)
}

pub fn long(tag: u16, values: &[u32]) -> Tag {
    let bytes = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    (tag, 4, values.len() as u32, bytes)
}

/// Fractions over 10000, as signed rationals.
pub fn fractions(tag: u16, values: &[i32]) -> Tag {
    let bytes = values
        .iter()
        .flat_map(|v| [v.to_le_bytes(), 10_000_i32.to_le_bytes()])
        .flatten()
        .collect();
    (tag, 10, values.len() as u32, bytes)
}

/// What the picture's samples are.
#[derive(Clone, Copy, PartialEq)]
pub enum Photometric {
    Bayer,
    Linear,
}

/// The tags of a `width` by `height` DNG of 16-bit samples, less its strip's.
pub fn tags(width: u32, height: u32, photometric: Photometric) -> Vec<Tag> {
    let (code, samples) = match photometric {
        Photometric::Bayer => (32803, 1),
        Photometric::Linear => (34892, 3),
    };
    let mut tags = vec![
        long(254, &[0]),
        long(256, &[width]),
        long(257, &[height]),
        short(258, &vec![16; samples]),
        short(259, &[1]),
        short(262, &[code]),
        (271, 2, 6, b"Crema\0".to_vec()),
        (272, 2, 6, b"Tests\0".to_vec()),
        short(274, &[1]),
        short(277, &[samples as u16]),
        long(278, &[height]),
        (50706, 1, 4, vec![1, 4, 0, 0]),
        short(50717, &vec![65535; samples]),
        // XYZ to linear sRGB, from D65, so a camera colour is an sRGB one.
        fractions(
            50721,
            &[32405, -15371, -4985, -9693, 18760, 416, 556, -2040, 10572],
        ),
        fractions(50728, &[10_000; 3]),
        short(50778, &[21]),
    ];
    if photometric == Photometric::Bayer {
        tags.push(short(33421, &[2, 2]));
        tags.push((33422, 1, 4, vec![0, 1, 1, 2]));
    }
    tags
}

/// The file those `tags` and one strip of `samples` make.
pub fn file(mut tags: Vec<Tag>, samples: &[u16]) -> Vec<u8> {
    let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
    tags.push(long(279, &[bytes.len() as u32]));
    tags.push(long(273, &[0]));
    tags.sort_by_key(|t| t.0);
    let values_at = 8 + 2 + 12 * tags.len() + 4;
    let strip_at = values_at
        + tags
            .iter()
            .map(|t| t.3.len().next_multiple_of(4))
            .sum::<usize>();
    let mut head = b"II*\0\x08\0\0\0".to_vec();
    head.extend((tags.len() as u16).to_le_bytes());
    let mut values: Vec<u8> = Vec::new();
    for (tag, kind, count, mut value) in tags {
        if tag == 273 {
            value = (strip_at as u32).to_le_bytes().to_vec();
        }
        head.extend(tag.to_le_bytes());
        head.extend(kind.to_le_bytes());
        head.extend(count.to_le_bytes());
        value.resize(value.len().next_multiple_of(4), 0);
        if value.len() > 4 {
            head.extend(((values_at + values.len()) as u32).to_le_bytes());
            values.extend(value);
        } else {
            head.extend(value);
        }
    }
    head.extend([0; 4]);
    head.extend(&values);
    head.resize(strip_at, 0);
    head.extend(bytes);
    head
}

/// A 64 by 48 DNG with an uncompressed 32 by 24 RGB preview.
pub fn with_preview(kind: Photometric, orientation: u16) -> Vec<u8> {
    let mut raw = tags(64, 48, kind);
    raw.retain(|tag| tag.0 != 274);
    raw.push(short(274, &[orientation]));
    let channels = match kind {
        Photometric::Bayer => 1,
        Photometric::Linear => 3,
    };
    let mosaic = vec![0; 64 * 48 * channels];
    let naming = |sub: u32| {
        let mut tags = raw.clone();
        tags.push(long(330, &[sub]));
        file(tags, &mosaic)
    };
    let sub = naming(0).len() as u32;
    let mut file = naming(sub);
    let gray = [128; 32 * 24 * 3];
    let entries = [
        (254_u16, 1_u32),
        (256, 32),
        (257, 24),
        (258, 8),
        (259, 1),
        (262, 2),
        (273, sub + 2 + 10 * 12 + 4),
        (277, 3),
        (278, 24),
        (279, gray.len() as u32),
    ];
    file.extend((entries.len() as u16).to_le_bytes());
    for (tag, value) in entries {
        file.extend([tag, 4].map(u16::to_le_bytes).concat());
        file.extend([1, value].map(u32::to_le_bytes).concat());
    }
    file.extend([0; 4]);
    file.extend(gray);
    file
}
