//! The disk work behind each `Effect`, as plain functions the shell runs off the UI thread
//! and tests call directly.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crema_core::{Asset, AssetId, EditParams, LinearImage, WhiteBalance};
use crema_io::{decode, embedded_preview, read_exif, xmp};
use crema_library::{DirBatch, ThumbError, Thumbnail, image_orientation};
use crema_pipeline::{
    OutputSpec, Pyramid, auto_white_balance, neutral_white_balance, orient, render_linear,
};
use iced::widget::image::Handle;
use image::DynamicImage;

use crate::app::{Recheck, Reread, ThumbImage};
use crate::library::Arrival;
use crate::viewer::Info;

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

/// The file decoded upright, with its proxies.
pub fn load(path: &Path) -> Result<Arc<Pyramid>, String> {
    let decoded = decode(path).map_err(|e| e.to_string())?;
    let upright = match decoded.exif.orientation {
        crema_core::Orientation::Normal => decoded.image,
        orientation => orient(&decoded.image, orientation),
    };
    Ok(Arc::new(Pyramid::build(upright)))
}

/// A RAW's embedded preview, upright, to show while it decodes.
pub fn preview(path: &Path) -> Option<ThumbImage> {
    let preview = embedded_preview(path).ok()??;
    let mut image = DynamicImage::ImageRgb8(preview.image);
    image.apply_orientation(image_orientation(preview.orientation));
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    Some(ThumbImage {
        handle: Handle::from_rgba(width, height, rgba.into_raw()),
        width,
        height,
    })
}

pub fn info(path: &Path) -> Result<Info, String> {
    Ok(Info {
        exif: read_exif(path).map_err(|e| e.to_string())?,
        file_size: fs::metadata(path).map(|m| m.len()).ok(),
    })
}

/// The White Balance that makes the neighbourhood of `point` (a fraction of the frame
/// `edits` gives) grey, or the whole image's average when `point` is `None`. Reads the
/// smallest proxy: a sample is an average anyway.
pub fn sample_white(source: &Pyramid, edits: &EditParams, point: Option<[f32; 2]>) -> WhiteBalance {
    let proxy = source.levels().last().unwrap_or(source.full());
    let image = render_linear(proxy, edits, OutputSpec::Full);
    match point {
        None => auto_white_balance(&image),
        Some(point) => neutral_white_balance(average_around(&image, point, 2)),
    }
}

/// The mean of the pixels within `radius` of `point`, a fraction of the image.
fn average_around(image: &LinearImage, point: [f32; 2], radius: i64) -> [f32; 3] {
    let (w, h) = (i64::from(image.width), i64::from(image.height));
    if w == 0 || h == 0 {
        return [0.0; 3];
    }
    let cx = ((point[0] * w as f32) as i64).clamp(0, w - 1);
    let cy = ((point[1] * h as f32) as i64).clamp(0, h - 1);
    let mut sum = [0.0f64; 3];
    let mut n = 0.0;
    for y in (cy - radius).max(0)..=(cy + radius).min(h - 1) {
        for x in (cx - radius).max(0)..=(cx + radius).min(w - 1) {
            let p = image.pixels[(y * w + x) as usize];
            for c in 0..3 {
                sum[c] += f64::from(p[c]);
            }
            n += 1.0;
        }
    }
    sum.map(|v| (v / n) as f32)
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

/// Shows `paths` in the file manager: selected in Finder on macOS, their folder elsewhere.
pub fn reveal(paths: &[PathBuf]) -> Result<(), String> {
    let Some(first) = paths.first() else {
        return Ok(());
    };
    let mut command = if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        command.arg("-R").args(paths);
        command
    } else {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(first.parent().unwrap_or(first));
        command
    };
    match command.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("revealing the export failed: {status}")),
        Err(e) => Err(format!("revealing the export failed: {e}")),
    }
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
    fn load_turns_the_image_upright_and_builds_proxies() {
        let dir = TempDir::new("load");
        let jpeg = dir.copy("IMG_4002.JPG");
        let pyramid = load(&jpeg).unwrap();
        let exif = read_exif(&jpeg).unwrap();
        let (w, h) = exif.dimensions.unwrap();
        let full = pyramid.full();
        let upright = match exif.orientation {
            crema_core::Orientation::Rotate90 | crema_core::Orientation::Rotate270 => (h, w),
            _ => (w, h),
        };
        assert_eq!((full.width, full.height), upright);
        assert_eq!(pyramid.levels().len(), 4);
        assert!(load(&dir.path().join("missing.jpg")).is_err());
    }

    #[test]
    fn a_raw_has_an_embedded_preview_and_info() {
        let dir = TempDir::new("preview");
        let raw = dir.copy("DSC00294.ARW");
        let shown = preview(&raw).expect("an ARW carries a preview");
        assert!(shown.width > 1000, "{}", shown.width);
        assert!(
            preview(&dir.copy("IMG_4002.JPG")).is_none(),
            "a JPEG decodes fast enough"
        );
        let info = info(&raw).unwrap();
        assert_eq!(info.file_size, Some(fs::metadata(&raw).unwrap().len()));
        assert_eq!(
            info.exif.dimensions.map(|(w, h)| w * h > 60_000_000),
            Some(true)
        );
    }

    #[test]
    fn sampling_a_grey_card_and_auto_neutralize_a_cast() {
        let cast = LinearImage::new(16, 16, vec![[0.5, 0.4, 0.25]; 256]).unwrap();
        let pyramid = Pyramid::build(cast);
        for wb in [
            sample_white(&pyramid, &EditParams::default(), Some([0.5, 0.5])),
            sample_white(&pyramid, &EditParams::default(), None),
        ] {
            assert!(
                wb.temperature_k < 6000.0,
                "a warm cast names a warm light: {wb:?}"
            );
        }
        let mut split = vec![[0.2, 0.2, 0.2]; 64 * 64];
        split[..32 * 64].fill([0.6, 0.3, 0.2]);
        let pyramid = Pyramid::build(LinearImage::new(64, 64, split).unwrap());
        let top = sample_white(&pyramid, &EditParams::default(), Some([0.5, 0.1]));
        let bottom = sample_white(&pyramid, &EditParams::default(), Some([0.5, 0.9]));
        assert!(top.temperature_k < 5000.0, "{top:?}");
        assert!((bottom.temperature_k - 6500.0).abs() < 50.0, "{bottom:?}");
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
