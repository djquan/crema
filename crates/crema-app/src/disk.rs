//! The disk work behind each `Effect`, as plain functions the shell runs off the UI thread
//! and tests call directly.

use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use crema_core::{Asset, AssetId, EditParams};
use crema_io::xmp;
use crema_library::{DirBatch, ThumbError, Thumbnail};
use iced::widget::image::Handle;

use crate::app::{Recheck, Reread, ThumbImage};
use crate::library::Arrival;

pub fn sidecar_mtime(asset: &Asset) -> Option<SystemTime> {
    fs::metadata(asset.sidecar_path())
        .and_then(|m| m.modified())
        .ok()
}

/// A scan batch with each asset's sidecar mtime, and its warnings as text.
pub fn arrivals(batch: DirBatch) -> (Vec<Arrival>, Vec<String>) {
    let arrivals = batch
        .assets
        .into_iter()
        .map(|scanned| Arrival {
            sidecar_mtime: sidecar_mtime(&scanned.asset),
            scanned,
        })
        .collect();
    let warnings = batch.warnings.iter().map(ToString::to_string).collect();
    (arrivals, warnings)
}

/// RGBA for the GPU, or the reason there is none.
pub fn thumb_image(result: Result<Thumbnail, ThumbError>) -> Result<ThumbImage, String> {
    match result {
        Ok(thumbnail) => {
            let (width, height) = thumbnail.image.dimensions();
            let rgba: Vec<u8> = thumbnail
                .image
                .pixels()
                .flat_map(|p| [p.0[0], p.0[1], p.0[2], 255])
                .collect();
            Ok(ThumbImage {
                handle: Handle::from_rgba(width, height, rgba),
                width,
                height,
            })
        }
        Err(ThumbError::Unsupported { format, .. }) => {
            Err(format!("{format:?} thumbnails are not supported yet"))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Reads again every sidecar whose mtime differs from the one last seen.
pub fn recheck(entries: Vec<Recheck>) -> Vec<Reread> {
    entries
        .into_iter()
        .filter_map(|entry| {
            let mtime = sidecar_mtime(&entry.asset);
            if mtime == entry.known {
                return None;
            }
            let sidecar = xmp::read(&entry.asset).ok()?;
            Some(Reread {
                id: entry.id,
                sidecar_mtime: mtime,
                rating: sidecar.rating,
                flag: sidecar.flag,
                edits: sidecar.edits.unwrap_or_else(|_| EditParams::default()),
            })
        })
        .collect()
}

/// An asset's files and its sidecar if it has one: everything that goes to the trash together.
pub fn trash_paths(asset: &Asset) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = asset.files().map(|f| f.path().to_path_buf()).collect();
    let sidecar = asset.sidecar_path();
    if sidecar.is_file() {
        paths.push(sidecar);
    }
    paths
}

pub fn trash(assets: Vec<(AssetId, Asset)>) -> Vec<(AssetId, Result<(), String>)> {
    let context = trash_context();
    assets
        .into_iter()
        .map(|(id, asset)| {
            let result = context
                .delete_all(trash_paths(&asset))
                .map_err(|e| format!("{}: {e}", asset.primary().path().display()));
            (id, result)
        })
        .collect()
}

/// On macOS, the file manager call rather than the crate's default of scripting Finder,
/// which needs an automation permission prompt. Both move files to the user's Trash.
fn trash_context() -> trash::TrashContext {
    #[allow(unused_mut)]
    let mut context = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        context.set_delete_method(DeleteMethod::NsFileManager);
    }
    context
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, asset_at};
    use crema_core::{Flag, Rating};
    use crema_io::xmp::SidecarChange;

    #[test]
    fn a_pair_trashes_both_files_and_its_sidecar() {
        let dir = TempDir::new("trash-paths");
        let raw = dir.copy("P8050110.ORF");
        let jpeg = dir.copy("P8050110.JPG");
        let sidecar = dir.copy("P8050110.xmp");
        let asset = asset_at(&raw);
        assert!(matches!(asset, Asset::Pair { .. }));
        let mut paths = trash_paths(&asset);
        paths.sort();
        let mut expected = vec![raw, jpeg, sidecar];
        expected.sort();
        assert_eq!(paths, expected);
    }

    #[test]
    fn a_single_without_a_sidecar_trashes_just_its_file() {
        let dir = TempDir::new("trash-single");
        let file = dir.copy("IMG_4002.JPG");
        assert_eq!(trash_paths(&asset_at(&file)), vec![file]);
    }

    #[test]
    fn recheck_reads_only_sidecars_whose_mtime_moved() {
        let dir = TempDir::new("recheck");
        let a = asset_at(&dir.copy("IMG_4002.JPG"));
        let b = asset_at(&dir.copy("IMG_4095.DNG"));
        let entries = |known_a, known_b| {
            vec![
                Recheck {
                    id: a.id(),
                    asset: a.clone(),
                    known: known_a,
                },
                Recheck {
                    id: b.id(),
                    asset: b.clone(),
                    known: known_b,
                },
            ]
        };
        assert!(recheck(entries(None, None)).is_empty(), "no sidecars yet");

        xmp::write(
            &a,
            &SidecarChange {
                rating: Rating::new(4),
                flag: Some(Flag::Picked),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        let rereads = recheck(entries(None, None));
        assert_eq!(rereads.len(), 1);
        assert_eq!(rereads[0].id, a.id());
        assert_eq!(rereads[0].rating, Rating::new(4).unwrap());
        assert_eq!(rereads[0].flag, Flag::Picked);
        assert_eq!(rereads[0].sidecar_mtime, sidecar_mtime(&a));
        assert!(rereads[0].sidecar_mtime.is_some());

        assert!(
            recheck(entries(sidecar_mtime(&a), None)).is_empty(),
            "a known mtime is not read again"
        );
    }
}
