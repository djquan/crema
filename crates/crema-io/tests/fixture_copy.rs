mod common;

use common::{TempDir, repo_root};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;

#[test]
fn importing_test_photos_keeps_copies_private_and_never_writes_through_a_link() {
    let dir = TempDir::new("fixture copy");
    let source = dir.path().join("source");
    let scripts = dir.path().join("scripts");
    let raw = dir.path().join("fixtures/raw");
    for folder in [&source, &scripts, &raw] {
        fs::create_dir_all(folder).unwrap();
    }
    let script = scripts.join("fetch-fixtures.sh");
    fs::copy(repo_root().join("scripts/fetch-fixtures.sh"), &script).unwrap();
    let run = || {
        Command::new("sh")
            .arg(&script)
            .env("CREMA_LIBRARY", &source)
            .output()
            .unwrap()
    };
    let photo = source.join("IMG_4002.JPG");
    image::RgbImage::new(8, 8).save(&photo).unwrap();
    fs::set_permissions(&photo, fs::Permissions::from_mode(0o444)).unwrap();
    let original = fs::read(&photo).unwrap();
    let other = raw.join("unrelated");
    fs::write(&other, b"leave me alone").unwrap();
    fs::set_permissions(&other, fs::Permissions::from_mode(0o400)).unwrap();
    let copy = raw.join("IMG_4002.JPG");
    let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

    assert!(run().status.success());
    assert_eq!(fs::read(&copy).unwrap(), original);
    assert_eq!(mode(&copy), 0o600);
    assert_eq!(mode(&other), 0o400);
    fs::remove_file(&copy).unwrap();
    symlink(&other, &copy).unwrap();
    assert!(!run().status.success());
    assert!(copy.is_symlink());
    assert_eq!(fs::read(&other).unwrap(), b"leave me alone");
    assert_eq!(mode(&other), 0o400);
    assert_eq!(fs::read(&photo).unwrap(), original);
    assert_eq!(mode(&photo), 0o444);
}
