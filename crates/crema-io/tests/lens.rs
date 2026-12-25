//! A RAW's own lens data straightens its picture, lifts its dark corners, and lines up its
//! colors when asked, and changes nothing when not.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::dng::{Photometric, Tag, file, long, short, tags};
use common::{TempDir, raw_fixture};
use crema_io::{Extent, LensCorrection, Region, decode, decode_extent, decode_lens};

const W: usize = 240;
const H: usize = 180;
const SPACING: f64 = 30.0;

fn warp_opcode(planes: &[[f64; 6]], centre: (f64, f64)) -> Vec<u8> {
    let mut params = (planes.len() as u32).to_be_bytes().to_vec();
    params.extend(planes.iter().flatten().flat_map(|v| v.to_be_bytes()));
    params.extend(centre.0.to_be_bytes());
    params.extend(centre.1.to_be_bytes());
    opcode_list(&[(1, 0x0103_0000, 1, params)])
}

fn opcode_list(opcodes: &[(u32, u32, u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = (opcodes.len() as u32).to_be_bytes().to_vec();
    for (id, version, flags, params) in opcodes {
        for word in [*id, *version, *flags, params.len() as u32] {
            out.extend(word.to_be_bytes());
        }
        out.extend(params);
    }
    out
}

fn opcodes_tag(list: Vec<u8>) -> Tag {
    (51022, 7, list.len() as u32, list)
}

/// The radius the farthest corner is at, which a warp's radius is measured in.
fn far() -> f64 {
    (W as f64 / 2.0).hypot(H as f64 / 2.0)
}

/// A grid of lines as a lens with `k` makes of it, in RGB samples.
fn lens_grid(k: [f64; 4]) -> Vec<u16> {
    let (cx, cy) = (W as f64 / 2.0, H as f64 / 2.0);
    let scale = |r: f64| {
        let q = (r / far()).powi(2);
        k[0] + q * (k[1] + q * (k[2] + q * k[3]))
    };
    let line = |v: f64, centre: f64| {
        let d = (v - centre + SPACING / 2.0).rem_euclid(SPACING) - SPACING / 2.0;
        (-d * d / (2.0 * 1.2 * 1.2)).exp()
    };
    let mut samples = Vec::with_capacity(W * H * 3);
    for j in 0..H {
        for i in 0..W {
            let (dx, dy) = (i as f64 + 0.5 - cx, j as f64 + 0.5 - cy);
            let seen = dx.hypot(dy);
            let (mut low, mut high) = (0.0, seen * 2.0);
            for _ in 0..60 {
                let mid = (low + high) / 2.0;
                if mid * scale(mid) < seen {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            let ideal = (low + high) / 2.0;
            let m = if seen > 0.0 { ideal / seen } else { 1.0 };
            let v = line(dx * m + cx, cx).max(line(dy * m + cy, cy));
            let sample = (0.02 + 0.9 * v) * 65535.0;
            samples.extend([sample as u16; 3]);
        }
    }
    samples
}

fn dng(dir: &TempDir, name: &str, samples: &[u16], extra: Vec<Tag>) -> PathBuf {
    let path = dir.path().join(name);
    let mut all = tags(W as u32, H as u32, Photometric::Linear);
    all.extend(extra);
    fs::write(&path, file(all, samples)).unwrap();
    path
}

fn green(image: &crema_io::Decoded, x: usize, y: usize) -> f32 {
    image.image.pixels[y * image.image.width as usize + x][1]
}

/// Where along a row or column the intensity peak nearest `expected` lies.
fn peak(values: impl Fn(usize) -> f32, expected: f64) -> f64 {
    let (mut sum, mut moment) = (0.0, 0.0);
    for i in (expected - 7.0) as usize..=(expected + 7.0) as usize {
        let v = f64::from(values(i)) - 0.02;
        sum += v;
        moment += v * (i as f64 + 0.5);
    }
    moment / sum
}

const PINCUSHION: [f64; 4] = [1.0, 0.04, 0.0, 0.0];

fn pincushion_warp() -> Tag {
    let plane = [
        PINCUSHION[0],
        PINCUSHION[1],
        PINCUSHION[2],
        PINCUSHION[3],
        0.0,
        0.0,
    ];
    opcodes_tag(warp_opcode(&[plane], (0.5, 0.5)))
}

#[test]
fn a_dng_with_a_warp_opcode_comes_back_with_its_straight_lines_straight() {
    let dir = TempDir::new("warp");
    let path = dng(
        &dir,
        "grid.dng",
        &lens_grid(PINCUSHION),
        vec![pincushion_warp()],
    );
    let corrected = decode_lens(&path, Extent::Full, LensCorrection::On).unwrap();
    assert!(corrected.lens.distortion && !corrected.lens.dark_corners && !corrected.lens.fringing);
    let zoom = solve_zoom();
    let (cx, cy) = (W as f64 / 2.0, H as f64 / 2.0);
    let mut worst = 0.0f64;
    for k in -3..=3 {
        let f = f64::from(k) * SPACING;
        let (x, y) = (cx + f / zoom, cy + f / zoom);
        for row in [12, 43, 74, 105, 137, 168] {
            if (8.0..W as f64 - 8.0).contains(&x) {
                let got = peak(|i| green(&corrected, i, row), x);
                worst = worst.max((got - x).abs());
            }
        }
        for col in [11, 42, 73, 104, 136, 167, 198, 229] {
            if (8.0..H as f64 - 8.0).contains(&y) {
                let got = peak(|j| green(&corrected, col, j), y);
                worst = worst.max((got - y).abs());
            }
        }
    }
    assert!(worst < 0.5, "a line is {worst:.2} px off");
}

/// The zoom that puts the corner of a pincushion `PINCUSHION` lens's output on the edge.
fn solve_zoom() -> f64 {
    let (mut low, mut high) = (0.5, 1.0);
    for _ in 0..60 {
        let mid: f64 = (low + high) / 2.0;
        if mid * (PINCUSHION[0] + PINCUSHION[1] * mid * mid) > 1.0 {
            high = mid;
        } else {
            low = mid;
        }
    }
    low
}

#[test]
fn with_the_lens_off_a_dng_is_the_pixels_it_would_be_without_the_warp() {
    let dir = TempDir::new("off");
    let samples = lens_grid(PINCUSHION);
    let with = dng(&dir, "with.dng", &samples, vec![pincushion_warp()]);
    let without = dng(&dir, "without.dng", &samples, vec![]);
    let plain = decode(&without).unwrap();
    for extent in [
        Extent::Full,
        Extent::LongEdge(100),
        Extent::Region(Region {
            x: 3,
            y: 5,
            width: 100,
            height: 60,
        }),
    ] {
        let off = decode_lens(&with, extent, LensCorrection::Off).unwrap();
        assert_eq!(
            off.lens,
            decode_lens(&with, extent, LensCorrection::On).unwrap().lens
        );
        assert_eq!(
            off.image,
            decode_extent(&without, extent).unwrap().image,
            "{extent:?}"
        );
    }
    assert_eq!(
        decode_extent(&with, Extent::Full).unwrap().image,
        plain.image
    );
    let on = decode_lens(&with, Extent::Full, LensCorrection::On).unwrap();
    assert_ne!(on.image, plain.image);
    assert_eq!(on.exif, plain.exif);
}

/// Channel `c` of `image` at the point `(x, y)`, between its four nearest pixels.
fn read_at(image: &crema_core::LinearImage, x: f64, y: f64, c: usize) -> f64 {
    let (u, v) = (x - 0.5, y - 0.5);
    let (i, j) = (u.floor(), v.floor());
    let (fx, fy) = (u - i, v - j);
    let at = |i: f64, j: f64| {
        let i = i.clamp(0.0, f64::from(image.width - 1)) as usize;
        let j = j.clamp(0.0, f64::from(image.height - 1)) as usize;
        f64::from(image.pixels[j * image.width as usize + i][c])
    };
    let above = at(i, j) * (1.0 - fx) + at(i + 1.0, j) * fx;
    let below = at(i, j + 1.0) * (1.0 - fx) + at(i + 1.0, j + 1.0) * fx;
    above * (1.0 - fy) + below * fy
}

#[test]
fn a_warp_is_centered_and_measured_in_the_active_area_whatever_part_of_it_is_shown() {
    let dir = TempDir::new("placed");
    let samples: Vec<u16> = (0..W * H * 3)
        .map(|i| {
            let (x, y) = ((i / 3 % W) as f64, (i / 3 / W) as f64);
            let wave = (x / (17.0 + (i % 3) as f64)).sin() * (y / 13.0).cos();
            ((0.45 + 0.35 * wave) * 65535.0) as u16
        })
        .collect();
    let (top, left, bottom, right) = (2u32, 40u32, 140u32, 236u32);
    let (crop_x, crop_y, width, height) = (12u32, 9u32, 150u32, 120u32);
    let centre = (0.3, 0.75);
    let k1 = [-0.18, -0.15, -0.21];
    let planes = k1.map(|k1| [1.0, k1, 0.0, 0.0, 0.0, 0.0]);
    let path = dng(
        &dir,
        "placed.dng",
        &samples,
        vec![
            long(50829, &[top, left, bottom, right]),
            long(50719, &[crop_x, crop_y]),
            long(50720, &[width, height]),
            opcodes_tag(warp_opcode(&planes, centre)),
        ],
    );
    let on = decode_lens(&path, Extent::Full, LensCorrection::On).unwrap();
    let off = decode_lens(&path, Extent::Full, LensCorrection::Off).unwrap();
    assert_eq!((on.image.width, on.image.height), (width, height));
    assert!(on.lens.distortion && on.lens.fringing);

    let (area_w, area_h) = (f64::from(right - left), f64::from(bottom - top));
    let (cx, cy) = (
        centre.0 * area_w - f64::from(crop_x),
        centre.1 * area_h - f64::from(crop_y),
    );
    let far = (0.7 * area_w).hypot(0.75 * area_h);
    let mut moved = 0.0f64;
    for y in (4..height - 4).step_by(5) {
        for x in (4..width - 4).step_by(5) {
            let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            let (dx, dy) = (px - cx, py - cy);
            for (c, k1) in k1.into_iter().enumerate() {
                let scale = 1.0 + k1 * (dx.hypot(dy) / far).powi(2);
                let want = read_at(&off.image, cx + dx * scale, cy + dy * scale, c);
                let got = f64::from(on.image.pixels[(y * width + x) as usize][c]);
                assert!(
                    (want - got).abs() < 0.01,
                    "({x}, {y}) {c}: {got} for {want}"
                );
                moved = moved.max((want - read_at(&off.image, px, py, c)).abs());
            }
        }
    }
    assert!(moved > 0.05, "the warp moves this picture: {moved}");
}

#[test]
fn a_picture_with_no_color_gains_none_from_a_warp_that_differs_by_color() {
    let dir = TempDir::new("gray");
    let gray: Vec<u16> = lens_grid(PINCUSHION).chunks(3).map(|p| p[0]).collect();
    let mut all = tags(W as u32, H as u32, Photometric::Linear);
    all.retain(|tag| ![258, 277, 50717, 50721, 50728].contains(&tag.0));
    let plane = |k1: f64| [1.0, k1, 0.0, 0.0, 0.0, 0.0];
    all.extend([
        short(258, &[16]),
        short(277, &[1]),
        short(50717, &[65535]),
        opcodes_tag(warp_opcode(
            &[plane(0.05), plane(0.03), plane(-0.05)],
            (0.5, 0.5),
        )),
    ]);
    let path = dir.path().join("gray.dng");
    fs::write(&path, file(all, &gray)).unwrap();
    let on = decode_lens(&path, Extent::Full, LensCorrection::On).unwrap();
    let off = decode_lens(&path, Extent::Full, LensCorrection::Off).unwrap();
    assert!(on.lens.distortion && !on.lens.fringing, "{:?}", on.lens);
    assert_ne!(on.image.pixels, off.image.pixels);
    assert!(on.image.pixels.iter().all(|p| p[0] == p[1] && p[1] == p[2]));
}

#[test]
fn a_part_of_a_corrected_picture_is_the_same_pixels_as_in_the_whole() {
    let dir = TempDir::new("part");
    let path = dng(
        &dir,
        "grid.dng",
        &lens_grid(PINCUSHION),
        vec![pincushion_warp()],
    );
    let whole = decode_lens(&path, Extent::Full, LensCorrection::On)
        .unwrap()
        .image;
    for (x, y, width, height) in [
        (0, 0, 40, 30),
        (200, 150, 40, 30),
        (100, 70, 40, 40),
        (0, 0, 240, 180),
        (17, 9, 1, 1),
        (0, 170, 240, 10),
    ] {
        let region = Region {
            x,
            y,
            width,
            height,
        };
        let part = decode_lens(&path, Extent::Region(region), LensCorrection::On)
            .unwrap()
            .image;
        assert_eq!((part.width, part.height), (width, height));
        for (i, pixel) in part.pixels.iter().enumerate() {
            let (px, py) = (x + i as u32 % width, y + i as u32 / width);
            let want = whole.pixels[(py * whole.width + px) as usize];
            assert!(
                pixel.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-4),
                "{region:?} at ({px}, {py}): {pixel:?} against {want:?}"
            );
        }
    }
}

#[test]
fn a_part_asked_for_far_outside_the_picture_is_cut_to_it_and_costs_nothing_extra() {
    let dir = TempDir::new("far");
    let path = dng(
        &dir,
        "grid.dng",
        &lens_grid(PINCUSHION),
        vec![pincushion_warp()],
    );
    let whole = decode_lens(&path, Extent::Full, LensCorrection::On)
        .unwrap()
        .image;
    let everything = Region {
        x: 0,
        y: 0,
        width: u32::MAX,
        height: u32::MAX,
    };
    let part = decode_lens(&path, Extent::Region(everything), LensCorrection::On)
        .unwrap()
        .image;
    assert_eq!(part, whole);
    let beyond = Region {
        x: u32::MAX,
        y: u32::MAX,
        width: u32::MAX,
        height: u32::MAX,
    };
    let size = |lens| {
        let image = decode_lens(&path, Extent::Region(beyond), lens)
            .unwrap()
            .image;
        (image.width, image.height)
    };
    assert_eq!(size(LensCorrection::On), size(LensCorrection::Off));
}

#[test]
fn a_reduced_decode_of_a_corrected_picture_is_the_full_one_shrunk() {
    let dir = TempDir::new("reduced");
    let mut smooth = Vec::new();
    for j in 0..H {
        for i in 0..W {
            let v = 0.1 + 0.7 * ((i as f64 / 37.0).sin() * (j as f64 / 29.0).cos()).abs();
            smooth.extend([(v * 65535.0) as u16; 3]);
        }
    }
    let path = dng(&dir, "smooth.dng", &smooth, vec![pincushion_warp()]);
    let full = decode_lens(&path, Extent::Full, LensCorrection::On)
        .unwrap()
        .image;
    let small = decode_lens(&path, Extent::LongEdge(120), LensCorrection::On)
        .unwrap()
        .image;
    assert_eq!((small.width, small.height), (120, 90));
    let mut worst = 0.0f32;
    for j in 0..90 {
        for i in 0..120 {
            let mut shrunk = 0.0;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                shrunk += full.pixels[(2 * j + dy) * W + 2 * i + dx][1] / 4.0;
            }
            worst = worst.max((small.pixels[j * 120 + i][1] - shrunk).abs());
        }
    }
    assert!(worst < 0.03, "{worst}");
}

#[test]
fn a_warp_a_camera_could_not_have_written_leaves_the_picture_as_it_was() {
    let dir = TempDir::new("bad");
    let samples = lens_grid(PINCUSHION);
    let plain = decode(&dng(&dir, "plain.dng", &samples, vec![])).unwrap();
    let tilted = [1.0, 0.04, 0.0, 0.0, 0.01, 0.0];
    let wild: [[f64; 6]; 1] = [[1.0, 1.0e300, 0.0, 0.0, 0.0, 0.0]];
    let folding: [[f64; 6]; 1] = [[1.0, -1.6, 0.0, 0.0, 0.0, 0.0]];
    let nan: [[f64; 6]; 1] = [[f64::NAN, 0.0, 0.0, 0.0, 0.0, 0.0]];
    let huge_k: [[f64; 6]; 1] = [[1.0, 0.0, 0.0, 400.0, 0.0, 0.0]];
    let infinite: [[f64; 6]; 1] = [[1.0, f64::INFINITY, 0.0, 0.0, 0.0, 0.0]];
    let near_max: [[f64; 6]; 1] = [[1.0e38, 1.0e38, 1.0e38, 1.0e38, 0.0, 0.0]];
    let nan_tail: [[f64; 6]; 1] = [[1.0, 0.04, 0.0, 0.0, f64::NAN, 0.0]];
    let cases = [
        (vec![tilted], (0.5, 0.5)),
        (wild.to_vec(), (0.5, 0.5)),
        (folding.to_vec(), (0.5, 0.5)),
        (nan.to_vec(), (0.5, 0.5)),
        (huge_k.to_vec(), (0.5, 0.5)),
        (infinite.to_vec(), (0.5, 0.5)),
        (near_max.to_vec(), (0.5, 0.5)),
        (nan_tail.to_vec(), (0.5, 0.5)),
        (vec![[1.0, 0.04, 0.0, 0.0, 0.0, 0.0]], (f64::NAN, 0.5)),
        (vec![[1.0, 0.04, 0.0, 0.0, 0.0, 0.0]], (0.5, f64::INFINITY)),
        (vec![[1.0, 0.04, 0.0, 0.0, 0.0, 0.0]], (9.0, 0.5)),
        (vec![[1.0, 0.04, 0.0, 0.0, 0.0, 0.0]; 2], (0.5, 0.5)),
    ];
    for (i, (planes, centre)) in cases.iter().enumerate() {
        let path = dng(
            &dir,
            &format!("bad{i}.dng"),
            &samples,
            vec![opcodes_tag(warp_opcode(planes, *centre))],
        );
        let got = decode_lens(&path, Extent::Full, LensCorrection::On).unwrap();
        assert_eq!(got.image, plain.image, "case {i}");
        assert!(!got.lens.any(), "case {i}");
    }
    for len in [3, 20, 70] {
        let mut list = warp_opcode(&[[1.0, 0.04, 0.0, 0.0, 0.0, 0.0]], (0.5, 0.5));
        list.truncate(len);
        let path = dng(&dir, "cut.dng", &samples, vec![opcodes_tag(list)]);
        assert_eq!(
            decode_lens(&path, Extent::Full, LensCorrection::On)
                .unwrap()
                .image,
            plain.image,
            "{len}"
        );
    }
}

#[test]
fn a_warp_after_other_opcodes_and_flagged_optional_is_still_applied() {
    let dir = TempDir::new("order");
    let samples = lens_grid(PINCUSHION);
    let plane: [f64; 6] = [1.0, 0.04, 0.0, 0.0, 0.0, 0.0];
    let mut params = 1u32.to_be_bytes().to_vec();
    params.extend(plane.iter().flat_map(|v| v.to_be_bytes()));
    params.extend(0.5f64.to_be_bytes());
    params.extend(0.5f64.to_be_bytes());
    let other = (7, 0x0103_0000, 0, vec![0; 16]);
    let alone = dng(&dir, "alone.dng", &samples, vec![pincushion_warp()]);
    let want = decode_lens(&alone, Extent::Full, LensCorrection::On)
        .unwrap()
        .image;
    for flags in [0, 1] {
        let list = opcode_list(&[other.clone(), (1, 0x0103_0000, flags, params.clone())]);
        let path = dng(&dir, "later.dng", &samples, vec![opcodes_tag(list)]);
        assert_eq!(
            decode_lens(&path, Extent::Full, LensCorrection::On)
                .unwrap()
                .image,
            want,
            "flags {flags}"
        );
    }
}

#[test]
fn a_dng_of_a_mosaic_is_corrected_too() {
    let dir = TempDir::new("mosaic");
    let path = dir.path().join("mosaic.dng");
    let mut all = tags(W as u32, H as u32, Photometric::Bayer);
    all.push(pincushion_warp());
    let grid = lens_grid(PINCUSHION);
    let mosaic: Vec<u16> = grid.chunks(3).map(|p| p[0]).collect();
    fs::write(&path, file(all, &mosaic)).unwrap();
    let on = decode_lens(&path, Extent::Full, LensCorrection::On).unwrap();
    let off = decode_lens(&path, Extent::Full, LensCorrection::Off).unwrap();
    assert!(on.lens.distortion);
    assert_ne!(on.image, off.image);
    assert_eq!(
        (on.image.width, on.image.height),
        (off.image.width, off.image.height)
    );
    let reduced = decode_lens(&path, Extent::LongEdge(100), LensCorrection::On).unwrap();
    let plain = decode_lens(&path, Extent::LongEdge(100), LensCorrection::Off).unwrap();
    assert_eq!(reduced.image.width, plain.image.width);
    assert_ne!(reduced.image, plain.image);
}

#[test]
fn a_dng_with_no_warp_is_the_same_with_the_lens_on() {
    let dir = TempDir::new("none");
    let path = dng(&dir, "x.dng", &lens_grid(PINCUSHION), vec![]);
    let on = decode_lens(&path, Extent::Full, LensCorrection::On).unwrap();
    assert!(!on.lens.any());
    assert_eq!(
        on.image,
        decode_lens(&path, Extent::Full, LensCorrection::Off)
            .unwrap()
            .image
    );
}

fn mean_luma(pixels: &[[f32; 3]]) -> f32 {
    pixels.iter().map(|p| p[1]).sum::<f32>() / pixels.len() as f32
}

fn arw() -> PathBuf {
    raw_fixture("DSC00294.ARW")
}

#[test]
fn a_sony_raw_reports_what_its_own_tables_correct_and_applies_them_only_when_asked() {
    let path = arw();
    let on = decode_lens(&path, Extent::LongEdge(600), LensCorrection::On).unwrap();
    let off = decode_lens(&path, Extent::LongEdge(600), LensCorrection::Off).unwrap();
    assert!(on.lens.distortion && on.lens.dark_corners && on.lens.fringing);
    assert_eq!(on.lens, off.lens);
    assert_eq!(
        off.image,
        decode_extent(&path, Extent::LongEdge(600)).unwrap().image
    );
    assert_ne!(on.image, off.image);
    assert_eq!(
        (on.image.width, on.image.height),
        (off.image.width, off.image.height)
    );
}

#[test]
fn a_sony_raw_has_its_dark_corners_lifted_and_its_center_left_alone() {
    let path = arw();
    let on = decode_lens(&path, Extent::LongEdge(600), LensCorrection::On)
        .unwrap()
        .image;
    let off = decode_lens(&path, Extent::LongEdge(600), LensCorrection::Off)
        .unwrap()
        .image;
    let (w, h) = (on.width as usize, on.height as usize);
    let patch = |image: &crema_core::LinearImage, x: usize, y: usize, size: usize| {
        let pixels: Vec<[f32; 3]> = (y..y + size)
            .flat_map(|j| (x..x + size).map(move |i| (i, j)))
            .map(|(i, j)| image.pixels[j * w + i])
            .collect();
        mean_luma(&pixels)
    };
    let centre = patch(&on, w / 2 - 20, h / 2 - 20, 40) / patch(&off, w / 2 - 20, h / 2 - 20, 40);
    assert!(
        (centre - 1.0).abs() < 0.05,
        "the center changed by {centre}"
    );
    let corners = [(0, 0), (w - 40, 0), (0, h - 40), (w - 40, h - 40)];
    let lifted: f32 = corners
        .iter()
        .map(|&(x, y)| patch(&on, x, y, 40) / patch(&off, x, y, 40))
        .sum::<f32>()
        / 4.0;
    assert!(
        lifted > centre + 0.02,
        "corners {lifted} against center {centre}"
    );
}

#[test]
fn a_part_of_a_corrected_sony_picture_is_the_same_pixels_as_in_the_whole() {
    let path = arw();
    let whole = decode_lens(&path, Extent::Full, LensCorrection::On)
        .unwrap()
        .image;
    let (w, h) = (whole.width, whole.height);
    for (x, y, width, height) in [
        (0, 0, 300, 200),
        (w - 300, 0, 300, 200),
        (w - 300, h - 200, 300, 200),
        (w / 2 - 100, h / 2 - 100, 200, 200),
        (0, h - 200, 150, 200),
    ] {
        let region = Region {
            x,
            y,
            width,
            height,
        };
        let part = decode_lens(&path, Extent::Region(region), LensCorrection::On)
            .unwrap()
            .image;
        assert_eq!((part.width, part.height), (width, height));
        let mut worst = 0.0f32;
        for (i, pixel) in part.pixels.iter().enumerate() {
            let (px, py) = (x + i as u32 % width, y + i as u32 / width);
            let want = whole.pixels[(py * whole.width + px) as usize];
            worst = pixel
                .iter()
                .zip(want)
                .fold(worst, |m, (a, b)| m.max((a - b).abs()));
        }
        assert!(worst < 1e-3, "{region:?} differs by {worst}");
    }
}

#[test]
fn a_reduced_decode_of_a_corrected_sony_picture_is_the_full_one_shrunk() {
    let path = arw();
    let full = decode_lens(&path, Extent::Full, LensCorrection::On)
        .unwrap()
        .image;
    let quarter = full.width.max(full.height) / 4;
    let small = decode_lens(&path, Extent::LongEdge(quarter), LensCorrection::On)
        .unwrap()
        .image;
    assert_eq!(
        (small.width * 4, small.height * 4),
        (full.width, full.height)
    );
    let (sw, fw) = (small.width as usize, full.width as usize);
    let mut sum = 0.0f64;
    for j in 0..small.height as usize {
        for i in 0..sw {
            let mut shrunk = 0.0;
            for dy in 0..4 {
                for dx in 0..4 {
                    shrunk += full.pixels[(4 * j + dy) * fw + 4 * i + dx][1] / 16.0;
                }
            }
            sum += f64::from((small.pixels[j * sw + i][1] - shrunk).abs());
        }
    }
    let mean = sum / small.pixels.len() as f64;
    assert!(mean < 0.005, "mean difference {mean}");
}

#[test]
fn a_sony_raw_whose_tables_are_cut_or_changed_to_nonsense_decodes_without_a_correction() {
    let dir = TempDir::new("sony-bad");
    let bytes = fs::read(arw()).unwrap();
    let find = |tag: u16| -> usize {
        let needle = tag.to_le_bytes();
        (0..bytes.len().min(1 << 20) - 12)
            .find(|&i| {
                bytes[i..i + 2] == needle
                    && bytes[i + 2..i + 4] == [8, 0]
                    && bytes[i + 4..i + 8] == [17, 0, 0, 0]
            })
            .unwrap_or_else(|| panic!("no entry for tag {tag:#x}"))
    };
    let entry = find(0x7032);
    let offset = u32::from_le_bytes(bytes[entry + 8..entry + 12].try_into().unwrap()) as usize;
    let mut broken = bytes.clone();
    broken[offset..offset + 2].copy_from_slice(&40i16.to_le_bytes());
    let wrong_count = dir.path().join("count.ARW");
    fs::write(&wrong_count, &broken).unwrap();
    assert_no_correction(&wrong_count);
    let mut folded = bytes.clone();
    for k in 0..16 {
        let at = offset + 2 + 2 * k;
        folded[at..at + 2].copy_from_slice(&i16::MAX.to_le_bytes());
    }
    let distortion = find(0x7037);
    let d_offset =
        u32::from_le_bytes(bytes[distortion + 8..distortion + 12].try_into().unwrap()) as usize;
    for k in 0..16 {
        let at = d_offset + 2 + 2 * k;
        folded[at..at + 2].copy_from_slice(&i16::MIN.to_le_bytes());
    }
    let nonsense = dir.path().join("fold.ARW");
    fs::write(&nonsense, &folded).unwrap();
    assert_no_correction(&nonsense);
}

fn assert_no_correction(path: &Path) {
    let on = decode_lens(path, Extent::LongEdge(300), LensCorrection::On).unwrap();
    let off = decode_lens(path, Extent::LongEdge(300), LensCorrection::Off).unwrap();
    assert!(!on.lens.any(), "{:?}", on.lens);
    assert_eq!(on.image, off.image);
}
