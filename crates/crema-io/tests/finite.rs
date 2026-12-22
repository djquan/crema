//! Floating-point pictures holding values no light has, which would spread through every blur
//! the pipeline runs.

mod common;

use common::TempDir;
use common::dng::{self, Photometric, long, short};
use common::icc::{ADOBE_RGB, adobe_curve, profile};
use crema_io::{decode, encoded_preview};
use image::codecs::tiff::TiffEncoder;
use image::{DynamicImage, ImageBuffer, ImageEncoder};

/// Not a number, both infinities, the largest there is, and two samples that are light.
const SAMPLES: [f32; 6] = [
    f32::NAN,
    f32::INFINITY,
    f32::NEG_INFINITY,
    f32::MAX,
    0.5,
    1.0,
];

#[test]
fn a_float_tiffs_samples_all_come_out_finite_and_the_real_ones_unchanged() {
    let dir = TempDir::new("finite-tiff");
    let curve = adobe_curve();
    let rgb = ImageBuffer::from_raw(2, 1, SAMPLES.to_vec()).unwrap();
    let rgb = DynamicImage::ImageRgb32F(rgb);
    let rgba = DynamicImage::ImageRgba32F(rgb.to_rgba32f());
    for (name, picture) in [("rgb.tif", rgb), ("rgba.tif", rgba)] {
        for tag in [None, Some(profile(b"RGB ", ADOBE_RGB, [&curve; 3]))] {
            let path = dir.path().join(name);
            let mut encoder = TiffEncoder::new(std::fs::File::create(&path).unwrap());
            if let Some(tag) = tag.clone() {
                encoder.set_icc_profile(tag).unwrap();
            }
            picture.write_with_encoder(encoder).unwrap();
            let pixels = decode(&path).unwrap().image.pixels;
            // Squared, as a variance is.
            let squares: f32 = pixels.iter().flatten().map(|v| v * v).sum();
            assert!(squares.is_finite(), "{name}: {pixels:?}");
            if tag.is_none() {
                assert_eq!(pixels[0][0], 0.0, "what is not a number is no light");
                assert!((pixels[1][1] - 0.2140).abs() < 1e-4, "{pixels:?}");
                assert!((pixels[1][2] - 1.0).abs() < 1e-6, "{pixels:?}");
            }
            encoded_preview(&path, 1).unwrap();
            encoded_preview(&path, 64).unwrap();
        }
    }
}

#[test]
fn a_float_raws_samples_all_come_out_finite() {
    const FLOAT: u16 = 3;
    let dir = TempDir::new("finite-dng");
    let path = dir.path().join("float.dng");
    let mut tags = dng::tags(16, 16, Photometric::Linear);
    tags.retain(|tag| ![258, 50717].contains(&tag.0));
    tags.push(short(258, &[32; 3]));
    tags.push(short(339, &[FLOAT; 3]));
    tags.push(long(50717, &[1; 3]));
    let samples: Vec<u16> = SAMPLES
        .iter()
        .cycle()
        .take(16 * 16 * 3)
        .flat_map(|v| {
            let bits = v.to_bits();
            [bits as u16, (bits >> 16) as u16]
        })
        .collect();
    std::fs::write(&path, dng::file(tags, &samples)).unwrap();
    let pixels = decode(&path).unwrap().image.pixels;
    let squares: f32 = pixels.iter().flatten().map(|v| v * v).sum();
    assert!(squares.is_finite(), "{:?}", &pixels[..4]);
    assert!(
        pixels.iter().flatten().any(|&v| v > 0.0),
        "some of it is light"
    );
}
