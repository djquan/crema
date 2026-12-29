mod common;
use crema_io::{ExportFormat, JpegQuality};
use crema_library::{ExportItem, ExportSettings, export_batch};
use std::sync::atomic::AtomicBool;

// Run this binary under ulimit -n 64 to exercise descriptor pressure.
#[test]
fn a_busy_publisher_does_not_exhaust_file_handles() {
    let dir = common::TempDir::new("pending");
    let source = dir.path().join("p.jpg");
    image::RgbImage::new(12, 12).save(&source).unwrap();
    let settings = ExportSettings {
        metadata: crema_library::MetadataPolicy::Strip,
        format: ExportFormat::Jpeg(JpegQuality::new(85).unwrap()),
        folder: dir.path().join("out"),
        dpi: Default::default(),
        copyright: None,
        border: None,
        long_edge: None,
    };
    let items: Vec<_> = (0..128)
        .map(|i| ExportItem {
            asset: crema_core::group_into_assets([source.clone()])
                .pop()
                .unwrap(),
            expected: crema_io::FileStamp::read(&source).unwrap(),
            companion: None,
            edits: Default::default(),
            stem: format!("p{i}"),
            metadata: None,
        })
        .collect();
    let mut failed = Vec::new();
    let cancelled = export_batch(&items, &settings, &AtomicBool::new(false), |i, r| {
        if i == 0 {
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
        if let Err(reason) = r {
            failed.push(reason);
        }
    });
    assert!(!cancelled);
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(
        std::fs::read_dir(&settings.folder).unwrap().count(),
        items.len()
    );
}
