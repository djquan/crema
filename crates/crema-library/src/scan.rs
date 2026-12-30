use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use crema_core::{Asset, AssetMeta, EditParams, fold_name, group_into_assets};
use crema_io::xmp::{self, EditsError, EditsLock, XmpError};
use crema_io::{ExifError, FileStamp, raw_cut_short, read_shot_info};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::stored_path;

/// A folder the user added to the library.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Root {
    #[serde(with = "stored_path")]
    pub path: PathBuf,
    /// Whether folders below `path` are listed too.
    #[serde(default = "listed")]
    pub subfolders: bool,
}

fn listed() -> bool {
    true
}

/// The regular files of one directory, sorted. `dir` is canonical and every path is `dir`
/// joined with a file name, so an asset's id does not depend on how its root was spelled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub dir: PathBuf,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum Problem {
    #[error("cannot list: {0}")]
    Unlistable(io::Error),
    #[error("cannot stat: {0}")]
    Unstattable(io::Error),
    #[error(transparent)]
    Sidecar(XmpError),
    #[error(transparent)]
    Edits(EditsError),
    #[error(transparent)]
    Exif(ExifError),
    #[error("{0}")]
    Damaged(&'static str),
}

/// Something the scan could not read or will not guess about. The scan keeps going.
#[derive(Debug, thiserror::Error)]
#[error("{}: {problem}", path.display())]
pub struct ScanWarning {
    pub path: PathBuf,
    pub problem: Problem,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scanned {
    pub asset: Asset,
    pub meta: AssetMeta,
    pub file: FileStamp,
    /// Corroborates an original that comes back after a rename.
    pub key: Option<crate::PhotoKey>,
    /// Missing for a single file or when the JPEG could not be stat'ed.
    pub companion: Option<FileStamp>,
    /// Sampled before reading, so stale contents cannot carry a later write's timestamp.
    pub sidecar: Option<xmp::SidecarStamp>,
    pub metadata_readable: bool,
    /// Why this version must leave the sidecar's edits as they are, if it must.
    pub edits_lock: Option<EditsLock>,
}

/// Assets of one directory with their metadata. A large directory arrives as several batches
/// with the same `dir`.
#[derive(Debug)]
pub struct DirBatch {
    pub dir: PathBuf,
    pub assets: Vec<Scanned>,
    pub warnings: Vec<ScanWarning>,
}

/// Directories under `roots`, depth first in name order, each visited once even when roots
/// overlap or symlinks loop. Entries whose name starts with a dot are skipped, which also
/// keeps macOS `._` resource forks out of the library.
pub fn walk(roots: &[Root]) -> Walk {
    Walk {
        pending: roots
            .iter()
            .rev()
            .map(|root| (root.path.clone(), root.subfolders))
            .collect(),
        visited: HashSet::new(),
        recursed: HashSet::new(),
    }
}

pub struct Walk {
    pending: Vec<(PathBuf, bool)>,
    visited: HashSet<PathBuf>,
    recursed: HashSet<PathBuf>,
}

impl Iterator for Walk {
    type Item = Result<Listing, ScanWarning>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (path, recurse) = self.pending.pop()?;
            let unlistable = |e| ScanWarning {
                path: path.clone(),
                problem: Problem::Unlistable(e),
            };
            let dir = match fs::canonicalize(&path) {
                Ok(dir) => dir,
                Err(e) => return Some(Err(unlistable(e))),
            };
            let first = self.visited.insert(dir.clone());
            let descend = recurse && self.recursed.insert(dir.clone());
            if !first && !descend {
                continue;
            }
            let (files, subdirs) = match list(&dir, |_| true) {
                Ok(entries) => entries,
                Err(e) => return Some(Err(unlistable(e))),
            };
            if descend {
                self.pending
                    .extend(subdirs.into_iter().rev().map(|d| (d, true)));
            }
            if first {
                return Some(Ok(Listing { dir, files }));
            }
        }
    }
}

/// The regular files and the folders in `dir`, sorted, with symlinks followed. A pipe, socket,
/// or device is neither, whatever its name, and opening one could wait forever.
fn list(dir: &Path, include: impl Fn(&OsStr) -> bool) -> io::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut files = Vec::new();
    let mut subdirs = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.as_encoded_bytes().starts_with(b".") || !include(&name) {
            continue;
        }
        let path = dir.join(name);
        let mut kind = entry.file_type()?;
        if kind.is_symlink() {
            match fs::metadata(&path) {
                Ok(target) => kind = target.file_type(),
                // Listed, so that the scan names the photo it cannot reach.
                Err(_) => {
                    files.push(path);
                    continue;
                }
            }
        }
        if kind.is_dir() {
            subdirs.push(path);
        } else if kind.is_file() {
            files.push(path);
        }
    }
    files.sort();
    subdirs.sort();
    Ok((files, subdirs))
}

// A capital sigma can lowercase differently at the end of a stem and before
// an extension. Admit both forms here and let group_into_assets decide ownership.
fn lookup_key(name: &OsStr) -> Vec<u8> {
    let folded = fold_name(name);
    if let Ok(text) = std::str::from_utf8(&folded)
        && text.contains('ς')
    {
        return text.replace('ς', "σ").into_bytes();
    }
    folded
}

/// The asset `path` belongs to, found by grouping its directory, so a RAW finds its JPEG and
/// either half of a pair finds the pair. `None` for a file Crema does not list. The name may
/// be spelled in another case or Unicode normalization than the directory lists it, as a
/// shell on a case-insensitive filesystem hands it over; the listed spelling wins.
pub fn asset_of(path: &Path) -> io::Result<Option<Asset>> {
    // A bare file name's parent is the empty path, which names no folder.
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let dir = fs::canonicalize(parent.unwrap_or(Path::new(".")))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a file path"))?;
    let path = dir.join(name);
    if !path.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no such file"));
    }
    // Only the stem itself, its siblings and their sidecars can affect this group.
    let stem = lookup_key(path.file_stem().unwrap_or_default());
    let (files, _) = list(&dir, |candidate| {
        let folded;
        let bytes = if candidate.is_ascii() {
            candidate.as_encoded_bytes()
        } else {
            folded = lookup_key(candidate);
            &folded
        };
        bytes
            .split_at_checked(stem.len())
            .is_some_and(|(prefix, suffix)| {
                prefix.eq_ignore_ascii_case(&stem)
                    && (suffix.is_empty() || suffix.starts_with(b"."))
            })
    })?;
    let assets = group_into_assets(files);
    let holds = |asset: &Asset, same: &dyn Fn(&Path) -> bool| asset.files().any(|f| same(f.path()));
    let folded = fold_name(name);
    Ok(assets
        .iter()
        .find(|asset| holds(asset, &|p| p == path))
        .or_else(|| {
            assets.iter().find(|asset| {
                holds(asset, &|p| {
                    fold_name(p.file_name().unwrap_or_default()) == folded
                })
            })
        })
        .cloned())
}

/// Every asset of the folder `dir` itself.
pub fn assets_in(dir: &Path) -> io::Result<Vec<Asset>> {
    Ok(group_into_assets(list(dir, |_| true)?.0))
}

/// The assets that hold any of `photos`, with their metadata, a batch for each folder. A
/// photo that is not there is left out.
pub fn scan_photos(photos: &BTreeSet<PathBuf>) -> Vec<DirBatch> {
    let folders: BTreeSet<&Path> = photos.iter().filter_map(|photo| photo.parent()).collect();
    let mut batches = Vec::new();
    for dir in folders {
        let mut assets = match assets_in(dir) {
            Ok(assets) => assets,
            Err(error) => {
                batches.push(DirBatch::unreadable(ScanWarning {
                    path: dir.to_path_buf(),
                    problem: Problem::Unlistable(error),
                }));
                continue;
            }
        };
        assets.retain(|asset| asset.files().any(|file| photos.contains(file.path())));
        batches.push(read_assets(dir, assets));
    }
    batches
}

/// Walks `roots` and hands each directory's assets to `on_batch` as they are read, at most
/// `BATCH_ASSETS` at a time, so a caller can show results before the whole library is read.
/// Metadata within a batch is read in parallel. An empty directory produces no batch. The scan
/// ends early, reading nothing more, when `on_batch` breaks.
pub fn scan(roots: &[Root], mut on_batch: impl FnMut(DirBatch) -> ControlFlow<()>) {
    for listing in walk(roots) {
        let next = match listing {
            Ok(listing) => scan_dir(listing, &mut on_batch),
            Err(warning) => on_batch(DirBatch::unreadable(warning)),
        };
        if next.is_break() {
            return;
        }
    }
}

impl DirBatch {
    fn unreadable(warning: ScanWarning) -> Self {
        Self {
            dir: warning.path.clone(),
            assets: Vec::new(),
            warnings: vec![warning],
        }
    }
}

/// A camera folder can hold thousands of files, so a directory is delivered in batches of
/// this many assets rather than all at once.
pub const BATCH_ASSETS: usize = 256;

fn scan_dir(
    listing: Listing,
    on_batch: &mut impl FnMut(DirBatch) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let mut assets = group_into_assets(listing.files).into_iter().peekable();
    while assets.peek().is_some() {
        let chunk = assets.by_ref().take(BATCH_ASSETS).collect();
        on_batch(read_assets(&listing.dir, chunk))?;
    }
    ControlFlow::Continue(())
}

fn read_assets(dir: &Path, assets: Vec<Asset>) -> DirBatch {
    let read: Vec<(Option<Scanned>, Vec<ScanWarning>)> =
        assets.into_par_iter().map(read_asset).collect();
    let mut scanned = Vec::with_capacity(read.len());
    let mut warnings = Vec::new();
    for (asset, asset_warnings) in read {
        scanned.extend(asset);
        warnings.extend(asset_warnings);
    }
    DirBatch {
        dir: dir.to_path_buf(),
        assets: scanned,
        warnings,
    }
}

/// Rating, flag, keywords, and edits from the sidecar (or the embedded packet), capture date and camera
/// from EXIF. Unreadable parts fall back to defaults with a warning; an asset whose primary
/// file cannot be stat'ed is dropped, since it vanished after the listing.
fn read_asset(asset: Asset) -> (Option<Scanned>, Vec<ScanWarning>) {
    let mut warnings = Vec::new();
    let primary = asset.primary().path();
    let file = match FileStamp::read(primary) {
        Ok(read) => read,
        Err(e) => {
            let warning = ScanWarning {
                path: primary.to_path_buf(),
                problem: Problem::Unstattable(e),
            };
            return (None, vec![warning]);
        }
    };

    let companion = asset.files().nth(1).and_then(|jpeg| {
        FileStamp::read(jpeg.path())
            .map_err(|error| {
                warnings.push(ScanWarning {
                    path: jpeg.path().to_path_buf(),
                    problem: Problem::Unstattable(error),
                });
            })
            .ok()
    });
    let mut stamp = xmp::sidecar_stamp(&asset);
    let mut metadata_readable = true;
    let sidecar = xmp::read_tracked(&asset, &mut stamp).unwrap_or_else(|e| {
        stamp = Some(xmp::SidecarStamp::Unverified(None));
        metadata_readable = false;
        warnings.push(ScanWarning {
            path: asset.sidecar_path(),
            problem: Problem::Sidecar(e),
        });
        xmp::Sidecar::default()
    });
    let edits_lock = sidecar.edits_lock();
    let edits = sidecar.edits.unwrap_or_else(|e| {
        warnings.push(ScanWarning {
            path: asset.sidecar_path(),
            problem: Problem::Edits(e),
        });
        EditParams::default()
    });
    let problem = |problem| ScanWarning {
        path: primary.to_path_buf(),
        problem,
    };
    let exif = match read_shot_info(primary) {
        Ok(exif) => {
            warnings.extend(raw_cut_short(primary).map(|reason| problem(Problem::Damaged(reason))));
            exif
        }
        Err(e) => {
            warnings.push(problem(Problem::Exif(e)));
            Default::default()
        }
    };

    let key = crate::PhotoKey::covers(file.size)
        .then(|| crate::PhotoKey::of(primary).ok())
        .flatten()
        .filter(|_| FileStamp::read(primary).ok() == Some(file));
    let meta = AssetMeta {
        rating: sidecar.rating,
        flag: sidecar.flag,
        keywords: sidecar.keywords,
        edits,
        captured: exif.captured,
        modified: file.modified,
        size: file.size,
        camera: exif.camera,
        exposure: exif.exposure,
    };
    (
        Some(Scanned {
            asset,
            meta,
            file,
            key,
            companion,
            sidecar: stamp,
            metadata_readable,
            edits_lock,
        }),
        warnings,
    )
}
