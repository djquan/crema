mod common;

#[cfg(unix)]
#[test]
fn an_export_never_follows_an_existing_temporary_symlink() {
    use std::fs;
    use std::os::unix::fs::symlink;

    let dir = common::TempDir::new("exclusive-export-temp");
    let original = dir.write("original.JPG", b"irreplaceable photo");
    let collision = dir
        .path()
        .join(format!(".crema-export.{}.0.tmp", std::process::id()));
    symlink(&original, &collision).unwrap();
    let dest = crema_library::write_new(dir.path(), "render", "jpg", b"export").unwrap();
    assert_eq!(fs::read(&original).unwrap(), b"irreplaceable photo");
    assert!(fs::symlink_metadata(&collision).unwrap().is_symlink());
    assert!(!fs::symlink_metadata(&dest).unwrap().is_symlink());
    assert_eq!(fs::read(&dest).unwrap(), b"export");
}
