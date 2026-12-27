//! The disk work behind each `Effect`, as plain functions the shell runs off the UI thread
//! and tests call directly.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, iter, thread};

use crema_core::{Area, AreaKind, Asset, AssetId, EditParams, Flag, LinearImage, WhiteBalance};
use crema_io::{
    Extent, FileStamp, LensCorrection, Parts, Region, decode_lens, embedded_preview, read_exif, xmp,
};
use crema_library::{
    Cutter, DirBatch, ModelStore, Scanned, ThumbError, Thumbnail, image_orientation, open_cutter,
    scan_photos,
};
use crema_pipeline::{
    AutoAdjustments, Found, OutputSpec, Pyramid, Window, auto_white_balance, frame_size,
    neutral_white_balance, orient, render_linear,
};
use iced::widget::image::Handle;
use image::{DynamicImage, RgbImage};

use crate::app::{Doomed, Rechecked, Reread, ScanNote, ThumbImage};
use crate::library::Recheck;
use crate::viewer::{Info, sample_pixel};

pub fn canonical_folder(path: &Path) -> Result<PathBuf, String> {
    let canonical = fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !canonical.is_dir() {
        return Err(format!("Not a folder: {}", path.display()));
    }
    Ok(canonical)
}

/// Why the photo cannot be flagged as picked now, if it cannot: it is gone or not `file` any
/// more, or its sidecar would refuse the flag. Nothing is changed.
pub fn check_pick(
    asset: &Asset,
    file: FileStamp,
    sources: &[crema_library::BurstSource],
) -> Result<(), String> {
    // A file-specific sidecar can split a pair without touching either picture.
    let mut folders = HashSet::new();
    let mut current = HashMap::new();
    for source in sources {
        let primary = source.asset.primary().path();
        let folder = primary.parent().unwrap_or(Path::new("."));
        if folders.insert(folder) {
            let listed = crema_library::assets_in(folder).map_err(|error| error.to_string())?;
            current.extend(listed.into_iter().map(|asset| (asset.id(), asset)));
        }
        let same = current.get(&AssetId::of_path(primary)).is_some_and(|now| {
            now.files()
                .map(|file| file.path())
                .eq(source.asset.files().map(|file| file.path()))
        });
        if !same {
            return Err(format!("{} changed on disk meanwhile", primary.display()));
        }
        for (file, stamp) in source
            .asset
            .files()
            .zip(iter::once(source.primary).chain(source.jpeg))
        {
            if FileStamp::opened(file.path()).ok() != Some(stamp) {
                return Err(format!(
                    "{} changed on disk meanwhile",
                    file.path().display()
                ));
            }
        }
    }

    let photo = asset.primary().path();
    let now = FileStamp::opened(photo).map_err(|e| format!("{}: {e}", photo.display()))?;
    if now != file {
        return Err(format!("{} changed on disk meanwhile", photo.display()));
    }
    let pick = xmp::SidecarChange {
        flag: Some(Flag::Picked),
        ..xmp::SidecarChange::default()
    };
    xmp::check_write(asset, &pick).map_err(|e| e.to_string())
}

/// Asks whether folders are there. A dead network share may never answer, so each folder is
/// asked on a thread of its own, and not again until that thread is done.
#[derive(Clone, Default)]
pub struct FolderChecks {
    unanswered: Arc<Mutex<HashSet<PathBuf>>>,
}

/// A probe owns its reservation even if starting the thread fails.
struct FolderProbe {
    folder: PathBuf,
    checks: FolderChecks,
}

impl Drop for FolderProbe {
    fn drop(&mut self) {
        self.checks.unanswered.lock().unwrap().remove(&self.folder);
    }
}

impl FolderChecks {
    const PATIENCE: Duration = Duration::from_secs(2);

    /// Each folder that answers in time, with whether it is there now.
    pub fn present(&self, folders: Vec<PathBuf>) -> Result<Vec<(PathBuf, bool)>, String> {
        let (tx, rx) = mpsc::channel();
        for folder in folders {
            if !self.unanswered.lock().unwrap().insert(folder.clone()) {
                continue;
            }
            let tx = tx.clone();
            let check = FolderProbe {
                folder,
                checks: self.clone(),
            };
            thread::Builder::new()
                .spawn(move || {
                    let present = check.folder.is_dir();
                    let folder = check.folder.clone();
                    drop(check);
                    let _ = tx.send((folder, present));
                })
                .map_err(|error| format!("Cannot start a folder check: {error}"))?;
        }
        drop(tx);
        let deadline = Instant::now() + Self::PATIENCE;
        let left = || deadline.saturating_duration_since(Instant::now());
        Ok(iter::from_fn(|| rx.recv_timeout(left()).ok()).collect())
    }
}

#[cfg(test)]
pub fn sidecar_mtime(asset: &Asset) -> Option<SystemTime> {
    xmp::sidecar_stamp(asset).and_then(xmp::SidecarStamp::modified)
}

/// Keeps the file stamps sampled by the scanner with the metadata they describe.
pub fn arrivals(batch: DirBatch) -> (Vec<Scanned>, Vec<ScanNote>) {
    let warnings = batch
        .warnings
        .into_iter()
        .map(|warning| ScanNote {
            path: warning.path,
            text: warning.problem.to_string(),
        })
        .collect();
    (batch.assets, warnings)
}

/// `picture` as the renderer takes it.
pub fn rgba_handle(picture: &RgbImage) -> Handle {
    let (width, height) = picture.dimensions();
    let pixels = picture.pixels();
    let rgba: Vec<u8> = pixels.flat_map(|p| [p.0[0], p.0[1], p.0[2], 255]).collect();
    Handle::from_rgba(width, height, rgba)
}

/// RGBA for the GPU, or the reason there is none.
pub fn thumb_image(result: Result<Thumbnail, ThumbError>) -> Result<ThumbImage, String> {
    match result {
        Ok(thumbnail) => {
            let (width, height) = thumbnail.image.dimensions();
            Ok(ThumbImage {
                handle: rgba_handle(&thumbnail.image),
                width,
                height,
            })
        }
        Err(e) => Err(e.to_string()),
    }
}

/// The most pixels of one picture the viewer holds whole in floats: a 61 MP picture is, a
/// panorama is not.
pub const HELD_PIXELS: u64 = 64_000_000;

/// The file decoded, turned upright, and built into the viewer's pyramid. A picture past
/// `held` pixels is shrunk to a third of that, more than any screen fits, and
/// `decode_detail` reads parts of it at full resolution for closer zooms. With `lens` on,
/// the camera's own lens correction is applied; the parts the file carries data for come
/// back either way.
pub fn decode_pyramid(
    path: &Path,
    held: u64,
    lens: LensCorrection,
) -> Result<(Pyramid, Parts), String> {
    let extent = Extent::Pixels {
        whole: held,
        shrunk: held / 3,
    };
    let decoded = decode_upright(path, extent, lens)?;
    Ok((Pyramid::shrunk(decoded.image, decoded.size), decoded.lens))
}

/// The pixels of `rect` of the upright picture at full resolution.
pub fn decode_detail(
    path: &Path,
    rect: Window,
    lens: LensCorrection,
) -> Result<LinearImage, String> {
    let region = Region {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    };
    Ok(decode_upright(path, Extent::Region(region), lens)?.image)
}

struct Upright {
    image: LinearImage,
    /// The whole picture's size, upright.
    size: (u32, u32),
    /// What the file's own lens data corrects.
    lens: Parts,
}

fn decode_upright(path: &Path, extent: Extent, lens: LensCorrection) -> Result<Upright, String> {
    let decoded = decode_lens(path, extent, lens)
        .and_then(|decoded| decoded.complete(path))
        .map_err(|e| e.to_string())?;
    let orientation = decoded.exif.orientation;
    let (w, h) = decoded
        .exif
        .dimensions
        .unwrap_or((decoded.image.width, decoded.image.height));
    Ok(Upright {
        size: if orientation.transposes() {
            (h, w)
        } else {
            (w, h)
        },
        image: match orientation {
            crema_core::Orientation::Normal => decoded.image,
            orientation => orient(&decoded.image, orientation),
        },
        lens: decoded.lens,
    })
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

/// Chooses a proxy with enough pixels left after cropping for Auto to analyze.
pub fn auto_adjust(source: &Pyramid, edits: &EditParams) -> Option<AutoAdjustments> {
    let top = source.top();
    let wanted = frame_size(top.width, top.height, edits, OutputSpec::LongEdge(512));
    let proxy = source
        .levels()
        .iter()
        .rev()
        .find(|level| {
            let size = frame_size(level.width, level.height, edits, OutputSpec::Full);
            size.0 >= wanted.0 && size.1 >= wanted.1
        })
        .unwrap_or(top);
    crema_pipeline::auto_adjust(proxy, edits)
}

/// The sky or the subject of the picture as `edits` turn and expose it.
pub fn find_area(
    of: AreaKind,
    models: &ModelStore,
    source: &Pyramid,
    edits: &EditParams,
) -> Result<Option<Area>, String> {
    let side = match of {
        AreaKind::Sky => 1024,
        AreaKind::Subject => 1536,
    };
    let top = source.top();
    let (width, height) = frame_size(
        top.width,
        top.height,
        &EditParams::default(),
        OutputSpec::LongEdge(side),
    );
    let picture = source.covering(width, height);
    match of {
        AreaKind::Sky => Ok(crema_pipeline::find_sky(picture, edits)),
        AreaKind::Subject => crema_pipeline::find_subject(picture, edits, |shown| {
            let shown = RgbImage::from_raw(shown.width, shown.height, shown.rgb)
                .ok_or("the picture has no pixels")?;
            let cores = thread::available_parallelism().map_or(1, usize::from);
            let cutter = open_cutter(models, (cores / 2).clamp(1, 8)).map_err(|e| e.to_string())?;
            Ok(Found {
                width: Cutter::SIDE as usize,
                height: Cutter::SIDE as usize,
                share: cutter.cut(&shown).map_err(|e| e.to_string())?,
            })
        }),
    }
}

/// The White Balance that makes the neighbourhood of `point` (a fraction of the frame
/// `edits` gives) grey, or the whole image's average when `point` is `None`. Reads the
/// smallest proxy: a sample is an average anyway.
pub fn sample_white(source: &Pyramid, edits: &EditParams, point: Option<[f32; 2]>) -> WhiteBalance {
    let proxy = source.levels().last().unwrap_or(source.top());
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
    let cx = sample_pixel(point[0], image.width);
    let cy = sample_pixel(point[1], image.height);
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

/// Reads changed sidecars and rescans photos whose files have been replaced.
pub fn recheck(entries: Vec<Recheck>) -> Rechecked {
    let mut read = Rechecked {
        at: SystemTime::now(),
        rereads: Vec::new(),
        others: Vec::new(),
        arrivals: Vec::new(),
        notes: Vec::new(),
        failures: Vec::new(),
    };
    let mut replaced = BTreeSet::new();
    for entry in entries {
        let photo = entry.asset.primary().path();
        if FileStamp::read(photo).is_ok_and(|now| now != entry.file) {
            read.others.push((entry.id, entry.revision));
            replaced.insert(photo.to_path_buf());
            continue;
        }
        let mut stamp = xmp::sidecar_stamp(&entry.asset);
        if stamp == entry.known && !matches!(stamp, Some(xmp::SidecarStamp::Unverified(_))) {
            continue;
        }
        match xmp::read_tracked(&entry.asset, &mut stamp) {
            Ok(sidecar) => read
                .rereads
                .push((entry.revision, Reread::new(entry.id, stamp, sidecar))),
            Err(error) => read.failures.push((
                entry.id,
                entry.revision,
                ScanNote {
                    path: entry.asset.sidecar_path(),
                    text: error.to_string(),
                },
            )),
        }
    }
    for batch in scan_photos(&replaced) {
        let (arrivals, notes) = arrivals(batch);
        read.arrivals.extend(arrivals);
        read.notes.extend(notes);
    }
    read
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

/// The sidecars that belong to this asset go first, so they cannot be left behind
/// for a later picture with the same name.
pub fn trash_paths(asset: &Asset) -> Result<Vec<PathBuf>, String> {
    let mut paths = xmp::owned_sidecars(asset).map_err(|error| error.to_string())?;
    if let Some(acr) = asset.camera_raw_path() {
        match fs::metadata(&acr) {
            Ok(meta) if meta.is_file() => paths.push(acr),
            Ok(_) => return Err(format!("{} is not a regular file", acr.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", acr.display())),
        }
    }
    paths.extend(asset.files().map(|file| file.path().to_path_buf()));
    Ok(paths)
}

/// Why an asset did not go to the trash whole.
#[derive(Clone, Debug, PartialEq)]
pub struct TrashFailure {
    /// The file that stayed, and why.
    pub reason: String,
    /// A partial move or a failed preflight means the folder may differ from the grid.
    pub rescan: bool,
}

pub type TrashResults = Vec<(AssetId, Result<(), TrashFailure>)>;

/// Resolves one folder per bounded group, then checks each member just before moving it.
pub fn trash(photos: Vec<Doomed>) -> TrashResults {
    const GROUP: usize = 64;
    let context = trash_context();
    let mut folders = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (index, photo) in photos.iter().enumerate() {
        let dir = photo
            .asset
            .primary()
            .path()
            .parent()
            .unwrap_or(Path::new(""));
        folders.entry(dir).or_default().push((index, photo));
    }
    let mut results = Vec::with_capacity(photos.len());
    for (dir, folder) in folders {
        for group in folder.chunks(GROUP) {
            let listed = crema_library::assets_in(dir).map(|assets| {
                assets
                    .into_iter()
                    .map(|asset| (asset.primary().name().to_owned(), asset))
                    .collect::<HashMap<_, _>>()
            });
            for &(index, photo) in group {
                let primary = photo.asset.primary();
                let paths = match &listed {
                    Ok(assets) => preflight(photo, assets.get(primary.name())),
                    Err(error) => Err(format!("{}: {error}", primary.path().display())),
                };
                let result = paths
                    .map_err(|reason| TrashFailure {
                        reason,
                        rescan: true,
                    })
                    .and_then(|paths| trash_one(&context, &paths));
                results.push((index, (photo.id, result)));
            }
        }
    }
    results.sort_unstable_by_key(|&(index, _)| index);
    results.into_iter().map(|(_, result)| result).collect()
}

fn preflight(photo: &Doomed, current: Option<&Asset>) -> Result<Vec<PathBuf>, String> {
    let changed = |path: &Path| format!("{} changed on disk meanwhile", path.display());
    let primary = photo.asset.primary().path();
    let current = current.ok_or_else(|| changed(primary))?;
    // Compare names because the same folder may now be reached through a link.
    if !current
        .files()
        .map(|f| f.name())
        .eq(photo.asset.files().map(|f| f.name()))
    {
        return Err(changed(primary));
    }
    let paths = trash_paths(current).map_err(|why| format!("{}: {why}", primary.display()))?;
    for (file, expected) in current.files().zip([Some(photo.file), photo.companion]) {
        let path = file.path();
        let stamp =
            FileStamp::opened(path).map_err(|error| format!("{}: {error}", path.display()))?;
        if Some(stamp) != expected {
            return Err(changed(path));
        }
    }
    Ok(paths)
}

#[cfg(test)]
pub(crate) fn can_trash(photo: &Doomed) -> bool {
    crema_library::asset_of(photo.asset.primary().path())
        .is_ok_and(|asset| preflight(photo, asset.as_ref()).is_ok())
}

fn trash_one(context: &trash::TrashContext, paths: &[PathBuf]) -> Result<(), TrashFailure> {
    if let Some(path) = paths.iter().find(|p| locked(p)) {
        return Err(TrashFailure {
            reason: format!("{} is locked", path.display()),
            rescan: false,
        });
    }
    for (moved, path) in paths.iter().enumerate() {
        context.delete(path).map_err(|e| TrashFailure {
            reason: format!("{}: {e}", path.display()),
            rescan: moved > 0,
        })?;
    }
    Ok(())
}

/// Locked in Finder (`chflags uchg`) or by the system, which the trash refuses to move.
#[cfg(target_os = "macos")]
fn locked(path: &Path) -> bool {
    use std::os::macos::fs::MetadataExt;
    const UF_IMMUTABLE: u32 = 0x2;
    const UF_APPEND: u32 = 0x4;
    const SF_IMMUTABLE: u32 = 0x2_0000;
    const SF_APPEND: u32 = 0x4_0000;
    fs::symlink_metadata(path)
        .is_ok_and(|m| m.st_flags() & (UF_IMMUTABLE | UF_APPEND | SF_IMMUTABLE | SF_APPEND) != 0)
}

#[cfg(not(target_os = "macos"))]
fn locked(_: &Path) -> bool {
    false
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

/// Whether anything here can show a folder dialog. Only Linux may lack it: there the
/// dialog comes from the desktop portal, or else from zenity.
pub fn can_pick_folders() -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    let paths = |name: &str, usual: &str| -> Vec<PathBuf> {
        let set = std::env::var_os(name).filter(|set| !set.is_empty());
        std::env::split_paths(&set.unwrap_or_else(|| usual.into())).collect()
    };
    portal_or_zenity(
        &paths("XDG_DATA_DIRS", "/usr/local/share:/usr/share"),
        &paths("PATH", ""),
    )
}

fn portal_or_zenity(data: &[PathBuf], programs: &[PathBuf]) -> bool {
    const PORTAL: &str = "dbus-1/services/org.freedesktop.portal.Desktop.service";
    data.iter().any(|dir| dir.join(PORTAL).is_file())
        || programs.iter().any(|dir| dir.join("zenity").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, asset_at, file_of};
    use crema_core::{Flag, Rating, Rotation};
    use crema_io::xmp::SidecarChange;

    #[test]
    fn a_folder_still_waited_for_does_not_hold_up_the_others() {
        let dir = TempDir::new("folder-checks");
        let (here, gone) = (dir.path().to_path_buf(), dir.path().join("gone"));
        let stuck = dir.path().join("stuck");
        let checks = FolderChecks::default();
        checks.unanswered.lock().unwrap().insert(stuck.clone());
        for _ in 0..2 {
            let mut answers = checks
                .present(vec![stuck.clone(), here.clone(), gone.clone()])
                .unwrap();
            answers.sort();
            assert_eq!(answers, [(here.clone(), true), (gone.clone(), false)]);
        }
    }

    #[test]
    fn the_sky_is_looked_for_in_the_picture_as_it_was_turned_and_exposed() {
        // Too dark to be a sky, and on the left until a quarter turn puts it on top.
        let pixels = (0..300 * 200).map(|at| match at % 300 {
            0..90 => [0.002, 0.005, 0.012],
            _ => [0.0003, 0.0002, 0.0001],
        });
        let image = LinearImage::new(300, 200, pixels.collect()).unwrap();
        let source = Pyramid::build(image);
        let mut edits = EditParams::default();
        let models = ModelStore::new(PathBuf::from("no models"));
        let sky = |edits: &EditParams| find_area(AreaKind::Sky, &models, &source, edits).unwrap();
        assert_eq!(sky(&edits), None);
        edits.tone.enabled = true;
        edits.tone.params.exposure_ev = 5.0;
        assert_eq!(sky(&edits), None);
        edits.geometry.enabled = true;
        edits.geometry.params.rotation = Rotation::Deg90;
        let alpha = sky(&edits).unwrap().alpha().unwrap();
        let share = alpha.iter().filter(|a| **a > 127).count() as f64 / alpha.len() as f64;
        assert!((share - 0.3).abs() < 0.02, "{share}");
    }

    #[test]
    fn a_pair_trashes_both_files_and_its_sidecar() {
        let dir = TempDir::new("trash-paths");
        let raw = dir.copy("P8050110.ORF");
        let jpeg = dir.copy("P8050110.JPG");
        let sidecar = dir.copy("P8050110.xmp");
        let asset = asset_at(&raw);
        assert!(matches!(asset, Asset::Pair { .. }));
        let paths = trash_paths(&asset).unwrap();
        assert_eq!(paths[0], sidecar, "the sidecar goes first");
        let mut files = paths[1..].to_vec();
        files.sort();
        let mut expected = vec![jpeg, raw];
        expected.sort();
        assert_eq!(files, expected);
    }

    #[test]
    fn an_acr_file_goes_with_its_asset() {
        let dir = TempDir::new("trash-acr");
        let raw = dir.copy("P8050110.ORF");
        let jpeg = dir.copy("P8050110.JPG");
        let sidecar = dir.copy("P8050110.xmp");
        let acr = dir.path().join("P8050110.acr");
        fs::write(&acr, b"camera raw").unwrap();
        let mut paths = trash_paths(&asset_at(&raw)).unwrap();
        paths.sort();
        let mut expected = vec![raw, jpeg, sidecar, acr];
        expected.sort();
        assert_eq!(paths, expected);
    }

    const OLD_SIDECAR: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="4"/></rdf:RDF></x:xmpmeta>"#;

    #[test]
    fn an_unmigrated_file_trashes_the_old_sidecar_it_reads() {
        let dir = TempDir::new("trash-old-sidecar");
        let file = dir.copy("IMG_4002.JPG");
        let old = dir.path().join("IMG_4002.xmp");
        fs::write(&old, OLD_SIDECAR).unwrap();
        let asset = asset_at(&file);
        assert_eq!(asset.old_sidecar_path().as_deref(), Some(old.as_path()));
        assert_eq!(
            trash_paths(&asset).unwrap(),
            [old.clone(), file.clone()],
            "no orphan left"
        );

        let current = asset.sidecar_path();
        fs::write(&current, OLD_SIDECAR).unwrap();
        assert_eq!(
            trash_paths(&asset).unwrap(),
            [current, old, file],
            "once migrated, the old file it was seeded from goes too"
        );
    }

    /// A trashed JPEG's old `STEM.xmp` must not stay for a later RAW of the same stem to
    /// read as its own: rating, keywords, and the JPEG's edits.
    #[test]
    fn a_later_raw_of_a_trashed_files_stem_starts_with_no_sidecar() {
        let dir = TempDir::new("trash-orphan");
        let jpeg = dir.path().join("A.JPG");
        fs::copy(crate::testing::fixture("IMG_4002.JPG"), &jpeg).unwrap();
        fs::write(dir.path().join("A.xmp"), OLD_SIDECAR).unwrap();
        let asset = asset_at(&jpeg);
        xmp::write(
            &asset,
            &SidecarChange {
                rating: Rating::new(2),
                ..Default::default()
            },
        )
        .unwrap();
        for path in trash_paths(&asset).unwrap() {
            fs::remove_file(path).unwrap();
        }
        let raw = dir.path().join("A.ORF");
        fs::copy(crate::testing::fixture("P8050110.ORF"), &raw).unwrap();
        let sidecar = xmp::read(&asset_at(&raw)).unwrap();
        assert_eq!(sidecar.rating, Rating::UNRATED);
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "only the new RAW is left"
        );
    }

    #[test]
    fn a_single_without_a_sidecar_trashes_just_its_file() {
        let dir = TempDir::new("trash-single");
        let file = dir.copy("IMG_4002.JPG");
        assert_eq!(trash_paths(&asset_at(&file)).unwrap(), vec![file]);
    }

    /// A sidecar locked in Finder keeps its whole asset out of the trash and is named as
    /// the reason; before, the picture went and the sidecar stayed, with the picture blamed.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_locked_sidecar_keeps_the_whole_asset_and_is_named() {
        let dir = TempDir::new("trash-locked");
        let jpeg = dir.path().join("locked.jpg");
        RgbImage::new(8, 8).save(&jpeg).unwrap();
        let asset = asset_at(&jpeg);
        let sidecar = asset.sidecar_path();
        fs::write(&sidecar, OLD_SIDECAR).unwrap();
        let chflags = |flag: &str| {
            let status = std::process::Command::new("chflags")
                .arg(flag)
                .arg(&sidecar)
                .status()
                .unwrap();
            assert!(status.success());
        };
        chflags("uchg");
        let results = trash(vec![Doomed {
            id: asset.id(),
            file: file_of(&asset),
            companion: None,
            asset: asset.clone(),
        }]);
        chflags("nouchg");
        assert_eq!(
            results,
            [(
                asset.id(),
                Err(TrashFailure {
                    reason: format!("{} is locked", sidecar.display()),
                    rescan: false,
                })
            )]
        );
        for path in [&jpeg, &sidecar] {
            assert!(path.exists(), "{} stays", path.display());
        }
    }

    #[test]
    fn decoding_turns_the_image_upright() {
        let dir = TempDir::new("load");
        let jpeg = dir.copy("IMG_4002.JPG");
        let (pyramid, parts) = decode_pyramid(&jpeg, HELD_PIXELS, LensCorrection::On).unwrap();
        assert!(!parts.any(), "a JPEG carries no lens data");
        assert!(!pyramid.is_shrunk());
        let image = pyramid.top();
        let exif = read_exif(&jpeg).unwrap();
        let (w, h) = exif.dimensions.unwrap();
        let upright = match exif.orientation {
            crema_core::Orientation::Rotate90 | crema_core::Orientation::Rotate270 => (h, w),
            _ => (w, h),
        };
        assert_eq!((image.width, image.height), upright);
        assert!(
            decode_pyramid(
                &dir.path().join("missing.jpg"),
                HELD_PIXELS,
                LensCorrection::On
            )
            .is_err()
        );
    }

    #[test]
    fn a_truncated_jpeg_is_refused_by_name_in_the_viewer_and_at_full_zoom() {
        let dir = TempDir::new("truncated");
        let path = dir.path().join("cut.jpg");
        RgbImage::from_pixel(128, 128, image::Rgb([40, 60, 90]))
            .save(&path)
            .unwrap();
        let mut bytes = fs::read(&path).unwrap();
        bytes.truncate(bytes.len() - 2);
        fs::write(&path, bytes).unwrap();
        let rect = Window {
            x: 0,
            y: 0,
            width: 40,
            height: 40,
        };
        for error in [
            decode_pyramid(&path, HELD_PIXELS, LensCorrection::On).err(),
            decode_detail(&path, rect, LensCorrection::On).err(),
        ] {
            let message = error.unwrap();
            assert!(
                message.contains("cut.jpg") && message.contains("ends before"),
                "{message}"
            );
        }
    }

    #[test]
    fn a_picture_over_the_hold_is_shrunk_and_its_details_read_at_full_size() {
        let dir = TempDir::new("held");
        let dng = dir.copy("IMG_4103.DNG");
        let (whole, _) = decode_pyramid(&dng, HELD_PIXELS, LensCorrection::On).unwrap();
        assert_eq!(whole.size(), (3024, 4032), "turned upright");
        assert!(!whole.is_shrunk(), "12 MP is held whole");
        let (shrunk, _) = decode_pyramid(&dng, 3_100_000, LensCorrection::On).unwrap();
        assert_eq!(
            shrunk.size(),
            (3024, 4032),
            "the picture's own size is kept"
        );
        assert!(shrunk.is_shrunk());
        let top = shrunk.top();
        assert!(
            u64::from(top.width) * u64::from(top.height) <= 3_100_000 / 3,
            "{}x{}",
            top.width,
            top.height
        );
        let rect = Window {
            x: 500,
            y: 3000,
            width: 200,
            height: 100,
        };
        let detail = decode_detail(&dng, rect, LensCorrection::On).unwrap();
        assert_eq!((detail.width, detail.height), (200, 100));
        let full = whole.top();
        let mut worst = 0.0f32;
        for y in 4..96 {
            for x in 4..196 {
                let got = detail.pixels[(y * 200 + x) as usize];
                let want = full.pixels[((rect.y + y) * full.width + rect.x + x) as usize];
                for c in 0..3 {
                    worst = worst.max((got[c] - want[c]).abs());
                }
            }
        }
        assert!(
            worst < 1e-4,
            "the detail is off the full picture by {worst}"
        );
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
    fn fitting_a_picture_keeps_the_eyedropper_on_the_same_row_at_a_color_boundary() {
        use crate::viewer::{Zoom, view};

        let size = (1440, 1920);
        let port = (735.0, 708.0);
        let shown = view(Zoom::Fit, size, port);
        let aim = [0.85, 0.85];
        let click = shown
            .point((
                shown.offset.0 + aim[0] * shown.frame.0 as f32,
                shown.offset.1 + aim[1] * shown.frame.1 as f32,
            ))
            .unwrap();
        let mut card = vec![[0.3, 0.3, 0.3]; 180 * 240];
        card[..204 * 180].fill([0.6, 0.3, 0.2]);
        let proxy = LinearImage::new(180, 240, card).unwrap();
        let sample = |point| average_around(&proxy, point, 2);
        assert_ne!(sample(aim), sample([0.85, 203.99 / 240.0]));
        assert_eq!(sample(click), sample(aim));
    }

    #[test]
    fn sampling_a_grey_card_and_auto_neutralize_a_cast() {
        let mut card = vec![[0.5, 0.4, 0.25]; 256];
        card[..64].fill([0.1, 0.08, 0.05]);
        let pyramid = Pyramid::build(LinearImage::new(16, 16, card).unwrap());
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
    fn recheck_reads_only_sidecars_whose_stamp_changed() {
        let dir = TempDir::new("recheck");
        let a = asset_at(&dir.copy("IMG_4002.JPG"));
        let b = asset_at(&dir.copy("IMG_4095.DNG"));
        let entries = |known_a, known_b| {
            vec![
                Recheck {
                    id: a.id(),
                    revision: 0,
                    asset: a.clone(),
                    file: file_of(&a),
                    known: known_a,
                },
                Recheck {
                    id: b.id(),
                    revision: 0,
                    asset: b.clone(),
                    file: file_of(&b),
                    known: known_b,
                },
            ]
        };
        assert!(
            recheck(entries(None, None)).rereads.is_empty(),
            "no sidecars yet"
        );

        xmp::write(
            &a,
            &SidecarChange {
                rating: Rating::new(4),
                flag: Some(Flag::Picked),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        let rereads = recheck(entries(None, None)).rereads;
        assert_eq!(rereads.len(), 1);
        let (_, read) = &rereads[0];
        assert_eq!(read.id, a.id());
        assert_eq!(read.rating, Rating::new(4).unwrap());
        assert_eq!(read.flag, Flag::Picked);
        assert_eq!(read.sidecar, xmp::sidecar_stamp(&a));
        assert!(read.sidecar.is_some());

        assert!(
            recheck(entries(xmp::sidecar_stamp(&a), None))
                .rereads
                .is_empty(),
            "an unchanged sidecar is not read again"
        );
    }

    #[test]
    fn a_folder_dialog_needs_the_portal_or_zenity() {
        let dir = TempDir::new("pickers");
        let (data, bin) = (dir.path().join("share"), dir.path().join("bin"));
        let found = || portal_or_zenity(std::slice::from_ref(&data), std::slice::from_ref(&bin));
        assert!(!found());
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("zenity"), b"").unwrap();
        assert!(found());
        fs::remove_file(bin.join("zenity")).unwrap();
        let services = data.join("dbus-1/services");
        fs::create_dir_all(&services).unwrap();
        fs::write(services.join("org.freedesktop.portal.Desktop.service"), b"").unwrap();
        assert!(found());
    }

    #[test]
    fn a_missing_primary_blocks_the_move() {
        let dir = TempDir::new("missing");
        let path = dir.path().join("a.jpg");
        RgbImage::new(8, 8).save(&path).unwrap();
        let asset = asset_at(&path);
        let file = file_of(&asset);
        fs::rename(path, dir.path().join("away.jpg")).unwrap();
        let result = trash(vec![Doomed {
            id: asset.id(),
            asset,
            file,
            companion: None,
        }]);
        assert!(result[0].1.as_ref().unwrap_err().rescan);
    }

    #[test]
    fn the_trash_list_excludes_another_photos_edits() {
        let dir = TempDir::new("wrong-owner");
        let path = dir.path().join("a.jpg");
        RgbImage::new(8, 8).save(&path).unwrap();
        let old = dir.path().join("a.xmp");
        fs::write(&old,r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crema="https://crema.photo/ns/1.0/" crema:Version="2" crema:SourceFile="name:a.orf"/></rdf:RDF>"#).unwrap();
        let asset = asset_at(&path);
        assert!(matches!(
            xmp::read(&asset),
            Err(xmp::XmpError::SourceMismatch(_))
        ));
        assert!(!trash_paths(&asset).unwrap().contains(&old));
        let full = asset.sidecar_path();
        fs::copy(&old, &full).unwrap();
        assert_eq!(trash_paths(&asset).unwrap(), [full.clone(), path.clone()]);
        let before = fs::read(&full).unwrap();
        fs::write(&old, b"<x:xmpmeta").unwrap();
        let result = trash(vec![Doomed {
            id: asset.id(),
            file: file_of(&asset),
            companion: None,
            asset,
        }]);
        assert!(result[0].1.as_ref().unwrap_err().rescan);
        assert_eq!(fs::read(&full).unwrap(), before);
        assert_eq!(fs::read(&old).unwrap(), b"<x:xmpmeta");
        assert!(path.is_file());
    }
}
