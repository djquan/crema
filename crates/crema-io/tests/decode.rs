mod common;

use std::fs;
use std::path::Path;

use common::{TempDir, crashing_arw, raw_fixture};
use crema_core::{BaseLook, CameraInfo, CaptureTime, Format, LinearImage, Orientation, Referred};
use crema_io::{
    DecodeError, Extent, Region, ShotInfo, decode, decode_extent, embedded_preview, embedded_xmp,
    read_exif, read_shot_info, xmp,
};

fn mean(image: &LinearImage) -> [f64; 3] {
    let n = image.pixels.len() as f64;
    [0, 1, 2].map(|c| image.pixels.iter().map(|p| f64::from(p[c])).sum::<f64>() / n)
}

fn assert_sane(image: &LinearImage, name: &str) {
    assert_eq!(
        image.pixels.len(),
        image.width as usize * image.height as usize,
        "{name}"
    );
    assert!(
        image
            .pixels
            .iter()
            .flatten()
            .all(|v| v.is_finite() && *v >= 0.0),
        "{name}: every sample is finite and non-negative"
    );
    let gain = match image.referred {
        Referred::Display => 1.0,
        Referred::Scene(look) => {
            f64::from(look.exposure_ev() - BaseLook::default().exposure_ev()).exp2()
        }
    };
    let [r, g, b] = mean(image).map(|m| m * gain);
    for (channel, m) in [("r", r), ("g", g), ("b", b)] {
        assert!(
            (0.05..0.6).contains(&m),
            "{name}: mean {channel} {m} is a plausible exposure after the file's baseline"
        );
    }
}

/// `YYYY:MM:DD HH:MM:SS`, as exiftool prints DateTimeOriginal, then OffsetTimeOriginal's
/// `±HH:MM` when the file has one.
fn captured(text: &str) -> Option<CaptureTime> {
    let (date, offset) = text.split_at(19);
    let n: Vec<u32> = date.split([':', ' ']).map(|s| s.parse().unwrap()).collect();
    let time = CaptureTime::from_civil(
        n[0] as i32,
        n[1] as u8,
        n[2] as u8,
        n[3] as u8,
        n[4] as u8,
        n[5] as u8,
    )?;
    let Some(offset) = offset.trim().strip_prefix(['+', '-']) else {
        return Some(time);
    };
    let (h, m) = offset.split_once(':').unwrap();
    let minutes = h.parse::<i16>().unwrap() * 60 + m.parse::<i16>().unwrap();
    time.at_offset(if text.contains(" -") {
        -minutes
    } else {
        minutes
    })
}

#[test]
fn raws_decode_to_developed_dimensions_and_orientation() {
    for (name, width, height) in [
        ("DSC00294.ARW", 9504, 6336),
        ("IMG_4095.DNG", 4032, 3024),
        ("P8050110.ORF", 5184, 3888),
    ] {
        let decoded = decode(&raw_fixture(name)).unwrap();
        assert_eq!(
            (decoded.image.width, decoded.image.height),
            (width, height),
            "{name}"
        );
        assert_eq!(decoded.exif.dimensions, Some((width, height)), "{name}");
        assert_eq!(decoded.exif.orientation, Orientation::Normal, "{name}");
        assert!(
            matches!(decoded.image.referred, Referred::Scene(_)),
            "{name}: a RAW is scene-referred"
        );
        assert_sane(&decoded.image, name);
    }
}

#[test]
fn jpegs_decode_with_their_orientation() {
    for (name, width, height, orientation) in [
        ("P8050110.JPG", 5184, 3888, Orientation::Normal),
        ("IMG_4002.JPG", 4032, 3024, Orientation::Rotate90),
    ] {
        let decoded = decode(&raw_fixture(name)).unwrap();
        assert_eq!(
            (decoded.image.width, decoded.image.height),
            (width, height),
            "{name}"
        );
        assert_eq!(decoded.exif.orientation, orientation, "{name}");
        assert_eq!(
            decoded.image.referred,
            Referred::Display,
            "{name}: a JPEG is display-referred"
        );
        assert_sane(&decoded.image, name);
    }
}

/// The ORF and the JPEG the camera made from it show the same scene. If white balance or the
/// camera matrix were skipped, the RAW's green would run about twice its red and blue.
#[test]
fn orf_color_balance_matches_its_camera_jpeg() {
    let raw = mean(&decode(&raw_fixture("P8050110.ORF")).unwrap().image);
    let jpeg = mean(&decode(&raw_fixture("P8050110.JPG")).unwrap().image);
    for (label, raw_ratio, jpeg_ratio) in [
        ("r/g", raw[0] / raw[1], jpeg[0] / jpeg[1]),
        ("b/g", raw[2] / raw[1], jpeg[2] / jpeg[1]),
    ] {
        assert!(
            (raw_ratio / jpeg_ratio - 1.0).abs() < 0.05,
            "{label}: RAW {raw_ratio:.3} vs JPEG {jpeg_ratio:.3}"
        );
    }
}

/// This iPhone DNG stores a BaselineExposure of +2.64 EV, and Apple's own rendering sits
/// 0.9 EV below the base look on top of it. Both go into the look's exposure, not the pixels,
/// so 1.0 stays sensor white for the clip mask.
#[test]
fn dng_baseline_exposure_goes_into_the_look() {
    let decoded = decode(&raw_fixture("IMG_4095.DNG")).unwrap();
    let Referred::Scene(look) = decoded.image.referred else {
        panic!("a DNG is scene-referred");
    };
    let added = look.exposure_ev() - BaseLook::default().exposure_ev();
    assert!((added - (2.64 - 0.9)).abs() < 0.05, "added {added}");
    assert_eq!(
        BaseLook::default().plus_exposure(added),
        look,
        "only the exposure differs from the default look"
    );
    let [_, g, _] = mean(&decoded.image);
    assert!(g < 0.05, "green mean {g} is the sensor's, not raised");
    let sony = decode(&raw_fixture("DSC00294.ARW")).unwrap();
    assert_eq!(
        sony.image.referred,
        Referred::Scene(BaseLook::default()),
        "a RAW without a baseline gets the default look"
    );
}

#[test]
fn scaled_decode_bounds_the_long_edge_and_keeps_the_mean() {
    let path = raw_fixture("P8050110.ORF");
    let full = decode(&path).unwrap();
    let small = decode_extent(&path, Extent::LongEdge(1024)).unwrap();
    assert_eq!(
        (small.image.width, small.image.height),
        (864, 648),
        "5184 / 1024 rounds up to a factor of 6"
    );
    let (a, b) = (mean(&full.image), mean(&small.image));
    for c in 0..3 {
        assert!(
            (a[c] - b[c]).abs() / a[c] < 0.01,
            "channel {c}: {} vs {}",
            a[c],
            b[c]
        );
    }
    assert_eq!(small.exif.camera, full.exif.camera);

    let untouched = decode_extent(&raw_fixture("IMG_4002.JPG"), Extent::LongEdge(10_000)).unwrap();
    assert_eq!(
        (untouched.image.width, untouched.image.height),
        (4032, 3024)
    );
}

#[test]
fn raw_extensions_are_exactly_what_rawler_decodes() {
    let mut ours: Vec<String> = Format::raw_extensions().map(str::to_uppercase).collect();
    let mut rawlers: Vec<String> = rawler::decoders::supported_extensions()
        .iter()
        .map(|e| e.to_uppercase())
        .collect();
    ours.sort();
    rawlers.sort();
    assert_eq!(ours, rawlers);
    for ext in &rawlers {
        let format = Format::from_extension(std::ffi::OsStr::new(ext));
        assert!(
            format.is_some_and(Format::is_raw),
            "{ext} classifies as RAW"
        );
    }
}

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
        let decoded = decode(&raw_fixture(name)).unwrap();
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
    let upside_down = srgb_boxes(&decode(&raw_fixture("../heic/IMG_1823.HEIC")).unwrap().image);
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
/// as pure white and black.
#[test]
fn a_limited_range_heic_with_no_colour_box_keeps_its_white_and_black() {
    for (name, want) in [
        ("white_noclr.HEIC", 1.0),
        ("white_limited_nclx.HEIC", 1.0),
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
    let at = bytes.windows(6).position(|w| w == b"Exif\0\0").unwrap();
    bytes[at + 6..at + 14].fill(0xFF);
    fs::write(&path, bytes).unwrap();
    assert_eq!(read_exif(&path).unwrap().dimensions, Some((4032, 3024)));
}

#[test]
fn a_file_that_only_claims_to_be_heic_is_refused() {
    let dir = TempDir::new("heic-junk");
    let path = dir.path().join("x.HEIC");
    fs::write(&path, b"not a HEIC at all").unwrap();
    assert!(matches!(decode(&path), Err(DecodeError::Heic { .. })));
}

#[test]
fn unknown_and_missing_files_are_typed_errors() {
    assert!(matches!(
        decode(Path::new("/nonexistent/clip.MP4")),
        Err(DecodeError::UnknownFormat(_))
    ));
    assert!(matches!(
        decode(Path::new("/nonexistent/P1.ORF")),
        Err(DecodeError::Io { .. })
    ));
    assert!(matches!(
        decode(Path::new("/nonexistent/P1.jpg")),
        Err(DecodeError::Io { .. })
    ));
}

#[test]
fn exif_summaries_match_exiftool() {
    struct Expect {
        name: &'static str,
        make: &'static str,
        model: &'static str,
        lens: &'static str,
        exposure_s: f64,
        f_number: f32,
        iso: u32,
        focal_mm: f32,
        captured: &'static str,
        dimensions: (u32, u32),
    }
    for e in [
        Expect {
            name: "DSC00294.ARW",
            make: "Sony",
            model: "ILCE-7RM5",
            lens: "FE 100-400mm F4.5-5.6 GM OSS + 1.4X Teleconverter",
            exposure_s: 1.0 / 500.0,
            f_number: 8.0,
            iso: 160,
            focal_mm: 483.0,
            captured: "2025:03:30 10:34:22 -08:00",
            dimensions: (9504, 6336),
        },
        Expect {
            name: "IMG_4095.DNG",
            make: "Apple",
            model: "iPhone 17 Pro Max",
            lens: "iPhone 17 Pro Max back camera 16.891mm f/2.8",
            exposure_s: 1.0 / 40.0,
            f_number: 2.8,
            iso: 640,
            focal_mm: 16.9,
            captured: "2026:10:04 08:04:58 -07:00",
            dimensions: (4032, 3024),
        },
        Expect {
            name: "P8050110.ORF",
            make: "OM Digital Solutions",
            model: "OM-1 Mark II",
            lens: "OM 50-200mm F2.8",
            exposure_s: 1.0 / 2000.0,
            f_number: 2.8,
            iso: 125,
            focal_mm: 200.0,
            captured: "2026:08:05 15:36:24 -08:00",
            dimensions: (5184, 3888),
        },
        Expect {
            name: "P8050110.JPG",
            make: "OM Digital Solutions",
            model: "OM-1MarkII",
            lens: "OM 50-200mm F2.8",
            exposure_s: 1.0 / 2000.0,
            f_number: 2.8,
            iso: 125,
            focal_mm: 200.0,
            captured: "2026:08:05 15:36:24 -08:00",
            dimensions: (5184, 3888),
        },
        Expect {
            name: "IMG_3324.HEIC",
            make: "Apple",
            model: "iPhone 15 Pro Max",
            lens: "iPhone 15 Pro Max back triple camera 2.22mm f/2.2",
            exposure_s: 1.0 / 40.0,
            f_number: 2.2,
            iso: 1250,
            focal_mm: 2.22,
            captured: "2025:07:26 19:36:22 -04:00",
            dimensions: (4032, 3024),
        },
    ] {
        let summary = read_exif(&raw_fixture(e.name)).unwrap();
        assert_eq!(
            summary.camera,
            Some(CameraInfo {
                make: e.make.into(),
                model: e.model.into(),
                lens: Some(e.lens.into()),
            }),
            "{}",
            e.name
        );
        let exposure = summary
            .exposure
            .unwrap_or_else(|| panic!("{}: exposure", e.name));
        assert!(
            (exposure.exposure_time_s.unwrap() - e.exposure_s).abs() < 1e-9,
            "{}",
            e.name
        );
        assert!(
            (exposure.f_number.unwrap() - e.f_number).abs() < 0.01,
            "{}",
            e.name
        );
        assert_eq!(exposure.iso, Some(e.iso), "{}", e.name);
        assert!(
            (exposure.focal_length_mm.unwrap() - e.focal_mm).abs() < 0.02,
            "{}",
            e.name
        );
        assert_eq!(exposure.exposure_bias_ev, Some(0.0), "{}", e.name);
        assert_eq!(summary.captured, captured(e.captured), "{}", e.name);
        assert_eq!(summary.dimensions, Some(e.dimensions), "{}", e.name);
    }
}

#[test]
fn exif_without_camera_tags_still_has_date_and_orientation() {
    let summary = read_exif(&raw_fixture("IMG_4002.JPG")).unwrap();
    assert_eq!(summary.camera, None);
    assert_eq!(summary.captured, captured("2026:08:30 13:37:17"));
    assert_eq!(summary.orientation, Orientation::Rotate90);
    assert_eq!(summary.dimensions, Some((4032, 3024)));
}

#[test]
fn a_file_with_no_exif_has_an_empty_summary() {
    let dir = TempDir::new("no-exif");
    let png = dir.path().join("plain.png");
    image::RgbImage::new(7, 3).save(&png).unwrap();
    let summary = read_exif(&png).unwrap();
    assert_eq!(summary.camera, None);
    assert_eq!(summary.exposure, None);
    assert_eq!(summary.captured, None);
    assert_eq!(summary.orientation, Orientation::Normal);
    assert_eq!(summary.dimensions, Some((7, 3)));
    assert_eq!(read_shot_info(&png).unwrap(), ShotInfo::default());
}

#[test]
fn a_truncated_jpeg_is_still_an_error() {
    let dir = TempDir::new("bad-exif");
    let jpeg = dir.path().join("broken.jpg");
    fs::write(&jpeg, [0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x40, b'E', b'x']).unwrap();
    assert!(read_exif(&jpeg).is_err());
    assert!(read_shot_info(&jpeg).is_err());
}

#[test]
fn rotated_raws_report_their_exif_orientation() {
    for (name, orientation) in [
        ("P8020007.ORF", Orientation::Rotate90),
        ("IMG_4103.DNG", Orientation::Rotate90),
        ("P8050110.ORF", Orientation::Normal),
    ] {
        let path = raw_fixture(name);
        assert_eq!(read_exif(&path).unwrap().orientation, orientation, "{name}");
        assert_eq!(
            decode(&path).unwrap().exif.orientation,
            orientation,
            "{name}"
        );
    }
}

#[test]
fn raw_exif_without_decoding_matches_the_decode() {
    for name in [
        "DSC00294.ARW",
        "IMG_4095.DNG",
        "IMG_4103.DNG",
        "P8020007.ORF",
        "P8050110.ORF",
    ] {
        let path = raw_fixture(name);
        assert_eq!(
            read_exif(&path).unwrap(),
            decode(&path).unwrap().exif,
            "{name}"
        );
    }
}

#[test]
fn the_scan_read_agrees_with_the_full_read_on_every_fixture() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/raw");
    let mut images = 0;
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(Format::from_extension).is_none() {
            continue;
        }
        let full = read_exif(&path).unwrap();
        assert!(full.captured.is_some(), "{}", path.display());
        assert_eq!(
            read_shot_info(&path).unwrap(),
            ShotInfo::from(full),
            "{}",
            path.display()
        );
        images += 1;
    }
    assert_eq!(images, 8, "ARW, two DNGs, two ORFs, two JPEGs, HEIC");
}

/// A RAW cut short is refused before rawler sees its picture data; its metadata still reads.
#[test]
fn a_raw_cut_short_is_an_error_not_a_panic() {
    let dir = TempDir::new("truncated");
    let whole = fs::read(raw_fixture("DSC00294.ARW")).unwrap();
    let half = dir.path().join("half.ARW");
    fs::write(&half, &whole[..whole.len() / 2]).unwrap();
    match decode(&half) {
        Err(DecodeError::Damaged { path, reason }) => {
            assert_eq!(path, half);
            assert_eq!(reason, "the file ends before its picture data does");
        }
        other => panic!("expected damage, got {other:?}"),
    }
    assert!(matches!(
        decode_extent(&half, Extent::LongEdge(256)),
        Err(DecodeError::Damaged { .. })
    ));
    let full = ShotInfo::from(read_exif(&half).unwrap());
    assert_eq!(
        read_shot_info(&half).unwrap(),
        full,
        "metadata sits before the cut"
    );
}

/// An ARW cut short whose strip claims one byte passes the checks before rawler, whose
/// decoder then slices past the file. Every entry point turns that into an error.
#[test]
fn a_raw_that_crashes_rawler_is_an_error_not_a_panic() {
    let dir = TempDir::new("crashing");
    let path = dir.path().join("crashing.ARW");
    fs::write(&path, crashing_arw()).unwrap();
    match decode(&path) {
        Err(DecodeError::Panicked {
            path: named,
            message,
        }) => {
            assert_eq!(named, path);
            assert!(!message.is_empty());
        }
        other => panic!("expected a contained panic, got {other:?}"),
    }
    assert!(matches!(
        decode_extent(&path, Extent::LongEdge(256)),
        Err(DecodeError::Panicked { .. })
    ));
}

#[test]
fn truncated_and_garbage_raws_never_panic() {
    let dir = TempDir::new("damaged");
    for name in ["DSC00294.ARW", "IMG_4095.DNG", "P8050110.ORF"] {
        let whole = fs::read(raw_fixture(name)).unwrap();
        for percent in [1, 10, 50, 90] {
            let path = dir.path().join(format!("{percent}-{name}"));
            fs::write(&path, &whole[..whole.len() * percent / 100]).unwrap();
            assert!(decode(&path).is_err(), "{}", path.display());
            let _ = read_exif(&path);
            let _ = read_shot_info(&path);
            let _ = embedded_preview(&path);
        }
    }
    let noise: Vec<u8> = (0u32..300_000)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    for name in [
        "noise.ARW",
        "noise.DNG",
        "noise.ORF",
        "noise.CR3",
        "empty.NEF",
    ] {
        let path = dir.path().join(name);
        let bytes = if name.starts_with("empty") {
            &[][..]
        } else {
            &noise
        };
        fs::write(&path, bytes).unwrap();
        assert!(decode(&path).is_err(), "{name}");
        assert!(read_exif(&path).is_err(), "{name}");
        assert!(read_shot_info(&path).is_err(), "{name}");
        assert!(embedded_preview(&path).is_err(), "{name}");
    }
}

#[test]
fn embedded_previews() {
    let arw = embedded_preview(&raw_fixture("DSC00294.ARW"))
        .unwrap()
        .unwrap();
    assert_eq!(arw.image.dimensions(), (1616, 1080));
    assert_eq!(arw.orientation, Orientation::Normal);
    for (name, orientation) in [
        ("IMG_4095.DNG", Orientation::Normal),
        ("IMG_4103.DNG", Orientation::Rotate90),
    ] {
        let path = raw_fixture(name);
        let preview = embedded_preview(&path).unwrap().expect(name);
        assert_eq!(
            preview.image.dimensions(),
            (4032, 3024),
            "{name}: IFD0's JPEG"
        );
        assert_eq!(preview.orientation, orientation, "{name}");
        let exiftool = std::process::Command::new("exiftool")
            .args(["-b", "-PreviewImage"])
            .arg(&path)
            .output()
            .unwrap()
            .stdout;
        let apple = image::load_from_memory(&exiftool).unwrap().to_rgb8();
        assert_eq!(
            preview.image, apple,
            "{name}: the same pixels exiftool extracts"
        );
    }
    for name in [
        "P8050110.ORF",
        "P8020007.ORF",
        "P8050110.JPG",
        "IMG_3324.HEIC",
    ] {
        assert!(
            embedded_preview(&raw_fixture(name)).unwrap().is_none(),
            "{name}"
        );
    }
}

#[test]
fn embedded_xmp_packets() {
    let jpeg = embedded_xmp(&raw_fixture("IMG_4002.JPG")).unwrap().unwrap();
    assert!(jpeg.starts_with("<?xpacket begin="), "{}", &jpeg[..40]);
    assert!(jpeg.contains("crs:Exposure2012=\"-0.05\""));
    xmp::parse(&jpeg).unwrap();

    let dng = embedded_xmp(&raw_fixture("IMG_4095.DNG")).unwrap().unwrap();
    assert!(dng.contains("http://ns.adobe.com/camera-raw-settings/1.0/"));
    xmp::parse(&dng).unwrap();

    let arw = embedded_xmp(&raw_fixture("DSC00294.ARW")).unwrap().unwrap();
    assert!(arw.contains("<xmp:Rating>0</xmp:Rating>"));
    assert_eq!(xmp::parse(&arw).unwrap().rating.stars(), 0);

    for name in ["P8050110.ORF", "IMG_3324.HEIC"] {
        assert_eq!(embedded_xmp(&raw_fixture(name)).unwrap(), None, "{name}");
    }
}

/// A 26-byte TIFF whose one IFD (a DNGVersion entry) names itself as the next IFD.
fn cyclic_tiff() -> Vec<u8> {
    let mut bytes = b"II".to_vec();
    bytes.extend(42u16.to_le_bytes());
    bytes.extend(8u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend([0x12, 0xC6, 1, 0, 4, 0, 0, 0, 1, 4, 0, 0]);
    bytes.extend(8u32.to_le_bytes());
    assert_eq!(bytes.len(), 26);
    bytes
}

/// Runs `read` on its own thread and fails the test if it has not returned within 10 s.
fn returns<T: Send + 'static>(what: &str, read: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(read()));
    rx.recv_timeout(std::time::Duration::from_secs(10))
        .unwrap_or_else(|_| panic!("{what} hung"))
}

/// The first 8 MB of the 61 MP ARW with one bit-rotted byte: the second count byte of
/// IFD0's Exif-IFD pointer, so the pointer names 42241 sub-IFDs of garbage.
fn bit_rotted_arw() -> Vec<u8> {
    let mut bytes = fs::read(raw_fixture("DSC00294.ARW")).unwrap();
    bytes.truncate(8 << 20);
    assert_eq!(bytes[207], 0, "the Exif pointer's count is 1");
    bytes[207] = 0xA5;
    bytes
}

#[test]
fn a_raw_whose_ifds_claim_more_than_the_file_is_refused_at_once() {
    let dir = TempDir::new("bit-rot");
    let path = dir.path().join("rot.ARW");
    fs::write(&path, bit_rotted_arw()).unwrap();
    let started = std::time::Instant::now();
    let p = path.clone();
    let info = returns("read_shot_info", move || {
        read_shot_info(&p).map_err(|e| e.to_string())
    });
    let p = path.clone();
    let exif = returns("read_exif", move || {
        read_exif(&p).map_err(|e| e.to_string())
    });
    let p = path.clone();
    let preview = returns("embedded_preview", move || embedded_preview(&p));
    let p = path.clone();
    let decoded = returns("decode", move || decode(&p).map(|_| ()));
    let p = path.clone();
    let scaled = returns("decode_scaled", move || {
        decode_extent(&p, Extent::LongEdge(64)).map(|_| ())
    });
    let took = started.elapsed();
    let expected = format!(
        "{}: its IFDs point to more sub-IFDs than any camera writes",
        path.display()
    );
    assert_eq!(info, Err(expected.clone()));
    assert_eq!(exif, Err(expected));
    for (what, result) in [
        ("preview", preview.map(|_| ())),
        ("decode", decoded),
        ("decode_scaled", scaled),
    ] {
        assert!(
            matches!(result, Err(DecodeError::Damaged { .. })),
            "{what}: {result:?}"
        );
    }
    assert!(
        took < std::time::Duration::from_secs(2),
        "refused before rawler allocates for it: {took:?}"
    );
}

#[test]
fn a_file_whose_ifd_chain_loops_is_an_error_not_a_hang() {
    let dir = TempDir::new("cyclic");
    for name in ["cycle.DNG", "cycle.ARW", "cycle.ORF", "cycle.TIF"] {
        let path = dir.path().join(name);
        fs::write(&path, cyclic_tiff()).unwrap();
        let raw = !name.ends_with("TIF");
        let p = path.clone();
        let decoded = returns(&format!("decode {name}"), move || decode(&p));
        assert!(decoded.is_err(), "{name}: {decoded:?}");
        if raw {
            assert!(
                matches!(decoded, Err(DecodeError::Damaged { .. })),
                "{name}: {decoded:?}"
            );
        }
        let p = path.clone();
        let scaled = returns(&format!("decode_scaled {name}"), move || {
            decode_extent(&p, Extent::LongEdge(64)).is_err()
        });
        assert!(scaled, "{name}");
        let p = path.clone();
        let info = returns(&format!("read_shot_info {name}"), move || {
            read_shot_info(&p).map_err(|e| e.to_string())
        });
        let p = path.clone();
        let exif = returns(&format!("read_exif {name}"), move || {
            read_exif(&p).map_err(|e| e.to_string())
        });
        if raw {
            let expected = format!("{}: its IFD chain loops back on itself", path.display());
            assert_eq!(info, Err(expected.clone()), "{name}");
            assert_eq!(exif, Err(expected), "{name}");
        }
        let p = path.clone();
        let preview = returns(&format!("embedded_preview {name}"), move || {
            embedded_preview(&p).map(|p| p.is_some())
        });
        if raw {
            assert!(
                matches!(preview, Err(DecodeError::Damaged { .. })),
                "{name}: {preview:?}"
            );
        } else {
            assert!(matches!(preview, Ok(false)), "{name}: {preview:?}");
        }
        let p = path.clone();
        let packet = returns(&format!("embedded_xmp {name}"), move || {
            embedded_xmp(&p).ok().flatten()
        });
        assert_eq!(packet, None, "{name}");
    }
}

#[test]
fn a_jpeg_cut_short_decodes_what_is_there_and_says_the_rest_is_missing() {
    let dir = TempDir::new("jpeg-cut-short");
    let bytes = fs::read(raw_fixture("IMG_4002.JPG")).unwrap();
    let path = dir.path().join("cut.JPG");
    fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
    let cut = decode(&path).unwrap();
    assert_eq!(
        cut.damage,
        Some("the file ends before its picture data does")
    );
    assert_eq!(decode(&raw_fixture("IMG_4002.JPG")).unwrap().damage, None);
    assert_eq!(decode(&raw_fixture("DSC00294.ARW")).unwrap().damage, None);
}

#[test]
fn a_position_reads_from_a_raw_as_its_file_stores_it() {
    let gps = read_exif(&raw_fixture("IMG_4095.DNG"))
        .unwrap()
        .gps
        .unwrap();
    assert_eq!(gps.latitude.hemisphere, 'N');
    assert_eq!(gps.longitude.hemisphere, 'W');
    let degrees = |angle: [(u32, u32); 3]| {
        let [d, m, s] = angle.map(|(n, d)| f64::from(n) / f64::from(d));
        d + m / 60.0 + s / 3600.0
    };
    assert!((degrees(gps.latitude.angle) - 33.099631).abs() < 1e-6);
    assert!((degrees(gps.longitude.angle) - 116.999461).abs() < 1e-6);
    let altitude = gps.altitude.unwrap();
    assert!(!altitude.below_sea_level);
    assert_eq!(
        f64::from(altitude.meters.0) / f64::from(altitude.meters.1),
        167.4
    );
    assert_eq!(
        read_exif(&raw_fixture("P8020007.ORF")).unwrap().gps,
        None,
        "a GPS IFD holding only its version is no position"
    );
    assert_eq!(read_exif(&raw_fixture("IMG_4002.JPG")).unwrap().gps, None);
}
