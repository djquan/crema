//! What lies under a photo's or a sidecar's name need not be a file at all, or one of a sane
//! size. A thread that opens a FIFO as a file waits for good, so each answer has a deadline.

mod common;

use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use common::TempDir;
use crema_core::{Asset, File, Rating, SidecarName};
use crema_io::xmp::{self, SidecarChange, XmpError};
use crema_io::{
    decode, embedded_preview, embedded_xmp, encoded_preview, open_regular, raw_cut_short,
    read_exif, read_regular, read_shot_info,
};

fn in_time<T: Send + 'static>(what: &str, answer: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(answer()));
    rx.recv_timeout(Duration::from_secs(20))
        .unwrap_or_else(|e| panic!("{what}: {e}"))
}

fn fifo(path: &Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
}

#[test]
fn a_regular_file_can_be_read_with_the_largest_byte_limit() {
    let dir = TempDir::new("large-limit");
    let path = dir.path().join("input");
    fs::write(&path, b"abcd").unwrap();
    assert_eq!(read_regular(&path, u64::MAX).unwrap(), b"abcd");
    assert_eq!(read_regular(&path, 4).unwrap(), b"abcd");
    assert_eq!(
        read_regular(&path, 3).unwrap_err().kind(),
        ErrorKind::FileTooLarge
    );
}

#[test]
fn saving_settings_never_replaces_a_pipe_even_when_a_reader_is_waiting() {
    use std::os::unix::fs::FileTypeExt;
    let dir = TempDir::new("settings-pipe");
    let path = dir.path().join("config.toml");
    fifo(&path);
    let _reader = fs::File::options()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    assert!(crema_io::write_atomically(&path, b"settings").is_err());
    assert!(fs::metadata(path).unwrap().file_type().is_fifo());
}

fn asset(path: PathBuf) -> Asset {
    Asset::Single {
        file: File::new(path).unwrap(),
        sidecar: SidecarName::Stem,
    }
}

#[test]
fn a_fifo_or_an_endless_device_under_a_photos_name_is_refused_at_once() {
    let dir = TempDir::new("special");
    for extension in ["jpg", "png", "tif", "heic", "arw", "dng", "orf", "cr3"] {
        let pipe = dir.path().join(format!("pipe.{extension}"));
        fifo(&pipe);
        let endless = dir.path().join(format!("endless.{extension}"));
        symlink("/dev/zero", &endless).unwrap();
        for path in [pipe, endless] {
            let name = path.display().to_string();
            in_time(&name, move || {
                assert!(decode(&path).is_err());
                assert!(read_exif(&path).is_err());
                assert!(read_shot_info(&path).is_err());
                assert!(encoded_preview(&path, 64).is_err());
                assert!(!matches!(embedded_preview(&path), Ok(Some(_))));
                assert!(!matches!(embedded_xmp(&path), Ok(Some(_))));
                assert_eq!(raw_cut_short(&path), None);
            });
        }
    }
}

#[test]
fn a_fifo_or_an_endless_device_under_a_sidecars_name_refuses_reads_and_writes_at_once() {
    let dir = TempDir::new("special-sidecar");
    let piped = asset(dir.path().join("a.png"));
    fifo(&piped.sidecar_path());
    let endless = asset(dir.path().join("b.png"));
    symlink("/dev/zero", endless.sidecar_path()).unwrap();
    for asset in [piped, endless] {
        fs::write(asset.primary().path(), b"not decoded here").unwrap();
        let name = asset.sidecar_path().display().to_string();
        in_time(&name, move || {
            let change = SidecarChange {
                rating: Rating::new(3),
                ..SidecarChange::default()
            };
            for error in [
                xmp::read(&asset).unwrap_err(),
                xmp::write(&asset, &change).unwrap_err(),
            ] {
                assert!(matches!(error, XmpError::Io { .. }), "{error:?}");
                assert!(error.to_string().contains("not a regular file"), "{error}");
            }
        });
    }
}

#[test]
fn a_symlink_to_a_regular_file_opens_and_a_folder_does_not() {
    let dir = TempDir::new("links");
    let real = dir.path().join("real");
    fs::write(&real, b"abc").unwrap();
    let link = dir.path().join("link");
    symlink(&real, &link).unwrap();
    assert_eq!(read_regular(&link, 3).unwrap(), b"abc");
    let kind = |path: &Path| open_regular(path).unwrap_err().kind();
    assert_eq!(kind(dir.path()), ErrorKind::InvalidInput);
    assert_eq!(kind(&dir.path().join("missing")), ErrorKind::NotFound);
}

#[test]
fn a_file_one_byte_past_the_cap_is_refused_by_the_cap() {
    let dir = TempDir::new("cap");
    let path = dir.path().join("x");
    fs::write(&path, vec![7; 1 << 20]).unwrap();
    assert_eq!(read_regular(&path, 1 << 20).unwrap().len(), 1 << 20);
    let error = read_regular(&path, (1 << 20) - 1).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::FileTooLarge);
}

/// A sparse file of `len` bytes that begins with `head`.
fn sparse(path: &Path, head: &[u8], len: u64) {
    let mut file = fs::File::create(path).unwrap();
    file.write_all(head).unwrap();
    file.set_len(len).unwrap();
}

#[test]
fn a_sidecar_a_packet_and_a_jpeg_far_past_any_real_size_are_refused_by_name() {
    let dir = TempDir::new("huge");
    let photo = asset(dir.path().join("a.png"));
    fs::write(photo.primary().path(), b"not decoded here").unwrap();
    sparse(&photo.sidecar_path(), b"<x:xmpmeta/>", 3 << 30);
    let error = xmp::read(&photo).unwrap_err().to_string();
    assert!(error.contains("a.xmp: larger than the 64 MB"), "{error}");

    // One entry: tag 700, UNDEFINED, 1 GiB long.
    let mut tiff = b"II*\0\x08\0\0\0\x01\0\xBC\x02\x07\0".to_vec();
    tiff.extend((1u32 << 30).to_le_bytes());
    tiff.extend(26u32.to_le_bytes());
    tiff.extend([0; 4]);
    let path = dir.path().join("b.tif");
    sparse(&path, &tiff, 2 << 30);
    let error = embedded_xmp(&path).unwrap_err().to_string();
    assert!(error.contains("b.tif: larger than the 64 MB"), "{error}");

    let path = dir.path().join("c.jpg");
    sparse(&path, &[0xFF, 0xD8, 0xFF, 0xE0], (1 << 30) + 1);
    let error = decode(&path).unwrap_err().to_string();
    assert!(error.contains("c.jpg: larger than the 1024 MB"), "{error}");
}
