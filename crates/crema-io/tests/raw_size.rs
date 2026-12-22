//! A RAW's size comes from its tables, and rawler allocates by them, so they are checked and
//! priced before it does.

mod common;

use std::fs;

use common::TempDir;
use common::dng::{Photometric, Tag, file, long, short, tags};
use crema_io::{DecodeError, decode, embedded_preview, read_exif, read_shot_info};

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
