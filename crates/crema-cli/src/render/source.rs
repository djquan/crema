//! A script must not report success for an export made from a superseded photo or recipe.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crema_core::{Asset, Format};
use crema_io::FileStamp;

pub(super) struct Source<'a> {
    path: &'a Path,
    photo: FileStamp,
    group: Option<Group>,
}

struct Group {
    asset: Asset,
    folder: (u64, u64, i64, i64),
    inputs: Vec<(Result<FileStamp, io::ErrorKind>, PathBuf)>,
}

fn folder_stamp(path: &Path) -> io::Result<(u64, u64, i64, i64)> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let meta = fs::metadata(parent)?;
    Ok((meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()))
}

// The XMP reader decides whether a legacy path is needed. Keep unreadable distinct from missing.
fn stamp(path: &Path) -> Result<FileStamp, io::ErrorKind> {
    FileStamp::read(path).map_err(|e| e.kind())
}

impl Group {
    fn read(path: &Path) -> io::Result<Self> {
        let folder = folder_stamp(path)?;
        let asset = crema_library::asset_of(path)?
            .ok_or_else(|| io::Error::other("not an image Crema reads"))?;
        // A blank canonical sidecar can leave the older spelling in charge.
        let inputs = asset
            .files()
            .filter(|_| matches!(asset, Asset::Pair { .. }))
            .map(|file| file.path().to_owned())
            .chain([asset.sidecar_path()])
            .chain(asset.old_sidecar_path())
            .map(|path| (stamp(&path), path))
            .collect();
        Ok(Self {
            asset,
            folder,
            inputs,
        })
    }

    fn check(&self, path: &Path) -> io::Result<()> {
        if folder_stamp(path)? != self.folder
            && crema_library::asset_of(path)?.as_ref() != Some(&self.asset)
        {
            return Err(io::Error::other(
                "the photo or its sidecar pairing changed during export",
            ));
        }
        for (expected, input) in &self.inputs {
            if stamp(input) != *expected {
                return Err(io::Error::other(format!(
                    "{} changed during export",
                    input.display()
                )));
            }
        }
        Ok(())
    }
}

impl<'a> Source<'a> {
    pub(super) fn open(path: &'a Path, need_xmp: bool) -> io::Result<Self> {
        let photo = FileStamp::opened(path)?;
        let group = if need_xmp {
            Some(Group::read(path)?)
        } else {
            if path.extension().and_then(Format::from_extension).is_none()
                || path
                    .file_name()
                    .is_none_or(|n| n.as_encoded_bytes().starts_with(b"."))
            {
                return Err(io::Error::other("not an image Crema reads"));
            }
            None
        };
        Ok(Self { path, photo, group })
    }

    pub(super) fn asset(&self) -> Option<&Asset> {
        self.group.as_ref().map(|group| &group.asset)
    }

    pub(super) fn check(&self) -> io::Result<()> {
        if let Some(group) = &self.group {
            group.check(self.path)?;
        }
        if FileStamp::opened(self.path)? != self.photo {
            return Err(io::Error::other("the photo changed during export"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp_dir::TempDir;
    use crema_io::{ExportFormat, ExportTarget, Rgb16Image, Tags};

    fn photo(dir: &TempDir) -> PathBuf {
        let path = dir.path().join("photo.jpg");
        image::RgbImage::new(8, 8).save(&path).unwrap();
        path
    }

    #[test]
    fn replacing_a_photo_with_an_identical_copy_stops_publication_even_without_edits() {
        let dir = TempDir::new("render-new-photo");
        let path = photo(&dir);
        let copy = dir.path().join("replacement.jpg");
        let dest = dir.path().join("out.png");
        let source = Source::open(&path, false).unwrap();
        let target = ExportTarget::new(&dest).unwrap();
        let pixels = Rgb16Image::new(8, 8, vec![800; 8 * 8 * 3]).unwrap();
        fs::copy(&path, &copy).unwrap();
        fs::rename(&copy, &path).unwrap();
        let error = target
            .write(&pixels, ExportFormat::Png, &Tags::default(), || {
                source.check()
            })
            .unwrap_err();
        assert!(error.to_string().contains("photo changed"));
        assert!(!dest.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_new_or_changed_sidecar_matters_only_when_we_use_it() {
        let dir = TempDir::new("render-new-edits");
        let path = photo(&dir);
        let sidecar = dir.path().join("photo.jpg.xmp");
        let photo_only = Source::open(&path, false).unwrap();
        let initial = Source::open(&path, true).unwrap();
        fs::write(dir.path().join("another.jpg.xmp"), "<xmp/>").unwrap();
        initial.check().unwrap();
        fs::write(&sidecar, "<xmp/>").unwrap();
        assert!(initial.check().is_err());
        let current = Source::open(&path, true).unwrap();
        fs::write(&sidecar, "<xmp> </xmp>").unwrap();
        assert!(
            current
                .check()
                .unwrap_err()
                .to_string()
                .contains("photo.jpg.xmp")
        );
        photo_only.check().unwrap();
    }

    #[test]
    fn a_blank_sidecar_does_not_hide_a_change_to_the_legacy_recipe() {
        let dir = TempDir::new("render-old-edits");
        let path = photo(&dir);
        let fallback = dir.path().join("photo.xmp");
        fs::write(dir.path().join("photo.jpg.xmp"), " ").unwrap();
        fs::write(&fallback, "<xmp/>").unwrap();
        let source = Source::open(&path, true).unwrap();
        source.check().unwrap();
        fs::write(&fallback, "<xmp> </xmp>").unwrap();
        assert!(
            source
                .check()
                .unwrap_err()
                .to_string()
                .contains("photo.xmp")
        );
    }

    #[test]
    fn a_new_raw_companion_changes_the_shared_sidecar() {
        let dir = TempDir::new("render-new-pair");
        let path = photo(&dir);
        let initial = Source::open(&path, true).unwrap();
        fs::write(dir.path().join("photo.orf"), b"new capture").unwrap();
        assert!(initial.check().unwrap_err().to_string().contains("pairing"));
    }
}
