#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// A file in `fixtures/raw/`, which `scripts/fetch-fixtures.sh` copies from the photo library.
pub fn raw_fixture(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/raw")
        .join(name);
    assert!(
        path.is_file(),
        "missing fixture {}: run scripts/fetch-fixtures.sh to copy it from the photo library",
        path.display()
    );
    path
}

/// A fresh, canonical directory under the system temp dir, removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> TempDir {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "crema-library-{label}-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        TempDir(fs::canonicalize(path).unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Copies a `fixtures/raw/` file to `rel` inside the directory, creating parents.
    pub fn copy_fixture(&self, name: &str, rel: &str) -> PathBuf {
        let dest = self.0.join(rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(raw_fixture(name), &dest).unwrap();
        dest
    }

    pub fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let dest = self.0.join(rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, bytes).unwrap();
        dest
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
