mod common;

use common::TempDir;
use crema_core::{CameraInfo, CaptureTime, ExposureInfo, Orientation, Rating};
use crema_io::{
    ExportFormat, JpegQuality, KeptMetadata, Rgb16Image, embedded_xmp, encode, export, read_exif,
    xmp,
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
    export(&img, ExportFormat::Tiff16, &dest).unwrap();
    let read = image::open(&dest).unwrap();
    assert!(matches!(read, image::DynamicImage::ImageRgb16(_)));
    assert_eq!(read.to_rgb16().into_raw(), img.samples());
}

#[test]
fn png_is_exact_eight_bit() {
    let dir = TempDir::new("png");
    let dest = dir.path().join("out.png");
    let img = gradient();
    export(&img, ExportFormat::Png, &dest).unwrap();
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
fn export_replaces_an_existing_file_and_leaves_no_temp_files() {
    let dir = TempDir::new("replace");
    let dest = dir.path().join("out.png");
    std::fs::write(&dest, b"old").unwrap();
    export(&gradient(), ExportFormat::Png, &dest).unwrap();
    assert_eq!(image::open(&dest).unwrap().width(), 7);
    assert_eq!(dir.entries(), ["out.png"]);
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
        captured: CaptureTime::from_civil(2026, 9, 2, 10, 15, 30),
        rating: Rating::new(4).unwrap(),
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
    std::fs::write(&kept_path, encode(&img, jpeg90(), Some(&kept())).unwrap()).unwrap();
    std::fs::write(&stripped_path, encode(&img, jpeg90(), None).unwrap()).unwrap();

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
fn a_stripped_export_carries_no_metadata() {
    let dir = TempDir::new("stripped");
    for (name, format) in [("s.jpg", jpeg90()), ("s.png", ExportFormat::Png)] {
        let path = dir.path().join(name);
        let bytes = encode(&gradient(), format, None).unwrap();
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
    let bytes = encode(&img, ExportFormat::Png, Some(&kept())).unwrap();
    let packet = png_xmp(&bytes).expect("an iTXt XMP chunk");
    assert_eq!(xmp::parse(&packet).unwrap().rating, Rating::new(4).unwrap());
    std::fs::write(&path, &bytes).unwrap();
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

#[test]
fn a_tiff_with_kept_metadata_still_writes_its_pixels() {
    let img = gradient();
    let bytes = encode(&img, ExportFormat::Tiff16, Some(&kept())).unwrap();
    assert_eq!(bytes, encode(&img, ExportFormat::Tiff16, None).unwrap());
    let read = image::load_from_memory(&bytes).unwrap();
    assert_eq!(read.to_rgb16().into_raw(), img.samples());
}

#[test]
fn an_unrated_export_keeps_rating_zero_and_partial_exif() {
    let dir = TempDir::new("partial");
    let path = dir.path().join("p.jpg");
    let metadata = KeptMetadata {
        captured: CaptureTime::from_civil(2020, 1, 2, 3, 4, 5),
        ..KeptMetadata::default()
    };
    std::fs::write(
        &path,
        encode(&gradient(), jpeg90(), Some(&metadata)).unwrap(),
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
            std::fs::write(&path, encode(&gradient(), format, Some(&metadata)).unwrap()).unwrap();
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
