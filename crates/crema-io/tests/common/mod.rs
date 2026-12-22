#![allow(dead_code)]

pub mod dng;
pub mod icc;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A file in `fixtures/raw/`, which `scripts/fetch-fixtures.sh` copies from the photo library.
pub fn raw_fixture(name: &str) -> PathBuf {
    let path = repo_root().join("fixtures/raw").join(name);
    assert!(
        path.is_file(),
        "missing fixture {}: run scripts/fetch-fixtures.sh to copy it from the photo library",
        path.display()
    );
    path
}

/// The first 4 MiB of the fixture ARW, with its SubIFD's StripByteCounts set to 1 so the file
/// looks whole. rawler's tasks slice past the end of it.
pub fn crashing_arw() -> Vec<u8> {
    const STRIP_BYTE_COUNTS_VALUE: usize = 138_768;
    let mut bytes = fs::read(raw_fixture("DSC00294.ARW")).unwrap();
    bytes.truncate(4 << 20);
    bytes[STRIP_BYTE_COUNTS_VALUE..STRIP_BYTE_COUNTS_VALUE + 4]
        .copy_from_slice(&1u32.to_le_bytes());
    bytes
}

pub fn xmp_fixture(name: &str) -> String {
    let path = repo_root().join("fixtures/xmp").join(name);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A fresh directory under the system temp dir, removed on drop. Never inside the library.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> TempDir {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "crema-io-{label}-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Copies a `fixtures/raw/` file in, keeping its name.
    pub fn copy_raw_fixture(&self, name: &str) -> PathBuf {
        let dest = self.0.join(name);
        fs::copy(raw_fixture(name), &dest).unwrap();
        dest
    }

    pub fn entries(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
