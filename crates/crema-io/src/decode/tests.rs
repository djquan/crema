use super::*;
use crate::fixture;

pub(super) fn pixels(most: u64) -> Extent {
    Extent::Pixels {
        whole: most,
        shrunk: most,
    }
}

pub(super) fn largest_difference(a: &LinearImage, b: &LinearImage) -> f32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    a.pixels
        .iter()
        .zip(&b.pixels)
        .flat_map(|(g, w)| (0..3).map(move |c| (g[c] - w[c]).abs()))
        .fold(0.0, f32::max)
}

pub(super) fn cut(image: &LinearImage, r: Region) -> LinearImage {
    let pixels = (r.y..r.y + r.height)
        .flat_map(|y| {
            let row = (y * image.width) as usize;
            image.pixels[row + r.x as usize..row + (r.x + r.width) as usize].to_vec()
        })
        .collect();
    image.with_pixels(r.width, r.height, pixels).unwrap()
}

#[test]
fn the_thinnest_panorama_fits_a_single_pixel() {
    assert_eq!(pixels(1).factor(500_000_000, 1), 500_000_000);
    assert_eq!(pixels(7).factor(1, 500_000_000), 71_428_572);
}

#[test]
fn pixel_budgets_keep_partial_edge_blocks_and_choose_the_finest_scale() {
    for w in 0..=51u32 {
        for h in 0..=47u32 {
            for limit in [0, 1, 2, 7, 21, 127, 1319] {
                let expected = (1..=w.max(h).max(1))
                    .find(|&f| u64::from(w.div_ceil(f)) * u64::from(h.div_ceil(f)) <= limit.max(1))
                    .unwrap();
                assert_eq!(
                    pixels(limit).factor(w, h),
                    expected,
                    "{w} by {h} at {limit}"
                );
            }
        }
    }
    let extent = Extent::Pixels {
        whole: 2,
        shrunk: 16,
    };
    assert_eq!(extent.factor(4, 4), 1);
}

#[test]
fn the_shrink_factor_is_the_smallest_that_fits() {
    assert_eq!(Extent::Full.factor(30291, 6667), 1);
    assert_eq!(
        pixels(64_000_000).factor(9504, 6336),
        1,
        "61 MP stays whole"
    );
    assert_eq!(pixels(64_000_000).factor(30291, 6667), 2);
    assert_eq!(pixels(1).factor(3, 2), 3);
    assert_eq!(pixels(0).factor(3, 2), 3);
    assert_eq!(Extent::LongEdge(1024).factor(5184, 3888), 6);
    assert_eq!(Extent::LongEdge(0).factor(4, 4), 4);
    let region = Region {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    assert_eq!(Extent::Region(region).factor(30291, 6667), 1);
}

#[test]
fn an_upright_region_is_the_stored_rectangle_that_shows_there() {
    let size = (6, 4);
    let region = Region {
        x: 1,
        y: 1,
        width: 2,
        height: 3,
    };
    for value in 1..=8 {
        let orientation = Orientation::from_exif(value);
        let Extent::Region(stored) = stored_extent(Extent::Region(region), orientation, size)
        else {
            panic!("a region stays a region");
        };
        let expected: std::collections::BTreeSet<(usize, usize)> = (region.y..region.y + 3)
            .flat_map(|y| (region.x..region.x + 2).map(move |x| (x as usize, y as usize)))
            .map(|(x, y)| orientation.stored_at(x, y, 6, 4))
            .collect();
        let got: std::collections::BTreeSet<(usize, usize)> = (stored.y..stored.y + stored.height)
            .flat_map(|y| {
                (stored.x..stored.x + stored.width).map(move |x| (x as usize, y as usize))
            })
            .collect();
        assert_eq!(got, expected, "{orientation:?}");
    }
    assert_eq!(
        stored_extent(Extent::Full, Orientation::Rotate90, size),
        Extent::Full
    );
}

#[test]
fn a_picture_past_the_whole_limit_shrinks_to_the_shrunk_one() {
    let held = Extent::Pixels {
        whole: 64_000_000,
        shrunk: 24_000_000,
    };
    assert_eq!(held.factor(9504, 6336), 1, "61 MP stays whole");
    assert_eq!(held.factor(30291, 6667), 3, "202 MP drops to 22 MP");
    assert_eq!(held.factor(12000, 8000), 2, "96 MP drops to 24 MP");
}

#[test]
fn regions_cut_to_the_picture() {
    let r = Region {
        x: 10,
        y: 20,
        width: 30,
        height: 40,
    };
    assert_eq!(
        r.within(25, 100),
        Region {
            x: 10,
            y: 20,
            width: 15,
            height: 40
        }
    );
    assert_eq!(
        r.within(5, 5),
        Region {
            x: 5,
            y: 5,
            width: 0,
            height: 0
        }
    );
}

/// `image` as it shows upright.
fn upright(image: &LinearImage, orientation: Orientation) -> LinearImage {
    let (w, h) = (image.width as usize, image.height as usize);
    let (dw, dh) = if orientation.transposes() {
        (h, w)
    } else {
        (w, h)
    };
    let pixels = (0..dh)
        .flat_map(|y| (0..dw).map(move |x| (x, y)))
        .map(|(x, y)| {
            let (sx, sy) = orientation.stored_at(x, y, w, h);
            image.pixels[sy * w + sx]
        })
        .collect();
    image.with_pixels(dim_u32(dw), dim_u32(dh), pixels).unwrap()
}

#[test]
fn a_region_of_a_bayer_raw_matches_its_full_develop_inside() {
    for name in ["DSC00294.ARW", "IMG_4103.DNG"] {
        let path = fixture(name);
        let full = decode(&path).unwrap();
        let shown = upright(&full.image, full.exif.orientation);
        let regions = [
            (1001, 777, 640, 480),
            (0, 0, 300, 200),
            (2000, 3000, 100, 40),
        ];
        for (x, y, width, height) in regions {
            let region = Region {
                x,
                y,
                width,
                height,
            };
            let part = decode_extent(&path, Extent::Region(region)).unwrap();
            assert_eq!(
                part.exif, full.exif,
                "{name}: the full size is still reported"
            );
            assert_eq!(part.image.referred, full.image.referred);
            let part = upright(&part.image, full.exif.orientation);
            assert_eq!((part.width, part.height), (width, height), "{name}");
            let inner = Region {
                x: 4,
                y: 4,
                width: width - 8,
                height: height - 8,
            };
            let want = cut(&cut(&shown, region), inner);
            let worst = largest_difference(&cut(&part, inner), &want);
            assert!(worst < 1e-4, "{name} {region:?}: off by {worst}");
        }
    }
}

#[test]
fn a_region_of_a_jpeg_is_that_part_of_it() {
    let path = fixture("IMG_4002.JPG");
    let full = decode(&path).unwrap();
    let orientation = full.exif.orientation;
    let region = Region {
        x: 100,
        y: 50,
        width: 64,
        height: 32,
    };
    let part = decode_extent(&path, Extent::Region(region)).unwrap();
    assert_eq!(
        upright(&part.image, orientation).pixels,
        cut(&upright(&full.image, orientation), region).pixels
    );
    assert_eq!(part.exif, full.exif);
}

#[test]
fn a_todo_in_the_decoder_is_unimplemented_and_other_panics_are_crashes() {
    let path = Path::new("/photos/mono.DNG");
    // The payloads of `todo!()`, `unimplemented!()`, and `unimplemented!("..")`.
    let unimplemented: [fn() -> Result<(), DecodeError>; 3] = [
        || panic!("not yet implemented"),
        || panic!("not implemented"),
        || {
            panic!(
                "not implemented: JPEG-XL bit-depth {} not supported yet",
                12
            )
        },
    ];
    for read in unimplemented {
        match contain(path, read) {
            Err(e @ DecodeError::Unimplemented { .. }) => assert!(
                e.to_string()
                    .starts_with("/photos/mono.DNG: the decoder does not read this kind"),
                "{e}"
            ),
            other => panic!("{other:?}"),
        }
    }
    let crashed = contain(path, || -> Result<(), DecodeError> {
        let v: Vec<u8> = Vec::new();
        let _ = v[3];
        Ok(())
    });
    assert!(
        matches!(crashed, Err(DecodeError::Panicked { .. })),
        "{crashed:?}"
    );
}

pub(super) const RAWS: [&str; 5] = [
    "DSC00294.ARW",
    "P8020007.ORF",
    "P8050110.ORF",
    "IMG_4095.DNG",
    "IMG_4103.DNG",
];

/// The mean absolute difference of `full` and `half`, relative to `full`'s mean, after
/// averaging the same blocks of the sensor: `2k`×`2k` of `full`, `k`×`k` of `half`.
fn block_difference(full: &LinearImage, half: &LinearImage) -> f32 {
    let k = half.width.max(half.height).div_ceil(128);
    let (full, half) = (box_downsample(full, 2 * k), box_downsample(half, k));
    assert_eq!((full.width, full.height), (half.width, half.height));
    let (mut diff, mut total) = (0.0, 0.0);
    for (f, h) in full.pixels.iter().zip(&half.pixels) {
        for c in 0..3 {
            diff += (f[c] - h[c]).abs();
            total += f[c];
        }
    }
    diff / total
}

#[test]
fn a_half_size_develop_matches_the_full_develop_block_for_block() {
    for name in RAWS {
        let path = fixture(name);
        let full = decode(&path).unwrap();
        let (w, h) = (full.image.width, full.image.height);
        let quarter = u64::from(w.div_ceil(2)) * u64::from(h.div_ceil(2));
        let half = decode_extent(&path, pixels(quarter)).unwrap();
        assert_eq!(
            (half.image.width, half.image.height),
            (full.image.width / 2, full.image.height / 2),
            "{name}"
        );
        assert_eq!(half.image.referred, full.image.referred, "{name}");
        assert_eq!(
            half.exif, full.exif,
            "{name}: the full size is still reported"
        );
        let difference = block_difference(&full.image, &half.image);
        assert!(difference < 0.01, "{name}: {difference}");
    }
}

#[test]
fn a_raw_whose_half_size_falls_short_is_developed_in_full() {
    // The public DNG is linear and averages before development. Use the Bayer ORF
    // to exercise the choice between full and half-size demosaicing.
    let (name, half) = if crate::photos::staged().is_some() {
        ("P8050110.ORF", (2304, 1728))
    } else {
        ("IMG_4095.DNG", (2016, 1512))
    };
    let path = fixture(name);
    let full = decode(&path).unwrap();
    let whole = decode_extent(&path, Extent::LongEdge(10_000)).unwrap();
    assert!(whole.image.pixels == full.image.pixels);
    drop(whole);
    let scaled = decode_extent(&path, Extent::LongEdge(half.0 + 1)).unwrap();
    assert_eq!((scaled.image.width, scaled.image.height), half);
    assert!(
        scaled.image.pixels == box_downsample(&full.image, 2).pixels,
        "developed in full, then shrunk"
    );
}

#[test]
fn box_downsample_averages_blocks_and_partial_edges() {
    let src = LinearImage::new(
        3,
        2,
        vec![[0.0; 3], [2.0; 3], [9.0; 3], [4.0; 3], [6.0; 3], [3.0; 3]],
    )
    .unwrap();
    let half = box_downsample(&src, 2);
    assert_eq!((half.width, half.height), (2, 1));
    assert_eq!(half.pixels, vec![[3.0; 3], [6.0; 3]]);
}

#[test]
fn box_downsample_keeps_rows_in_order_across_threads() {
    let (width, height) = (5_u32, 1_000_u32);
    let pixels = (0..width * height)
        .map(|i| [(i / width) as f32; 3])
        .collect();
    let src = LinearImage::new(width, height, pixels).unwrap();
    let half = box_downsample(&src, 2);
    assert_eq!((half.width, half.height), (3, 500));
    for (row, line) in half.pixels.chunks(3).enumerate() {
        assert_eq!(line, [[row as f32 * 2.0 + 0.5; 3]; 3]);
    }
}

#[test]
fn box_downsample_of_an_image_with_no_columns_is_empty() {
    let src = LinearImage::new(0, 4, Vec::new()).unwrap();
    let half = box_downsample(&src, 2);
    assert_eq!((half.width, half.height), (0, 2));
    assert!(half.pixels.is_empty());
}
