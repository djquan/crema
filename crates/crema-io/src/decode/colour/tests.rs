use super::*;

#[test]
fn srgb_eotf_matches_reference_points() {
    assert_eq!(srgb_eotf(0.0), 0.0);
    assert!((srgb_eotf(1.0) - 1.0).abs() < 1e-6);
    assert!((srgb_eotf(0.5) - 0.214_041_14).abs() < 1e-6);
    assert!((srgb_eotf(0.04045) - 0.04045 / 12.92).abs() < 1e-9);
    let mut previous = -1.0;
    for v in 0..=255 {
        let linear = srgb_eotf(v as f32 / 255.0);
        assert!(linear > previous, "monotone at {v}");
        previous = linear;
    }
}

#[test]
fn eight_bit_white_and_black_become_one_and_zero() {
    let img =
        DynamicImage::ImageRgb8(RgbImage::from_raw(2, 1, vec![0, 0, 0, 255, 255, 255]).unwrap());
    let linear = srgb_to_linear_image(img);
    assert_eq!(linear.pixels, vec![[0.0; 3], [1.0; 3]]);
}

#[test]
fn sixteen_bit_keeps_precision() {
    let img = DynamicImage::ImageRgb16(
        image::ImageBuffer::from_raw(1, 1, vec![32768u16, 1, 65535]).unwrap(),
    );
    let [r, g, b] = srgb_to_linear_image(img).pixels[0];
    assert!((r - srgb_eotf(32768.0 / 65535.0)).abs() < 1e-7);
    assert_eq!(g, (1.0 / 65535.0) / 12.92, "one code value survives");
    assert_eq!(b, 1.0);
}

#[test]
fn linear_tables_read_every_pixel_in_place_and_in_order() {
    let tables =
        [1.0, 2.0, 3.0].map(|scale| (0..=u16::MAX).map(|v| f32::from(v) * scale).collect());
    let pixels: Vec<u16> = (0..3_000).collect();
    let image = image::ImageBuffer::from_raw(10, 100, pixels.clone()).unwrap();
    let image = DynamicImage::ImageRgb16(image);
    let linear = through_tables(image, &tables);
    assert_eq!((linear.width, linear.height), (10, 100));
    for (seen, wanted) in linear.pixels.iter().zip(pixels.chunks(3)) {
        let scaled = [0, 1, 2].map(|c| f32::from(wanted[c]) * (c + 1) as f32);
        assert_eq!(*seen, scaled);
    }
}
