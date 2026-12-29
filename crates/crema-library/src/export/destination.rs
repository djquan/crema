//! Keep the first destination for the whole batch, including photos still being rendered.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crema_io::{ExportTemp, open_directory};

fn changed() -> io::Error {
    io::Error::other("the destination folder changed during export")
}

struct Directory {
    held: File,
    work: PathBuf,
}

impl Directory {
    fn open(path: &Path) -> io::Result<Self> {
        let held = open_directory(path)?;
        let real = fs::canonicalize(path)?;
        // A descriptor path lets Drop remove a staged file even after a rename.
        #[cfg(target_os = "linux")]
        let work = {
            use std::os::fd::AsRawFd;
            let fd = PathBuf::from(format!("/proc/self/fd/{}", held.as_raw_fd()));
            if fd.is_dir() { fd } else { real }
        };
        #[cfg(not(target_os = "linux"))]
        let work = real;
        let directory = Self { held, work };
        directory.check(path)?;
        directory.check(&directory.work)?;
        Ok(directory)
    }

    fn check(&self, path: &Path) -> io::Result<()> {
        let held = self.held.metadata()?;
        if fs::metadata(path)
            .is_ok_and(|named| (named.dev(), named.ino()) == (held.dev(), held.ino()))
        {
            Ok(())
        } else {
            Err(changed())
        }
    }
}

pub(super) struct Destination<'a> {
    path: &'a Path,
    anchor: Directory,
    existing: &'a Path,
    created: OnceLock<Result<Directory, String>>,
}

impl<'a> Destination<'a> {
    /// Remember the nearest existing directory. An unreadable photo must not create a folder.
    pub(super) fn new(path: &'a Path) -> io::Result<Self> {
        for existing in path.ancestors() {
            let dir = if existing.as_os_str().is_empty() {
                Path::new(".")
            } else {
                existing
            };
            match Directory::open(dir) {
                Ok(anchor) => {
                    if dir == path {
                        ExportTemp::cleanup(&anchor.work);
                    }
                    return Ok(Self {
                        path,
                        anchor,
                        existing: dir,
                        created: OnceLock::new(),
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::ErrorKind::NotFound.into())
    }

    pub(super) fn check(&self) -> io::Result<()> {
        match self.created.get() {
            Some(Ok(directory)) => directory.check(self.path),
            Some(Err(reason)) => Err(io::Error::other(reason.clone())),
            None => self.anchor.check(self.existing),
        }
    }

    fn create(&self) -> io::Result<Directory> {
        self.anchor.check(self.existing)?;
        // Do not follow a new link that appeared while the first photo was rendering.
        let missing: Vec<_> = self
            .path
            .ancestors()
            .take_while(|dir| *dir != self.existing && !dir.as_os_str().is_empty())
            .collect();
        for path in missing.iter().rev() {
            match fs::create_dir(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    if !fs::symlink_metadata(path)?.is_dir() {
                        return Err(changed());
                    }
                }
                Err(e) => return Err(e),
            }
        }
        let directory = Directory::open(self.path)?;
        self.anchor.check(self.existing)?;
        for path in missing {
            if !fs::symlink_metadata(path)?.is_dir() {
                return Err(changed());
            }
        }
        Ok(directory)
    }

    pub(super) fn work_path(&self) -> io::Result<&Path> {
        let directory = if self.existing == self.path {
            &self.anchor
        } else {
            self.created
                .get_or_init(|| self.create().map_err(|e| e.to_string()))
                .as_ref()
                .map_err(|reason| io::Error::other(reason.clone()))?
        };
        directory.check(self.path)?;
        directory.check(&directory.work)?;
        Ok(&directory.work)
    }

    pub(super) fn stage(&self) -> io::Result<ExportTemp> {
        let temp = ExportTemp::new(self.work_path()?)?;
        self.check()?;
        Ok(temp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_link_created_during_render_cannot_choose_a_different_export_folder() {
        let dir = TempDir::new("missing-export");
        let path = dir.path().join("chosen/prints");
        let batch = Destination::new(&path).unwrap();
        let other = dir.path().join("other");
        fs::create_dir(&other).unwrap();
        symlink(&other, dir.path().join("chosen")).unwrap();
        assert!(batch.stage().is_err());
        assert!(batch.stage().is_err());
        assert_eq!(fs::read_dir(other).unwrap().count(), 0);
    }

    #[test]
    fn moving_the_parent_before_the_first_render_leaves_the_replacement_empty() {
        let dir = TempDir::new("moved-parent");
        let parent = dir.path().join("chosen");
        fs::create_dir(&parent).unwrap();
        let path = parent.join("new/prints");
        let batch = Destination::new(&path).unwrap();
        fs::rename(&parent, dir.path().join("away")).unwrap();
        fs::create_dir(&parent).unwrap();
        assert!(batch.stage().is_err());
        assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
    }
}
