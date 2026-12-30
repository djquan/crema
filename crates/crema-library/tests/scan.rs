mod common;

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use common::TempDir;
use crema_core::{Asset, AssetId, CaptureTime, EditParams, Flag, KeywordPath, Rating};
use crema_io::xmp::{self, KeywordChange, SidecarChange, XmpError};
use crema_library::{BATCH_ASSETS, DirBatch, Problem, Root, Scanned, scan, walk};

fn keywords(texts: &[&str]) -> BTreeSet<KeywordPath> {
    texts
        .iter()
        .map(|text| KeywordPath::parse(text).unwrap())
        .collect()
}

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
    scan(roots, |batch| {
        batches.push(batch);
        ControlFlow::Continue(())
    });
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

/// Opening a named pipe waits for a writer that never comes, so one with a photo's name in an
/// unpacked archive must not reach the reader.
#[test]
fn only_regular_files_are_listed() {
    // The macOS per-user temp path can exceed the Unix socket address limit.
    let dir = TempDir::new_in(Path::new("/tmp"), "special");
    let real = dir.write("real/a.png", b"x");
    let pipe = dir.path().join("pipe.jpg");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(made.success());
    let _socket = std::os::unix::net::UnixListener::bind(dir.path().join("socket.png")).unwrap();
    let link = |target: &Path, name| {
        std::os::unix::fs::symlink(target, dir.path().join(name)).unwrap();
    };
    link(&pipe, "to-pipe.jpg");
    link(Path::new("/dev/zero"), "to-device.tif");
    link(&real, "to-photo.png");
    link(&dir.path().join("gone.png"), "to-nothing.png");

    let root = [root(dir.path(), false)];
    assert_eq!(
        walked(&root)[0].1,
        ["to-nothing.png", "to-photo.png"],
        "a dangling link stays, so the scan can name it"
    );
    let batches = scan_all(&root);
    assert_eq!(by_name(&batches).len(), 1);
    assert!(batches[0].warnings.iter().any(
        |w| w.path.ends_with("to-nothing.png") && matches!(w.problem, Problem::Unstattable(_))
    ));
    assert!(crema_library::asset_of(&pipe).is_err());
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
fn reads_sidecar_rating_flag_keywords_and_edits_with_exif_per_asset() {
    let dir = TempDir::new("meta");
    for name in [
        "P8050110.ORF",
        "P8050110.JPG",
        "P8050110.xmp",
        "IMG_4002.JPG",
    ] {
        fs::copy(common::photos::sample(name), dir.path().join(name)).unwrap();
    }
    fs::create_dir(dir.path().join("phone")).unwrap();
    fs::copy(
        common::photos::sample("IMG_3324.HEIC"),
        dir.path().join("phone/IMG_3324.HEIC"),
    )
    .unwrap();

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
            keywords: KeywordChange {
                add: keywords(&["Animals > Dog", "Sunset"]),
                remove: BTreeSet::new(),
            },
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
    assert_eq!(orf.meta.keywords, keywords(&["Animals > Dog", "Sunset"]));
    assert_eq!(orf.meta.edits, edits);
    let (model, captured) = if common::photos::staged().is_some() {
        ("E-M10", CaptureTime::from_civil(2017, 3, 18, 15, 54, 1))
    } else {
        (
            "OM-1 Mark II",
            CaptureTime::from_civil(2026, 8, 5, 15, 36, 24).and_then(|t| t.at_offset(-480)),
        )
    };
    assert_eq!(orf.meta.captured, captured);
    let camera = orf.meta.camera.as_ref().unwrap();
    assert_eq!(camera.model, model);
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
    assert!(phone.meta.keywords.is_empty());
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
        CaptureTime::from_civil(2025, 7, 26, 19, 36, 22).and_then(|t| t.at_offset(-240))
    );
}

/// A Mac or a camera card spells names its own way, and only a filesystem that ignores case
/// finds `IMG_1.XMP` when asked for `IMG_1.xmp`.
#[test]
fn a_sidecar_spelled_another_way_is_read_and_written_where_it_is() {
    for (photo, usual, spelled) in [
        ("IMG_1.ORF", "IMG_1.xmp", "IMG_1.XMP"),
        ("IMG_1.ORF", "IMG_1.xmp", "img_1.xmp"),
        ("IMG_1.png", "IMG_1.png.xmp", "IMG_1.PNG.XMP"),
        ("Caf\u{e9}.png", "Caf\u{e9}.png.xmp", "Cafe\u{301}.png.xmp"),
    ] {
        let dir = TempDir::new("spelled");
        let photo = dir.write(photo, b"");
        let asset = crema_library::asset_of(&photo).unwrap().unwrap();
        let rate = |asset: &Asset, stars| {
            let change = SidecarChange {
                rating: Rating::new(stars),
                ..SidecarChange::default()
            };
            xmp::write(asset, &change).unwrap();
        };
        rate(&asset, 4);
        fs::rename(dir.path().join(usual), dir.path().join(spelled)).unwrap();
        let rating = || {
            let batches = scan_all(&[root(dir.path(), false)]);
            batches[0].assets[0].meta.rating.stars()
        };
        assert_eq!(rating(), 4, "{spelled}");

        rate(&crema_library::asset_of(&photo).unwrap().unwrap(), 2);
        assert_eq!(rating(), 2, "{spelled}");
        let sidecars = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| *path != photo);
        assert_eq!(sidecars.count(), 1, "no second sidecar beside {spelled}");
    }
}

/// Which of the two holds the newer work is not Crema's to guess.
#[test]
fn two_spellings_of_a_sidecar_are_both_left_alone() {
    for (photo, sidecars) in [
        ("IMG_1.ORF", ["IMG_1.xmp", "IMG_1.XMP"]),
        ("IMG_1.png", ["IMG_1.png.xmp", "IMG_1.png.XMP"]),
    ] {
        let dir = TempDir::new("spelled-twice");
        let photo = dir.write(photo, b"");
        let sidecar = |stars| {
            format!(
                r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="{stars}"/></rdf:RDF></x:xmpmeta>"#
            )
        };
        let held = [sidecar(1), sidecar(5)];
        for (name, text) in sidecars.iter().zip(&held) {
            dir.write(name, text.as_bytes());
        }
        if fs::read_dir(dir.path()).unwrap().count() < 3 {
            return; // This filesystem ignores case, so it cannot hold both.
        }

        let batches = scan_all(&[root(dir.path(), false)]);
        assert!(!batches[0].assets[0].metadata_readable);
        assert!(
            batches[0]
                .warnings
                .iter()
                .any(|w| matches!(w.problem, Problem::Sidecar(XmpError::AmbiguousOwner(_)))),
            "{:?}",
            batches[0].warnings
        );
        let change = SidecarChange {
            rating: Some(Rating::MAX),
            ..SidecarChange::default()
        };
        let asset = crema_library::asset_of(&photo).unwrap().unwrap();
        assert!(matches!(
            xmp::write(&asset, &change),
            Err(XmpError::AmbiguousOwner(_))
        ));
        for (name, text) in sidecars.iter().zip(&held) {
            assert_eq!(&fs::read_to_string(dir.path().join(name)).unwrap(), text);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }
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
        ControlFlow::Continue(())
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
fn a_scan_told_to_stop_reads_no_further_batch() {
    let dir = TempDir::new("stopped");
    for n in 0..=BATCH_ASSETS {
        dir.write(&format!("a/{n:04}.png"), b"");
    }
    dir.write("b/later.png", b"");
    let gone = root(&dir.path().join("gone"), true);
    let roots = [gone, root(dir.path(), true)];
    let batches_before = |stop_at: usize| {
        let mut batches = 0;
        scan(&roots, |_| {
            batches += 1;
            if batches == stop_at {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        batches
    };
    assert_eq!(batches_before(usize::MAX), 4, "one per folder, one split");
    for (stop_at, after) in [
        (1, "a folder that cannot be listed"),
        (2, "part of a folder"),
        (3, "a whole folder"),
    ] {
        assert_eq!(batches_before(stop_at), stop_at, "stopped after {after}");
    }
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
    let packet = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="3" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:subject><rdf:Bag><rdf:li>Embedded</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>"#;
    let payload = [&b"http://ns.adobe.com/xap/1.0/\0"[..], packet].concat();
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    jpeg.extend_from_slice(&u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
    jpeg.extend_from_slice(&payload);
    jpeg.extend_from_slice(&encoded[2..]);
    dir.write("tagged.jpg", &jpeg);

    let batches = scan_all(&[root(dir.path(), false)]);
    assert!(batches[0].warnings.is_empty(), "{:?}", batches[0].warnings);
    let tagged = &by_name(&batches)["tagged.jpg"].meta;
    assert_eq!(tagged.rating, Rating::new(3).unwrap());
    assert_eq!(tagged.keywords, keywords(&["Embedded"]));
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
        "IMG_4002.JPG.xmp",
        br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crema="https://crema.photo/ns/1.0/" xmp:Rating="5" crema:Edits="[tone"/></rdf:RDF></x:xmpmeta>"#,
    );
    let batches = scan_all(&[root(dir.path(), false)]);
    let scanned = by_name(&batches)["IMG_4002.JPG"];
    assert_eq!(scanned.meta.rating, Rating::MAX);
    assert_eq!(scanned.meta.edits, EditParams::default());
    let warnings = &batches[0].warnings;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].path, dir.path().join("IMG_4002.JPG.xmp"));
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
fn a_damaged_image_without_a_sidecar_warns_only_about_its_exif() {
    let dir = TempDir::new("damaged");
    dir.write("empty.jpg", b"");
    dir.write("cut.jpg", &[0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x40, b'E', b'x']);
    let batches = scan_all(&[root(dir.path(), false)]);
    assert_eq!(by_name(&batches).len(), 2);
    let warnings = &batches[0].warnings;
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(
        warnings
            .iter()
            .all(|w| matches!(w.problem, Problem::Exif(_))),
        "no warning names a sidecar that does not exist: {warnings:?}"
    );
}

#[test]
fn a_raw_cut_short_is_listed_with_a_warning_naming_it() {
    let dir = TempDir::new("cut-short");
    let whole = dir.copy_fixture("DSC00294.ARW", "whole.ARW");
    let bytes = fs::read(&whole).unwrap();
    let cut = dir.write("cut.ARW", &bytes[..bytes.len() / 2]);
    let batches = scan_all(&[root(dir.path(), false)]);
    assert_eq!(by_name(&batches).len(), 2);
    let warnings = &batches[0].warnings;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].path.file_name(), cut.file_name());
    assert!(matches!(warnings[0].problem, Problem::Damaged(_)));
    assert!(
        warnings[0]
            .to_string()
            .ends_with("the file ends before its picture data does")
    );
}

#[test]
fn assets_sharing_a_stem_each_read_their_own_sidecar() {
    let dir = TempDir::new("shared-stem");
    dir.copy_fixture("IMG_3324.HEIC", "X.HEIC");
    dir.copy_fixture("IMG_4002.JPG", "X.JPG");
    dir.copy_fixture("IMG_4002.JPG", "Y.JPG");
    let stars = |n| SidecarChange {
        rating: Rating::new(n),
        ..SidecarChange::default()
    };
    let assets = crema_core::group_into_assets(
        ["X.HEIC", "X.JPG", "Y.JPG"].map(|name| dir.path().join(name)),
    );
    for (asset, n) in assets.iter().zip([2, 4, 5]) {
        xmp::write(asset, &stars(n)).unwrap();
    }
    dir.write(
        "X.xmp",
        fs::read(dir.path().join("Y.JPG.xmp")).unwrap().as_slice(),
    );

    let batches = scan_all(&[root(dir.path(), false)]);
    assert_eq!(batches.len(), 1);
    assert!(batches[0].warnings.is_empty(), "{:?}", batches[0].warnings);
    let scanned = by_name(&batches);
    let sidecar = |name: &str| scanned[name].asset.sidecar_path();
    assert_eq!(sidecar("X.HEIC"), dir.path().join("X.HEIC.xmp"));
    assert_eq!(sidecar("X.JPG"), dir.path().join("X.JPG.xmp"));
    assert_eq!(sidecar("Y.JPG"), dir.path().join("Y.JPG.xmp"));
    let rating = |name: &str| scanned[name].meta.rating;
    assert_eq!(rating("X.HEIC"), Rating::new(2).unwrap());
    assert_eq!(rating("X.JPG"), Rating::new(4).unwrap());
    assert_eq!(
        rating("Y.JPG"),
        Rating::new(5).unwrap(),
        "X.xmp is no one's"
    );
}

/// The sidecar a JPEG reads never moves when a file of the same stem appears beside it:
/// its rating, flag, and edits stay in view and new writes land in the same file.
#[test]
fn a_sibling_appearing_beside_a_jpeg_does_not_move_its_sidecar() {
    let dir = TempDir::new("stable-sidecar");
    let jpeg = dir.copy_fixture("IMG_4002.JPG", "A.JPG");
    let asset = crema_library::asset_of(&jpeg).unwrap().unwrap();
    xmp::write(
        &asset,
        &SidecarChange {
            rating: Rating::new(4),
            flag: Some(Flag::Picked),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(asset.sidecar_path(), dir.path().join("A.JPG.xmp"));
    dir.write("A.png", b"not decoded here");
    let scanned = by_name(&scan_all(&[root(dir.path(), false)]))["A.JPG"].clone();
    assert_eq!(scanned.asset.sidecar_path(), dir.path().join("A.JPG.xmp"));
    assert_eq!(
        (scanned.meta.rating, scanned.meta.flag),
        (Rating::new(4).unwrap(), Flag::Picked)
    );
}

/// A lone JPEG whose sidecar an earlier Crema wrote as `STEM.xmp` scans with that
/// sidecar's values and warns about nothing.
#[test]
fn a_lone_jpeg_scans_its_old_stem_sidecar() {
    let dir = TempDir::new("old-stem-scan");
    dir.copy_fixture("IMG_4002.JPG", "A.JPG");
    dir.write(
        "A.xmp",
        br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="3"/></rdf:RDF></x:xmpmeta>"#,
    );
    let batches = scan_all(&[root(dir.path(), false)]);
    assert!(batches[0].warnings.is_empty(), "{:?}", batches[0].warnings);
    let scanned = by_name(&batches)["A.JPG"];
    assert_eq!(scanned.meta.rating, Rating::new(3).unwrap());
    assert_eq!(scanned.asset.sidecar_path(), dir.path().join("A.JPG.xmp"));
}

/// Writes a distinct rating and flag through each listed file's asset, then checks every
/// asset reads back its own, so no two of them share a sidecar on this filesystem.
fn assert_independent_sidecars(dir: &TempDir, names: &[&str]) {
    let assets: Vec<Asset> = names
        .iter()
        .map(|name| {
            crema_library::asset_of(&dir.path().join(name))
                .unwrap()
                .unwrap()
        })
        .collect();
    let flags = [Flag::Picked, Flag::Rejected, Flag::None];
    for (n, asset) in assets.iter().enumerate() {
        let change = SidecarChange {
            rating: Rating::new(n as u8 + 1),
            flag: Some(flags[n % 3]),
            ..SidecarChange::default()
        };
        xmp::write(asset, &change).unwrap();
    }
    for (n, asset) in assets.iter().enumerate() {
        let read = xmp::read(asset).unwrap();
        assert_eq!(
            (read.rating, read.flag),
            (Rating::new(n as u8 + 1).unwrap(), flags[n % 3]),
            "{} reads its own sidecar {}",
            names[n],
            asset.sidecar_path().display()
        );
    }
}

#[test]
fn stems_differing_only_by_case_never_share_a_sidecar() {
    let dir = TempDir::new("case-stems");
    dir.copy_fixture("P8020007.ORF", "X.ORF");
    dir.write("x.png", b"not decoded here");
    assert_independent_sidecars(&dir, &["X.ORF", "x.png"]);
}

#[test]
fn a_raw_and_jpeg_whose_stems_differ_only_by_case_are_one_pair() {
    let dir = TempDir::new("case-pair");
    let raw = dir.copy_fixture("P8020007.ORF", "X.ORF");
    let jpeg = dir.copy_fixture("IMG_4002.JPG", "x.jpg");
    let pair = crema_library::asset_of(&raw).unwrap().unwrap();
    assert!(matches!(pair, Asset::Pair { .. }), "{pair:?}");
    assert_eq!(crema_library::asset_of(&jpeg).unwrap(), Some(pair.clone()));
    assert_eq!(pair.sidecar_path(), dir.path().join("X.xmp"));
}

#[test]
fn a_stem_named_after_another_file_never_shares_its_sidecar() {
    let dir = TempDir::new("stem-is-a-name");
    dir.copy_fixture("IMG_3324.HEIC", "IMG_1.HEIC");
    dir.copy_fixture("IMG_4002.JPG", "IMG_1.jpg");
    dir.write("IMG_1.jpg.png", b"not decoded here");
    assert_independent_sidecars(&dir, &["IMG_1.HEIC", "IMG_1.jpg", "IMG_1.jpg.png"]);
}

#[test]
fn rescanning_selected_photos_reports_a_folder_that_cannot_be_listed() {
    let dir = TempDir::new("rescan-missing");
    let photo = dir.write("here/frame.jpg", b"photo");
    let missing = dir.path().join("gone");
    let selected = BTreeSet::from([photo.clone(), missing.join("other.jpg")]);
    let batches = crema_library::scan_photos(&selected);
    assert_eq!(batches.len(), 2);
    assert!(batches[0].assets.is_empty());
    assert!(
        batches[0].warnings.iter().any(|warning| {
            warning.path == missing && matches!(warning.problem, Problem::Unlistable(_))
        }),
        "{:?}",
        batches[0].warnings
    );
    assert_eq!(batches[1].assets[0].asset.primary().path(), photo);
}

#[test]
fn looking_up_one_photo_agrees_with_the_whole_folder_about_its_sidecars() {
    #[cfg(target_os = "linux")]
    use std::os::unix::ffi::OsStrExt;

    let dir = TempDir::new("look-up-one");
    for name in [
        "X.tif",
        "x.tif.jpg",
        "X.tif.XMP",
        "x.tif.JPG.xmp",
        "Sunset.ARW",
        "sunset.jpg",
        "SUNSET.JPG.XMP",
        "pair.orf",
        "PAIR.jpeg",
        "pair.Xmp",
        "pair.png",
        "Café.arw",
        "Cafe\u{301}.jpg",
        "CAFÉ.jpg.XMP",
        "ΟΣ.ARW",
        "ος.jpg",
        "ΟΣ.XMP",
        "Οσ.png",
        "Kite.dng",
        "kite.jpeg",
        "Kite.XMP",
        "港.é.nef",
        "港.e\u{301}.JPG",
        "港.É.JPG.xmp",
        "港.é.nef.jpg",
        "港.é.NEF.XMP",
        "Lake.NEF",
        "LAKE.DNG",
        "lake.xmp",
        "lake.nef.xmp",
        "unrelated.png",
        "xavier.tif",
        "xavier.xmp",
    ] {
        dir.write(name, b"x");
    }
    #[cfg(target_os = "linux")]
    for bytes in [b"a\xff.jpg".as_slice(), b"a\xff.jpg.xmp"] {
        fs::write(dir.path().join(std::ffi::OsStr::from_bytes(bytes)), b"x").unwrap();
    }
    for asset in crema_library::assets_in(dir.path()).unwrap() {
        for file in asset.files() {
            let found = crema_library::asset_of(file.path())
                .unwrap()
                .unwrap_or_else(|| panic!("missing {file:?}"));
            assert_eq!(found, asset);
            assert_eq!(found.sidecar_path(), asset.sidecar_path());
            assert_eq!(found.old_sidecar_path(), asset.old_sidecar_path());
        }
    }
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
    assert!(matches!(single, Asset::Single { .. }));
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
    let total = 2 * BATCH_ASSETS + 88;
    for n in 0..total {
        dir.write(&format!("{n:04}.png"), &png);
    }
    dir.write("0000.jpg", &png);

    let batches = scan_all(&[root(dir.path(), false)]);
    let sizes: Vec<usize> = batches.iter().map(|b| b.assets.len()).collect();
    assert_eq!(sizes, vec![256, 256, 89]);
    assert!(batches.iter().all(|b| b.dir == dir.path()));
    assert!(batches.iter().all(|b| b.warnings.is_empty()));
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

/// On APFS a path typed in the other Unicode normalization still names the file, so the
/// asset must be found and its sidecar written beside the file as listed.
#[test]
fn asset_of_accepts_a_name_in_the_other_unicode_normalization() {
    let dir = TempDir::new("asset-of-nfc");
    let nfd = dir.copy_fixture("IMG_4002.JPG", "Cafe\u{301}.JPG");
    let nfc = dir.path().join("Caf\u{e9}.JPG");
    if !nfc.is_file() {
        eprintln!("skipped: this filesystem keeps NFC and NFD names apart");
        return;
    }
    let asset = crema_library::asset_of(&nfc).unwrap().unwrap();
    assert_eq!(asset.primary().path(), nfd, "the listed spelling wins");
    assert_eq!(crema_library::asset_of(&nfd).unwrap(), Some(asset.clone()));
    let spelled_upper = dir.path().join("CAF\u{c9}.jpg");
    assert_eq!(
        crema_library::asset_of(&spelled_upper).unwrap(),
        Some(asset)
    );
}

/// Stems differing only in normalization are one stem on this filesystem, so two non-RAW
/// files spelled both ways must not share `STEM.xmp`.
#[test]
fn stems_differing_only_by_unicode_normalization_never_share_a_sidecar() {
    let dir = TempDir::new("nfc-stems");
    dir.copy_fixture("IMG_4002.JPG", "Caf\u{e9}.JPG");
    dir.write("Cafe\u{301}.png", b"not decoded here");
    assert_independent_sidecars(&dir, &["Caf\u{e9}.JPG", "Cafe\u{301}.png"]);
}

#[test]
fn a_raws_full_name_sidecar_survives_adding_and_removing_a_raw_sibling() {
    let dir = TempDir::new("stable-raw-sidecar");
    let raw = dir.copy_fixture("P8020007.ORF", "A.ORF");
    dir.copy_fixture("IMG_4095.DNG", "A.DNG");
    let asset = crema_library::asset_of(&raw).unwrap().unwrap();
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = 1.25;
    xmp::write(
        &asset,
        &SidecarChange {
            rating: Rating::new(4),
            flag: Some(Flag::Picked),
            edits: Some(edits.clone()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(asset.sidecar_path(), dir.path().join("A.ORF.xmp"));
    fs::remove_file(dir.path().join("A.DNG")).unwrap();
    let alone = crema_library::asset_of(&raw).unwrap().unwrap();
    assert_eq!(alone.sidecar_path(), asset.sidecar_path());
    assert_eq!(xmp::read(&alone).unwrap().rating, Rating::new(4).unwrap());
    dir.copy_fixture("IMG_4095.DNG", "A.DNG");
    let again = crema_library::asset_of(&raw).unwrap().unwrap();
    assert_eq!(again.sidecar_path(), asset.sidecar_path());
    assert_eq!(xmp::read(&again).unwrap().flag, Flag::Picked);
    assert_eq!(xmp::read(&again).unwrap().edits.unwrap(), edits);
}

#[test]
fn an_edited_jpeg_keeps_its_identity_when_a_raw_appears() {
    let dir = TempDir::new("stable-jpeg-pair");
    let jpeg = dir.copy_fixture("IMG_4002.JPG", "A.JPG");
    let before = crema_library::asset_of(&jpeg).unwrap().unwrap();
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = -0.75;
    xmp::write(
        &before,
        &SidecarChange {
            rating: Rating::new(5),
            edits: Some(edits.clone()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let raw = dir.copy_fixture("P8020007.ORF", "A.ORF");
    let after = crema_library::asset_of(&jpeg).unwrap().unwrap();
    assert_eq!(after.id(), before.id());
    assert_eq!(after.sidecar_path(), before.sidecar_path());
    assert!(matches!(after, Asset::Single { .. }));
    assert_eq!(xmp::read(&after).unwrap().rating, Rating::new(5).unwrap());
    assert_eq!(xmp::read(&after).unwrap().edits.unwrap(), edits);
    let raw_asset = crema_library::asset_of(&raw).unwrap().unwrap();
    assert_eq!(
        xmp::read(&raw_asset).unwrap().edits.unwrap(),
        EditParams::default()
    );
    assert!(matches!(raw_asset, Asset::Single { .. }));
    assert_eq!(raw_asset.sidecar_path(), dir.path().join("A.ORF.xmp"));
    xmp::write(
        &raw_asset,
        &SidecarChange {
            rating: Rating::new(2),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(xmp::read(&after).unwrap().rating, Rating::new(5).unwrap());
    fs::remove_file(raw).unwrap();
    assert_eq!(
        xmp::read(&crema_library::asset_of(&jpeg).unwrap().unwrap())
            .unwrap()
            .rating,
        Rating::new(5).unwrap()
    );
}

#[test]
fn a_shared_legacy_sidecar_is_refused_even_when_it_appears_after_grouping() {
    let dir = TempDir::new("ambiguous-legacy");
    let raw = dir.copy_fixture("P8020007.ORF", "A.ORF");
    dir.copy_fixture("IMG_4095.DNG", "A.DNG");
    let asset = crema_library::asset_of(&raw).unwrap().unwrap();
    assert_eq!(xmp::read(&asset).unwrap().rating, Rating::UNRATED);
    let legacy = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="5"/></rdf:RDF></x:xmpmeta>"#;
    dir.write("A.xmp", legacy);
    assert!(
        xmp::read(&asset)
            .unwrap_err()
            .to_string()
            .contains("ambiguous")
    );
    assert!(
        xmp::write(
            &asset,
            &SidecarChange {
                rating: Rating::new(2),
                ..SidecarChange::default()
            }
        )
        .unwrap_err()
        .to_string()
        .contains("ambiguous")
    );
    assert_eq!(fs::read(dir.path().join("A.xmp")).unwrap(), legacy);
    assert!(!dir.path().join("A.ORF.xmp").exists());
    let batches = scan_all(&[root(dir.path(), false)]);
    assert!(
        batches
            .iter()
            .flat_map(|batch| &batch.warnings)
            .any(|warning| warning.to_string().contains("ambiguous"))
    );
    fs::rename(dir.path().join("A.xmp"), dir.path().join("A.ORF.xmp")).unwrap();
    assert_eq!(xmp::read(&asset).unwrap().rating, Rating::new(5).unwrap());
}

#[test]
fn a_split_raw_never_imports_the_jpegs_legacy_sidecar() {
    let dir = TempDir::new("split-legacy-owner");
    let jpeg = dir.copy_fixture("IMG_4002.JPG", "A.JPG");
    let raw = dir.copy_fixture("P8020007.ORF", "A.ORF");
    let legacy = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="5"/></rdf:RDF></x:xmpmeta>"#;
    dir.write("A.JPG.xmp", legacy);
    dir.write("A.xmp", legacy);
    let raw_asset = crema_library::asset_of(&raw).unwrap().unwrap();
    assert!(xmp::read(&raw_asset).is_err());
    assert!(
        xmp::write(
            &raw_asset,
            &SidecarChange {
                rating: Rating::new(2),
                ..SidecarChange::default()
            }
        )
        .is_err()
    );
    assert_eq!(
        xmp::read(&crema_library::asset_of(&jpeg).unwrap().unwrap())
            .unwrap()
            .rating,
        Rating::new(5).unwrap()
    );
    assert_eq!(fs::read(dir.path().join("A.xmp")).unwrap(), legacy);
}

#[test]
fn adding_a_raw_sibling_refuses_to_fork_a_legacy_edit() {
    let dir = TempDir::new("legacy-raw-transition");
    let raw = dir.copy_fixture("P8020007.ORF", "A.ORF");
    let original = crema_library::asset_of(&raw).unwrap().unwrap();
    xmp::write(
        &original,
        &SidecarChange {
            rating: Rating::new(5),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let before = fs::read(original.sidecar_path()).unwrap();
    let sibling = dir.copy_fixture("IMG_4095.DNG", "A.DNG");
    let ambiguous = crema_library::asset_of(&raw).unwrap().unwrap();
    assert!(xmp::read(&ambiguous).is_err());
    assert!(
        xmp::write(
            &ambiguous,
            &SidecarChange {
                rating: Rating::new(2),
                ..SidecarChange::default()
            }
        )
        .is_err()
    );
    assert_eq!(fs::read(original.sidecar_path()).unwrap(), before);
    assert!(!ambiguous.sidecar_path().exists());
    fs::remove_file(sibling).unwrap();
    let restored = crema_library::asset_of(&raw).unwrap().unwrap();
    assert_eq!(
        xmp::read(&restored).unwrap().rating,
        Rating::new(5).unwrap()
    );
}

#[test]
fn legacy_jpeg_edits_are_never_applied_to_a_raw_that_arrives_later() {
    let dir = TempDir::new("legacy-jpeg-raw-owner");
    dir.copy_fixture("IMG_4002.JPG", "A.JPG");
    let legacy = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crema="https://crema.photo/ns/1.0/" crema:Edits="[tone]&#xA;enabled = true&#xA;[tone.params]&#xA;exposure_ev = 1.0&#xA;"/></rdf:RDF></x:xmpmeta>"#;
    dir.write("A.xmp", legacy);
    let raw = dir.copy_fixture("P8020007.ORF", "A.ORF");
    let asset = crema_library::asset_of(&raw).unwrap().unwrap();
    assert!(xmp::read(&asset).is_err());
    assert!(
        xmp::write(
            &asset,
            &SidecarChange {
                edits: Some(EditParams::default()),
                ..SidecarChange::default()
            }
        )
        .is_err()
    );
    assert_eq!(fs::read(dir.path().join("A.xmp")).unwrap(), legacy);
}

#[test]
fn new_pair_edits_record_their_owner_and_reopen_without_assignment() {
    let dir = TempDir::new("pair-edits-owner");
    dir.copy_fixture("IMG_4002.JPG", "A.JPG");
    let raw = dir.copy_fixture("P8020007.ORF", "A.ORF");
    let asset = crema_library::asset_of(&raw).unwrap().unwrap();
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = 1.5;
    xmp::write(
        &asset,
        &SidecarChange {
            edits: Some(edits.clone()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert!(
        fs::read_to_string(asset.sidecar_path())
            .unwrap()
            .contains("SourceFile")
    );
    assert_eq!(
        xmp::read(&crema_library::asset_of(&raw).unwrap().unwrap())
            .unwrap()
            .edits
            .unwrap(),
        edits
    );
    edits.tone.params.exposure_ev = 2.0;
    xmp::write(
        &asset,
        &SidecarChange {
            edits: Some(edits.clone()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(xmp::read(&asset).unwrap().edits.unwrap(), edits);
}

#[test]
fn a_source_bound_stem_never_moves_to_the_raw_sibling_left_behind() {
    let dir = TempDir::new("removed-raw-owner");
    let raw = dir.copy_fixture("P8020007.ORF", "A.ORF");
    let asset = crema_library::asset_of(&raw).unwrap().unwrap();
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = 1.5;
    xmp::write(
        &asset,
        &SidecarChange {
            edits: Some(edits),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let stem = fs::read(asset.sidecar_path()).unwrap();
    let sibling = dir.copy_fixture("IMG_4095.DNG", "A.DNG");
    fs::remove_file(raw).unwrap();
    let survivor = crema_library::asset_of(&sibling).unwrap().unwrap();
    assert!(xmp::read(&survivor).is_err());
    assert!(
        xmp::write(
            &survivor,
            &SidecarChange {
                rating: Rating::new(2),
                ..SidecarChange::default()
            }
        )
        .is_err()
    );
    assert_eq!(fs::read(asset.sidecar_path()).unwrap(), stem);
}

#[test]
fn old_unbound_crema_edits_require_a_file_specific_assignment() {
    let dir = TempDir::new("legacy-raw-owner");
    let raw = dir.copy_fixture("P8020007.ORF", "A.ORF");
    let legacy = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crema="https://crema.photo/ns/1.0/" crema:Edits="[tone]&#xA;enabled = true&#xA;[tone.params]&#xA;exposure_ev = 1.0&#xA;"/></rdf:RDF></x:xmpmeta>"#;
    dir.write("A.xmp", legacy);
    let asset = crema_library::asset_of(&raw).unwrap().unwrap();
    assert!(xmp::read(&asset).is_err());
    assert!(
        xmp::write(
            &asset,
            &SidecarChange {
                rating: Rating::new(2),
                ..SidecarChange::default()
            }
        )
        .is_err()
    );
    fs::rename(dir.path().join("A.xmp"), dir.path().join("A.ORF.xmp")).unwrap();
    let assigned = crema_library::asset_of(&raw).unwrap().unwrap();
    assert_eq!(
        xmp::read(&assigned)
            .unwrap()
            .edits
            .unwrap()
            .tone
            .params
            .exposure_ev,
        1.0
    );
    xmp::write(
        &assigned,
        &SidecarChange {
            rating: Rating::new(2),
            ..SidecarChange::default()
        },
    )
    .unwrap();
}

#[test]
fn legacy_crema_culling_without_edits_still_requires_its_owner() {
    let dir = TempDir::new("legacy-culling-owner");
    let raw = dir.copy_fixture("P8020007.ORF", "A.ORF");
    let legacy = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crema="https://crema.photo/ns/1.0/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" crema:Version="1" crema:Flag="picked" xmp:Rating="5"/></rdf:RDF></x:xmpmeta>"#;
    dir.write("A.xmp", legacy);
    let asset = crema_library::asset_of(&raw).unwrap().unwrap();
    assert!(xmp::read(&asset).is_err());
    assert!(
        xmp::write(
            &asset,
            &SidecarChange {
                rating: Rating::new(2),
                ..SidecarChange::default()
            }
        )
        .is_err()
    );
    assert_eq!(fs::read(asset.sidecar_path()).unwrap(), legacy);
}
