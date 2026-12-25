mod common;

use common::TempDir;
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn simultaneous_tests_keep_their_copies_private_and_separate() {
    let parent = TempDir::new("copies");
    let first = TempDir::new_in(parent.path(), "same");
    let photo = first.write("copy.jpg", b"one");
    let second = TempDir::new_in(parent.path(), "same");
    second.write("copy.jpg", b"two");
    assert_ne!(first.path(), second.path());
    assert_eq!(fs::read(&photo).unwrap(), b"one");
    assert_eq!(
        fs::metadata(first.path()).unwrap().permissions().mode() & 0o077,
        0
    );
    let old = first.path().to_owned();
    drop(first);
    assert!(!old.exists());
    assert_eq!(fs::read(second.path().join("copy.jpg")).unwrap(), b"two");
}

#[test]
fn cleanup_leaves_a_replacement_directory_alone() {
    let parent = TempDir::new("cleanup");
    let dir = TempDir::new_in(parent.path(), "copies");
    dir.write("copy.jpg", b"mine");
    let moved = parent.path().join("moved");
    fs::rename(dir.path(), &moved).unwrap();
    fs::create_dir(dir.path()).unwrap();
    let other = dir.write("photo.jpg", b"someone else's");
    drop(dir);
    assert_eq!(fs::read(other).unwrap(), b"someone else's");
    assert_eq!(fs::read(moved.join("copy.jpg")).unwrap(), b"mine");
}
