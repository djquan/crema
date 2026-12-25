use std::fs::{self, DirBuilder, File};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A private directory for test copies. Hold it open so its inode cannot be reused.
pub struct TempDir(pub(crate) PathBuf, File);

impl TempDir {
    pub fn new(label: &str) -> Self {
        Self::new_in(&std::env::temp_dir(), label)
    }

    pub fn new_in(parent: &Path, label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let parent = fs::canonicalize(parent).unwrap();
        let package = env!("CARGO_PKG_NAME");
        let pid = std::process::id();
        assert!(!label.contains('/'));
        loop {
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("{package}-{label}-{pid}-{serial}"));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let dir = File::open(&path).unwrap();
                    return Self(path, dir);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{}: {e}", path.display()),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Ok(held) = self.1.metadata()
            && let Ok(named) = fs::symlink_metadata(self.path())
            && named.is_dir()
            && (held.dev(), held.ino()) == (named.dev(), named.ino())
        {
            let _ = fs::remove_dir_all(self.path());
        }
    }
}
