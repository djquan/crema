mod common;

use std::fs;
use std::path::Path;

use common::{TempDir, crashing_arw, raw_fixture, reference};
use crema_core::{BaseLook, CameraInfo, CaptureTime, Format, LinearImage, Orientation, Referred};
use crema_io::{
    DecodeError, Extent, ShotInfo, decode, decode_extent, embedded_preview, embedded_xmp,
    read_exif, read_shot_info, xmp,
};

/// A gray 2 by 2 picture in the TIFF variant with 64-bit offsets.
fn big_tiff() -> Vec<u8> {
    const SHORT: u16 = 3;
    const LONG: u16 = 4;
    const ENTRIES: [(u16, u16, u64); 8] = [
        (256, LONG, 2),
        (257, LONG, 2),
        (258, SHORT, 8),
        (259, SHORT, 1),
        (262, SHORT, 1),
        (273, LONG, 16 + 8 + 8 * 20 + 8),
        (278, LONG, 2),
        (279, LONG, 4),
    ];
    let mut bytes = b"II\x2b\0\x08\0\0\0".to_vec();
    bytes.extend(16_u64.to_le_bytes());
    bytes.extend((ENTRIES.len() as u64).to_le_bytes());
    for (tag, kind, value) in ENTRIES {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(kind.to_le_bytes());
        bytes.extend(1_u64.to_le_bytes());
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(0_u64.to_le_bytes());
    bytes.extend([255, 0, 0, 255]);
    bytes
}

#[test]
fn a_tiff_with_64_bit_offsets_opens() {
    let dir = TempDir::new("big-tiff");
    let path = dir.path().join("panorama.tif");
    fs::write(&path, big_tiff()).unwrap();
    let image = decode(&path).unwrap().image;
    assert_eq!((image.width, image.height), (2, 2));
    let whites: Vec<bool> = image.pixels.iter().map(|p| p[1] > 0.99).collect();
    assert_eq!(whites, [true, false, false, true]);
}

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
    for (name, (width, height)) in [
        ("DSC00294.ARW", (9504, 6336)),
        ("IMG_4095.DNG", (4032, 3024)),
        ("P8050110.ORF", reference((5184, 3888), (4608, 3456))),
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
    for (name, (width, height), orientation) in [
        (
            "P8050110.JPG",
            reference((5184, 3888), (3200, 2400)),
            Orientation::Normal,
        ),
        ("IMG_4002.JPG", (4032, 3024), Orientation::Rotate90),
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

/// The baseline and the maker's rendering go into the look, leaving 1.0 as
/// sensor white for the clip mask. ExifTool reports opposite signs for these DNGs.
#[test]
fn dng_baseline_exposure_goes_into_the_look() {
    let path = raw_fixture("IMG_4095.DNG");
    let decoded = decode(&path).unwrap();
    let Referred::Scene(look) = decoded.image.referred else {
        panic!("a DNG is scene-referred");
    };
    let added = look.exposure_ev() - BaseLook::default().exposure_ev();
    let baseline = reference(2.64, -0.302_216_77);
    assert!((added - (baseline - 0.9)).abs() < 0.05, "added {added}");
    assert_eq!(
        BaseLook::default().plus_exposure(added),
        look,
        "only the exposure differs from the default look"
    );
    if common::photos::staged().is_some() {
        let dir = TempDir::new("baseline");
        let neutral = dir.path().join("zero.DNG");
        assert!(
            std::process::Command::new("exiftool")
                .args(["-q", "-IFD0:BaselineExposure=0", "-o"])
                .arg(&neutral)
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
        let zero = decode(&neutral).unwrap().image;
        assert_eq!(
            zero.referred,
            Referred::Scene(BaseLook::default().plus_exposure(-0.9))
        );
        assert!(
            zero.pixels == decoded.image.pixels,
            "baseline changed sensor values"
        );
    } else {
        let [_, g, _] = mean(&decoded.image);
        assert!(g < 0.05, "green mean {g} is the sensor's, not raised");
    }
    drop(decoded);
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
        reference((864, 648), (768, 576))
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
    #[derive(Clone, Copy)]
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
    let heic = Expect {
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
    };
    let original = [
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
        heic,
    ];
    let olympus = Expect {
        name: "P8050110.ORF",
        make: "Olympus",
        model: "E-M10",
        lens: "M.Zuiko Digital ED 40-150mm F4.0-5.6 R",
        exposure_s: 1.0 / 2000.0,
        f_number: 4.4,
        iso: 200,
        focal_mm: 58.0,
        captured: "2017:03:18 15:54:01",
        dimensions: (4608, 3456),
    };
    let public = [
        Expect {
            name: "DSC00294.ARW",
            make: "Sony",
            model: "ILCE-7RM4",
            lens: "FE 24-70mm F4 ZA OSS",
            exposure_s: 1.0 / 5.0,
            f_number: 4.0,
            iso: 50,
            focal_mm: 25.0,
            captured: "2019:10:13 07:07:36 +02:00",
            dimensions: (9504, 6336),
        },
        Expect {
            name: "IMG_4095.DNG",
            make: "Apple",
            model: "iPhone 12 Pro",
            lens: "iPhone 12 Pro back triple camera 4.2mm f/1.6",
            exposure_s: 1.0 / 5556.0,
            f_number: 1.6,
            iso: 32,
            focal_mm: 4.2,
            captured: "2020:12:29 14:24:45 -05:00",
            dimensions: (4032, 3024),
        },
        olympus,
        Expect {
            name: "P8050110.JPG",
            make: "OLYMPUS IMAGING CORP.",
            lens: "OLYMPUS M.40-150mm F4.0-5.6 R",
            dimensions: (3200, 2400),
            ..olympus
        },
        Expect {
            dimensions: (256, 256),
            ..heic
        },
    ];
    for e in reference(original, public) {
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
    let dir = raw_fixture("IMG_4002.JPG").parent().unwrap().to_path_buf();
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
        let apple = if common::photos::staged().is_some() {
            // The public iPhone JPEG carries Display P3. Compare both in sRGB.
            let dir = TempDir::new("preview");
            let file = dir.path().join("preview.jpg");
            fs::write(&file, exiftool).unwrap();
            crema_io::encoded_preview(&file, 4032).unwrap().image
        } else {
            image::load_from_memory(&exiftool).unwrap().to_rgb8()
        };
        assert!(
            preview.image == apple,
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
    assert!((degrees(gps.latitude.angle) - reference(33.099631, 34.0596083333333)).abs() < 1e-6);
    assert!((degrees(gps.longitude.angle) - reference(116.999461, 84.681725)).abs() < 1e-6);
    let altitude = gps.altitude.unwrap();
    assert!(!altitude.below_sea_level);
    assert_eq!(
        f64::from(altitude.meters.0) / f64::from(altitude.meters.1),
        reference(167.4, 584155.0 / 2238.0)
    );
    assert_eq!(
        read_exif(&raw_fixture("P8020007.ORF")).unwrap().gps,
        None,
        "a GPS IFD holding only its version is no position"
    );
    assert_eq!(read_exif(&raw_fixture("IMG_4002.JPG")).unwrap().gps, None);
}
