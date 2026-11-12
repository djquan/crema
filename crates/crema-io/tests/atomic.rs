mod common;

#[cfg(unix)]
#[test]
fn an_atomic_write_never_follows_an_existing_temporary_symlink() {
    use std::fs;
    use std::os::unix::fs::symlink;

    let dir = common::TempDir::new("exclusive-temp");
    let original = dir.path().join("original.ORF");
    fs::write(&original, b"irreplaceable photo").unwrap();
    let collision = dir
        .path()
        .join(format!(".config.toml.crema-{}-0.tmp", std::process::id()));
    symlink(&original, &collision).unwrap();
    let dest = dir.path().join("config.toml");
    crema_io::write_atomically(&dest, b"settings").unwrap();
    assert_eq!(fs::read(&original).unwrap(), b"irreplaceable photo");
    assert!(fs::symlink_metadata(&collision).unwrap().is_symlink());
    assert!(!fs::symlink_metadata(&dest).unwrap().is_symlink());
    assert_eq!(fs::read(&dest).unwrap(), b"settings");
}
