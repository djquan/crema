use super::*;
use crate::dng;
use crate::opcode::WarpRectilinear;
use crate::test_opcodes::{MapSpec, gain_map, opcode_list, opcodes_tag};
use std::fs;

#[test]
fn a_dngs_sensor_is_known_before_it_is_unpacked() {
    use dng::{Photometric, long, short};
    let work = crate::testing::TempDir::new("sensor");
    let dir = work.path();
    let path = dir.join("x.dng");
    for (photometric, samples, pattern, kind) in [
        (Photometric::Bayer, 1, [2, 2], SensorKind::Bayer),
        (Photometric::Bayer, 1, [6, 6], SensorKind::OtherMosaic),
        (Photometric::Linear, 3, [2, 2], SensorKind::Linear),
    ] {
        let mut tags = dng::tags(64, 48, photometric);
        tags.retain(|t| t.0 != 33421);
        tags.extend([
            short(33421, &pattern),
            long(50719, &[2, 4]),
            long(50720, &[60, 40]),
        ]);
        fs::write(&path, dng::file(tags, &[0; 16])).unwrap();
        let source = open_raw(&path).unwrap();
        let decoder = raw_decoder(&path, &source).unwrap();
        assert_eq!(
            Sensor::read(decoder.as_ref(), &source).unwrap(),
            Sensor {
                pixels: 64 * 48,
                samples_per_pixel: samples,
                kind,
                picture: (60, 40),
            }
        );
    }
}

/// The peaks measured over camera files, in bytes a sensor pixel.
#[test]
fn a_develop_is_priced_over_its_measured_peak_and_under_four_times_it() {
    let sensor = |pixels, samples_per_pixel, kind, picture| Sensor {
        pixels,
        samples_per_pixel,
        kind,
        picture,
    };
    let square = Extent::Region(Region {
        x: 1000,
        y: 1000,
        width: 512,
        height: 512,
    });
    for (sensor, peaks) in [
        (
            sensor(24_337_152, 1, SensorKind::Bayer, (6000, 4000)),
            [16, 10, 6],
        ),
        (
            sensor(16_110_080, 1, SensorKind::Bayer, (4608, 3456)),
            [18, 12, 6],
        ),
        (
            sensor(12_192_768, 3, SensorKind::Linear, (4032, 3024)),
            [17, 6, 6],
        ),
    ] {
        for (extent, peak) in [Extent::Full, Extent::LongEdge(512), square]
            .into_iter()
            .zip(peaks)
        {
            let cost = sensor.develop_cost(extent);
            let measured = sensor.pixels * peak;
            assert!(
                (measured..measured * 4).contains(&cost),
                "{sensor:?} {extent:?}: {cost} against {measured}"
            );
        }
    }
}

#[test]
fn a_corrected_part_is_priced_for_all_the_correction_reads_to_make_it() {
    let sensor = Sensor {
        pixels: 6000 * 4000,
        samples_per_pixel: 1,
        kind: SensorKind::Bayer,
        picture: (6000, 4000),
    };
    let place = Placement {
        frame: (6000.0, 4000.0),
        left: 0.0,
        top: 0.0,
        width: 6000.0,
        height: 4000.0,
    };
    for radial in [
        [1.0, 0.02, 0.0, 0.0],
        [1.0, -0.1, 0.0, 0.0],
        [1.0, 0.4, 0.2, 0.0],
        [0.6, 0.9, 0.0, 0.0],
    ] {
        let profile = Profile::of_warp(&WarpRectilinear {
            radial: vec![radial],
            centre: (0.5, 0.5),
        });
        let correction = Correction::new(profile.clone(), place).unwrap();
        for (x, y) in [(0, 0), (2500, 1500), (4800, 3000), (5000, 0)] {
            let region = Region {
                x,
                y,
                width: 1000,
                height: 1000,
            };
            let priced = sensor.cost(Extent::Region(region), Some(&profile));
            let read = sensor.develop_cost(Extent::Region(correction.needs(region)));
            assert!(priced >= read, "{radial:?} {region:?}: {priced} for {read}");
        }
        for extent in [Extent::Full, Extent::LongEdge(1500)] {
            assert!(sensor.cost(extent, Some(&profile)) > sensor.cost(extent, None));
        }
    }
}

#[test]
fn a_mosaic_that_cannot_be_halved_is_priced_as_a_full_develop() {
    let sensor = |kind| Sensor {
        pixels: 6000 * 4000,
        samples_per_pixel: 1,
        kind,
        picture: (6000, 4000),
    };
    let edge = Extent::LongEdge(512);
    let other = sensor(SensorKind::OtherMosaic);
    assert_eq!(other.develop_cost(edge), other.develop_cost(Extent::Full));
    let full = sensor(SensorKind::Bayer).develop_cost(Extent::Full);
    let nearly_whole = Extent::LongEdge(4000);
    assert_eq!(sensor(SensorKind::Bayer).develop_cost(nearly_whole), full);
    assert!(sensor(SensorKind::Bayer).develop_cost(edge) < full);
}

fn shading_in(path: &Path) -> Vec<(Stage, Shading)> {
    let source = open_raw(path).unwrap();
    let decoder = rawler::get_decoder(&source).unwrap();
    shading_opcodes(decoder.as_ref())
}

fn check_gain_map(path: &Path) {
    let found = shading_in(path);
    assert!(
        matches!(found[..], [(Stage::Demosaiced, Shading::Gain(_))]),
        "{}: {found:?}",
        path.display()
    );
}

#[test]
fn a_dngs_gain_map_lifts_the_edges_of_a_linear_picture() {
    let dir = crate::testing::TempDir::new("dng-shading");
    let path = dir.path().join("shaded.dng");
    let mut tags = dng::tags(64, 48, dng::Photometric::Linear);
    let map = gain_map(&MapSpec {
        area: [0, 0, 48, 64],
        plane: 0,
        planes: 3,
        pitch: (1, 1),
        points: (3, 3),
        spacing: (0.5, 0.5),
        origin: (0.0, 0.0),
        map_planes: 1,
        gains: vec![2.0, 2.0, 2.0, 2.0, 1.0, 2.0, 2.0, 2.0, 2.0],
    });
    tags.push(opcodes_tag(opcode_list(&[(9, 0x0103_0000, 0, map)])));
    let bytes = dng::file(tags, &[8192; 64 * 48 * 3]);
    fs::write(&path, &bytes).unwrap();
    check_gain_map(&path);
    let image = crate::decode(&path).unwrap().image;
    assert_eq!((image.width, image.height), (64, 48));
    for channel in 0..3 {
        let center = image.pixels[24 * 64 + 32][channel];
        assert!((center - 0.125).abs() < 0.01, "{center}");
        for at in [0, 63, 47 * 64, 48 * 64 - 1] {
            let corner = image.pixels[at][channel];
            assert!((corner - 0.25).abs() < 0.01, "{at}: {corner}");
        }
    }
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn the_camera_files_only_supply_lens_shading_when_they_have_a_gain_map_opcode() {
    for name in ["IMG_4095.DNG", "IMG_4103.DNG"] {
        let path = crate::fixture(name);
        if crate::photos::staged().is_some() {
            // The iPhone 12 Pro sample has a ProfileGainTableMap, a separate DNG tag.
            assert!(shading_in(&path).is_empty(), "{name}");
        } else {
            check_gain_map(&path);
        }
    }
    assert!(shading_in(&crate::fixture("DSC00294.ARW")).is_empty());
}

#[test]
fn only_apple_renders_away_from_the_base_look() {
    assert_eq!(maker_rendering_ev(Some("Apple")), -0.9);
    for make in [
        None,
        Some("SONY"),
        Some("LEICA CAMERA AG"),
        Some("OM Digital Solutions"),
    ] {
        assert_eq!(maker_rendering_ev(make), 0.0, "{make:?}");
    }
}

#[test]
fn correction_holds_the_developed_mosaic_before_the_final_resize() {
    let mut sensor = Sensor {
        pixels: 6000 * 4000,
        samples_per_pixel: 1,
        kind: SensorKind::Bayer,
        picture: (6000, 4000),
    };
    assert_eq!(
        sensor.correction_cost(Extent::LongEdge(512)),
        3000 * 2000 * 12
    );
    assert_eq!(
        sensor.correction_cost(Extent::LongEdge(4000)),
        6000 * 4000 * 12
    );
    sensor.kind = SensorKind::OtherMosaic;
    assert_eq!(
        sensor.correction_cost(Extent::LongEdge(512)),
        6000 * 4000 * 12
    );
}

#[test]
fn a_linear_panorama_reserves_the_partial_row_and_column_it_develops() {
    let sensor = Sensor {
        pixels: 6001 * 5,
        samples_per_pixel: 3,
        kind: SensorKind::Linear,
        picture: (6001, 5),
    };
    let extent = Extent::LongEdge(512);
    let shown = 501;
    assert_eq!(sensor.correction_cost(extent), shown * 12);
    assert_eq!(
        sensor.develop_cost(extent),
        sensor.pixels * 3 * 6 + shown * 16
    );
}

#[test]
fn a_bad_crop_cannot_overflow_the_correction_budget() {
    let sensor = Sensor {
        pixels: 64 * 48,
        samples_per_pixel: 3,
        kind: SensorKind::Linear,
        picture: (u32::MAX, u32::MAX),
    };
    assert_eq!(sensor.correction_cost(Extent::Full), sensor.pixels * 12);
}

#[test]
fn a_dng_cannot_claim_a_crop_larger_than_its_sensor() {
    let dir = crate::testing::TempDir::new("dng-crop");
    let path = dir.path().join("crop.dng");
    let mut tags = dng::tags(64, 48, dng::Photometric::Linear);
    tags.extend([
        dng::long(50719, &[0, 0]),
        dng::long(50720, &[u32::MAX, u32::MAX]),
    ]);
    let bytes = dng::file(tags, &[0; 64 * 48 * 3]);
    fs::write(&path, &bytes).unwrap();
    let error = crate::decode(&path).unwrap_err();
    assert!(
        matches!(
            error,
            DecodeError::Damaged {
                reason: "its crop does not fit its active area",
                ..
            }
        ),
        "{error}"
    );
    assert!(error.to_string().contains("crop.dng"));
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn a_dng_crop_is_relative_to_the_active_area_and_must_fit() {
    let dir = crate::testing::TempDir::new("dng-borders");
    let path = dir.path().join("borders.dng");
    for (active, origin, valid) in [
        ([4, 2, 44, 62], [1, 2], true),
        ([4, 2, 44, 62], [3, 2], false),
        ([4, 2, 44, 62], [1, 3], false),
        ([4, 2, 44, 62], [u32::MAX, 2], false),
        ([4, 2, 50, 62], [1, 2], false),
        ([4, 2, 0, 62], [1, 2], false),
    ] {
        let mut tags = dng::tags(64, 48, dng::Photometric::Linear);
        tags.extend([
            dng::long(50829, &active),
            dng::long(50719, &origin),
            dng::long(50720, &[58, 38]),
        ]);
        fs::write(&path, dng::file(tags, &[3200; 64 * 48 * 3])).unwrap();
        let summary = crate::read_exif(&path);
        let decoded = crate::decode(&path);
        if valid {
            assert_eq!(summary.unwrap().dimensions, Some((58, 38)));
            let image = decoded.unwrap().image;
            assert_eq!((image.width, image.height), (58, 38));
        } else {
            assert!(summary.is_err(), "{summary:?}");
            assert!(
                matches!(decoded, Err(DecodeError::Damaged { .. })),
                "{active:?} {origin:?}"
            );
        }
    }
}
