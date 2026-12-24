mod common;

use std::fs;
use std::panic;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{TempDir, crashing_arw};
use crema_io::{DecodeError, decode, silence_contained_panics};

/// The panic hook is the process's, so this file holds one test.
#[test]
fn only_panics_nobody_contains_reach_the_hook() {
    let dir = TempDir::new("crashing-panics");
    let path = dir.path().join("crashing.ARW");
    fs::write(&path, crashing_arw()).unwrap();

    let printed = Arc::new(AtomicUsize::new(0));
    let counter = printed.clone();
    panic::set_hook(Box::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    silence_contained_panics();
    silence_contained_panics();

    assert!(
        matches!(decode(&path), Err(DecodeError::Panicked { .. })),
        "the ARW panics in rawler's tasks"
    );
    assert_eq!(printed.load(Ordering::SeqCst), 0);

    panic::catch_unwind(|| panic!("a bug outside any decode")).unwrap_err();
    assert_eq!(printed.load(Ordering::SeqCst), 1);
}
