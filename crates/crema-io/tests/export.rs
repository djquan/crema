mod common;

use common::TempDir;
use crema_io::{ExportFormat, JpegQuality, Rgb16Image, export};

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
