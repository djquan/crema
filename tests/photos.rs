use std::path::{Path, PathBuf};

pub fn staged() -> Option<PathBuf> {
    std::env::var_os("CREMA_TEST_PHOTOS").map(PathBuf::from)
}

/// Use a staged public photo only when the test does not require a particular capture.
pub fn sample(name: &str) -> PathBuf {
    let Some(raw) = staged() else {
        return camera(name);
    };
    let path = raw.join(name);
    assert!(
        present(&path, name),
        "missing public test input {}",
        path.display()
    );
    path
}

/// Tests of camera metadata, file layout or reference pixels always need the original.
pub fn camera(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/raw")
        .join(name);
    assert!(
        present(&path, name),
        "missing fixture {}: run scripts/fetch-fixtures.sh",
        path.display()
    );
    path
}

fn present(path: &Path, name: &str) -> bool {
    if name.is_empty() {
        path.is_dir()
    } else {
        path.is_file()
    }
}
