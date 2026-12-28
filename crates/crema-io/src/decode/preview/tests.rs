use super::*;
use crate::decode::budget::DECODE_BUDGET;
use crate::{dng, fixture};
use crema_core::Format;

/// A gigabyte of DNG whose first bytes hold a preview of 32 by 24 pixels.
#[test]
fn a_huge_raws_preview_does_not_wait_for_room_for_the_whole_file() {
    use std::sync::mpsc;
    use std::time::Duration;

    let file = dng::with_preview(dng::Photometric::Bayer, 1);
    let dir = crate::testing::TempDir::new("huge-preview");
    let path = dir.path().join("huge-preview.dng");
    fs::write(&path, file).unwrap();
    let sparse = fs::OpenOptions::new().write(true).open(&path).unwrap();
    sparse.set_len(1 << 30).unwrap();

    let gate: &'static Gate = Box::leak(Box::new(Gate::new(DECODE_BUDGET)));
    let held = gate.admit(DECODE_BUDGET - (256 << 20));
    let (tx, rx) = mpsc::channel();
    let worker_path = path.clone();
    let worker =
        std::thread::spawn(move || tx.send(embedded_preview_with(gate, &worker_path, HEAD)));
    let preview = rx.recv_timeout(Duration::from_secs(20));
    drop(held);
    worker.join().unwrap().unwrap();
    let preview = preview.expect("no wait").unwrap().expect("a preview");
    assert_eq!(preview.image.dimensions(), (32, 24));
    assert_eq!(preview.image.get_pixel(5, 5).0, [128; 3]);
}

#[test]
fn an_arw_preview_comes_from_the_head_alone() {
    let arw = fixture("DSC00294.ARW");
    let whole = embedded_preview_with(&GATE, &arw, 0).unwrap().unwrap();
    let head = preview_from_head(&arw, HEAD).expect("found in the first 4 MB");
    assert_eq!(head, whole);
    assert_eq!(embedded_preview(&arw).unwrap(), Some(whole));
}

#[test]
fn a_head_too_short_falls_back_to_the_whole_file() {
    let arw = fixture("DSC00294.ARW");
    assert_eq!(
        preview_from_head(&arw, 64 << 10),
        None,
        "the preview starts past 64 KB"
    );
    let whole = embedded_preview_with(&GATE, &arw, 0).unwrap().unwrap();
    for len in [64 << 10, 1 << 20] {
        assert_eq!(
            embedded_preview_with(&GATE, &arw, len).unwrap().as_ref(),
            Some(&whole),
            "{len}"
        );
    }
}

#[test]
fn a_rotated_raw_without_a_preview_still_reports_none() {
    let orf = fixture("P8020007.ORF");
    assert_eq!(embedded_preview(&orf).unwrap(), None);
}

/// Compare the pixels and orientation of each preview found in the file prefix.
#[test]
#[ignore = "needs CREMA_LIBRARY with an embedded RAW preview in the first 4 MiB"]
fn head_previews_match_whole_file_previews_across_a_library() {
    let dir = std::env::var_os("CREMA_LIBRARY").expect("set CREMA_LIBRARY");
    let mut checked = 0;
    let mut from_head = 0;
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if !classify(&path).is_ok_and(Format::is_raw) {
            continue;
        }
        let head = {
            let _permit = GATE.admit(PREVIEW_BYTES);
            contain(&path, || Ok(preview_from_head(&path, HEAD))).unwrap()
        };
        if let Some(head) = head {
            from_head += 1;
            let whole = embedded_preview_with(&GATE, &path, 0)
                .unwrap()
                .unwrap_or_else(|| panic!("{} has no full-file preview", path.display()));
            assert_eq!(head.orientation, whole.orientation, "{}", path.display());
            assert!(head.image == whole.image, "{}", path.display());
        }
        checked += 1;
    }
    assert!(from_head > 0, "no previews to compare in {checked} RAWs");
    println!("{checked} RAWs, {from_head} previews found in the first {HEAD} bytes");
}
