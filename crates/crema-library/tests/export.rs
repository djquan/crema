mod common;

use std::fs;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use common::TempDir;
use crema_core::{EditParams, Rating};
use crema_io::{ExportFormat, JpegQuality, KeptMetadata, read_exif};
use crema_library::{ExportItem, ExportSettings, develop, export_batch, write_new};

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
fn a_batch_renders_each_item_with_its_edits_and_lists_failures() {
    let dir = TempDir::new("batch");
    let source = dir.copy_fixture("IMG_4002.JPG", "photos/IMG_4002.JPG");
    let out = dir.path().join("exports");
    let settings = ExportSettings {
        format: ExportFormat::Png,
        long_edge: NonZeroU32::new(400),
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
    assert!(error.contains("missing.jpg"), "{error}");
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

    let expected = develop(&source, &brighter(), NonZeroU32::new(400)).unwrap();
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
fn kept_metadata_reaches_the_file() {
    let dir = TempDir::new("batch-meta");
    let source = dir.copy_fixture("P8050110.JPG", "P8050110.JPG");
    let summary = read_exif(&source).unwrap();
    let settings = ExportSettings {
        format: ExportFormat::Jpeg(JpegQuality::new(80).unwrap()),
        long_edge: NonZeroU32::new(300),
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
        }),
    }];
    let mut written = None;
    export_batch(&items, &settings, &AtomicBool::new(false), |_, r| {
        written = Some(r.unwrap())
    });
    let exported = read_exif(&written.unwrap()).unwrap();
    assert_eq!(exported.camera, summary.camera);
    assert_eq!(exported.captured, summary.captured);
    assert!(exported.dimensions.is_some_and(|(w, h)| w.max(h) == 300));
}
