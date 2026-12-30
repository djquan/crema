use super::*;

#[test]
fn render_keeps_source_metadata_only_on_request_and_can_omit_gps() {
    use crema_core::{CameraInfo, KeywordPath};
    use crema_io::{
        Coordinate, ExportFormat, Gps, KeptMetadata, Rgb16Image, Tags, encode, read_exif,
    };

    let dir = TempDir::new("render-privacy");
    let photo = dir.path().join("source.jpg");
    let source = KeptMetadata {
        camera: Some(CameraInfo {
            make: "Camera".into(),
            model: "One".into(),
            lens: None,
        }),
        gps: Some(Gps {
            latitude: Coordinate {
                hemisphere: 'S',
                angle: [(12, 1), (34, 1), (56, 1)],
            },
            longitude: Coordinate {
                hemisphere: 'W',
                angle: [(7, 1), (30, 1), (0, 1)],
            },
            altitude: None,
            time: None,
        }),
        rating: Rating::MAX,
        keywords: [KeywordPath::parse("Nature|Forest").unwrap()].into(),
        descriptive: xmp::Descriptive {
            title: Some("Forest & lake".into()),
            rights: Some("Original".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let pixels = Rgb16Image::new(16, 16, vec![32000; 16 * 16 * 3]).unwrap();
    let tags = Tags {
        kept: Some(&source),
        ..Default::default()
    };
    let bytes = encode(&pixels, ExportFormat::Jpeg(Default::default()), &tags).unwrap();
    fs::write(&photo, &bytes).unwrap();
    let render = |name: &str, extra: &[&str]| {
        let output = dir.path().join(name);
        let mut args = vec!["render", s(&photo), "--out", s(&output)];
        args.extend_from_slice(extra);
        ok(&args);
        output
    };
    let default = render("default.jpg", &[]);
    let stripped = render("stripped.jpg", &["--metadata", "strip"]);
    assert_eq!(fs::read(&default).unwrap(), fs::read(&stripped).unwrap());
    assert_eq!(read_exif(&default).unwrap().gps, None);
    assert_eq!(read_exif(&default).unwrap().camera, None);
    assert_eq!(
        xmp::read(&single(&default)).unwrap(),
        xmp::Sidecar::default()
    );
    assert!(xmp::read_descriptive(&single(&default)).unwrap().is_empty());
    for ext in ["jpg", "png", "tif"] {
        let kept = render(&format!("kept.{ext}"), &["--metadata", "keep"]);
        let omitted = render(
            &format!("omitted.{ext}"),
            &["--metadata", "no-gps", "--copyright", "New"],
        );
        assert_eq!(image::open(&kept).unwrap(), image::open(&omitted).unwrap());
        assert_eq!(
            read_exif(&kept).unwrap().gps.as_deref(),
            source.gps.as_ref()
        );
        assert_eq!(read_exif(&omitted).unwrap().gps, None);
        for (path, rights) in [(&kept, "Original"), (&omitted, "New")] {
            assert_eq!(read_exif(path).unwrap().camera, source.camera);
            let xmp = xmp::read(&single(path)).unwrap();
            assert_eq!(xmp.rating, source.rating);
            assert_eq!(xmp.keywords, source.keywords);
            let fields = xmp::read_descriptive(&single(path)).unwrap();
            assert_eq!(fields.title, source.descriptive.title);
            assert_eq!(fields.rights.as_deref(), Some(rights));
        }
    }
    assert_eq!(fs::read(&photo).unwrap(), bytes);
    assert!(!dir.path().join("source.jpg.xmp").exists());
}

#[test]
fn a_paired_jpeg_uses_its_own_camera_and_shared_sidecar_without_copying_edits() {
    let dir = TempDir::new("render-metadata-pair");
    let raw = dir.copy("P8050110.ORF");
    let photo = dir.copy_as("IMG_4002.JPG", "P8050110.JPG");
    let sidecar = dir.path().join("P8050110.xmp");
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = 1.0;
    let pair = crema_library::asset_of(&raw).unwrap().unwrap();
    assert!(matches!(pair, Asset::Pair { .. }));
    xmp::write(
        &pair,
        &SidecarChange {
            rating: Some(Rating::MAX),
            flag: Some(Flag::Picked),
            edits: Some(edits),
            ..Default::default()
        },
    )
    .unwrap();
    let original = fs::read(&sidecar).unwrap();
    let bright = dir.path().join("bright.jpg");
    let plain = dir.path().join("plain.jpg");
    ok(&[
        "render",
        s(&photo),
        "--metadata",
        "keep",
        "--out",
        s(&bright),
        "--long-edge",
        "256",
    ]);
    ok(&[
        "render",
        s(&photo),
        "--metadata",
        "keep",
        "--out",
        s(&plain),
        "--long-edge",
        "256",
        "--ignore-edits",
    ]);
    assert!(mean_luma(&bright) > mean_luma(&plain));
    for path in [plain, bright] {
        let fields = xmp::read(&single(&path)).unwrap();
        assert_eq!(fields.rating, Rating::MAX);
        assert_eq!(fields.flag, Flag::None);
        assert_eq!(fields.edits, Ok(EditParams::default()));
        assert_eq!(
            crema_io::read_exif(&path).unwrap().camera,
            crema_io::read_exif(&photo).unwrap().camera
        );
    }
    assert_eq!(fs::read(sidecar).unwrap(), original);
    assert!(!dir.path().join("P8050110.JPG.xmp").exists());
}

#[test]
fn requested_metadata_needs_a_readable_packet_even_when_ignoring_edits() {
    let dir = TempDir::new("render-metadata-bad");
    let photo = dir.path().join("photo.png");
    image::RgbImage::new(8, 8).save(&photo).unwrap();
    fs::write(dir.path().join("photo.png.xmp"), "<broken>").unwrap();
    let output = dir.path().join("out.jpg");
    for extra in [
        "--metadata",
        "--metadata unknown",
        "--metadata strip --metadata keep",
        "--metadata keep --metadata strip",
        "--metadata no-gps",
        "--metadata keep",
    ] {
        let mut args = vec!["render", s(&photo), "--out", s(&output), "--ignore-edits"];
        args.extend(extra.split_whitespace());
        let result = crema(&args);
        assert!(!result.status.success(), "{args:?}");
        let message = String::from_utf8_lossy(&result.stderr);
        if matches!(extra, "--metadata no-gps" | "--metadata keep") {
            assert!(
                message.contains(s(&photo)) && message.contains("malformed"),
                "{message}"
            );
        } else {
            assert_eq!(result.status.code(), Some(2));
        }
        assert!(!output.exists());
    }
    ok(&[
        "render",
        s(&photo),
        "--out",
        s(&output),
        "--ignore-edits",
        "--metadata",
        "strip",
    ]);
}
