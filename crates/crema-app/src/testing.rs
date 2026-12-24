use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crema_core::Asset;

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
            "crema-app-{label}-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        TempDir(fs::canonicalize(path).unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Copies a `fixtures/raw/` file in, keeping its name.
    pub fn copy(&self, name: &str) -> PathBuf {
        let source = fixture(name);
        let dest = self.0.join(name);
        fs::copy(source, &dest).unwrap();
        dest
    }

    /// Copies every file of `fixtures/raw/`, sidecars included.
    pub fn copy_all(&self) -> Vec<PathBuf> {
        let mut names: Vec<String> = fs::read_dir(fixture(""))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| !name.starts_with('.'))
            .collect();
        names.sort();
        names.iter().map(|name| self.copy(name)).collect()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn fixture(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/raw")
        .join(name);
    assert!(
        path.exists(),
        "missing fixture {}: run scripts/fetch-fixtures.sh",
        path.display()
    );
    path
}

pub fn file_of(asset: &Asset) -> crema_io::FileStamp {
    crema_io::FileStamp::read(asset.primary().path()).unwrap()
}

/// The asset `path` belongs to, as the scanner groups it.
pub fn asset_at(path: &Path) -> Asset {
    crema_library::asset_of(path)
        .unwrap()
        .expect("a file Crema lists")
}

/// Iced only implements its unit renderer in debug builds.
pub fn renderer() -> iced::Renderer {
    use iced::advanced::renderer::Headless;
    iced::futures::executor::block_on(iced::Renderer::new(
        iced::Font::DEFAULT,
        iced::Pixels(16.0),
        Some("tiny-skia"),
    ))
    .expect("Iced's software renderer")
}
