//! Script output can replace a previous capture, never a library photo or sidecar.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use crema_io::FileStamp;
use crema_library::AlbumKind;

use crate::app::App;

pub(super) struct Capture {
    path: PathBuf,
    previous: Option<FileStamp>,
}

impl Capture {
    pub fn new(app: &App, path: PathBuf) -> Result<Self, String> {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xmp") || ext.eq_ignore_ascii_case("acr"))
        {
            return Err(format!("{}: reserved for photo metadata", path.display()));
        }
        let error = |e| format!("{}: {e}", path.display());
        let previous = FileStamp::for_replacement(&path).map_err(error)?;
        if let Some(file) = previous {
            let existing = path.canonicalize().map_err(error)?;
            if app.library.contains_file(file) || library_path(app, &existing) {
                return Err(format!(
                    "{}: will not replace a library photo",
                    path.display()
                ));
            }
            if !app.scan_done() && is_picture(&existing) {
                return Err(format!(
                    "{}: wait for the scan before replacing a picture",
                    path.display()
                ));
            }
        }
        Ok(Self { path, previous })
    }

    pub fn write(self, bytes: &[u8]) -> Result<PathBuf, String> {
        crema_io::write_if_unchanged(&self.path, bytes, self.previous)
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        Ok(self.path)
    }

    pub fn image(self, width: u32, height: u32, rgba: &[u8]) -> Result<PathBuf, String> {
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4));
        if len != Some(rgba.len()) || rgba.is_empty() {
            return Err(format!(
                "{}: size does not match the pixels",
                self.path.display()
            ));
        }
        let mut bytes = Cursor::new(Vec::new());
        image::ImageFormat::from_path(&self.path)
            .and_then(|format| {
                image::write_buffer_with_format(
                    &mut bytes,
                    rgba,
                    width,
                    height,
                    image::ColorType::Rgba8,
                    format,
                )
            })
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        self.write(bytes.get_ref())
    }
}

fn is_picture(path: &Path) -> bool {
    path.extension()
        .and_then(crema_core::Format::from_extension)
        .is_some()
}

fn library_path(app: &App, path: &Path) -> bool {
    let config = &app.config;
    (is_picture(path) && config.roots.iter().any(|root| path.starts_with(&root.path)))
        || config.organization.albums.iter().any(
            |album| matches!(&album.kind, AlbumKind::Manual { members } if members.contains(path)),
        )
        || app
            .library
            .assets()
            .iter()
            .any(|asset| asset.files().any(|file| file.path() == path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk;
    use crate::testing::TempDir;
    use crema_library::{Config, Root};
    use iced::Size;
    use std::fs;
    use std::ops::ControlFlow;
    use std::os::unix::fs::{MetadataExt, symlink};

    fn empty() -> App {
        App::new(Config::default(), Vec::new(), Size::new(800.0, 600.0)).0
    }

    #[test]
    fn a_capture_cannot_replace_a_photo_found_through_a_link() {
        let dir = TempDir::new("capture-outside");
        let root = dir.path().join("photos");
        let outside = dir.path().join("elsewhere");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        let file = dir.path().join("source.png");
        let nested = outside.join("other.png");
        for source in [&file, &nested] {
            image::RgbImage::new(4, 4).save(source).unwrap();
        }
        symlink(&file, root.join("linked.png")).unwrap();
        symlink(&outside, root.join("linked")).unwrap();
        let mut app = empty();
        app.config.roots.push(Root {
            path: root,
            subfolders: true,
        });
        crema_library::scan(&app.config.roots, |batch| {
            app.library.add(disk::arrivals(batch).0);
            ControlFlow::Continue(())
        });
        assert_eq!(app.library.assets().len(), 2);
        for source in [file, nested] {
            let before = fs::read(&source).unwrap();
            assert!(
                Capture::new(&app, source.clone())
                    .and_then(|out| out.write(b"dump"))
                    .is_err()
            );
            assert_eq!(fs::read(source).unwrap(), before);
        }
    }

    #[test]
    fn a_manual_album_protects_its_photos_even_without_a_configured_folder() {
        let dir = TempDir::new("capture-album");
        let path = dir.path().join("album.png");
        image::RgbImage::new(2, 2).save(&path).unwrap();
        let mut app = empty();
        let members = [path.canonicalize().unwrap()].into();
        app.config
            .organization
            .create("Family".into(), AlbumKind::Manual { members })
            .unwrap();
        assert!(Capture::new(&app, path).is_err());
    }

    #[test]
    fn a_previous_screenshot_can_be_replaced_once_the_scan_is_complete() {
        let dir = TempDir::new("capture-wait");
        let path = dir.path().join("previous.png");
        let mut app = empty();
        app.scan.active = true;
        Capture::new(&app, path.clone())
            .unwrap()
            .image(1, 1, &[0; 4])
            .unwrap();
        assert!(Capture::new(&app, path.clone()).is_err());
        app.scan.active = false;
        Capture::new(&app, path.clone())
            .unwrap()
            .image(1, 1, &[255; 4])
            .unwrap();
        assert_eq!(image::open(path).unwrap().to_rgba8().into_raw(), [255; 4]);
    }

    #[test]
    fn a_photo_that_arrives_while_encoding_is_left_alone() {
        let dir = TempDir::new("capture-change");
        let app = empty();
        let path = dir.path().join("output.png");
        for _ in 0..2 {
            let capture = Capture::new(&app, path.clone()).unwrap();
            let photo = dir.path().join("incoming.png");
            image::RgbImage::new(2, 2).save(&photo).unwrap();
            fs::rename(photo, &path).unwrap();
            let before = fs::read(&path).unwrap();
            assert!(capture.image(1, 1, &[255; 4]).is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn script_output_leaves_photos_sidecars_and_linked_files_alone() {
        let dir = TempDir::new("capture-links");
        let folder = dir.path().join("photos");
        fs::create_dir(&folder).unwrap();
        let mut app = empty();
        app.config.roots.push(Root {
            path: folder.canonicalize().unwrap(),
            subfolders: true,
        });
        let photo = folder.join("source.PNG");
        image::RgbImage::new(2, 2).save(&photo).unwrap();
        let before = fs::read(&photo).unwrap();
        let sidecar = photo.with_extension("XMP");
        let alias = dir.path().join("alias");
        symlink(&folder, &alias).unwrap();
        let linked = dir.path().join("linked.txt");
        symlink(&photo, &linked).unwrap();
        for path in [
            &photo,
            &alias.join("source.PNG"),
            &sidecar,
            &folder,
            &linked,
        ] {
            assert!(
                Capture::new(&app, path.clone())
                    .and_then(|out| out.write(b"dump"))
                    .is_err(),
                "{}",
                path.display()
            );
        }
        let hard_link = dir.path().join("out.png");
        fs::hard_link(&photo, &hard_link).unwrap();
        assert!(
            Capture::new(&app, hard_link.clone())
                .and_then(|out| out.image(1, 1, &[255; 4]))
                .is_err()
        );
        assert_eq!(fs::read(&photo).unwrap(), before);
        assert_eq!(fs::read(&hard_link).unwrap(), before);
        assert!(linked.is_symlink());
        assert!(!sidecar.exists());
    }

    #[test]
    fn a_failed_capture_preserves_the_last_complete_picture() {
        let dir = TempDir::new("capture-replace");
        let path = dir.path().join("out.png");
        let app = empty();
        let capture = || Capture::new(&app, path.clone()).unwrap();
        capture().image(1, 1, &[0; 4]).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        let pixels = [12, 34, 56, 255];
        capture().image(1, 1, &pixels).unwrap();
        for (w, h) in [(0, 0), (1, 2), (u32::MAX, u32::MAX)] {
            assert!(capture().image(w, h, &pixels).is_err());
        }
        assert_eq!(image::open(&path).unwrap().to_rgba8().into_raw(), pixels);
    }
}
