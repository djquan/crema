use super::super::{has_tonal_range, picture_rect};
use super::*;
use crate::decode::{
    box_downsample,
    tests::{cut, largest_difference, pixels},
};
use crema_core::LinearImage;

/// A `w`×`h` linear (three samples per pixel) RAW whose sensor pixel (x, y) holds red
/// 1000 x, green 1000 y, blue 30000, for sensor pixels from `origin` on.
fn linear_raw(origin: (usize, usize), (w, h): (usize, usize)) -> RawImage {
    let data = (origin.1..origin.1 + h)
        .flat_map(|y| {
            (origin.0..origin.0 + w).flat_map(move |x| [1000 * x as u16, 1000 * y as u16, 30000])
        })
        .collect();
    RawImage::new(
        rawler::decoders::Camera::new(),
        rawler::pixarray::PixU16::new_with(data, w * 3, h),
        3,
        [0.8, 1.0, 1.4, f32::NAN],
        RawPhotometricInterpretation::LinearRaw,
        Some(rawler::rawimage::BlackLevel::new(&[0u16; 3], 1, 1, 3)),
        Some(rawler::rawimage::WhiteLevel::new(vec![65535; 3])),
        false,
    )
}

#[test]
fn a_raw_whose_white_level_is_not_above_its_black_level_has_no_range() {
    let mut raw = linear_raw((0, 0), (4, 4));
    assert!(has_tonal_range(&raw));
    raw.blacklevel = rawler::rawimage::BlackLevel::new(&[100u16, 100, 100], 1, 1, 3);
    raw.whitelevel = rawler::rawimage::WhiteLevel::new(vec![101, 101, 101]);
    assert!(has_tonal_range(&raw));
    raw.whitelevel = rawler::rawimage::WhiteLevel::new(vec![100, 101, 101]);
    assert!(!has_tonal_range(&raw));
    raw.whitelevel = rawler::rawimage::WhiteLevel::new(vec![50, 50, 50]);
    assert!(!has_tonal_range(&raw));
}

#[test]
fn a_linear_raw_is_cut_to_its_active_area_and_default_crop_where_they_lie() {
    let rect = |x, y, w, h| Rect::new(Point::new(x, y), Dim2::new(w, h));
    let active = rect(4, 6, 30, 20);
    for (crop, cut) in [
        (None, active),
        (Some(rect(7, 9, 20, 10)), rect(7, 9, 20, 10)),
    ] {
        let mut raw = linear_raw((0, 0), (40, 30));
        raw.active_area = Some(active);
        raw.crop_area = crop;
        assert!(
            HalfSize::of(&raw, pixels(1), picture_rect(&raw)).is_none(),
            "only a mosaic develops at half size"
        );
        let reference = linear_raw((cut.p.x, cut.p.y), (cut.d.w, cut.d.h));
        let got = developed(raw, Extent::Full);
        let want = developed(reference, Extent::Full);
        assert_eq!(
            (got.width as usize, got.height as usize),
            (cut.d.w, cut.d.h),
            "{crop:?}"
        );
        let worst = largest_difference(&got, &want);
        assert!(
            worst < 1e-6,
            "{crop:?}: the develop is off the sensor by {worst}"
        );
    }
}

fn developed(raw: RawImage, extent: Extent) -> LinearImage {
    let full = picture_rect(&raw);
    let Intermediate::ThreeColor(rgb) = develop(raw, full, extent).unwrap() else {
        panic!("three colors");
    };
    LinearImage::new(dim_u32(rgb.width), dim_u32(rgb.height), rgb.into_inner()).unwrap()
}

/// A linear RAW's scaled samples as an image.
fn samples(raw: &RawImage) -> LinearImage {
    let RawImageData::Float(data) = &raw.data else {
        panic!("cut to floats");
    };
    let pixels = data.as_chunks::<3>().0.to_vec();
    LinearImage::new(dim_u32(raw.width), dim_u32(raw.height), pixels).unwrap()
}

#[test]
fn a_linear_raw_is_averaged_down_before_it_develops() {
    let active = Rect::new(Point::new(3, 2), Dim2::new(31, 23));
    let mut raw = linear_raw((0, 0), (40, 30));
    raw.active_area = Some(active);
    let whole = samples(&cut_linear(raw.clone(), active, 1).unwrap());
    assert_eq!((whole.width, whole.height), (31, 23));
    assert_eq!(
        whole.pixels[0],
        [3000.0 / 65535.0, 2000.0 / 65535.0, 30000.0 / 65535.0],
        "black 0 and white 65535 scale to 0 and 1"
    );
    for factor in [2, 3, 4, 31] {
        let shrunk = cut_linear(raw.clone(), active, factor).unwrap();
        assert_eq!((shrunk.active_area, shrunk.crop_area), (None, None));
        let worst = largest_difference(&samples(&shrunk), &box_downsample(&whole, factor));
        assert!(worst < 1e-6, "{factor}: off by {worst}");
    }
    for (extent, factor) in [
        (pixels(31 * 23), 1),
        (pixels(16 * 12), 2),
        (pixels(16 * 12 - 1), 3),
        (Extent::LongEdge(8), 4),
    ] {
        let shrunk = developed(raw.clone(), extent);
        assert_eq!(
            (shrunk.width, shrunk.height),
            (31u32.div_ceil(factor), 23u32.div_ceil(factor)),
            "{extent:?}"
        );
    }
}

#[test]
fn a_linear_raw_developed_in_strips_is_the_whole_develop() {
    let w = 7;
    let h = 2 * STRIP_BYTES / (w * 3 * size_of::<f32>()) + 3;
    let mut raw = linear_raw((0, 0), (w, 1));
    let data = (0..w * h * 3).map(|i| (i * 7919 % 60_000) as u16).collect();
    raw.data = RawImageData::Integer(data);
    raw.height = h;
    let sensor = RawDevelop::new_with(SENSOR_COLORS)
        .develop_intermediate(&raw)
        .unwrap();
    let whole = true_colors(sensor, raw.clone()).unwrap();
    let strips = develop_in_strips(raw).unwrap();
    let (Intermediate::ThreeColor(whole), Intermediate::ThreeColor(strips)) = (whole, strips)
    else {
        panic!("three colors");
    };
    assert_eq!((strips.width, strips.height), (whole.width, whole.height));
    assert!(
        strips.data == whole.data,
        "strip by strip is pixel for pixel"
    );
}

#[test]
fn a_region_of_a_linear_raw_is_that_part_of_its_full_develop() {
    let mut raw = linear_raw((0, 0), (40, 30));
    raw.crop_area = Some(Rect::new(Point::new(5, 4), Dim2::new(30, 20)));
    let full = developed(raw.clone(), Extent::Full);
    for region in [
        Region {
            x: 0,
            y: 0,
            width: 30,
            height: 20,
        },
        Region {
            x: 7,
            y: 3,
            width: 9,
            height: 11,
        },
        Region {
            x: 29,
            y: 19,
            width: 1,
            height: 1,
        },
    ] {
        let part = developed(raw.clone(), Extent::Region(region));
        assert_eq!(
            largest_difference(&part, &cut(&full, region)),
            0.0,
            "{region:?}"
        );
    }
    let past = developed(
        raw,
        Extent::Region(Region {
            x: 25,
            y: 15,
            width: 50,
            height: 50,
        }),
    );
    assert_eq!(
        (past.width, past.height),
        (5, 5),
        "a region past the picture is cut to it"
    );
}
