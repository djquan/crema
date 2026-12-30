mod common;

use std::collections::BTreeSet;

use common::TempDir;
use crema_core::{CameraInfo, CaptureTime, ExposureInfo, KeywordPath, Orientation, Rating};
use crema_io::{
    Altitude, Coordinate, Copyright, Dpi, ExportFormat, Gps, GpsTime, JpegQuality, KeptMetadata,
    Rgb16Image, Tags, embedded_xmp, encode, export, read_exif, xmp,
};

/// A 7x5 gradient with distinct channels, so a swapped or transposed write shows up.
fn gradient() -> Rgb16Image {
    let (width, height) = (7u32, 5u32);
    let samples = (0..height)
        .flat_map(|y| {
            (0..width).flat_map(move |x| {
                [
                    (x * 9000) as u16,
                    (y * 16000) as u16,
                    (65535 - x * 4000 - y * 3000) as u16,
                ]
            })
        })
        .collect();
    Rgb16Image::new(width, height, samples).unwrap()
}

fn to8(v: u16) -> u8 {
    ((u32::from(v) * 255 + 32_767) / 65_535) as u8
}

#[test]
fn tiff_is_lossless_sixteen_bit() {
    let dir = TempDir::new("tiff");
    let dest = dir.path().join("out.tif");
    let img = gradient();
    export(&img, ExportFormat::Tiff16, &Tags::default(), &dest).unwrap();
    let read = image::open(&dest).unwrap();
    assert!(matches!(read, image::DynamicImage::ImageRgb16(_)));
    assert_eq!(read.to_rgb16().into_raw(), img.samples());
}

#[test]
fn png_is_exact_eight_bit() {
    let dir = TempDir::new("png");
    let dest = dir.path().join("out.png");
    let img = gradient();
    export(&img, ExportFormat::Png, &Tags::default(), &dest).unwrap();
    let read = image::open(&dest).unwrap();
    assert!(matches!(read, image::DynamicImage::ImageRgb8(_)));
    let expected: Vec<u8> = img.samples().iter().copied().map(to8).collect();
    assert_eq!(read.to_rgb8().into_raw(), expected);
}

#[test]
fn jpeg_quality_controls_fidelity_and_size() {
    let dir = TempDir::new("jpeg");
    let img = gradient();
    let mut sizes = Vec::new();
    for quality in [10, 95] {
        let dest = dir.path().join(format!("q{quality}.jpg"));
        export(
            &img,
            ExportFormat::Jpeg(JpegQuality::new(quality).unwrap()),
            &Tags::default(),
            &dest,
        )
        .unwrap();
        let read = image::open(&dest).unwrap().to_rgb8();
        assert_eq!(read.dimensions(), (7, 5));
        let expected: Vec<u8> = img.samples().iter().copied().map(to8).collect();
        let max_error = read
            .into_raw()
            .iter()
            .zip(&expected)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        if quality == 95 {
            assert!(max_error <= 12, "q95 max error {max_error}");
        }
        sizes.push(std::fs::metadata(&dest).unwrap().len());
    }
    assert!(
        sizes[0] < sizes[1],
        "q10 {} bytes, q95 {} bytes",
        sizes[0],
        sizes[1]
    );
}

#[test]
fn export_refuses_an_existing_file_and_leaves_its_bytes_alone() {
    let dir = TempDir::new("replace");
    let dest = dir.path().join("out.png");
    std::fs::write(&dest, b"old").unwrap();
    let error = export(&gradient(), ExportFormat::Png, &Tags::default(), &dest).unwrap_err();
    assert!(matches!(error, crema_io::ExportError::Io { source, .. }
        if source.kind() == std::io::ErrorKind::AlreadyExists));
    assert_eq!(std::fs::read(&dest).unwrap(), b"old");
    assert_eq!(dir.entries(), ["out.png"]);
}

#[cfg(unix)]
#[test]
fn export_refuses_existing_and_dangling_symlinks() {
    let dir = TempDir::new("export-links");
    let original = dir.path().join("original.png");
    std::fs::write(&original, b"original").unwrap();
    for (name, target) in [
        ("link.png", &original),
        ("dangling.png", &dir.path().join("missing.png")),
    ] {
        let dest = dir.path().join(name);
        std::os::unix::fs::symlink(target, &dest).unwrap();
        assert!(export(&gradient(), ExportFormat::Png, &Tags::default(), &dest).is_err());
        assert!(std::fs::symlink_metadata(dest).unwrap().is_symlink());
    }
    assert_eq!(std::fs::read(original).unwrap(), b"original");
    assert!(!dir.path().join("missing.png").exists());
}

#[test]
fn publishing_a_complete_file_preserves_occupied_destinations() {
    let dir = TempDir::new("publish-new");
    let source = dir.path().join("complete.tmp");
    let occupied = dir.path().join("occupied.jpg");
    std::fs::write(&source, b"completed render").unwrap();
    std::fs::write(&occupied, b"original photo").unwrap();
    let error = crema_io::publish_new(&source, &occupied).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&occupied).unwrap(), b"original photo");
    assert_eq!(std::fs::read(&source).unwrap(), b"completed render");
    let output = dir.path().join("new.jpg");
    crema_io::publish_new(&source, &output).unwrap();
    assert_eq!(std::fs::read(output).unwrap(), b"completed render");
    assert_eq!(std::fs::read(source).unwrap(), b"completed render");
}

#[test]
fn publishing_a_link_cannot_turn_an_output_into_an_alias_for_another_file() {
    let dir = TempDir::new("publish-link");
    let original = dir.path().join("photo.jpg");
    let staging = dir.path().join("complete.tmp");
    let output = dir.path().join("out.jpg");
    std::fs::write(&original, b"original photo").unwrap();
    std::os::unix::fs::symlink(&original, &staging).unwrap();
    assert!(crema_io::publish_new(&staging, &output).is_err());
    assert!(std::fs::symlink_metadata(&output).is_err());
    assert_eq!(std::fs::read(original).unwrap(), b"original photo");
}

#[test]
fn an_export_with_an_unexpected_second_name_is_not_published() {
    use std::io::Write;
    let dir = TempDir::new("export-link");
    let mut temp = crema_io::ExportTemp::new(dir.path()).unwrap();
    temp.write_all(b"completed render").unwrap();
    let other = dir.path().join("another.jpg");
    std::fs::hard_link(dir.path().join(&dir.entries()[0]), &other).unwrap();
    let output = dir.path().join("output.jpg");
    assert!(temp.publish(&output).is_err());
    drop(temp);
    assert!(!output.exists());
    assert_eq!(std::fs::read(other).unwrap(), b"completed render");
}

#[test]
fn competing_publishers_leave_exactly_one_complete_output() {
    let dir = TempDir::new("publish-race");
    let dest = dir.path().join("output.jpg");
    let barrier = std::sync::Barrier::new(2);
    let first = dir.path().join("one.tmp");
    let second = dir.path().join("two.tmp");
    std::fs::write(&first, b"first render").unwrap();
    std::fs::write(&second, b"second render").unwrap();
    let results = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            barrier.wait();
            crema_io::publish_new(&first, &dest)
        });
        let b = scope.spawn(|| {
            barrier.wait();
            crema_io::publish_new(&second, &dest)
        });
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results.into_iter().find_map(Result::err).unwrap().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    let bytes = std::fs::read(dest).unwrap();
    assert!(bytes == b"first render" || bytes == b"second render");
}

fn kept() -> KeptMetadata {
    KeptMetadata {
        camera: Some(CameraInfo {
            make: "SONY".into(),
            model: "ILCE-7RM4".into(),
            lens: Some("FE 35mm F1.4 GM".into()),
        }),
        exposure: Some(ExposureInfo {
            exposure_time_s: Some(1.0 / 250.0),
            f_number: Some(2.8),
            iso: Some(400),
            exposure_bias_ev: Some(-0.7),
            focal_length_mm: Some(35.0),
        }),
        captured: CaptureTime::from_civil(2026, 9, 2, 10, 15, 30).and_then(|t| t.at_offset(-570)),
        rating: Rating::new(4).unwrap(),
        keywords: BTreeSet::new(),
        ..KeptMetadata::default()
    }
}

fn keeping(kept: &KeptMetadata) -> Tags<'_> {
    Tags {
        kept: Some(kept),
        ..Tags::default()
    }
}

fn jpeg90() -> ExportFormat {
    ExportFormat::Jpeg(JpegQuality::new(90).unwrap())
}

/// The packet in a PNG's `XML:com.adobe.xmp` iTXt chunk.
fn png_xmp(png: &[u8]) -> Option<String> {
    let mut at = 8;
    while at + 8 <= png.len() {
        let length = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        let kind = &png[at + 4..at + 8];
        let data = &png[at + 8..at + 8 + length];
        if kind == b"iTXt" && data.starts_with(b"XML:com.adobe.xmp\0") {
            let text = &data[b"XML:com.adobe.xmp\0".len() + 4..];
            return Some(String::from_utf8(text.to_vec()).unwrap());
        }
        at += 12 + length;
    }
    None
}

#[test]
fn a_kept_jpeg_carries_exif_and_the_rating_and_the_same_pixels() {
    let dir = TempDir::new("kept-jpeg");
    let img = gradient();
    let kept_path = dir.path().join("kept.jpg");
    let stripped_path = dir.path().join("stripped.jpg");
    std::fs::write(
        &kept_path,
        encode(&img, jpeg90(), &keeping(&kept())).unwrap(),
    )
    .unwrap();
    std::fs::write(
        &stripped_path,
        encode(&img, jpeg90(), &Tags::default()).unwrap(),
    )
    .unwrap();

    let exif = read_exif(&kept_path).unwrap();
    assert_eq!(exif.camera, kept().camera);
    let exposure = exif.exposure.expect("exposure is kept");
    assert_eq!(exposure.exposure_time_s, Some(1.0 / 250.0));
    assert_eq!(exposure.f_number, Some(2.8));
    assert_eq!(exposure.iso, Some(400));
    assert_eq!(exposure.exposure_bias_ev, Some(-0.7));
    assert_eq!(exposure.focal_length_mm, Some(35.0));
    assert_eq!(exif.captured, kept().captured);
    assert_eq!(exif.dimensions, Some((7, 5)));
    assert_eq!(exif.orientation, Orientation::Normal);

    let packet = embedded_xmp(&kept_path).unwrap().expect("an XMP packet");
    assert_eq!(xmp::parse(&packet).unwrap().rating, Rating::new(4).unwrap());

    assert_eq!(
        image::open(&kept_path).unwrap().to_rgb8().into_raw(),
        image::open(&stripped_path).unwrap().to_rgb8().into_raw(),
        "metadata does not touch the pixels"
    );
}

#[test]
fn slow_shutter_speeds_and_fine_apertures_are_kept_as_they_were() {
    let dir = TempDir::new("kept-exposure");
    let path = dir.path().join("kept.jpg");
    for (seconds, f_number, focal_length) in [
        (0.6, 1.78, 6.86),
        (0.8, 5.6, 77.0),
        (0.4, 0.95, 2.22),
        (1.0 / 3.0, 11.0, 400.0),
        (1.3, 2.2, 13.5),
        (1.0 / 8000.0, 1.4, 50.0),
    ] {
        let mut kept = kept();
        let exposure = kept.exposure.as_mut().unwrap();
        exposure.exposure_time_s = Some(seconds);
        exposure.f_number = Some(f_number);
        exposure.focal_length_mm = Some(focal_length);
        std::fs::write(
            &path,
            encode(&gradient(), jpeg90(), &keeping(&kept)).unwrap(),
        )
        .unwrap();
        let read = read_exif(&path).unwrap().exposure.unwrap();
        let time = read.exposure_time_s.unwrap();
        assert!((time - seconds).abs() < 1e-9, "{time} for {seconds}");
        assert_eq!(read.f_number, Some(f_number));
        assert_eq!(read.focal_length_mm, Some(focal_length));
    }
}

#[test]
fn a_stripped_export_carries_no_metadata() {
    let dir = TempDir::new("stripped");
    for (name, format) in [("s.jpg", jpeg90()), ("s.png", ExportFormat::Png)] {
        let path = dir.path().join(name);
        let bytes = encode(&gradient(), format, &Tags::default()).unwrap();
        if matches!(format, ExportFormat::Png) {
            assert!(png_xmp(&bytes).is_none());
        }
        std::fs::write(&path, bytes).unwrap();
        let exif = read_exif(&path).unwrap();
        assert_eq!(
            (exif.camera, exif.exposure, exif.captured),
            (None, None, None)
        );
        assert_eq!(embedded_xmp(&path).unwrap(), None);
    }
}

#[test]
fn a_kept_png_carries_exif_and_the_rating_in_valid_chunks() {
    let dir = TempDir::new("kept-png");
    let path = dir.path().join("kept.png");
    let img = gradient();
    let bytes = encode(&img, ExportFormat::Png, &keeping(&kept())).unwrap();
    let packet = png_xmp(&bytes).expect("an iTXt XMP chunk");
    assert_eq!(xmp::parse(&packet).unwrap().rating, Rating::new(4).unwrap());
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(embedded_xmp(&path).unwrap(), Some(packet));
    let exif = read_exif(&path).unwrap();
    assert_eq!(exif.camera, kept().camera);
    assert_eq!(exif.captured, kept().captured);
    let expected: Vec<u8> = img.samples().iter().copied().map(to8).collect();
    assert_eq!(
        image::open(&path).unwrap().to_rgb8().into_raw(),
        expected,
        "the decoder accepts the added chunk and its CRC"
    );
}

/// Runs exiftool on `path` and returns each tag's value, `-` for a missing one, unconverted.
fn exiftool(path: &std::path::Path, tags: &[&str]) -> Vec<String> {
    let out = std::process::Command::new("exiftool")
        .args(["-s3", "-n", "-f"])
        .args(tags.iter().map(|t| format!("-{t}")))
        .arg(path)
        .output()
        .expect("exiftool must be installed for the interoperability tests");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

fn formats() -> [(ExportFormat, &'static str); 3] {
    [
        (jpeg90(), "jpg"),
        (ExportFormat::Png, "png"),
        (ExportFormat::Tiff16, "tif"),
    ]
}

/// The pixels a file decodes to, as 16-bit samples, against what `img` should decode to.
fn assert_pixels(path: &std::path::Path, format: ExportFormat, img: &Rgb16Image) {
    let read = image::open(path).unwrap();
    match format {
        ExportFormat::Tiff16 => assert_eq!(read.to_rgb16().into_raw(), img.samples()),
        ExportFormat::Png => {
            let expected: Vec<u8> = img.samples().iter().copied().map(to8).collect();
            assert_eq!(read.to_rgb8().into_raw(), expected);
        }
        ExportFormat::Jpeg(_) => assert_eq!(read.to_rgb8().dimensions(), (7, 5)),
    }
}

#[test]
fn every_format_records_its_resolution_kept_or_stripped() {
    let dir = TempDir::new("dpi");
    let img = gradient();
    let metadata = kept();
    for dpi in [72, 300, 360] {
        let dpi = Dpi::new(dpi).unwrap();
        let n = dpi.get().to_string();
        let ppm = dpi.pixels_per_metre().to_string();
        for (format, ext) in formats() {
            for kept in [None, Some(&metadata)] {
                let path = dir.path().join(format!("{n}-{}.{ext}", kept.is_some()));
                let tags = Tags {
                    dpi,
                    kept,
                    ..Tags::default()
                };
                std::fs::write(&path, encode(&img, format, &tags).unwrap()).unwrap();
                let context = format!("{ext} at {n} dpi, kept {}", kept.is_some());
                let (native, expected): (&[&str], Vec<&str>) = match format {
                    ExportFormat::Jpeg(_) => (
                        &[
                            "JFIF:XResolution",
                            "JFIF:YResolution",
                            "JFIF:ResolutionUnit",
                        ],
                        vec![&n, &n, "1"],
                    ),
                    ExportFormat::Png => (
                        &["PNG:PixelsPerUnitX", "PNG:PixelsPerUnitY", "PNG:PixelUnits"],
                        vec![&ppm, &ppm, "1"],
                    ),
                    ExportFormat::Tiff16 => (
                        &[
                            "IFD0:XResolution",
                            "IFD0:YResolution",
                            "IFD0:ResolutionUnit",
                        ],
                        vec![&n, &n, "2"],
                    ),
                };
                assert_eq!(exiftool(&path, native), expected, "{context}");
                let exif = exiftool(
                    &path,
                    &[
                        "EXIF:XResolution",
                        "EXIF:YResolution",
                        "EXIF:ResolutionUnit",
                    ],
                );
                let expected = if kept.is_some() || format == ExportFormat::Tiff16 {
                    vec![n.clone(), n.clone(), "2".to_string()]
                } else {
                    vec!["-".to_string(); 3]
                };
                assert_eq!(exif, expected, "EXIF resolution, {context}");
                assert_pixels(&path, format, &img);
            }
        }
    }
}

/// The ICC profile `path` embeds, as the `image` crate's decoder reads it.
fn icc_profile(path: &std::path::Path) -> Option<Vec<u8>> {
    use image::ImageDecoder;
    let reader = std::io::BufReader::new(std::fs::File::open(path).unwrap());
    match path.extension().unwrap().to_str().unwrap() {
        "jpg" => image::codecs::jpeg::JpegDecoder::new(reader)
            .unwrap()
            .icc_profile(),
        "png" => image::codecs::png::PngDecoder::new(reader)
            .unwrap()
            .icc_profile(),
        _ => image::codecs::tiff::TiffDecoder::new(reader)
            .unwrap()
            .icc_profile(),
    }
    .unwrap()
}

#[test]
fn every_format_embeds_the_srgb_profile_kept_or_stripped() {
    let dir = TempDir::new("icc");
    let img = gradient();
    let metadata = kept();
    let copyright = Copyright::new("© Crema").unwrap();
    let mut profiles = Vec::new();
    for (format, ext) in formats() {
        for (name, tags) in [
            ("stripped", Tags::default()),
            ("kept", keeping(&metadata)),
            (
                "copyright",
                Tags {
                    copyright: Some(&copyright),
                    ..Tags::default()
                },
            ),
        ] {
            let path = dir.path().join(format!("{name}.{ext}"));
            std::fs::write(&path, encode(&img, format, &tags).unwrap()).unwrap();
            let profile = icc_profile(&path).unwrap_or_else(|| panic!("{name}.{ext}: no profile"));
            assert_eq!(
                exiftool(
                    &path,
                    &[
                        "ICC_Profile:ProfileDescription",
                        "ICC_Profile:ProfileClass",
                        "ICC_Profile:ColorSpaceData",
                        "ICC_Profile:ProfileConnectionSpace",
                        "ICC_Profile:ProfileVersion",
                    ]
                ),
                ["sRGB IEC61966-2.1", "mntr", "RGB", "XYZ", "528"],
                "{name}.{ext}"
            );
            assert_pixels(&path, format, &img);
            profiles.push(profile);
        }
    }
    assert!(
        profiles.windows(2).all(|w| w[0] == w[1]),
        "one profile everywhere"
    );
}

#[test]
fn a_kept_position_reaches_every_format_exactly() {
    let dir = TempDir::new("gps");
    let gps = Gps {
        latitude: Coordinate {
            hemisphere: 'N',
            angle: [(33, 1), (5, 1), (3882, 100)],
        },
        longitude: Coordinate {
            hemisphere: 'W',
            angle: [(116, 1), (59, 1), (4156, 100)],
        },
        altitude: Some(Altitude {
            below_sea_level: true,
            meters: (1674, 10),
        }),
        time: Some(GpsTime {
            date: Some("2026:09:02".into()),
            time: [(17, 1), (45, 1), (305, 10)],
        }),
    };
    let metadata = KeptMetadata {
        gps: Some(gps.clone()),
        ..kept()
    };
    for (format, ext) in formats() {
        let path = dir.path().join(format!("g.{ext}"));
        let bytes = encode(&gradient(), format, &keeping(&metadata)).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            read_exif(&path).unwrap().gps.as_deref(),
            Some(&gps),
            "{ext}"
        );
        assert_eq!(
            exiftool(
                &path,
                &[
                    "GPS:GPSVersionID",
                    "GPS:GPSLatitudeRef",
                    "GPS:GPSLatitude",
                    "GPS:GPSLongitudeRef",
                    "GPS:GPSLongitude",
                    "GPS:GPSAltitudeRef",
                    "GPS:GPSAltitude",
                    "GPS:GPSTimeStamp",
                    "GPS:GPSDateStamp",
                ]
            ),
            [
                "2 3 0 0",
                "N",
                "33.0941166666667",
                "W",
                "116.994877777778",
                "1",
                "167.4",
                "17:45:30.5",
                "2026:09:02",
            ],
            "{ext}"
        );
    }

    let bare = KeptMetadata {
        gps: Some(Gps {
            altitude: None,
            time: None,
            ..gps
        }),
        ..kept()
    };
    let bytes = encode(&gradient(), jpeg90(), &keeping(&bare)).unwrap();
    let path = dir.path().join("bare.jpg");
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(read_exif(&path).unwrap().gps.as_deref(), bare.gps.as_ref());
    assert_eq!(
        exiftool(&path, &["GPS:GPSAltitude", "GPS:GPSTimeStamp"]),
        ["-", "-"]
    );

    let bytes = encode(&gradient(), jpeg90(), &keeping(&kept())).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(exiftool(&path, &["GPS:GPSVersionID"]), ["-"]);
}

#[test]
fn kept_keywords_reach_every_format_as_lightroom_writes_them() {
    let dir = TempDir::new("keywords");
    let keywords: BTreeSet<KeywordPath> = ["Animals > Birds > Duckling", "Hawaii", "Fish & <Chips"]
        .into_iter()
        .map(|k| KeywordPath::parse(k).unwrap())
        .collect();
    let metadata = KeptMetadata {
        keywords: keywords.clone(),
        ..kept()
    };
    let copyright = Copyright::new("© Crema").unwrap();
    for (format, ext) in formats() {
        let path = dir.path().join(format!("k.{ext}"));
        let tags = Tags {
            copyright: Some(&copyright),
            ..keeping(&metadata)
        };
        let bytes = encode(&gradient(), format, &tags).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let packet = match format {
            ExportFormat::Png => png_xmp(&bytes),
            _ => embedded_xmp(&path).unwrap(),
        }
        .unwrap();
        let sidecar = xmp::parse(&packet).unwrap();
        assert_eq!(sidecar.keywords, keywords, "{ext}");
        assert_eq!(sidecar.rating, Rating::new(4).unwrap(), "{ext}");
        let out = std::process::Command::new("exiftool")
            .args([
                "-s3",
                "-sep",
                ", ",
                "-XMP-dc:Subject",
                "-XMP-lr:HierarchicalSubject",
            ])
            .args(["-XMP-dc:Rights"])
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "Animals, Birds, Duckling, Fish & <Chips, Hawaii\n\
             Animals|Birds|Duckling, Fish & <Chips, Hawaii\n\
             © Crema\n",
            "{ext}"
        );
    }
    let flat = KeptMetadata {
        keywords: [KeywordPath::parse("Hawaii").unwrap()].into(),
        ..kept()
    };
    let packet =
        png_xmp(&encode(&gradient(), ExportFormat::Png, &keeping(&flat)).unwrap()).unwrap();
    assert!(packet.contains("<dc:subject>"));
    assert!(
        !packet.contains("hierarchicalSubject"),
        "flat keywords need no hierarchy, as in a sidecar"
    );
    let none =
        png_xmp(&encode(&gradient(), ExportFormat::Png, &keeping(&kept())).unwrap()).unwrap();
    assert!(!none.contains("dc:subject") && !none.contains("hierarchicalSubject"));
}

#[test]
fn exiftool_validates_every_format_kept_or_stripped() {
    let dir = TempDir::new("validate");
    let metadata = KeptMetadata {
        keywords: [KeywordPath::parse("Animals > Dog").unwrap()].into(),
        ..kept()
    };
    let copyright = Copyright::new("© Crema").unwrap();
    for (format, ext) in formats() {
        for (name, tags) in [
            ("stripped", Tags::default()),
            ("kept", keeping(&metadata)),
            (
                "copyright",
                Tags {
                    copyright: Some(&copyright),
                    ..Tags::default()
                },
            ),
            (
                "both",
                Tags {
                    copyright: Some(&copyright),
                    ..keeping(&metadata)
                },
            ),
        ] {
            let path = dir.path().join(format!("{name}.{ext}"));
            std::fs::write(&path, encode(&gradient(), format, &tags).unwrap()).unwrap();
            let out = std::process::Command::new("exiftool")
                .args(["-validate", "-warning", "-error", "-a", "-s3"])
                .arg(&path)
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8(out.stdout).unwrap(),
                "OK\n",
                "{name}.{ext}"
            );
        }
    }
}

/// The bytes of an EXIF ASCII tag as written, and the XMP rights, read by exiftool.
fn exif_bytes_and_rights(path: &std::path::Path, tag: &str) -> (Vec<u8>, String) {
    let raw = std::process::Command::new("exiftool")
        .args(["-b", &format!("-EXIF:{tag}")])
        .arg(path)
        .output()
        .unwrap()
        .stdout;
    (raw, exiftool(path, &["XMP-dc:Rights"]).remove(0))
}

#[test]
fn exif_ascii_tags_hold_only_ascii_and_xmp_keeps_the_text() {
    let dir = TempDir::new("ascii");
    let lens = KeptMetadata {
        camera: Some(CameraInfo {
            make: "Leica".into(),
            model: "Q3 Ångström".into(),
            lens: Some("Summilux 1:1.7/28 ASPH. 山".into()),
        }),
        ..kept()
    };
    for (text, exif) in [
        ("© 2026 Dan Quan", &b"(C) 2026 Dan Quan"[..]),
        ("Zoë Ångström ® ™", b"Zoe Angstrom (R) TM"),
        ("© 2026 山田 太郎", b""),
        ("plain", b"plain"),
    ] {
        let copyright = Copyright::new(text).unwrap();
        for (format, ext) in formats() {
            let path = dir.path().join(format!("c.{ext}"));
            let tags = Tags {
                copyright: Some(&copyright),
                ..keeping(&lens)
            };
            std::fs::write(&path, encode(&gradient(), format, &tags).unwrap()).unwrap();
            let (raw, rights) = exif_bytes_and_rights(&path, "Copyright");
            assert_eq!(raw, exif, "{text} in {ext}");
            assert_eq!(rights, text, "XMP keeps {text} in {ext}");
            assert_eq!(
                exif_bytes_and_rights(&path, "Model").0,
                b"Q3 Angstrom",
                "{ext}"
            );
            assert_eq!(exif_bytes_and_rights(&path, "LensModel").0, b"", "{ext}");
        }
    }
}

#[test]
fn pixels_per_metre_round_to_the_nearest() {
    let ppm: Vec<u32> = Dpi::PRESETS.iter().map(|d| d.pixels_per_metre()).collect();
    assert_eq!(ppm, [2835, 3780, 5906, 9449, 11811, 14173]);
    assert_eq!(Dpi::default().get(), 300);
}

#[test]
fn a_copyright_is_written_to_exif_and_xmp_whether_or_not_metadata_is_kept() {
    let dir = TempDir::new("copyright");
    let img = gradient();
    let copyright = Copyright::new("  © 2026 Dan Quan & <Friends> \"Studio\"  ").unwrap();
    assert_eq!(copyright.as_str(), "© 2026 Dan Quan & <Friends> \"Studio\"");
    let metadata = kept();
    for (format, ext) in formats() {
        for kept in [None, Some(&metadata)] {
            let path = dir.path().join(format!("c-{}.{ext}", kept.is_some()));
            let tags = Tags {
                copyright: Some(&copyright),
                kept,
                ..Tags::default()
            };
            std::fs::write(&path, encode(&img, format, &tags).unwrap()).unwrap();
            let context = format!("{ext}, kept {}", kept.is_some());
            assert_eq!(
                exiftool(
                    &path,
                    &[
                        "EXIF:Copyright",
                        "XMP-dc:Rights",
                        "XMP-xmpRights:Marked",
                        "XMP-xmp:Rating",
                        "EXIF:Make",
                    ]
                ),
                [
                    "(C) 2026 Dan Quan & <Friends> \"Studio\"",
                    copyright.as_str(),
                    "True",
                    if kept.is_some() { "4" } else { "-" },
                    if kept.is_some() { "SONY" } else { "-" },
                ],
                "{context}"
            );
            assert_pixels(&path, format, &img);
        }
    }
}

#[test]
fn without_a_copyright_none_is_written() {
    let dir = TempDir::new("no-copyright");
    for (format, ext) in formats() {
        for kept in [None, Some(&kept())] {
            let path = dir.path().join(format!("n-{}.{ext}", kept.is_some()));
            let tags = Tags {
                kept,
                ..Tags::default()
            };
            std::fs::write(&path, encode(&gradient(), format, &tags).unwrap()).unwrap();
            assert_eq!(
                exiftool(
                    &path,
                    &["EXIF:Copyright", "XMP-dc:Rights", "XMP-xmpRights:Marked"]
                ),
                ["-", "-", "-"],
                "{ext}, kept {}",
                kept.is_some()
            );
        }
    }
}

#[test]
fn the_copyright_packet_still_parses_for_the_rating() {
    let dir = TempDir::new("copyright-rating");
    let path = dir.path().join("r.jpg");
    let copyright = Copyright::new("Dan").unwrap();
    let metadata = kept();
    let tags = Tags {
        copyright: Some(&copyright),
        ..keeping(&metadata)
    };
    std::fs::write(&path, encode(&gradient(), jpeg90(), &tags).unwrap()).unwrap();
    let packet = embedded_xmp(&path).unwrap().expect("an XMP packet");
    assert_eq!(xmp::parse(&packet).unwrap().rating, Rating::new(4).unwrap());
}

#[test]
fn a_kept_tiff_carries_exif_and_the_rating_and_lossless_pixels() {
    let dir = TempDir::new("kept-tiff");
    let path = dir.path().join("kept.tif");
    let img = gradient();
    std::fs::write(
        &path,
        encode(&img, ExportFormat::Tiff16, &keeping(&kept())).unwrap(),
    )
    .unwrap();
    assert_eq!(
        exiftool(
            &path,
            &[
                "Make",
                "Model",
                "LensModel",
                "ISO",
                "DateTimeOriginal",
                "Rating",
                "BitsPerSample",
            ]
        ),
        [
            "SONY",
            "ILCE-7RM4",
            "FE 35mm F1.4 GM",
            "400",
            "2026:09:02 10:15:30",
            "4",
            "16 16 16",
        ]
    );
    assert_pixels(&path, ExportFormat::Tiff16, &img);
}

#[test]
fn a_tiff_spanning_many_strips_reads_back_whole() {
    let (width, height) = (300u32, 1000u32);
    let samples = (0..width * height * 3)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 16) as u16)
        .collect();
    let img = Rgb16Image::new(width, height, samples).unwrap();
    let bytes = encode(&img, ExportFormat::Tiff16, &Tags::default()).unwrap();
    let read = image::load_from_memory(&bytes).unwrap();
    assert_eq!(read.to_rgb16().into_raw(), img.samples());
}

#[test]
fn an_unrated_export_keeps_rating_zero_and_partial_exif() {
    let dir = TempDir::new("partial");
    let path = dir.path().join("p.jpg");
    let metadata = KeptMetadata {
        captured: CaptureTime::from_civil(2020, 1, 2, 3, 4, 5).and_then(|t| t.at_offset(345)),
        ..KeptMetadata::default()
    };
    std::fs::write(
        &path,
        encode(&gradient(), jpeg90(), &keeping(&metadata)).unwrap(),
    )
    .unwrap();
    let exif = read_exif(&path).unwrap();
    assert_eq!(exif.camera, None);
    assert_eq!(exif.captured, metadata.captured);
    let packet = embedded_xmp(&path).unwrap().unwrap();
    assert_eq!(xmp::parse(&packet).unwrap().rating, Rating::UNRATED);
}

/// EXIF's ISO tag is a SHORT, so above 65535 it holds 65535 and the real value goes to
/// ISOSpeed (a LONG) with SensitivityType 3, as EXIF 2.3 specifies. exiftool and Crema both
/// read the real value back.
#[test]
fn an_iso_above_65535_survives_export() {
    let dir = TempDir::new("high-iso");
    for iso in [400u32, 65_535, 65_536, 102_400, 4_000_000] {
        let mut metadata = kept();
        metadata.exposure.as_mut().unwrap().iso = Some(iso);
        for (format, name) in [(jpeg90(), "out.jpg"), (ExportFormat::Png, "out.png")] {
            let path = dir.path().join(name);
            std::fs::write(
                &path,
                encode(&gradient(), format, &keeping(&metadata)).unwrap(),
            )
            .unwrap();
            assert_eq!(
                read_exif(&path).unwrap().exposure.unwrap().iso,
                Some(iso),
                "{name} at ISO {iso}"
            );
            let out = std::process::Command::new("exiftool")
                .args([
                    "-s3",
                    "-n",
                    "-f",
                    "-EXIF:ISO",
                    "-EXIF:SensitivityType",
                    "-EXIF:ISOSpeed",
                ])
                .arg(&path)
                .output()
                .expect("exiftool must be installed for the interoperability test");
            let fields: Vec<String> = String::from_utf8(out.stdout)
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect();
            let expected = if iso > 65_535 {
                vec!["65535".to_string(), "3".to_string(), iso.to_string()]
            } else {
                vec![iso.to_string(), "-".to_string(), "-".to_string()]
            };
            assert_eq!(
                fields, expected,
                "{name} at ISO {iso}: ISO, SensitivityType, ISOSpeed"
            );
        }
    }
}

#[test]
fn keywords_past_a_jpeg_segment_are_refused_and_other_formats_keep_them() {
    let keywords: BTreeSet<KeywordPath> = (0..1000)
        .map(|n| {
            KeywordPath::parse(&format!(
                "Places > Europe > France > Paris > Arrondissement {n}"
            ))
            .unwrap()
        })
        .collect();
    let metadata = KeptMetadata {
        keywords: keywords.clone(),
        ..kept()
    };
    let refused = encode(&gradient(), jpeg90(), &keeping(&metadata)).unwrap_err();
    let message = refused.to_string();
    assert!(
        matches!(refused, crema_io::ExportError::XmpTooLarge { bytes } if bytes > 65_502),
        "{message}"
    );
    assert!(
        message.contains("TIFF or PNG"),
        "says what works instead: {message}"
    );

    let dir = TempDir::new("many-keywords");
    for (format, ext) in [(ExportFormat::Png, "png"), (ExportFormat::Tiff16, "tif")] {
        let bytes = encode(&gradient(), format, &keeping(&metadata)).unwrap();
        let path = dir.path().join(format!("many.{ext}"));
        std::fs::write(&path, &bytes).unwrap();
        let packet = match format {
            ExportFormat::Png => png_xmp(&bytes),
            _ => embedded_xmp(&path).unwrap(),
        }
        .unwrap();
        assert_eq!(xmp::parse(&packet).unwrap().keywords, keywords, "{ext}");
    }

    let fits: BTreeSet<KeywordPath> = keywords.into_iter().take(400).collect();
    let metadata = KeptMetadata {
        keywords: fits,
        ..kept()
    };
    assert!(encode(&gradient(), jpeg90(), &keeping(&metadata)).is_ok());
}

#[test]
fn a_streamed_export_matches_the_encoded_bytes_in_every_format() {
    let dir = TempDir::new("export-stream");
    let metadata = kept();
    let tags = keeping(&metadata);
    let image = gradient();
    for (format, ext) in formats() {
        let path = dir.path().join(format!("image.{ext}"));
        let expected = encode(&image, format, &tags).unwrap();
        export(&image, format, &tags, &path).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), expected);
    }
}

#[test]
fn a_destination_taken_after_preflight_is_never_overwritten() {
    use std::io::Write;
    let dir = TempDir::new("export-after-preflight");
    let dest = dir.path().join("out.tif");
    crema_io::ensure_destination_free(&dest).unwrap();
    let mut temp = crema_io::ExportTemp::new(dir.path()).unwrap();
    temp.write_all(b"completed").unwrap();
    std::fs::write(&dest, b"new file").unwrap();
    assert_eq!(
        temp.publish(&dest).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    drop(temp);
    assert_eq!(std::fs::read(&dest).unwrap(), b"new file");
    assert_eq!(dir.entries(), ["out.tif"]);
}

#[test]
fn moving_the_destination_before_a_single_export_leaves_both_folders_empty() {
    use std::fs;
    let dir = TempDir::new("single-folder-moved");
    let chosen = dir.path().join("prints");
    let moved = dir.path().join("moved");
    fs::create_dir(&chosen).unwrap();
    let path = chosen.join("print.tif");
    let target = crema_io::ExportTarget::new(&path).unwrap();
    fs::rename(&chosen, &moved).unwrap();
    fs::create_dir(&chosen).unwrap();
    let error = target
        .write(&gradient(), ExportFormat::Tiff16, &Tags::default(), || {
            Ok(())
        })
        .unwrap_err();
    assert!(error.to_string().contains("destination folder changed"));
    for folder in [chosen, moved] {
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    }
}

#[test]
fn changing_a_folder_link_after_encoding_does_not_redirect_the_export() {
    use std::fs;
    use std::os::unix::fs::symlink;
    let dir = TempDir::new("single-folder-link");
    let selected = dir.path().join("prints");
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    symlink(&first, &selected).unwrap();
    let path = selected.join("print.png");
    let target = crema_io::ExportTarget::new(&path).unwrap();
    let error = target
        .write(&gradient(), ExportFormat::Png, &Tags::default(), || {
            assert_eq!(fs::read_dir(&first)?.count(), 1);
            assert!(!path.exists());
            fs::remove_file(&selected)?;
            symlink(&second, &selected)
        })
        .unwrap_err();
    assert!(error.to_string().contains("destination folder changed"));
    for folder in [first, second] {
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
    }
}

#[test]
fn a_trailing_slash_never_turns_a_folder_path_into_a_file() {
    let dir = TempDir::new("export-slash");
    for name in ["copy.jpg/", "copy.jpg/."] {
        let path = dir.path().join(name);
        assert!(crema_io::ExportTarget::new(&path).is_err());
    }
    assert!(dir.entries().is_empty());
}
