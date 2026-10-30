mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use common::TempDir;
use crema_core::{Asset, AssetId, CaptureTime, EditParams, Flag, Rating};
use crema_io::xmp::{self, SidecarChange};
use crema_library::{DirBatch, Problem, Root, Scanned, scan, sidecar_collisions, walk};

fn root(path: &Path, subfolders: bool) -> Root {
    Root {
        path: path.to_path_buf(),
        subfolders,
    }
}

fn walked(roots: &[Root]) -> Vec<(PathBuf, Vec<String>)> {
    walk(roots)
        .map(|listing| {
            let listing = listing.expect("listable");
            let names = listing
                .files
                .iter()
                .map(|f| {
                    assert_eq!(f.parent(), Some(listing.dir.as_path()));
                    f.file_name().unwrap().to_string_lossy().into_owned()
                })
                .collect();
            (listing.dir, names)
        })
        .collect()
}

fn scan_all(roots: &[Root]) -> Vec<DirBatch> {
    let mut batches = Vec::new();
    scan(roots, |batch| batches.push(batch));
    batches
}

fn by_name(batches: &[DirBatch]) -> HashMap<String, &Scanned> {
    batches
        .iter()
        .flat_map(|b| &b.assets)
        .map(|s| (s.asset.primary().name().to_string_lossy().into_owned(), s))
        .collect()
}

fn tree() -> TempDir {
    let dir = TempDir::new("walk");
    for rel in [
        "b.jpg",
        "a.ORF",
        ".hidden.jpg",
        "._a.ORF",
        "sub/c.jpg",
        "sub/deeper/d.jpg",
        "other/e.jpg",
        ".cache/f.jpg",
    ] {
        dir.write(rel, b"x");
    }
    dir
}

#[test]
fn walks_depth_first_in_name_order_and_skips_hidden_entries() {
    let dir = tree();
    let d = dir.path();
    assert_eq!(
        walked(&[root(d, true)]),
        vec![
            (d.to_path_buf(), vec!["a.ORF".into(), "b.jpg".into()]),
            (d.join("other"), vec!["e.jpg".into()]),
            (d.join("sub"), vec!["c.jpg".into()]),
            (d.join("sub/deeper"), vec!["d.jpg".into()]),
        ]
    );
}

#[test]
fn subfolders_off_lists_only_the_root() {
    let dir = tree();
    let d = dir.path();
    assert_eq!(
        walked(&[root(d, false)]),
        vec![(d.to_path_buf(), vec!["a.ORF".into(), "b.jpg".into()])]
    );
}

#[test]
fn overlapping_roots_visit_each_directory_once() {
    let dir = tree();
    let d = dir.path();
    let dirs: Vec<PathBuf> = walked(&[root(&d.join("sub"), true), root(d, true)])
        .into_iter()
        .map(|(dir, _)| dir)
        .collect();
    assert_eq!(
        dirs,
        vec![
            d.join("sub"),
            d.join("sub/deeper"),
            d.to_path_buf(),
            d.join("other"),
        ]
    );
}

#[test]
fn roots_are_canonicalized_and_symlink_loops_end() {
    let dir = tree();
    let d = dir.path();
    std::os::unix::fs::symlink(d, d.join("sub/loop")).unwrap();
    std::os::unix::fs::symlink(d.join("sub"), d.join("alias")).unwrap();
    let spelled = d.join("sub/../other/..");
    let dirs: Vec<PathBuf> = walked(&[root(&spelled, true)])
        .into_iter()
        .map(|(dir, _)| dir)
        .collect();
    assert_eq!(
        dirs,
        vec![
            d.to_path_buf(),
            d.join("sub"),
            d.join("sub/deeper"),
            d.join("other"),
        ]
    );
}

#[test]
fn an_unlistable_root_is_a_warning_and_the_walk_continues() {
    let dir = tree();
    let missing = dir.path().join("nope");
    let results: Vec<_> =
        walk(&[root(&missing, true), root(&dir.path().join("other"), true)]).collect();
    assert_eq!(results.len(), 2);
    let warning = results[0].as_ref().unwrap_err();
    assert_eq!(warning.path, missing);
    assert!(matches!(warning.problem, Problem::Unlistable(_)));
    assert_eq!(results[1].as_ref().unwrap().dir, dir.path().join("other"));
}

#[test]
fn an_unreadable_subfolder_is_reported_in_its_own_batch() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tree();
    let locked = dir.path().join("sub/deeper");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let batches = scan_all(&[root(dir.path(), true)]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

    let dirs: Vec<&Path> = batches.iter().map(|b| b.dir.as_path()).collect();
    assert_eq!(dirs.len(), 4, "{dirs:?}");
    let locked_batch = batches.iter().find(|b| b.dir == locked).unwrap();
    assert!(locked_batch.assets.is_empty());
    assert!(matches!(
        locked_batch.warnings.as_slice(),
        [w] if matches!(w.problem, Problem::Unlistable(_))
    ));
    assert_eq!(by_name(&batches).len(), 4, "a.ORF, b.jpg, c.jpg, e.jpg");
}

#[test]
fn reads_sidecar_rating_flag_and_edits_with_exif_per_asset() {
    let dir = TempDir::new("meta");
    dir.copy_fixture("P8050110.ORF", "P8050110.ORF");
    dir.copy_fixture("P8050110.JPG", "P8050110.JPG");
    dir.copy_fixture("P8050110.xmp", "P8050110.xmp");
    dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    dir.copy_fixture("IMG_3324.HEIC", "phone/IMG_3324.HEIC");

    let pair = crema_core::group_into_assets([
        dir.path().join("P8050110.ORF"),
        dir.path().join("P8050110.JPG"),
    ])
    .remove(0);
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = 1.0;
    xmp::write(
        &pair,
        &SidecarChange {
            rating: Rating::new(4),
            flag: Some(Flag::Picked),
            edits: Some(edits.clone()),
        },
    )
    .unwrap();

    let batches = scan_all(&[root(dir.path(), true)]);
    assert_eq!(batches.len(), 2);
    for batch in &batches {
        assert!(batch.warnings.is_empty(), "{:?}", batch.warnings);
    }
    let assets = by_name(&batches);
    assert_eq!(assets.len(), 3);

    let orf = assets["P8050110.ORF"];
    assert_eq!(orf.asset, pair);
    assert_eq!(orf.meta.rating, Rating::new(4).unwrap());
    assert_eq!(orf.meta.flag, Flag::Picked);
    assert_eq!(orf.meta.edits, edits);
    assert_eq!(
        orf.meta.captured,
        CaptureTime::from_civil(2026, 8, 5, 15, 36, 24)
    );
    let camera = orf.meta.camera.as_ref().unwrap();
    assert_eq!(camera.model, "OM-1 Mark II");
    assert!(orf.meta.exposure.is_some());
    assert_eq!(
        orf.meta.modified,
        fs::metadata(dir.path().join("P8050110.ORF"))
            .unwrap()
            .modified()
            .unwrap()
    );

    let phone = assets["IMG_4002.JPG"];
    assert_eq!(phone.meta.rating, Rating::UNRATED);
    assert_eq!(phone.meta.flag, Flag::None);
    assert_eq!(phone.meta.edits, EditParams::default());
    assert_eq!(
        phone.meta.captured,
        CaptureTime::from_civil(2026, 8, 30, 13, 37, 17)
    );

    let heic = assets["IMG_3324.HEIC"];
    assert_eq!(
        heic.meta.camera.as_ref().unwrap().model,
        "iPhone 15 Pro Max"
    );
    assert_eq!(
        heic.meta.captured,
        CaptureTime::from_civil(2025, 7, 26, 19, 36, 22)
    );
}

#[test]
fn batches_arrive_per_directory_in_walk_order() {
    let dir = TempDir::new("progressive");
    for rel in ["a/1.png", "a/2.png", "b/3.png", "b/c/4.png", "5.png"] {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::RgbImage::new(4, 4).save(&path).unwrap();
    }
    let mut seen: Vec<(PathBuf, usize)> = Vec::new();
    scan(&[root(dir.path(), true)], |batch| {
        assert!(batch.warnings.is_empty(), "{:?}", batch.warnings);
        seen.push((batch.dir, batch.assets.len()));
    });
    let d = dir.path();
    assert_eq!(
        seen,
        vec![
            (d.to_path_buf(), 1),
            (d.join("a"), 2),
            (d.join("b"), 1),
            (d.join("b/c"), 1),
        ]
    );
}

#[test]
fn ids_do_not_depend_on_how_the_root_is_spelled() {
    let dir = TempDir::new("ids");
    dir.copy_fixture("IMG_4002.JPG", "real/IMG_4002.JPG");
    std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link")).unwrap();
    let ids = |path: PathBuf| -> Vec<AssetId> {
        scan_all(&[root(&path, false)])
            .iter()
            .flat_map(|b| &b.assets)
            .map(|s| s.asset.id())
            .collect()
    };
    let canonical = ids(dir.path().join("real"));
    assert_eq!(canonical.len(), 1);
    assert_eq!(ids(dir.path().join("link")), canonical);
    assert_eq!(ids(dir.path().join("real/../real/.")), canonical);
}

#[test]
fn falls_back_to_the_embedded_packet_without_a_sidecar() {
    let dir = TempDir::new("embedded");
    let mut encoded = Vec::new();
    image::RgbImage::new(8, 8)
        .write_to(
            &mut std::io::Cursor::new(&mut encoded),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    let packet = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="3"/></rdf:RDF></x:xmpmeta>"#;
    let payload = [&b"http://ns.adobe.com/xap/1.0/\0"[..], packet].concat();
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    jpeg.extend_from_slice(&u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
    jpeg.extend_from_slice(&payload);
    jpeg.extend_from_slice(&encoded[2..]);
    dir.write("tagged.jpg", &jpeg);

    let batches = scan_all(&[root(dir.path(), false)]);
    assert!(batches[0].warnings.is_empty(), "{:?}", batches[0].warnings);
    assert_eq!(
        by_name(&batches)["tagged.jpg"].meta.rating,
        Rating::new(3).unwrap()
    );
    assert!(
        !dir.path().join("tagged.xmp").exists(),
        "scanning writes nothing"
    );
}

#[test]
fn unreadable_edits_fall_back_to_default_with_a_warning() {
    let dir = TempDir::new("bad-edits");
    dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    dir.write(
        "IMG_4002.xmp",
        br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crema="https://crema.photo/ns/1.0/" xmp:Rating="5" crema:Edits="[tone"/></rdf:RDF></x:xmpmeta>"#,
    );
    let batches = scan_all(&[root(dir.path(), false)]);
    let scanned = by_name(&batches)["IMG_4002.JPG"];
    assert_eq!(scanned.meta.rating, Rating::MAX);
    assert_eq!(scanned.meta.edits, EditParams::default());
    let warnings = &batches[0].warnings;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].path, dir.path().join("IMG_4002.xmp"));
    assert!(matches!(warnings[0].problem, Problem::Edits(_)));
}

#[test]
fn malformed_sidecar_and_exif_are_warnings_not_failures() {
    let dir = TempDir::new("bad-sidecar");
    dir.write(
        "broken.jpg",
        &[0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x40, b'E', b'x'],
    );
    dir.write("broken.xmp", b"<x:xmpmeta><unclosed></x:xmpmeta>");
    let batches = scan_all(&[root(dir.path(), false)]);
    let scanned = by_name(&batches)["broken.jpg"];
    assert_eq!(scanned.meta.rating, Rating::UNRATED);
    let problems: Vec<&Problem> = batches[0].warnings.iter().map(|w| &w.problem).collect();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems.iter().any(|p| matches!(p, Problem::Sidecar(_))));
    assert!(problems.iter().any(|p| matches!(p, Problem::Exif(_))));
}

#[test]
fn assets_sharing_a_sidecar_are_reported_once_and_both_listed() {
    let dir = TempDir::new("collision");
    dir.copy_fixture("IMG_3324.HEIC", "X.HEIC");
    dir.copy_fixture("IMG_4002.JPG", "X.JPG");
    dir.copy_fixture("IMG_4002.JPG", "Y.JPG");
    let batches = scan_all(&[root(dir.path(), false)]);
    let batch = &batches[0];
    assert_eq!(batch.assets.len(), 3);
    assert_eq!(batch.warnings.len(), 1, "{:?}", batch.warnings);
    let warning = &batch.warnings[0];
    assert_eq!(warning.path, dir.path().join("X.xmp"));
    let Problem::SidecarCollision(ids) = &warning.problem else {
        panic!("{warning:?}");
    };
    let mut expected: Vec<AssetId> = batch
        .assets
        .iter()
        .filter(|s| s.asset.primary().path().file_stem().unwrap() == "X")
        .map(|s| s.asset.id())
        .collect();
    let mut ids = ids.clone();
    ids.sort();
    expected.sort();
    assert_eq!(ids, expected);
    assert_eq!(
        warning.to_string(),
        format!("{}: 2 assets share this sidecar", warning.path.display())
    );
}

#[test]
fn collision_detection_ignores_pairs_and_distinct_stems() {
    let assets = crema_core::group_into_assets(
        [
            "/p/A.ORF", "/p/A.jpg", "/p/B.jpg", "/p/C.ORF", "/p/C.DNG", "/p/C.jpg", "/q/B.jpg",
        ]
        .map(PathBuf::from),
    );
    let warnings = sidecar_collisions(&assets);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].path, PathBuf::from("/p/C.xmp"));
    let Problem::SidecarCollision(ids) = &warnings[0].problem else {
        panic!();
    };
    assert_eq!(ids.len(), 3);
    assert!(matches!(assets[0], Asset::Pair { .. }));
}

#[test]
fn asset_of_finds_the_whole_pair_from_either_file() {
    let dir = TempDir::new("asset-of");
    let raw = dir.write("sub/P1.ORF", b"x");
    let jpeg = dir.write("sub/P1.JPG", b"x");
    dir.write("sub/P2.jpg", b"x");
    dir.write("sub/clip.MP4", b"x");
    let pair = crema_library::asset_of(&raw).unwrap().unwrap();
    assert!(matches!(pair, Asset::Pair { .. }));
    assert_eq!(pair.primary().path(), raw);
    let spelled = dir.path().join("sub/../sub/P1.JPG");
    assert_eq!(
        crema_library::asset_of(&spelled).unwrap(),
        Some(pair.clone())
    );
    assert_eq!(
        crema_library::asset_of(&jpeg).unwrap().unwrap().id(),
        pair.id()
    );

    let single = crema_library::asset_of(&dir.path().join("sub/P2.jpg"))
        .unwrap()
        .unwrap();
    assert!(matches!(single, Asset::Single(_)));
    assert_eq!(
        crema_library::asset_of(&dir.path().join("sub/clip.MP4")).unwrap(),
        None
    );
    assert!(crema_library::asset_of(&dir.path().join("sub/missing.ORF")).is_err());
    assert!(crema_library::asset_of(&dir.path().join("nowhere/P1.ORF")).is_err());
}

#[test]
fn a_large_directory_arrives_in_bounded_batches_in_name_order() {
    let dir = TempDir::new("chunks");
    let mut png = Vec::new();
    image::RgbImage::new(1, 1)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let total = 2 * crema_library::BATCH_ASSETS + 88;
    for n in 0..total {
        dir.write(&format!("{n:04}.png"), &png);
    }
    dir.write("0000.jpg", &png);

    let batches = scan_all(&[root(dir.path(), false)]);
    let sizes: Vec<usize> = batches.iter().map(|b| b.assets.len()).collect();
    assert_eq!(sizes, vec![256, 256, 89]);
    assert!(batches.iter().all(|b| b.dir == dir.path()));
    let warned: Vec<usize> = batches
        .iter()
        .map(|b| {
            b.warnings
                .iter()
                .filter(|w| matches!(w.problem, Problem::SidecarCollision(_)))
                .count()
        })
        .collect();
    assert_eq!(
        warned,
        vec![1, 0, 0],
        "0000.jpg and 0000.png share 0000.xmp"
    );
    let names: Vec<PathBuf> = batches
        .iter()
        .flat_map(|b| &b.assets)
        .map(|s| s.asset.primary().path().to_path_buf())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);
    assert_eq!(names.len(), total + 1);
}

#[test]
fn a_directory_with_no_images_produces_no_batch() {
    let dir = TempDir::new("no-images");
    dir.write("notes.txt", b"x");
    dir.write("clip.MP4", b"x");
    dir.write("photos/a.png", b"x");
    let dirs: Vec<PathBuf> = scan_all(&[root(dir.path(), true)])
        .into_iter()
        .map(|b| b.dir)
        .collect();
    assert_eq!(dirs, vec![dir.path().join("photos")]);
}
