//! A RAW's size comes from its tables, and rawler allocates by them, so they are checked and
//! priced before it does.

mod common;

use std::fs;

use common::TempDir;
use common::dng::{Photometric, Tag, file, fractions, long, short, tags};
use crema_io::{
    DecodeError, Extent, decode, decode_extent, embedded_preview, read_exif, read_shot_info,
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
