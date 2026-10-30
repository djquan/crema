mod common;

use std::fs;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use common::TempDir;
use crema_core::{EditParams, Rating};
use crema_io::{Copyright, Dpi, ExportFormat, JpegQuality, KeptMetadata, read_exif};
use crema_library::{
    Border, BorderWidth, ExportItem, ExportSettings, Srgb8, add_border, develop, export_batch,
    write_new,
};

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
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
    assert_eq!(framed, add_border(bare, border));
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
    let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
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
        std::thread::spawn(move || {
            let mut sizes = std::collections::BTreeSet::new();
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
        format: ExportFormat::Png,
        long_edge: NonZeroU32::new(400),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: out.clone(),
    };
    let item = |stem: &str, edits: EditParams, source: PathBuf| ExportItem {
        source,
        edits,
        stem: stem.into(),
        metadata: None,
    };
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
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(200),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let items: Vec<ExportItem> = (0..3)
        .map(|i| ExportItem {
            source: source.clone(),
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
fn a_cancel_after_the_last_write_is_not_a_cancelled_batch() {
    let dir = TempDir::new("batch-cancel-last");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let settings = ExportSettings {
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(100),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let items: Vec<ExportItem> = (0..2)
        .map(|i| ExportItem {
            source: source.clone(),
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
        format: ExportFormat::Png,
        long_edge: NonZeroU32::new(50),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: folder.clone(),
    };
    let items = [ExportItem {
        source: source.clone(),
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

#[test]
fn a_batch_cancelled_before_it_starts_writes_nothing() {
    let dir = TempDir::new("batch-cancel-first");
    let source = dir.copy_fixture("IMG_4002.JPG", "IMG_4002.JPG");
    let settings = ExportSettings {
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(200),
        border: None,
        dpi: Dpi::default(),
        copyright: None,
        folder: dir.path().join("out"),
    };
    let items: Vec<ExportItem> = (0..2)
        .map(|i| ExportItem {
            source: source.clone(),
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
        source,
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
