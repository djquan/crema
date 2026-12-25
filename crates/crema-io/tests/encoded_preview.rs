mod common;

use std::fs;
use std::io::{Seek, SeekFrom, Write};

use crema_io::{DecodeError, Extent, Region, decode, decode_extent, encoded_preview};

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
    fs::write(&path, &bytes).unwrap();
    let error = encoded_preview(&path, 512).expect_err("oversized image is refused");
    assert!(matches!(error, DecodeError::Damaged { .. }), "{error}");
    assert!(error.to_string().contains("huge.jpg"), "{error}");
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn a_jpeg_cut_short_is_known_for_one_whatever_its_extension() {
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode_image(&image::RgbImage::from_fn(64, 64, |x, y| {
            image::Rgb([(x * 4) as u8, (y * 4) as u8, 90])
        }))
        .unwrap();
    let dir = common::TempDir::new("cut-jpeg");
    for extension in ["jpg", "png", "tif"] {
        let path = dir.path().join(format!("a.{extension}"));
        fs::write(&path, &jpeg).unwrap();
        encoded_preview(&path, 512).unwrap();
        assert_eq!(decode(&path).unwrap().damage, None);
        fs::write(&path, &jpeg[..jpeg.len() * 3 / 4]).unwrap();
        let error = encoded_preview(&path, 512).expect_err("half a picture is no preview");
        assert!(matches!(error, DecodeError::Damaged { .. }), "{error}");
        assert!(decode(&path).unwrap().damage.is_some(), "{extension}");
    }
}

#[test]
fn a_picture_of_another_format_under_a_photos_name_is_refused_by_what_it_is() {
    let gif =
        b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xFF\xFF\xFF,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
    let mut bmp =
        b"BM\x3A\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x01\0\0\0\x01\0\0\0\x01\0\x18\0".to_vec();
    bmp.resize(58, 0);
    let dir = common::TempDir::new("other-format");
    for (extension, bytes, found) in [
        ("jpg", &gif[..], "Gif"),
        ("png", &bmp, "Bmp"),
        ("tif", &gif[..], "Gif"),
    ] {
        let path = dir.path().join(format!("a.{extension}"));
        fs::write(&path, bytes).unwrap();
        for error in [
            decode(&path).unwrap_err(),
            encoded_preview(&path, 512).unwrap_err(),
        ] {
            assert!(
                matches!(error, DecodeError::Unimplemented { .. }),
                "{error:?}"
            );
            assert!(error.to_string().contains(found), "{error}");
        }
    }
}

/// 16-bit RGB in one strip, black but for its last pixel. The file is sparse, so it costs no
/// disk.
fn write_one_strip_tiff(path: &std::path::Path, width: u32, height: u32, last: [u16; 3]) {
    const LONG: u16 = 4;
    const SHORT: u16 = 3;
    let bytes = width * height * 6;
    let bits_at = 8 + 2 + 9 * 12 + 4;
    let pixels_at = bits_at + 6;
    let tags: [(u16, u16, u32, u32); 9] = [
        (256, LONG, 1, width),
        (257, LONG, 1, height),
        (258, SHORT, 3, bits_at),
        (259, SHORT, 1, 1),
        (262, SHORT, 1, 2),
        (273, LONG, 1, pixels_at),
        (277, SHORT, 1, 3),
        (278, LONG, 1, height),
        (279, LONG, 1, bytes),
    ];
    let mut head = b"II*\0\x08\0\0\0".to_vec();
    head.extend((tags.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in tags {
        head.extend(tag.to_le_bytes());
        head.extend(kind.to_le_bytes());
        head.extend(count.to_le_bytes());
        head.extend(value.to_le_bytes());
    }
    head.extend([0; 4]);
    head.extend([16u16; 3].iter().flat_map(|v| v.to_le_bytes()));
    let mut file = fs::File::create(path).unwrap();
    file.write_all(&head).unwrap();
    file.seek(SeekFrom::Start(u64::from(pixels_at + bytes - 6)))
        .unwrap();
    file.write_all(&last.map(u16::to_le_bytes).concat())
        .unwrap();
}

#[test]
fn a_forty_five_megapixel_sixteen_bit_tiff_opens_and_gets_a_preview() {
    let dir = common::TempDir::new("large-tiff");
    let path = dir.path().join("large.tif");
    let (width, height) = (8192, 5464);
    assert!(u64::from(width * height) * 6 > 256 << 20);
    write_one_strip_tiff(&path, width, height, [65535, 0, 65535]);

    let corner = Extent::Region(Region {
        x: width - 2,
        y: height - 1,
        width: 2,
        height: 1,
    });
    let decoded = decode_extent(&path, corner).unwrap();
    assert_eq!(decoded.exif.dimensions, Some((width, height)));
    assert_eq!(decoded.image.pixels, [[0.0; 3], [1.0, 0.0, 1.0]]);

    let preview = encoded_preview(&path, 512).unwrap();
    assert_eq!(preview.image.width(), 512);
}

#[test]
fn a_jpeg_missing_half_its_scan_is_refused_even_with_an_end_marker() {
    let temp = common::TempDir::new("short-scan");
    let path = temp.path().join("input.jpg");
    image::RgbImage::from_fn(512, 512, |x, y| image::Rgb([(x * y) as u8, 240, 30]))
        .save(&path)
        .unwrap();
    let mut data = fs::read(&path).unwrap();
    data.truncate(data.len() / 2);
    data.extend([0xff, 0xd9]);
    fs::write(&path, &data).unwrap();
    for error in [
        decode(&path).unwrap_err(),
        encoded_preview(&path, 128).unwrap_err(),
    ] {
        assert!(matches!(error, DecodeError::Damaged { .. }), "{error}");
        assert!(error.to_string().contains("input.jpg"), "{error}");
    }
    assert_eq!(fs::read(path).unwrap(), data);
}

#[test]
fn a_camera_reference_is_measured_from_its_upright_top_left() {
    use crema_io::{encoded_reference, image_orientation};
    use image::ImageEncoder;
    let dir = common::TempDir::new("upright-reference");
    let path = dir.path().join("turned.jpg");
    let source = image::RgbImage::from_fn(79, 47, |x, y| {
        image::Rgb([(x * 7) as u8, (y * 11) as u8, (x * y) as u8])
    });
    for tag in 1..=8 {
        let field = exif::Field {
            tag: exif::Tag::Orientation,
            ifd_num: exif::In::PRIMARY,
            value: exif::Value::Short(vec![tag]),
        };
        let mut fields = std::io::Cursor::new(Vec::new());
        let mut writer = exif::experimental::Writer::new();
        writer.push_field(&field);
        writer.write(&mut fields, false).unwrap();
        let mut jpeg = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut jpeg);
        encoder.set_exif_metadata(fields.into_inner()).unwrap();
        encoder.encode_image(&source).unwrap();
        fs::write(&path, jpeg).unwrap();
        let mut upright =
            image::DynamicImage::ImageRgb8(encoded_preview(&path, 100).unwrap().image);
        let orientation = crema_core::Orientation::from_exif(u32::from(tag));
        upright.apply_orientation(image_orientation(orientation));
        let expected = upright.thumbnail(17, 17).into_rgb8();
        assert!(
            encoded_reference(&path, 17).unwrap() == expected,
            "orientation {tag}"
        );
    }
}
