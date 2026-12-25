use std::fs;
use std::path::{Path, PathBuf};

use crema_core::Asset;

#[path = "../../../tests/temp_dir.rs"]
mod temp_dir;
pub use temp_dir::TempDir;

impl TempDir {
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
