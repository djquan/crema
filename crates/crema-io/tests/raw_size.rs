//! A RAW's size comes from its tables, and rawler allocates by them, so they are checked and
//! priced before it does.

mod common;

use std::fs;

use common::TempDir;
use common::dng::{Photometric, Tag, file, fractions, long, short, tags};
use crema_io::{
    DecodeError, Extent, Region, decode, decode_extent, embedded_preview, read_exif, read_shot_info,
};

#[test]
fn a_gray_dng_built_here_decodes_to_that_gray() {
    let dir = TempDir::new("dng");
    for (photometric, samples) in [(Photometric::Linear, 3), (Photometric::Bayer, 1)] {
        let path = dir.path().join("x.dng");
        let gray = vec![32768; 64 * 48 * samples];
        fs::write(&path, file(tags(64, 48, photometric), &gray)).unwrap();
        let decoded = decode(&path).unwrap();
        assert_eq!((decoded.image.width, decoded.image.height), (64, 48));
        assert_eq!(decoded.exif.dimensions, Some((64, 48)));
        for value in decoded.image.pixels[24 * 64 + 32] {
            assert!((value - 0.5).abs() < 0.01, "{value}");
        }
    }
}

/// White balance multiplies a full sensor's 1, 1, 1 into pink, which shows as soon as the
/// photo is darkened.
#[test]
fn a_blown_highlight_has_no_color_of_its_own() {
    const NEUTRAL: [f32; 3] = [0.5, 1.0, 0.7];
    let dir = TempDir::new("blown");
    let develop = |light: f32, extent| -> Vec<[f32; 3]> {
        let mut seen = Vec::new();
        for (photometric, samples) in [(Photometric::Linear, 3), (Photometric::Bayer, 1)] {
            let sensor: Vec<u16> = (0..64 * 48 * samples)
                .map(|i| {
                    let color = match photometric {
                        Photometric::Linear => i % 3,
                        Photometric::Bayer => i % 64 % 2 + i / 64 % 2,
                    };
                    (light * NEUTRAL[color] * 65535.0).min(65535.0) as u16
                })
                .collect();
            let neutral = NEUTRAL.map(|v| (v * 10_000.0) as i32);
            let tags = with(tags(64, 48, photometric), fractions(50728, &neutral));
            let path = dir.path().join("x.dng");
            fs::write(&path, file(tags, &sensor)).unwrap();
            seen.push(decode_extent(&path, extent).unwrap().image.pixels[4]);
        }
        seen
    };
    for extent in [Extent::Full, Extent::LongEdge(20)] {
        let mut darker = [0.0; 2];
        for light in [0.5, 0.9, 1.0, 1.2, 1.5, 1.9, 2.5, 10.0] {
            for (pixel, darker) in develop(light, extent).into_iter().zip(&mut darker) {
                let [r, g, b] = pixel;
                let spread = r.max(g).max(b) - r.min(g).min(b);
                assert!(spread < 0.02, "{extent:?} at {light}: {pixel:?}");
                assert!(
                    g > *darker - 0.001,
                    "{extent:?} at {light}: {g} after {darker}"
                );
                *darker = g;
            }
        }
    }
}

/// Adobe's converter writes the black level of many Canon files this way, with `BlackLevel` 0.
/// Left in, it lifts every shadow, and white balance turns the lift pink.
#[test]
fn black_levels_given_by_row_and_column_are_taken_out() {
    const ACTIVE: (usize, usize, usize, usize) = (4, 2, 44, 62);
    const LIGHT: f32 = 6000.0;
    let (top, left, bottom, right) = ACTIVE;
    let row_black = |y: usize| 1000 + 40 * (y % 5) as i32;
    let column_black = |x: usize| 20 * (x % 3) as i32;
    let dir = TempDir::new("black-deltas");
    for (photometric, samples) in [(Photometric::Linear, 3), (Photometric::Bayer, 1)] {
        let sensor: Vec<u16> = (0..64 * 48 * samples)
            .map(|i| {
                let (x, y) = (i / samples % 64, i / samples / 64);
                if (top..bottom).contains(&y) && (left..right).contains(&x) {
                    (LIGHT as i32 + row_black(y - top) + column_black(x - left)) as u16
                } else {
                    0
                }
            })
            .collect();
        let mut tags = with(
            tags(64, 48, photometric),
            short(50717, &vec![13_600; samples]),
        );
        let rows: Vec<i32> = (0..bottom - top).map(|y| row_black(y) * 10_000).collect();
        let columns: Vec<i32> = (0..right - left)
            .map(|x| column_black(x) * 10_000)
            .collect();
        tags.push(fractions(50716, &rows));
        tags.push(fractions(50715, &columns));
        tags.push(long(
            50829,
            &[top as u32, left as u32, bottom as u32, right as u32],
        ));
        let path = dir.path().join("x.dng");
        fs::write(&path, file(tags, &sensor)).unwrap();

        let highest_black = (1160 + 40) as f32;
        let want = LIGHT / (13_600.0 - highest_black);
        for extent in [Extent::Full, Extent::LongEdge(20)] {
            let image = decode_extent(&path, extent).unwrap().image;
            for p in &image.pixels {
                for v in p {
                    assert!((v - want).abs() < 0.002, "{extent:?}: {v}, not {want}");
                }
            }
        }
    }
}

/// A picture whose every sample differs from its neighbors.
fn noise(samples: usize) -> Vec<u16> {
    (0..samples as u64)
        .map(|i| (i.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 49) as u16 + 8000)
        .collect()
}

#[test]
fn a_mosaic_too_small_to_demosaic_is_refused() {
    let dir = TempDir::new("sliver");
    let path = dir.path().join("x.dng");
    for (width, height) in [(4000, 5), (4000, 4), (5, 4000), (1, 1), (2, 2)] {
        let sensor = noise(width as usize * height as usize);
        let tags = tags(width, height, Photometric::Bayer);
        fs::write(&path, file(tags, &sensor)).unwrap();
        for extent in [Extent::Full, Extent::LongEdge(1)] {
            let error = decode_extent(&path, extent).unwrap_err();
            assert!(
                matches!(error, DecodeError::Damaged { .. }),
                "{width}x{height} {extent:?}: {error}"
            );
        }
    }
    let sensor = noise(6 * 6);
    fs::write(&path, file(tags(6, 6, Photometric::Bayer), &sensor)).unwrap();
    assert_eq!(decode(&path).unwrap().image.pixels.len(), 36);
}

#[test]
fn a_part_of_a_mosaic_is_the_same_pixels_as_in_the_whole() {
    let dir = TempDir::new("part");
    let path = dir.path().join("x.dng");
    let mut tags = tags(64, 48, Photometric::Bayer);
    tags.push(long(50829, &[2, 3, 47, 62]));
    fs::write(&path, file(tags, &noise(64 * 48))).unwrap();
    let whole = decode(&path).unwrap().image;
    assert_eq!((whole.width, whole.height), (59, 45));
    for (x, y, width, height) in [
        (0, 0, 59, 45),
        (20, 11, 9, 7),
        (21, 12, 1, 1),
        (0, 0, 3, 2),
        (55, 40, 4, 5),
    ] {
        let region = Region {
            x,
            y,
            width,
            height,
        };
        let part = decode_extent(&path, Extent::Region(region)).unwrap().image;
        assert_eq!((part.width, part.height), (width, height));
        for (i, pixel) in part.pixels.iter().enumerate() {
            let (px, py) = (x + i as u32 % width, y + i as u32 / width);
            let want = whole.pixels[(py * whole.width + px) as usize];
            assert_eq!(*pixel, want, "{region:?} at ({px}, {py})");
        }
    }
}

#[test]
fn a_row_black_list_that_does_not_fit_the_picture_is_ignored() {
    let dir = TempDir::new("short-black-deltas");
    let path = dir.path().join("x.dng");
    let mut tags = tags(64, 48, Photometric::Linear);
    tags.push(fractions(50716, &[10_000_000; 7]));
    fs::write(&path, file(tags, &vec![32768; 64 * 48 * 3])).unwrap();
    let image = decode(&path).unwrap().image;
    assert!(
        image
            .pixels
            .iter()
            .flatten()
            .all(|v| (v - 0.5).abs() < 0.01)
    );
}

fn with(mut tags: Vec<Tag>, changed: Tag) -> Vec<Tag> {
    tags.retain(|t| t.0 != changed.0);
    tags.push(changed);
    tags
}

/// Each file is under a kilobyte. The first would have rawler ask for 320 GB, which ends the
/// process when the system refuses it.
#[test]
fn a_tiny_raw_claiming_a_huge_picture_is_refused_before_anything_is_allocated() {
    let small = || tags(64, 48, Photometric::Bayer);
    let twice = |tag, value| {
        let mut tags = small();
        tags.push(long(tag, &[value]));
        tags
    };
    let dir = TempDir::new("huge-dng");
    for (name, tags) in [
        ("strips", tags(400_000, 400_000, Photometric::Bayer)),
        ("just-over", tags(25_000, 20_001, Photometric::Linear)),
        ("tiles", {
            let mut tags = small();
            tags.extend([long(322, &[1 << 30]), long(323, &[1 << 30])]);
            tags
        }),
        ("samples", with(small(), short(277, &[60_000]))),
        ("repeated", twice(256, 1 << 31)),
        // 400000 by 48 as a DOUBLE, which rawler reads as a number like any other.
        (
            "double",
            with(small(), (256, 12, 1, 4e5_f64.to_le_bytes().to_vec())),
        ),
    ] {
        for extension in ["dng", "arw"] {
            let path = dir.path().join(format!("{name}.{extension}"));
            fs::write(&path, file(tags.clone(), &[0; 16])).unwrap();
            let damaged = |error: &DecodeError| matches!(error, DecodeError::Damaged { .. });
            assert!(damaged(&embedded_preview(&path).unwrap_err()), "{name}");
            assert!(read_exif(&path).is_err(), "{name}");
            assert!(read_shot_info(&path).is_err(), "{name}");
            assert!(damaged(&decode(&path).unwrap_err()), "{name}");
        }
    }
}
