//! Pictures tagged with a wide space, decoded to the light they stand for.
//!
//! The expected values come from the spaces' published definitions and not from Crema: the
//! primaries of Display P3 (0.680 0.320, 0.265 0.690, 0.150 0.060) and of Adobe RGB (1998)
//! (0.64 0.33, 0.21 0.71, 0.15 0.06), both with D65 (0.3127 0.3290) as white, so the matrix to
//! Rec.709 needs no adaptation, and the curves of sRGB and of gamma 563/256. They were worked
//! out apart from this code, with the matrices in exact fractions.

mod common;

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;

use common::TempDir;
use common::icc::{ADOBE_RGB, DISPLAY_P3, adobe_curve, profile, srgb_curve};
use crema_io::{Extent, Region, decode, decode_extent, encoded_preview};
use image::codecs::{jpeg::JpegEncoder, png::PngEncoder, tiff::TiffEncoder};
use image::{DynamicImage, ImageEncoder, Rgb, RgbImage};

/// An encoded colour, the linear Rec.709 it is, and the sRGB that shows it.
type Known = ([u8; 3], [f32; 3], [u8; 3]);

const IN_DISPLAY_P3: [Known; 4] = [
    ([200, 100, 50], [0.6788, 0.1085, 0.0137], [215, 93, 31]),
    ([90, 160, 110], [0.0462, 0.3620, 0.1416], [61, 162, 105]),
    ([230, 40, 60], [0.9645, 0.0, 0.0324], [251, 0, 50]),
    ([128, 128, 128], [0.2159, 0.2159, 0.2159], [128, 128, 128]),
];

const IN_ADOBE_RGB: [Known; 4] = [
    ([200, 100, 50], [0.7687, 0.1276, 0.0235], [227, 100, 42]),
    ([90, 160, 110], [0.0, 0.3588, 0.1487], [0, 161, 108]),
    ([230, 40, 60], [1.1077, 0.0170, 0.0426], [255, 35, 58]),
    ([128, 128, 128], [0.2196, 0.2196, 0.2196], [129, 129, 129]),
];

fn spaces() -> [(&'static str, Vec<u8>, [Known; 4]); 2] {
    let (p3, adobe) = (srgb_curve(), adobe_curve());
    [
        ("p3", profile(b"RGB ", DISPLAY_P3, [&p3; 3]), IN_DISPLAY_P3),
        (
            "adobe",
            profile(b"RGB ", ADOBE_RGB, [&adobe; 3]),
            IN_ADOBE_RGB,
        ),
    ]
}

/// `picture` at `path` in the format its extension names, tagged with `profile`.
fn write(path: &Path, picture: &DynamicImage, profile: &[u8]) {
    fn tagged(mut encoder: impl ImageEncoder, picture: &DynamicImage, profile: &[u8]) {
        encoder.set_icc_profile(profile.to_vec()).unwrap();
        picture.write_with_encoder(encoder).unwrap();
    }
    let out = BufWriter::new(File::create(path).unwrap());
    match path.extension().unwrap().to_str().unwrap() {
        "jpg" => tagged(JpegEncoder::new_with_quality(out, 100), picture, profile),
        "png" => tagged(PngEncoder::new(out), picture, profile),
        _ => tagged(TiffEncoder::new(out), picture, profile),
    }
}

fn flat(colour: [u8; 3]) -> RgbImage {
    RgbImage::from_pixel(32, 24, Rgb(colour))
}

#[test]
fn a_wide_picture_decodes_to_the_light_its_profile_says_it_is() {
    let dir = TempDir::new("icc-decode");
    for (name, profile, known) in spaces() {
        for (colour, linear, _) in known {
            let eight = DynamicImage::ImageRgb8(flat(colour));
            let sixteen = DynamicImage::ImageRgb16(eight.to_rgb16());
            // A JPEG's own rounding is up to a code value or two a channel.
            for (extension, picture, slack) in [
                ("jpg", &eight, 0.02),
                ("png", &eight, 0.002),
                ("png", &sixteen, 0.002),
                ("tif", &eight, 0.002),
                ("tif", &sixteen, 0.002),
            ] {
                let path = dir.path().join(format!("{name}.{extension}"));
                write(&path, picture, &profile);
                let square = Extent::Region(Region {
                    x: 5,
                    y: 7,
                    width: 3,
                    height: 2,
                });
                for decoded in [
                    decode(&path).unwrap(),
                    decode_extent(&path, square).unwrap(),
                ] {
                    for (got, want) in decoded.image.pixels[4].into_iter().zip(linear) {
                        assert!(
                            (got - want).abs() < slack,
                            "{name}.{extension} {colour:?}: {:?} against {linear:?}",
                            decoded.image.pixels[4]
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_wide_pictures_preview_is_its_colour_in_srgb() {
    let dir = TempDir::new("icc-preview");
    for (name, profile, known) in spaces() {
        for (colour, _, srgb) in known {
            for extension in ["jpg", "png", "tif"] {
                let path = dir.path().join(format!("{name}.{extension}"));
                write(&path, &DynamicImage::ImageRgb8(flat(colour)), &profile);
                let slack = if extension == "jpg" { 5 } else { 1 };
                for edge in [16, 512] {
                    let preview = encoded_preview(&path, edge).unwrap().image;
                    assert_eq!(preview.width(), edge.min(32));
                    let got = preview.get_pixel(3, 3).0;
                    assert!(
                        got.iter().zip(srgb).all(|(g, w)| g.abs_diff(w) <= slack),
                        "{name}.{extension} {colour:?} at {edge}: {got:?} against {srgb:?}"
                    );
                }
            }
        }
    }
}

/// sRGB itself, a profile for another kind of picture, and bytes that are no profile leave a
/// picture exactly as it is with none.
#[test]
fn a_profile_crema_cannot_use_leaves_the_picture_as_srgb() {
    let dir = TempDir::new("icc-unused");
    let picture = DynamicImage::ImageRgb8(flat([200, 100, 50]));
    let plain = dir.path().join("plain.png");
    picture.save(&plain).unwrap();
    let want = (
        decode(&plain).unwrap().image,
        encoded_preview(&plain, 512).unwrap(),
    );
    let curve = adobe_curve();
    for profile in [
        profile(b"GRAY", ADOBE_RGB, [&curve; 3]),
        profile(b"CMYK", ADOBE_RGB, [&curve; 3]),
        profile(b"RGB ", ADOBE_RGB, [&curve, b"mft2\0\0\0\0", &curve]),
        b"not a profile".to_vec(),
    ] {
        let path = dir.path().join("tagged.png");
        write(&path, &picture, &profile);
        assert_eq!(decode(&path).unwrap().image, want.0);
        assert_eq!(encoded_preview(&path, 512).unwrap(), want.1);
    }
    fs::remove_file(plain).unwrap();
}

#[test]
fn every_eight_bit_code_decodes_like_the_same_colour_in_sixteen_bits() {
    let dir = TempDir::new("curve-depth");
    let input = RgbImage::from_fn(256, 8, |x, _| {
        let v = x as u8;
        Rgb([v, 255 - v, v.wrapping_mul(13)])
    });
    let eight = DynamicImage::ImageRgba8(DynamicImage::ImageRgb8(input).to_rgba8());
    let sixteen = DynamicImage::ImageRgba16(eight.to_rgba16());
    let curves = [
        common::icc::gamma(430),
        common::icc::gamma(563),
        common::icc::gamma(650),
    ];
    let profile = profile(b"RGB ", ADOBE_RGB, curves.each_ref().map(Vec::as_slice));
    for extension in ["png", "tif"] {
        let path = dir.path().join(format!("colours.{extension}"));
        write(&path, &eight, &profile);
        let linear = decode(&path).unwrap().image;
        let preview = encoded_preview(&path, 256).unwrap().image;
        write(&path, &sixteen, &profile);
        assert_eq!(decode(&path).unwrap().image, linear);
        assert_eq!(encoded_preview(&path, 256).unwrap().image, preview);
    }
}
