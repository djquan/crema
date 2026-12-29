mod common;

use std::collections::BTreeSet;
use std::fs;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::TempDir;
use crema_core::{EditParams, KeywordPath, Rating};
use crema_io::{Copyright, Dpi, ExportFormat, JpegQuality, KeptMetadata, Tags, encode, read_exif};
use crema_library::{
    Border, BorderWidth, ExportItem, ExportSettings, MetadataPolicy, Srgb8, add_border, develop,
    export_batch, write_new,
};

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn asset(path: &std::path::Path) -> crema_core::Asset {
    crema_core::group_into_assets([path.to_owned()])
        .pop()
        .unwrap()
}

fn brighter() -> EditParams {
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = 1.0;
    edits
}

#[test]
fn develop_frames_the_resized_render() {
    let dir = TempDir::new("develop-border");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let border = Border {
        width: BorderWidth::new(25).unwrap(),
        color: Srgb8::BLACK,
    };
    let bare = develop(&source, &brighter(), NonZeroU32::new(400), None).unwrap();
    let framed = develop(&source, &brighter(), NonZeroU32::new(400), Some(border)).unwrap();
    assert_eq!(bare.width().max(bare.height()), 400);
    assert_eq!(
        (framed.width(), framed.height()),
        (bare.width() + 20, bare.height() + 20),
        "2.5% of the 400 pixel long edge, not of the source's"
    );
    assert_eq!(framed, add_border(bare, border).unwrap());
}

#[test]
fn an_export_develops_a_raw_with_the_lens_correction_its_edits_ask_for() {
    let dir = TempDir::new("develop-lens");
    let source = dir.copy_fixture("DSC00294.ARW", "DSC00294.ARW");
    let mut off = EditParams::default();
    off.lens.enabled = false;
    let edge = NonZeroU32::new(600);
    let corrected = develop(&source, &EditParams::default(), edge, None).unwrap();
    let plain = develop(&source, &off, edge, None).unwrap();
    assert_eq!(
        (corrected.width(), corrected.height()),
        (plain.width(), plain.height())
    );
    assert_ne!(corrected, plain);
    assert_eq!(
        develop(&source, &EditParams::default(), edge, None).unwrap(),
        corrected,
        "the same edits give the same pixels"
    );
}

#[test]
fn an_export_of_a_jpeg_ignores_the_lens_switch() {
    let dir = TempDir::new("develop-lens-jpeg");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let mut off = brighter();
    off.lens.enabled = false;
    assert_eq!(
        develop(&source, &brighter(), NonZeroU32::new(300), None).unwrap(),
        develop(&source, &off, NonZeroU32::new(300), None).unwrap()
    );
}

#[test]
fn write_new_never_replaces_a_file() {
    let dir = TempDir::new("write-new");
    let taken = dir.write("out.jpg", b"first");
    dir.write("out-1.jpg", b"second");
    let written = write_new(dir.path(), "out", "jpg", b"third").unwrap();
    assert_eq!(written, dir.path().join("out-2.jpg"));
    assert_eq!(fs::read(&taken).unwrap(), b"first");
    assert_eq!(fs::read(dir.path().join("out-1.jpg")).unwrap(), b"second");
    assert_eq!(fs::read(&written).unwrap(), b"third");
    let again = write_new(dir.path(), "out", "jpg", b"fourth").unwrap();
    assert_eq!(again, dir.path().join("out-3.jpg"));
    assert_eq!(
        names(dir.path()),
        ["out-1.jpg", "out-2.jpg", "out-3.jpg", "out.jpg"],
        "no temp files are left behind"
    );
}

#[test]
fn write_new_reports_a_missing_folder_and_leaves_nothing() {
    let dir = TempDir::new("write-new-missing");
    let missing = dir.path().join("nope");
    assert!(write_new(&missing, "out", "jpg", b"x").is_err());
    assert!(names(dir.path()).is_empty());
}

#[test]
fn an_export_name_cannot_choose_another_folder() {
    let dir = TempDir::new("export-folder");
    let out = dir.path().join("chosen");
    fs::create_dir(&out).unwrap();
    let outside = dir.path().join("outside");
    for (stem, extension) in [
        (outside.to_str().unwrap(), "jpg"),
        ("nested/x", "png"),
        ("nested\\x", "png"),
        ("x\nother", "png"),
        ("x\u{202e}gpj", "png"),
        ("x", "jpg\u{2066}"),
        ("photo", "jpg/other"),
        ("photo", &"x".repeat(254)),
    ] {
        let error = write_new(&out, stem, extension, b"render").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(names(dir.path()), ["chosen"]);
        assert!(names(&out).is_empty());
    }
}

#[test]
fn write_new_shortens_a_name_too_long_for_the_filesystem() {
    let dir = TempDir::new("write-new-long");
    for stem in ["a".repeat(251), "é".repeat(140), "b".repeat(400)] {
        let mut written = Vec::new();
        for n in 0..3 {
            let path = write_new(dir.path(), &stem, "jpg", &[n]).unwrap();
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            assert!(name.len() <= 255, "{} bytes", name.len());
            assert!(name.ends_with(".jpg"));
            assert_eq!(fs::read(&path).unwrap(), [n], "{name}");
            written.push(name);
        }
        let prefix = &written[0][..written[0].len() - 4];
        assert!(stem.starts_with(prefix), "the stem is cut, not changed");
        assert!(written[1].ends_with("-1.jpg") && written[2].ends_with("-2.jpg"));
        written.dedup();
        assert_eq!(written.len(), 3);
    }
    assert!(!names(dir.path()).iter().any(|n| n.starts_with('.')));
}

#[test]
fn write_new_never_writes_a_hidden_file() {
    let dir = TempDir::new("write-new-hidden");
    for (stem, want) in [
        (".", "export.jpg"),
        ("..", "export-1.jpg"),
        (".hidden", "hidden.jpg"),
        ("...x", "x.jpg"),
    ] {
        let path = write_new(dir.path(), stem, "jpg", b"x").unwrap();
        assert_eq!(path, dir.path().join(want), "{stem:?}");
    }
}

#[test]
fn write_new_clears_temp_files_a_killed_export_left() {
    let dir = TempDir::new("write-new-stale");
    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    let stale = dir.write(".crema-export.99999.0.tmp", &[0; 64]);
    fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(hour_ago)
        .unwrap();
    let fresh = dir.write(".crema-export.99999.1.tmp", b"being written");
    let unrelated = dir.write(".other.tmp", b"not ours");
    fs::File::options()
        .write(true)
        .open(&unrelated)
        .unwrap()
        .set_modified(hour_ago)
        .unwrap();
    write_new(dir.path(), "out", "jpg", b"x").unwrap();
    assert!(!stale.exists(), "an hour-old temp is a dead export's");
    assert!(
        fresh.exists(),
        "a fresh one may be another export's in flight"
    );
    assert!(unrelated.exists());
}

/// A laptop that sleeps in the middle of a batch wakes to its own temporary files looking
/// hours old, and they still hold pictures waiting for their names.
#[test]
fn a_batch_clears_a_killed_exports_temp_files_but_never_its_own() {
    let dir = TempDir::new("batch-stale");
    let source = dir.path().join("photo.png");
    image::RgbImage::new(8, 8).save(&source).unwrap();
    let hour_old = |name: &str| {
        let path = dir.write(&format!("out/{name}"), b"a picture");
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
        path
    };
    let own = hour_old(&format!(".crema-export.{}.777.tmp", std::process::id()));
    let killed = hour_old(".crema-export.99999.777.tmp");
    let item = ExportItem {
        asset: asset(source.as_path()),
        expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem: "photo".into(),
        metadata: None,
    };
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Png,
        long_edge: None,
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let stopped = export_batch(&[item], &settings, &AtomicBool::new(false), |_, r| {
        r.unwrap();
    });
    assert!(!stopped);
    assert!(own.exists(), "it belongs to an export still running");
    assert!(!killed.exists());
    write_new(&settings.folder, "other", "jpg", b"x").unwrap();
    assert!(own.exists());
}

/// A 20 MB exFAT RAM disk mounted on a temp dir, ejected on drop. exFAT has no hard links,
/// like FAT32 and most SMB shares, which is what an SD card or USB stick export lands on.
#[cfg(target_os = "macos")]
struct ExfatVolume {
    device: String,
    mount: TempDir,
}

#[cfg(target_os = "macos")]
impl ExfatVolume {
    fn new() -> ExfatVolume {
        use std::process::Command;
        let run = |cmd: &mut Command| {
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{cmd:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let attached =
            run(Command::new("diskutil").args(["image", "attach", "--noMount", "ram://40960"]));
        let device = attached.split_whitespace().next().unwrap().to_string();
        let volume = ExfatVolume {
            device,
            mount: TempDir::new("exfat"),
        };
        run(Command::new("newfs_exfat").args(["-v", "CREMATEST", &volume.device]));
        run(Command::new("diskutil")
            .arg("mount")
            .arg("-mountPoint")
            .arg(volume.mount.path())
            .arg(&volume.device));
        volume
    }
}

#[cfg(target_os = "macos")]
impl Drop for ExfatVolume {
    fn drop(&mut self) {
        let _ = std::process::Command::new("diskutil")
            .args(["eject", "force", &self.device])
            .output();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn write_new_works_on_a_volume_without_hard_links() {
    let volume = ExfatVolume::new();
    let dir = volume.mount.path();
    let hard_link = fs::hard_link(dir.join(".fseventsd"), dir.join("probe"));
    assert!(
        hard_link.is_err(),
        "the volume must lack hard links for this test to mean anything"
    );
    fs::write(dir.join("out.jpg"), b"first").unwrap();

    let written = write_new(dir, "out", "jpg", b"second").unwrap();
    assert_eq!(written, dir.join("out-1.jpg"));
    assert_eq!(fs::read(&written).unwrap(), b"second");
    assert_eq!(fs::read(dir.join("out.jpg")).unwrap(), b"first");
    let again = write_new(dir, "out", "jpg", b"third").unwrap();
    assert_eq!(fs::read(&again).unwrap(), b"third");
    let mut visible = names(dir);
    // macOS keeps extended attributes in `._` files on exFAT, for every file written.
    visible.retain(|n| n != ".fseventsd" && !n.starts_with("._"));
    assert_eq!(
        visible,
        ["out-1.jpg", "out-2.jpg", "out.jpg"],
        "no temp files are left behind"
    );
}

#[test]
fn write_new_never_shows_a_partial_file_under_the_final_name() {
    let dir = TempDir::new("write-new-atomic");
    let bytes = vec![7u8; 8 << 20];
    let dest = dir.path().join("big.tif");
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let watcher = {
        let stop = std::sync::Arc::clone(&stop);
        let dest = dest.clone();
        thread::spawn(move || {
            let mut sizes = BTreeSet::new();
            while !stop.load(Ordering::Relaxed) {
                if let Ok(meta) = fs::metadata(&dest) {
                    sizes.insert(meta.len());
                }
            }
            sizes
        })
    };
    write_new(dir.path(), "big", "tif", &bytes).unwrap();
    stop.store(true, Ordering::Relaxed);
    let sizes = watcher.join().unwrap();
    assert!(
        sizes.iter().all(|&s| s == 0 || s == bytes.len() as u64),
        "the final name only ever holds nothing or every byte: {sizes:?}"
    );
    assert_eq!(fs::read(&dest).unwrap(), bytes);
}

#[test]
fn a_batch_renders_each_item_with_its_edits_and_lists_failures() {
    let dir = TempDir::new("batch");
    let source = dir.copy_fixture("IMG_4002.JPG", "photos/IMG_4002.JPG");
    let out = dir.path().join("exports");
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Png,
        long_edge: NonZeroU32::new(400),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: out.clone(),
    };
    let item = |stem: &str, edits: EditParams, source: PathBuf| ExportItem {
        asset: asset(source.as_path()),
        expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
        companion: None,
        edits,
        stem: stem.into(),
        metadata: None,
    };
    let missing = dir.write("photos/missing.jpg", b"gone");
    let items = [
        item("plain", EditParams::default(), source.clone()),
        item("bright", brighter(), source.clone()),
        item(
            "gone",
            EditParams::default(),
            dir.path().join("photos/missing.jpg"),
        ),
        item("plain", EditParams::default(), source.clone()),
    ];
    fs::remove_file(missing).unwrap();
    let mut results = Vec::new();
    let cancelled = export_batch(&items, &settings, &AtomicBool::new(false), |i, r| {
        results.push((i, r))
    });
    assert!(!cancelled);
    assert_eq!(results.len(), 4);
    assert_eq!(results[0].1, Ok(out.join("plain.png")));
    assert_eq!(results[1].1, Ok(out.join("bright.png")));
    let error = results[2].1.as_ref().unwrap_err();
    assert_eq!(
        error.matches("missing.jpg").count(),
        1,
        "the path is named once: {error}"
    );
    assert_eq!(
        results[3].1,
        Ok(out.join("plain-1.png")),
        "a taken name gets a suffix"
    );
    assert_eq!(names(&out), ["bright.png", "plain-1.png", "plain.png"]);

    let plain = image::open(out.join("plain.png")).unwrap().to_rgb8();
    let bright = image::open(out.join("bright.png")).unwrap().to_rgb8();
    assert_eq!(plain.width().max(plain.height()), 400);
    let mean = |img: &image::RgbImage| {
        img.as_raw().iter().map(|&v| f64::from(v)).sum::<f64>() / img.as_raw().len() as f64
    };
    assert!(mean(&bright) > mean(&plain) + 20.0, "+1 EV is brighter");

    let expected = develop(&source, &brighter(), NonZeroU32::new(400), None).unwrap();
    let to8: Vec<u8> = expected
        .samples()
        .iter()
        .map(|&v| ((u32::from(v) * 255 + 32_767) / 65_535) as u8)
        .collect();
    assert_eq!(
        bright.into_raw(),
        to8,
        "the batch writes exactly what develop renders"
    );
}

#[test]
fn cancelling_stops_before_the_next_item() {
    let dir = TempDir::new("batch-cancel");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(200),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let items: Vec<ExportItem> = (0..3)
        .map(|i| ExportItem {
            asset: asset(source.as_path()),
            expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
            companion: None,
            edits: EditParams::default(),
            stem: format!("n{i}"),
            metadata: None,
        })
        .collect();
    let cancel = AtomicBool::new(false);
    let mut done = Vec::new();
    let cancelled = export_batch(&items, &settings, &cancel, |i, r| {
        done.push(i);
        assert!(r.is_ok());
        cancel.store(true, Ordering::Relaxed);
    });
    assert!(cancelled);
    assert_eq!(done, [0]);
    assert_eq!(names(&dir.path().join("out")), ["n0.jpg"]);
}

#[test]
fn a_panic_outside_any_item_ends_the_batch_instead_of_unwinding_into_the_caller() {
    let dir = TempDir::new("batch-panic");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(100),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let items: Vec<ExportItem> = (0..3)
        .map(|i| ExportItem {
            asset: asset(source.as_path()),
            expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
            companion: None,
            edits: EditParams::default(),
            stem: format!("n{i}"),
            metadata: None,
        })
        .collect();
    let cancelled = export_batch(&items, &settings, &AtomicBool::new(false), |i, _| {
        assert_ne!(i, 1, "the caller's own bug");
    });
    assert!(cancelled, "two items went undone");
}

#[test]
fn a_jpeg_cut_short_fails_its_export_by_name() {
    let dir = TempDir::new("batch-cut-short");
    let whole = dir.copy_fixture("IMG_4002.JPG", "whole.JPG");
    let bytes = fs::read(&whole).unwrap();
    let cut = dir.path().join("cut.JPG");
    fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(100),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let items: Vec<ExportItem> = [&cut, &whole]
        .map(|source| ExportItem {
            asset: asset(source.as_path()),
            expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
            companion: None,
            edits: EditParams::default(),
            stem: source.file_stem().unwrap().to_str().unwrap().to_string(),
            metadata: None,
        })
        .into();
    let mut outcomes = Vec::new();
    let cancelled = export_batch(&items, &settings, &AtomicBool::new(false), |_, r| {
        outcomes.push(r);
    });
    assert!(!cancelled);
    assert_eq!(
        outcomes[0],
        Err(format!(
            "{}: the file ends before its picture data does",
            cut.display()
        ))
    );
    assert!(outcomes[1].is_ok());
    assert_eq!(names(&dir.path().join("out")), ["whole.jpg"]);
}

#[test]
fn keeping_metadata_keeps_the_sources_position_and_stripping_drops_it() {
    let dir = TempDir::new("batch-gps");
    let source = dir.copy_fixture("IMG_4095.DNG", "IMG_4095.DNG");
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(100),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let item = |stem: &str, metadata| ExportItem {
        asset: asset(source.as_path()),
        expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem: stem.into(),
        metadata,
    };
    let items = [
        item("kept", Some(KeptMetadata::default())),
        item("strip", None),
    ];
    let mut written = Vec::new();
    export_batch(&items, &settings, &AtomicBool::new(false), |_, r| {
        written.push(r.unwrap());
    });
    let position = read_exif(&source).unwrap().gps;
    assert!(position.is_some());
    assert_eq!(read_exif(&written[0]).unwrap().gps, position);
    assert_eq!(read_exif(&written[1]).unwrap().gps, None);
}

#[test]
fn omitting_gps_removes_every_position_tag_but_keeps_the_rating_and_keywords() {
    use crema_io::{Altitude, Coordinate, Gps, GpsTime, Rgb16Image};

    let dir = TempDir::new("export-privacy");
    let source = dir.path().join("photo.jpg");
    let kept = KeptMetadata {
        gps: Some(Gps {
            latitude: Coordinate {
                hemisphere: 'N',
                angle: [(48, 1), (12, 1), (0, 1)],
            },
            longitude: Coordinate {
                hemisphere: 'E',
                angle: [(7, 1), (30, 1), (20, 1)],
            },
            altitude: Some(Altitude {
                below_sea_level: false,
                meters: (135, 1),
            }),
            time: Some(GpsTime {
                date: Some("2026:05:03".into()),
                time: [(10, 1), (15, 1), (0, 1)],
            }),
        }),
        rating: Rating::MAX,
        keywords: [KeywordPath::parse("Forest").unwrap()].into(),
        ..Default::default()
    };
    let jpeg = ExportFormat::Jpeg(JpegQuality::new(90).unwrap());
    let pixels = Rgb16Image::new(16, 16, vec![32000; 16 * 16 * 3]).unwrap();
    let tags = Tags {
        dpi: Dpi::default(),
        copyright: None,
        kept: Some(&kept),
    };
    let original = encode(&pixels, jpeg, &tags).unwrap();
    fs::write(&source, &original).unwrap();
    assert_eq!(
        read_exif(&source).unwrap().gps.as_deref(),
        kept.gps.as_ref()
    );

    let item = ExportItem {
        asset: asset(&source),
        expected: crema_io::FileStamp::read(&source).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem: "copy".into(),
        metadata: Some(kept),
    };
    for format in [jpeg, ExportFormat::Png, ExportFormat::Tiff16] {
        for metadata in [MetadataPolicy::WithoutGps, MetadataPolicy::Strip] {
            let settings = ExportSettings {
                format,
                metadata,
                long_edge: None,
                border: None,
                dpi: Dpi::default(),
                copyright: Some(Copyright::new("Photographer").unwrap()),
                folder: dir.path().join("out"),
            };
            let mut written = None;
            export_batch(
                std::slice::from_ref(&item),
                &settings,
                &AtomicBool::new(false),
                |_, result| {
                    written = Some(result.unwrap());
                },
            );
            let path = written.unwrap();
            let tags = std::process::Command::new("exiftool")
                .args([
                    "-s3",
                    "-a",
                    "-GPS:all",
                    "-XMP:GPS*",
                    "-XMP-xmp:Rating",
                    "-XMP-dc:Subject",
                    "-EXIF:Copyright",
                ])
                .arg(&path)
                .output()
                .unwrap();
            assert!(tags.status.success(), "{:?}", tags.stderr);
            let expected = if metadata == MetadataPolicy::Strip {
                "Photographer\n"
            } else {
                "5\nForest\nPhotographer\n"
            };
            assert_eq!(
                String::from_utf8(tags.stdout).unwrap(),
                expected,
                "{path:?}"
            );
            assert_eq!(read_exif(&path).unwrap().gps, None);
        }
    }
    assert_eq!(fs::read(source).unwrap(), original);
}

#[test]
fn a_cancel_after_the_last_write_is_not_a_cancelled_batch() {
    let dir = TempDir::new("batch-cancel-last");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(100),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let items: Vec<ExportItem> = (0..2)
        .map(|i| ExportItem {
            asset: asset(source.as_path()),
            expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
            companion: None,
            edits: EditParams::default(),
            stem: format!("n{i}"),
            metadata: None,
        })
        .collect();
    let cancel = AtomicBool::new(false);
    let mut done = Vec::new();
    let cancelled = export_batch(&items, &settings, &cancel, |i, r| {
        assert!(r.is_ok());
        done.push(i);
        if i == 1 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(done, [0, 1]);
    assert!(!cancelled, "every item was written");
}

#[test]
fn a_folder_that_cannot_be_made_is_reported_against_the_folder() {
    let dir = TempDir::new("batch-folder");
    let source = dir.copy_fixture("IMG_4002.JPG", "photos/IMG_4002.JPG");
    let blocker = dir.write("file", b"not a folder");
    let folder = blocker.join("exports");
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Png,
        long_edge: NonZeroU32::new(50),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: folder.clone(),
    };
    let items = [ExportItem {
        asset: asset(source.as_path()),
        expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem: "x".into(),
        metadata: None,
    }];
    let mut results = Vec::new();
    export_batch(&items, &settings, &AtomicBool::new(false), |_, r| {
        results.push(r)
    });
    let error = results[0].as_ref().unwrap_err();
    assert!(
        error.starts_with(&format!("{}: ", folder.display())),
        "{error}"
    );
    assert!(!error.contains("IMG_4002"), "{error}");
}

/// A tiny JPEG at `path`, which renders and encodes in a fraction of the time a full-size
/// photo takes.
fn tiny_jpeg(path: &std::path::Path) -> PathBuf {
    image::RgbImage::from_pixel(32, 24, image::Rgb([90, 120, 150]))
        .save(path)
        .unwrap();
    path.to_path_buf()
}

#[test]
fn a_batch_refuses_a_path_as_a_name_and_numbers_shortened_names_in_order() {
    let dir = TempDir::new("batch-names");
    let path = tiny_jpeg(&dir.path().join("tiny.jpg"));
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Png,
        long_edge: None,
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let item = |stem: String| ExportItem {
        asset: asset(&path),
        expected: crema_io::FileStamp::read(&path).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem,
        metadata: None,
    };
    let prefix = "é".repeat(125);
    let outside = dir.path().join("outside");
    let batch = [
        item(format!("{prefix}秋1")),
        item(outside.to_str().unwrap().to_owned()),
        item(format!("{prefix}秋2")),
    ];
    let mut done = Vec::new();
    assert!(!export_batch(
        &batch,
        &settings,
        &AtomicBool::new(false),
        |_, result| done.push(result)
    ));
    assert_eq!(done.len(), 3);
    assert_eq!(done[0], Ok(settings.folder.join(format!("{prefix}.png"))));
    assert!(done[1].is_err());
    assert!(!outside.with_extension("png").exists());
    assert_eq!(
        done[2],
        Ok(settings.folder.join(format!("{}-1.png", "é".repeat(124))))
    );
    assert_eq!(names(&settings.folder).len(), 2);
    assert_eq!(
        fs::read(done[0].as_ref().unwrap()).unwrap(),
        fs::read(done[2].as_ref().unwrap()).unwrap()
    );
}

#[test]
fn cancelling_a_long_batch_with_repeated_names_leaves_only_published_files() {
    let dir = TempDir::new("batch-window");
    let path = tiny_jpeg(&dir.path().join("tiny.jpg"));
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(90).unwrap()),
        long_edge: None,
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let item = ExportItem {
        asset: asset(&path),
        expected: crema_io::FileStamp::read(&path).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem: "shared".into(),
        metadata: None,
    };
    let cancel = AtomicBool::new(false);
    let mut paths = Vec::new();
    let taken = settings.folder.join("shared-1.jpg");
    let stopped = export_batch(&vec![item; 128], &settings, &cancel, |index, result| {
        paths.push(result.unwrap());
        if index == 0 {
            fs::write(&taken, b"another export").unwrap();
        }
        if index == 63 {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert!(stopped);
    assert_eq!(paths.len(), 64);
    assert_eq!(paths[0], settings.folder.join("shared.jpg"));
    assert_eq!(paths[63], settings.folder.join("shared-64.jpg"));
    assert_eq!(fs::read(taken).unwrap(), b"another export");
    assert_eq!(names(&settings.folder).len(), 65);
}

/// A tiny item starts encoding after a big one and finishes first, yet names go in item
/// order: the big one keeps the name both want, and `done` hears of it first.
#[test]
fn a_batch_places_files_in_item_order_whichever_encodes_first() {
    let dir = TempDir::new("batch-order");
    let big = dir.copy_fixture("IMG_4002.JPG", "photos/big.JPG");
    let tiny = tiny_jpeg(&dir.path().join("photos/tiny.jpg"));
    let out = dir.path().join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("kept.jpg"), b"someone else's").unwrap();
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(90).unwrap()),
        long_edge: None,
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: out.clone(),
    };
    let item = |source: &PathBuf, stem: &str| ExportItem {
        asset: asset(source.as_path()),
        expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem: stem.into(),
        metadata: None,
    };
    let items = [
        item(&big, "same"),
        item(&tiny, "same"),
        item(&tiny, "same"),
        item(&tiny, "kept"),
        item(&tiny, "same"),
    ];
    let mut done = Vec::new();
    assert!(!export_batch(
        &items,
        &settings,
        &AtomicBool::new(false),
        |i, r| done.push((i, r.unwrap()))
    ));
    assert_eq!(
        done,
        [
            (0, out.join("same.jpg")),
            (1, out.join("same-1.jpg")),
            (2, out.join("same-2.jpg")),
            (3, out.join("kept-1.jpg")),
            (4, out.join("same-3.jpg")),
        ]
    );
    assert_eq!(fs::read(out.join("kept.jpg")).unwrap(), b"someone else's");
    assert_eq!(
        names(&out),
        [
            "kept-1.jpg",
            "kept.jpg",
            "same-1.jpg",
            "same-2.jpg",
            "same-3.jpg",
            "same.jpg"
        ],
        "no temporary files"
    );
    let tags = Tags {
        dpi: settings.dpi,
        copyright: None,
        kept: None,
    };
    for (name, source) in [
        ("same.jpg", &big),
        ("same-1.jpg", &tiny),
        ("kept-1.jpg", &tiny),
        ("same-3.jpg", &tiny),
    ] {
        let developed = develop(source, &EditParams::default(), None, None).unwrap();
        assert!(
            fs::read(out.join(name)).unwrap()
                == encode(&developed, settings.format, &tags).unwrap(),
            "{name} holds its own item's bytes"
        );
    }
}

/// Every format reaches the file byte for byte as `encode` makes it, a TIFF's streamed
/// strips included.
#[test]
fn a_batch_writes_the_bytes_encode_makes_in_every_format() {
    let dir = TempDir::new("batch-formats");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let developed = develop(&source, &brighter(), NonZeroU32::new(900), None).unwrap();
    let copyright = Copyright::new("© Crema").unwrap();
    for (format, ext) in [
        (ExportFormat::Jpeg(JpegQuality::new(80).unwrap()), "jpg"),
        (ExportFormat::Png, "png"),
        (ExportFormat::Tiff16, "tif"),
    ] {
        let out = dir.path().join(ext);
        let settings = ExportSettings {
            metadata: MetadataPolicy::Keep,
            format,
            long_edge: NonZeroU32::new(900),
            border: None,
            dpi: Dpi::new(240).unwrap(),
            copyright: Some(copyright.clone()),
            folder: out.clone(),
        };
        let items: Vec<ExportItem> = (0..5)
            .map(|i| ExportItem {
                asset: asset(source.as_path()),
                expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
                companion: None,
                edits: brighter(),
                stem: format!("n{i}"),
                metadata: None,
            })
            .collect();
        let mut failed = Vec::new();
        export_batch(&items, &settings, &AtomicBool::new(false), |_, r| {
            failed.extend(r.err())
        });
        assert_eq!(failed, Vec::<String>::new());
        let tags = Tags {
            dpi: settings.dpi,
            copyright: Some(&copyright),
            kept: None,
        };
        let expected = encode(&developed, format, &tags).unwrap();
        assert_eq!(names(&out).len(), 5, "no temporary files");
        for i in 0..5 {
            assert!(
                fs::read(out.join(format!("n{i}.{ext}"))).unwrap() == expected,
                "n{i}.{ext}"
            );
        }
    }
}

/// An image the encoder refuses fails alone, against its own source, between items that
/// are written, and leaves no temporary file.
#[test]
fn an_encode_error_fails_only_its_item_and_leaves_nothing() {
    let dir = TempDir::new("batch-encode-error");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let out = dir.path().join("out");
    let keywords: BTreeSet<KeywordPath> = (0..1000)
        .map(|n| {
            KeywordPath::parse(&format!(
                "Places > Europe > France > Paris > Arrondissement {n}"
            ))
            .unwrap()
        })
        .collect();
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(200),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: out.clone(),
    };
    let item = |stem: &str, metadata: Option<KeptMetadata>| ExportItem {
        asset: asset(source.as_path()),
        expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem: stem.into(),
        metadata,
    };
    let items = [
        item("a", None),
        item(
            "b",
            Some(KeptMetadata {
                keywords,
                ..KeptMetadata::default()
            }),
        ),
        item("c", None),
    ];
    let mut results = Vec::new();
    assert!(!export_batch(
        &items,
        &settings,
        &AtomicBool::new(false),
        |i, r| results.push((i, r))
    ));
    assert_eq!(results.len(), 3);
    assert_eq!(results[0], (0, Ok(out.join("a.jpg"))));
    assert_eq!(results[2], (2, Ok(out.join("c.jpg"))));
    let (index, error) = (&results[1].0, results[1].1.as_ref().unwrap_err());
    assert_eq!(*index, 1);
    assert!(
        error.contains("IMG_4002.JPG") && error.contains("TIFF or PNG"),
        "{error}"
    );
    assert_eq!(names(&out), ["a.jpg", "c.jpg"]);
}

/// While publication is paused, wait for the encoders to finish identical copies.
/// Other tests in this binary can hold the decode budget for several seconds.
fn staged_copies(published: &std::path::Path, count: usize) -> Option<Vec<PathBuf>> {
    let bytes = fs::read(published).unwrap();
    let dir = published.parent().unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        let files: Vec<_> = names(dir)
            .into_iter()
            .filter(|name| name.starts_with(".crema-export."))
            .map(|name| dir.join(name))
            .collect();
        if files.len() == count && files.iter().all(|path| fs::read(path).unwrap() == bytes) {
            return Some(files);
        }
        thread::sleep(Duration::from_millis(10));
    }
    None
}

#[test]
fn cancelling_leaves_no_temporary_file() {
    let dir = TempDir::new("batch-cancel-temps");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let out = dir.path().join("out");
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Tiff16,
        long_edge: NonZeroU32::new(400),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: out.clone(),
    };
    let items: Vec<ExportItem> = (0..12)
        .map(|i| ExportItem {
            asset: asset(source.as_path()),
            expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
            companion: None,
            edits: EditParams::default(),
            stem: format!("n{i}"),
            metadata: None,
        })
        .collect();
    let cancel = AtomicBool::new(false);
    let mut done = Vec::new();
    let stopped = export_batch(&items, &settings, &cancel, |i, result| {
        let path = result.unwrap();
        done.push(i);
        // The current item holds one of the four slots until this callback returns.
        if i == 1 && staged_copies(&path, 3).is_some() {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    // The batch catches callback panics. Check that the test itself requested cancellation.
    assert!(
        cancel.load(Ordering::Relaxed),
        "three later exports were never staged"
    );
    assert!(stopped);
    assert_eq!(done, [0, 1]);
    assert_eq!(names(&out), ["n0.tif", "n1.tif"]);
}

#[test]
fn a_batch_cancelled_before_it_starts_writes_nothing() {
    let dir = TempDir::new("batch-cancel-first");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(200),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let items: Vec<ExportItem> = (0..2)
        .map(|i| ExportItem {
            asset: asset(source.as_path()),
            expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
            companion: None,
            edits: EditParams::default(),
            stem: format!("n{i}"),
            metadata: None,
        })
        .collect();
    let mut done = Vec::new();
    assert!(export_batch(
        &items,
        &settings,
        &AtomicBool::new(true),
        |i, _| { done.push(i) }
    ));
    assert!(done.is_empty());
    assert!(!dir.path().join("out").exists());
}

#[test]
fn kept_metadata_border_resolution_and_copyright_reach_the_file() {
    let dir = TempDir::new("batch-meta");
    let source = dir.copy_fixture("P8050110.JPG", "P8050110.JPG");
    let summary = read_exif(&source).unwrap();
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(300),
        border: Some(Border {
            width: BorderWidth::new(20).unwrap(),
            color: Srgb8::GRAY,
        }),
        dpi: Dpi::new(240).unwrap(),
        copyright: Some(Copyright::new("© Crema").unwrap()),
        folder: dir.path().join("out"),
    };
    let items = [ExportItem {
        asset: asset(source.as_path()),
        expected: crema_io::FileStamp::read(source.as_path()).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem: "kept".into(),
        metadata: Some(KeptMetadata {
            camera: summary.camera.clone(),
            exposure: summary.exposure.clone(),
            captured: summary.captured,
            rating: Rating::new(5).unwrap(),
            ..KeptMetadata::default()
        }),
    }];
    let mut written = None;
    export_batch(&items, &settings, &AtomicBool::new(false), |_, r| {
        written = Some(r.unwrap())
    });
    let written = written.unwrap();
    let exported = read_exif(&written).unwrap();
    assert_eq!(exported.camera, summary.camera);
    assert_eq!(exported.captured, summary.captured);
    assert!(
        exported.dimensions.is_some_and(|(w, h)| w.max(h) == 312),
        "a 300 pixel long edge and a 2% border on each side: {:?}",
        exported.dimensions
    );
    let tags = std::process::Command::new("exiftool")
        .args(["-s3", "-f", "-n", "-JFIF:XResolution", "-EXIF:XResolution"])
        .args(["-EXIF:Copyright", "-XMP-dc:Rights", "-XMP-xmp:Rating"])
        .arg(&written)
        .output()
        .expect("exiftool must be installed for the interoperability tests");
    assert_eq!(
        String::from_utf8(tags.stdout).unwrap(),
        "240\n240\n(C) Crema\n© Crema\n5\n"
    );
}

#[test]
fn export_leaves_unrelated_temporary_files_alone() {
    let dir = TempDir::new("export-ownership");
    let file = dir.write(".crema-export.notes.tmp", b"notes");
    fs::File::open(&file)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    write_new(
        dir.path(),
        "out",
        "jpg",
        &common::shoot::jpeg(&common::shoot::scene(4), None),
    )
    .unwrap();
    assert_eq!(fs::read(file).unwrap(), b"notes");
}

#[test]
fn cleanup_leaves_locked_exports_links_and_malformed_names_untouched() {
    let dir = TempDir::new("export-locked");
    let old = std::time::SystemTime::now() - Duration::from_secs(3600);
    for name in [
        "1",
        "1.",
        ".1",
        "1.1.1",
        "0.777",
        "+1.3",
        "01.1",
        "1.-2",
        "4294967296.1",
        "1.18446744073709551616",
    ] {
        let file = dir.write(&format!(".crema-export.{name}.tmp"), b"keep");
        fs::File::open(&file).unwrap().set_modified(old).unwrap();
    }
    let busy = dir.write(".crema-export.99999.7.tmp", b"busy");
    let lock = fs::File::open(&busy).unwrap();
    lock.lock().unwrap();
    lock.set_modified(old).unwrap();
    let link = dir.path().join(".crema-export.99999.8.tmp");
    std::os::unix::fs::symlink(&busy, &link).unwrap();
    let folder = dir.path().join(".crema-export.99999.9.tmp");
    fs::create_dir(&folder).unwrap();
    let other = dir.write("holiday.jpg", b"other photo");
    fs::File::open(&other).unwrap().set_modified(old).unwrap();
    fs::hard_link(&other, dir.path().join(".crema-export.99999.10.tmp")).unwrap();
    let before = names(dir.path());
    crema_io::ExportTemp::cleanup(dir.path());
    assert_eq!(names(dir.path()), before);
    assert_eq!(fs::read(link).unwrap(), b"busy");
    drop(lock);
}

#[test]
fn a_wide_frame_is_refused_by_name_before_allocating_its_border() {
    let dir = TempDir::new("export-oversized");
    let file = dir.path().join("panorama.png");
    image::RgbImage::new(50_000, 1).save(&file).unwrap();
    let border = Border {
        width: BorderWidth::MAX,
        color: Srgb8::WHITE,
    };
    let reason = develop(&file, &EditParams::default(), None, Some(border))
        .unwrap_err()
        .to_string();
    assert!(
        reason.contains("panorama.png") && reason.contains("too large"),
        "{reason}"
    );
}

#[test]
fn keeping_metadata_refuses_a_replaced_companion_before_reading_its_packet() {
    let dir = TempDir::new("export-companion");
    let raw = dir.write("pair.orf", b"raw");
    let jpeg = dir.write(
        "pair.jpg",
        &common::shoot::jpeg(&common::shoot::scene(1), None),
    );
    let pair = crema_core::group_into_assets([raw.clone(), jpeg.clone()])
        .pop()
        .unwrap();
    let item = ExportItem {
        asset: pair,
        expected: crema_io::FileStamp::read(&raw).unwrap(),
        companion: Some(crema_io::FileStamp::read(&jpeg).unwrap()),
        edits: EditParams::default(),
        stem: "pair".into(),
        metadata: Some(KeptMetadata::default()),
    };
    fs::write(&jpeg, b"replacement").unwrap();
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Png,
        long_edge: None,
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let mut failures = Vec::new();
    assert!(!export_batch(
        &[item],
        &settings,
        &AtomicBool::new(false),
        |_, result| failures.push(result.unwrap_err())
    ));
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("pair.jpg"), "{failures:?}");
    assert!(!settings.folder.exists());
}

#[test]
fn a_replacement_with_the_same_size_and_time_is_not_exported() {
    let dir = TempDir::new("export-replaced");
    let path = tiny_jpeg(&dir.path().join("source.jpg"));
    let expected = crema_io::FileStamp::read(&path).unwrap();
    let item = ExportItem {
        asset: asset(&path),
        expected,
        companion: None,
        edits: EditParams::default(),
        stem: "photo".into(),
        metadata: None,
    };
    let next = tiny_jpeg(&dir.path().join("next.jpg"));
    fs::File::open(&next)
        .unwrap()
        .set_modified(expected.modified)
        .unwrap();
    fs::rename(next, &path).unwrap();
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Png,
        long_edge: None,
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let mut failures = Vec::new();
    assert!(!export_batch(
        &[item],
        &settings,
        &AtomicBool::new(false),
        |_, result| {
            failures.push(result.unwrap_err());
        }
    ));
    assert_eq!(failures.len(), 1);
    assert!(failures[0].contains("source.jpg"), "{failures:?}");
    assert!(!settings.folder.exists());
}

#[test]
fn an_export_changed_in_place_is_not_published() {
    let dir = TempDir::new("batch-window");
    let path = tiny_jpeg(&dir.path().join("tiny.jpg"));
    let settings = ExportSettings {
        metadata: MetadataPolicy::Keep,
        format: ExportFormat::Jpeg(JpegQuality::new(90).unwrap()),
        long_edge: None,
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let item = ExportItem {
        asset: asset(&path),
        expected: crema_io::FileStamp::read(&path).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem: "shared".into(),
        metadata: None,
    };
    let cancel = AtomicBool::new(false);
    let mut changed = false;
    let mut second = None;
    let stopped = export_batch(
        &[item.clone(), item],
        &settings,
        &cancel,
        |index, result| {
            if index == 1 {
                second = Some(result);
                return;
            }
            if let Some(files) = staged_copies(&result.unwrap(), 1) {
                let temp = &files[0];
                let length = fs::metadata(temp).unwrap().len() as usize;
                fs::write(temp, vec![b'Z'; length]).unwrap();
                changed = true;
            }
        },
    );
    assert!(!stopped, "both export outcomes must be reported");
    assert!(changed, "the second encoder must finish before publication");
    let error = second.unwrap().unwrap_err();
    assert!(error.contains("temporary export changed"), "{error}");
    assert_eq!(names(&settings.folder), ["shared.jpg"]);
    assert!(image::open(settings.folder.join("shared.jpg")).is_ok());
}

#[test]
fn replacing_an_export_folder_cannot_redirect_the_rest_of_the_batch() {
    use std::os::unix::fs::symlink;

    for link in [false, true] {
        let dir = TempDir::new("batch-destination");
        let source = tiny_jpeg(&dir.path().join("tiny.jpg"));
        let original = fs::read(&source).unwrap();
        let out = dir.path().join("out");
        let first = dir.path().join("first");
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("existing.png"), b"untouched").unwrap();
        if link {
            fs::create_dir(&first).unwrap();
            symlink(&first, &out).unwrap();
        }
        let settings = ExportSettings {
            metadata: MetadataPolicy::Strip,
            format: ExportFormat::Png,
            long_edge: None,
            border: None,
            dpi: Dpi::default(),
            copyright: None,
            folder: out.clone(),
        };
        let item = ExportItem {
            asset: asset(&source),
            expected: crema_io::FileStamp::read(&source).unwrap(),
            companion: None,
            edits: EditParams::default(),
            stem: "photo".into(),
            metadata: None,
        };
        let mut results = Vec::new();
        assert!(!export_batch(
            &vec![item; 16],
            &settings,
            &AtomicBool::new(false),
            |i, result| {
                if i == 0 {
                    assert_eq!(result, Ok(out.join("photo.png")));
                    if link {
                        fs::remove_file(&out).unwrap();
                    } else {
                        fs::rename(&out, &first).unwrap();
                    }
                    symlink(&other, &out).unwrap();
                }
                results.push(result);
            }
        ));
        assert_eq!(names(&other), ["existing.png"]);
        assert_eq!(fs::read(other.join("existing.png")).unwrap(), b"untouched");
        assert_eq!(fs::read(&source).unwrap(), original);
        assert_eq!(results.len(), 16);
        for result in &results[1..] {
            let reason = result.as_ref().unwrap_err();
            assert!(reason.contains("destination folder changed"), "{reason}");
        }
        if link || cfg!(target_os = "linux") && std::path::Path::new("/proc/self/fd").is_dir() {
            assert_eq!(names(&first), ["photo.png"]);
        }
    }
}

#[test]
fn a_blocked_destination_is_reported_before_decoding_the_photos() {
    let dir = TempDir::new("batch-preflight");
    let source = dir.write("bad.jpg", b"not a jpeg");
    let out = dir.write("not-a-directory", b"untouched");
    let settings = ExportSettings {
        metadata: MetadataPolicy::Strip,
        format: ExportFormat::Png,
        long_edge: None,
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: out.clone(),
    };
    let item = ExportItem {
        asset: asset(&source),
        expected: crema_io::FileStamp::read(&source).unwrap(),
        companion: None,
        edits: EditParams::default(),
        stem: "photo".into(),
        metadata: None,
    };
    let cancel = AtomicBool::new(false);
    let mut results = Vec::new();
    assert!(export_batch(
        &[item.clone(), item],
        &settings,
        &cancel,
        |i, result| {
            assert_eq!(i, 0);
            results.push(result);
            cancel.store(true, Ordering::Relaxed);
        }
    ));
    let error = results[0].as_ref().unwrap_err();
    assert!(
        error.starts_with(&format!("{}: ", out.display())),
        "{error}"
    );
    assert_eq!(fs::read(out).unwrap(), b"untouched");
}

#[test]
fn keeping_metadata_reports_sidecars_that_became_unreadable_and_continues_the_batch() {
    use crema_io::xmp;

    let dir = TempDir::new("changed-metadata");
    let original = common::shoot::jpeg(&common::shoot::scene(1), None);
    let make = |stem: &str| {
        let source = dir.write(&format!("{stem}.jpg"), &original);
        let asset = asset(&source);
        assert!(xmp::read(&asset).unwrap().edits_lock().is_none());
        ExportItem {
            asset,
            expected: crema_io::FileStamp::read(&source).unwrap(),
            companion: None,
            edits: EditParams::default(),
            stem: stem.into(),
            metadata: Some(KeptMetadata::default()),
        }
    };
    let changed: [(&str, &[u8], &str); 5] = [
        ("bad-encoding", b"\xff\xfe", "UTF-8"),
        ("truncated", br#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><r:Description xmlns:d="http://purl.org/dc/elements/1.1/" d:title="Partial title">"#, "malformed XMP"),
        ("newer", br#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><r:Description xmlns:c="https://crema.photo/ns/1.0/" c:Version="999"/></r:RDF>"#, "newer Crema"),
        ("damaged", br#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><r:Description xmlns:c="https://crema.photo/ns/1.0/" c:Edits="bad toml"/></r:RDF>"#, "crema:Edits"),
        ("invalid", b"not a packet", "rdf:Description"),
    ];
    let mut items = Vec::new();
    for (name, bytes, _) in changed {
        let item = make(name);
        fs::write(item.asset.sidecar_path(), bytes).unwrap();
        items.push(item);
    }
    items.push(make("healthy"));
    for metadata in [
        MetadataPolicy::Keep,
        MetadataPolicy::WithoutGps,
        MetadataPolicy::Strip,
    ] {
        let settings = ExportSettings {
            metadata,
            format: ExportFormat::Png,
            long_edge: NonZeroU32::new(48),
            border: None,
            dpi: Dpi::default(),
            copyright: None,
            folder: dir.path().join(format!("{metadata:?}")),
        };
        let mut results = Vec::new();
        assert!(!export_batch(
            &items,
            &settings,
            &AtomicBool::new(false),
            |i, result| {
                assert_eq!(results.len(), i);
                results.push(result);
            }
        ));
        assert_eq!(results.len(), items.len());
        let mut expected = Vec::new();
        for (i, item) in items.iter().enumerate() {
            assert_eq!(fs::read(item.source()).unwrap(), original);
            if let Some(&(_, bytes, reason)) = changed.get(i) {
                assert_eq!(fs::read(item.asset.sidecar_path()).unwrap(), bytes);
                if metadata != MetadataPolicy::Strip {
                    let error = results[i].as_ref().unwrap_err();
                    assert!(error.contains(&format!("{}.jpg", item.stem)), "{error}");
                    assert!(error.contains(reason), "{error}");
                    continue;
                }
            }
            let name = format!("{}.png", item.stem);
            assert_eq!(results[i].as_ref().unwrap(), &settings.folder.join(&name));
            expected.push(name);
        }
        expected.sort();
        assert_eq!(names(&settings.folder), expected);
    }
}
