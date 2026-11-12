mod common;

use crema_io::{DecodeError, encoded_preview};

#[test]
fn an_encoded_preview_refuses_a_header_claiming_gigabytes_of_pixels() {
    let dir = common::TempDir::new("preview-allocation");
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
        .encode_image(&image::RgbImage::from_pixel(
            8,
            6,
            image::Rgb([20, 60, 100]),
        ))
        .unwrap();
    let sof = bytes
        .windows(2)
        .position(|marker| marker == [0xff, 0xc0])
        .unwrap();
    bytes[sof + 5..sof + 7].copy_from_slice(&30_000u16.to_be_bytes());
    bytes[sof + 7..sof + 9].copy_from_slice(&30_000u16.to_be_bytes());
    let path = dir.path().join("huge.jpg");
    std::fs::write(&path, &bytes).unwrap();
    let error = encoded_preview(&path, 512).expect_err("oversized image is refused");
    assert!(matches!(error, DecodeError::Image { .. }), "{error}");
    assert!(error.to_string().contains("huge.jpg"), "{error}");
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}
