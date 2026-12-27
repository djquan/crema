//! HEIC pictures decoded as Apple shows them. Apart from `decode.rs` because these pictures
//! are large, and tests there time how fast a damaged RAW passes the decode gate.

mod common;

use std::fs;
use std::path::Path;

use common::photos::camera;
use common::{TempDir, raw_fixture};
use crema_core::{LinearImage, Orientation, Referred};
use crema_io::{DecodeError, Extent, Region, decode, decode_extent, read_exif, read_shot_info};

/// Mean sRGB code values over a 4 by 3 grid of boxes.
type Boxes = [[[u8; 3]; 4]; 3];

/// A linear image's `Boxes`, as floats, row by row.
fn srgb_boxes(image: &LinearImage) -> Vec<[f64; 3]> {
    let encode = |v: f32| {
        let v = f64::from(v).clamp(0.0, 1.0);
        255.0
            * if v <= 0.003_130_8 {
                v * 12.92
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            }
    };
    let (w, h) = (image.width as usize, image.height as usize);
    let mut boxes = Vec::new();
    for row in 0..3 {
        for column in 0..4 {
            let (mut sum, mut count) = ([0.0; 3], 0.0);
            for y in (h * row / 3..h * (row + 1) / 3).step_by(3) {
                for x in (w * column / 4..w * (column + 1) / 4).step_by(3) {
                    let pixel = image.pixels[y * w + x];
                    for channel in 0..3 {
                        sum[channel] += encode(pixel[channel]);
                    }
                    count += 1.0;
                }
            }
            boxes.push(sum.map(|s| s / count));
        }
    }
    boxes
}

/// Each picture as Apple's decoder shows it in sRGB, measured with `sips` and then turned
/// upright: the boxes catch a wrong colour range, matrix, or profile, and a turned picture.
/// IMG_3324 is Display P3 stored level, IMG_3139 is turned 90 degrees, IMG_1823 is upside
/// down, and IMG_1851 is a panorama with no profile.
const APPLE: [(&str, (u32, u32), Boxes); 2] = [
    (
        "IMG_3324.HEIC",
        (4032, 3024),
        [
            [[6, 7, 12], [46, 49, 44], [50, 51, 43], [10, 12, 18]],
            [[13, 13, 19], [86, 76, 54], [82, 77, 58], [13, 15, 24]],
            [[10, 9, 12], [23, 18, 21], [10, 7, 10], [4, 3, 6]],
        ],
    ),
    (
        "../heic/IMG_1851.HEIC",
        (10586, 3788),
        [
            [
                [110, 138, 179],
                [98, 121, 155],
                [158, 161, 152],
                [193, 184, 157],
            ],
            [
                [76, 100, 126],
                [61, 86, 107],
                [107, 116, 108],
                [144, 144, 119],
            ],
            [[63, 87, 109], [26, 72, 91], [32, 66, 75], [45, 66, 73]],
        ],
    ),
];

#[test]
fn a_heic_decodes_as_apple_shows_it() {
    for (name, size, boxes) in APPLE {
        let decoded = decode(&camera(name)).unwrap();
        assert_eq!((decoded.image.width, decoded.image.height), size, "{name}");
        assert_eq!(decoded.exif.dimensions, Some(size), "{name}");
        assert_eq!(decoded.image.referred, Referred::Display, "{name}");
        assert_eq!(decoded.damage, None, "{name}");
        for (got, want) in srgb_boxes(&decoded.image)
            .iter()
            .zip(boxes.iter().flatten())
        {
            for channel in 0..3 {
                let off = (got[channel] - f64::from(want[channel])).abs();
                assert!(off < 2.5, "{name}: {got:?} against {want:?}");
            }
        }
    }
}

/// The picture is turned once, by the container, though EXIF names the same turn.
#[test]
fn a_heic_comes_back_upright_and_is_not_turned_again() {
    for (name, upright) in [
        ("../heic/IMG_3139.HEIC", (3024, 4032)),
        ("../heic/IMG_1823.HEIC", (4032, 3024)),
    ] {
        let path = raw_fixture(name);
        let summary = read_exif(&path).unwrap();
        assert_eq!(summary.orientation, Orientation::Normal, "{name}");
        assert_eq!(summary.dimensions, Some(upright), "{name}");
        assert_eq!(
            read_shot_info(&path).unwrap().orientation,
            Orientation::Normal,
            "{name}"
        );
        let decoded = decode_extent(&path, Extent::LongEdge(256)).unwrap();
        assert_eq!(decoded.exif.orientation, Orientation::Normal, "{name}");
        assert_eq!(decoded.exif.dimensions, Some(upright), "{name}");
    }
}

#[test]
fn a_turned_heic_is_the_same_picture_as_apples() {
    let upside_down = srgb_boxes(&decode(&camera("../heic/IMG_1823.HEIC")).unwrap().image);
    // `sips` keeps the pixels as stored: these are its boxes read back to front.
    let stored = [
        [[1, 71, 83], [102, 169, 191], [85, 165, 190], [8, 70, 84]],
        [[30, 86, 104], [40, 103, 129], [45, 99, 129], [40, 98, 133]],
        [
            [49, 107, 188],
            [47, 120, 217],
            [28, 116, 224],
            [25, 106, 200],
        ],
    ];
    let flipped = stored.iter().flatten().rev();
    for (got, want) in upside_down.iter().zip(flipped) {
        for channel in 0..3 {
            let off = (got[channel] - f64::from(want[channel])).abs();
            assert!(off < 4.0, "{got:?} against {want:?}");
        }
    }
}

#[test]
fn a_region_of_a_heic_is_that_part_of_the_whole_picture() {
    let path = raw_fixture("../heic/IMG_3139.HEIC");
    let whole = decode(&path).unwrap().image;
    let region = Region {
        x: 1000,
        y: 2000,
        width: 300,
        height: 200,
    };
    let part = decode_extent(&path, Extent::Region(region)).unwrap().image;
    assert_eq!((part.width, part.height), (300, 200));
    for y in 0..200 {
        for x in 0..300 {
            assert_eq!(
                part.pixels[y * 300 + x],
                whole.pixels[(2000 + y) * 3024 + 1000 + x]
            );
        }
    }
}

#[test]
fn a_shrunk_heic_keeps_the_whole_pictures_size_in_its_summary() {
    let decoded =
        decode_extent(&raw_fixture("../heic/IMG_3139.HEIC"), Extent::LongEdge(512)).unwrap();
    assert!(decoded.image.width.max(decoded.image.height) <= 512);
    assert!(decoded.image.width < decoded.image.height);
    assert_eq!(decoded.exif.dimensions, Some((3024, 4032)));
}

/// A HEIC's rows lie at the end of the file, so a copy cut anywhere loses picture. It must be
/// refused and not shown with a hole in it.
#[test]
fn a_heic_cut_short_is_refused_by_name() {
    let dir = TempDir::new("heic-cut");
    let whole = fs::read(raw_fixture("IMG_3324.HEIC")).unwrap();
    for percent in [0, 1, 10, 50, 90, 99] {
        let path = dir.path().join(format!("cut{percent}.HEIC"));
        fs::write(&path, &whole[..whole.len() * percent / 100]).unwrap();
        let error = decode(&path).unwrap_err();
        assert!(
            matches!(error, DecodeError::Heic { .. }),
            "{percent}%: {error:?}"
        );
        assert!(error.to_string().contains(&format!("cut{percent}.HEIC")));
    }
}

fn synthetic(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/synthetic")
        .join(name)
}

/// White and black say so in a HEVC stream's range, not in any box, and Apple shows them
/// as pure white and black. `white_vt`, from Apple's video encoder, is full range behind a list of reference sets.
#[test]
fn a_limited_range_heic_with_no_colour_box_keeps_its_white_and_black() {
    for (name, want) in [
        ("white_noclr.HEIC", 1.0),
        ("white_limited_nclx.HEIC", 1.0),
        ("white_vt.HEIC", 1.0),
        ("black_noclr.HEIC", 0.0),
        ("black_limited_nclx.HEIC", 0.0),
    ] {
        let decoded = decode(&synthetic(name)).unwrap();
        for pixel in &decoded.image.pixels {
            for channel in pixel {
                assert!((channel - want).abs() < 2e-3, "{name}: {pixel:?}");
            }
        }
    }
}

/// Each corner's red and green, as ImageIO shows the same files.
#[test]
fn a_mirrored_heic_flips_the_way_apple_flips_it() {
    for (name, apple) in [
        ("tr_mir0.HEIC", [(1, 0), (0, 0), (1, 1), (0, 1)]),
        ("tr_mir1.HEIC", [(0, 1), (1, 1), (0, 0), (1, 0)]),
        ("tr_rot1mir0.HEIC", [(1, 1), (1, 0), (0, 1), (0, 0)]),
    ] {
        let image = decode(&synthetic(name)).unwrap().image;
        let (w, h) = (image.width as usize, image.height as usize);
        let at = |x: usize, y: usize| {
            let [r, g, _] = image.pixels[(y * w + x).min(image.pixels.len() - 1)];
            (u8::from(r > 0.2), u8::from(g > 0.2))
        };
        let corners = [at(2, 2), at(w - 3, 2), at(2, h - 3), at(w - 3, h - 3)];
        assert_eq!(corners, apple, "{name}");
    }
}

#[test]
fn a_heic_with_only_a_box_for_its_primaries_is_converted_from_them() {
    let red = |name| decode(&synthetic(name)).unwrap().image.pixels[0];
    let (srgb, p3) = (red("red_srgb.HEIC"), red("red_p3nclx.HEIC"));
    assert!(p3[0] > srgb[0] * 1.1, "P3 red is redder: {p3:?} {srgb:?}");
}

#[test]
fn an_adobe_rgb_heic_uses_its_own_curve() {
    let gray = decode(&synthetic("gray_adobe.HEIC")).unwrap().image;
    let [r, g, b] = gray.pixels[0];
    assert!((r - 0.2195).abs() < 2e-3 && (g - r).abs() < 2e-3 && (b - r).abs() < 2e-3);
}

#[test]
fn a_profile_with_no_colour_in_it_leaves_the_picture_alone() {
    let picture = decode(&synthetic("zero_colorants.HEIC")).unwrap().image;
    assert!(picture.pixels.iter().any(|p| p.iter().any(|v| *v > 0.1)));
}

/// What Crema does not read is said to be that, and never that the file is damaged.
#[test]
fn what_is_not_read_says_what_it_is() {
    for (name, words) in [
        ("red_pq2020.HEIC", "HDR"),
        ("t422.HEIC", "4:2:2"),
        ("t444.HEIC", "4:2:2"),
        ("av1.heif", "not HEVC-coded"),
        ("jpeg.heif", "not HEVC-coded"),
        ("seq.HEIC", "image sequence"),
    ] {
        let error = decode(&synthetic(name)).unwrap_err();
        assert!(
            matches!(error, DecodeError::Unimplemented { .. }),
            "{name}: {error:?}"
        );
        assert!(error.to_string().contains(words), "{name}: {error}");
    }
}

/// The EXIF is unreadable, and the picture's size still answers.
#[test]
fn a_heic_with_broken_exif_still_reports_its_size() {
    let dir = TempDir::new("heic-exif");
    let path = dir.path().join("x.HEIC");
    let mut bytes = fs::read(raw_fixture("IMG_3324.HEIC")).unwrap();
    let at = bytes
        .windows(10)
        .position(|w| matches!(w, b"Exif\0\0MM\0*" | b"Exif\0\0II*\0"))
        .unwrap();
    bytes[at + 6..at + 14].fill(0xFF);
    fs::write(&path, bytes).unwrap();
    assert_eq!(
        read_exif(&path).unwrap().dimensions,
        Some(common::reference((4032, 3024), (256, 256)))
    );
}

#[test]
fn a_file_that_only_claims_to_be_heic_is_refused() {
    let dir = TempDir::new("heic-junk");
    let path = dir.path().join("x.HEIC");
    fs::write(&path, b"not a HEIC at all").unwrap();
    assert!(matches!(decode(&path), Err(DecodeError::Heic { .. })));
}
