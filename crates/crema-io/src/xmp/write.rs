//! Lock each destination folder, stage patches and recheck ownership before publication.

use crema_core::Asset;
use rayon::prelude::*;
use std::cell::OnceCell;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, io, thread};

use super::{
    MINIMAL_DOCUMENT, MOST_XMP_BYTES, Sidecar, SidecarChange, XmpError,
    atomic::{Flush, Temporary, parent_dir, sweep_stale_temps},
    ownership::{embedded_seed, follow_links, sidecar_for_write, source_file, written_at},
    parse, patch,
    patch::patch_with_source,
};
use crate::FileStamp;

/// Patches the asset's current document (see [`super::read`]) into its sidecar: a one-job
/// [`write_batch`]. Returns what the sidecar holds afterwards, which includes whatever
/// other apps wrote since the asset was last read.
pub fn write(asset: &Asset, change: &SidecarChange) -> Result<Sidecar, XmpError> {
    let job = Job::unbound(asset, change);
    write_batch(&[job]).pop().expect("one job")
}

/// Whether [`write()`] would take this change now, without making it. It goes as far as the
/// temporary file that a write renames into place, then removes it, so a read-only sidecar,
/// a folder that cannot be written, and a sidecar Crema must leave alone all say so here.
pub fn check_write(asset: &Asset, change: &SidecarChange) -> Result<(), XmpError> {
    let path = follow_links(&asset.sidecar_path())?;
    let dir = parent_dir(&path).to_path_buf();
    let _turn = lock_dir(&dir).map_err(|source| XmpError::Io { path: dir, source })?;
    let job = Job::unbound(asset, change);
    if let Prepared::Pending(mut saved) = stage(0, &job, &path, Flush::OnWrite)? {
        saved
            .temp
            .discard()
            .map_err(|source| XmpError::Io { path, source })?;
    }
    Ok(())
}

/// How long a writer waits for another process to finish with a directory before giving up.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// How long a writer waits for an empty sidecar to fill in before refusing to touch it.
const EMPTY_WAIT: Duration = Duration::from_secs(1);

/// Patches each job's change into its asset's sidecar, starting from a minimal document when
/// there is none; an old sidecar under another name, or else an embedded packet that can be
/// read, seeds the new one and stays as it was.
/// Results come back in job order, and one job's failure never fails another.
///
/// Each write is atomic and skipped when the document would not change. Writers take turns
/// on a sidecar's directory, so another process writing the same sidecar never loses this
/// change or has its own lost; a directory's jobs share one turn and one directory fsync. A
/// symlinked sidecar stays a link, and the file it points to is replaced.
///
/// A job waits up to ten seconds for a directory lock and one second for an empty
/// sidecar to fill in, since another app may be rewriting it in place. A timeout,
/// a read-only sidecar, or a mismatch with the expected photo or sidecar contents
/// leaves the sidecar unchanged.
pub fn write_batch(jobs: &[Job]) -> Vec<Result<Sidecar, XmpError>> {
    let mut results: Vec<Option<Result<Sidecar, XmpError>>> =
        (0..jobs.len()).map(|_| None).collect();
    let mut by_dir: BTreeMap<PathBuf, Vec<(usize, PathBuf)>> = BTreeMap::new();
    for (index, job) in jobs.iter().enumerate() {
        match follow_links(&job.asset.sidecar_path()) {
            Ok(path) => by_dir
                .entry(parent_dir(&path).to_owned())
                .or_default()
                .push((index, path)),
            Err(error) => results[index] = Some(Err(error)),
        }
    }
    let workers = OnceCell::new();
    let limit = staging_limit();
    for (dir, indices) in by_dir {
        let turn = match lock_dir(&dir) {
            Ok(turn) => turn,
            Err(e) => {
                for (index, _) in indices {
                    results[index] = Some(Err(XmpError::Io {
                        path: dir.clone(),
                        source: io::Error::new(e.kind(), e.to_string()),
                    }));
                }
                continue;
            }
        };
        sweep_stale_temps(&dir);
        // Keep disk waits off the image workers. A stalled volume must not occupy
        // the threads that other folders use to save.
        let pool = if cfg!(target_os = "linux") && indices.len() >= 16 && limit >= 4 {
            workers
                .get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads(4).build().ok())
                .as_ref()
        } else {
            None
        };
        let flush = if pool.is_some() {
            Flush::BeforeRename
        } else {
            Flush::OnWrite
        };
        let mut staged: Vec<Staged> = Vec::new();
        let mut destinations = HashSet::new();
        let mut bytes = 0;
        let mut written = false;
        for &(index, ref path) in &indices {
            let job = &jobs[index];
            let old = job
                .asset
                .old_sidecar_path()
                .and_then(|old| follow_links(&old).ok());
            if STAGED_FILES.load(Ordering::Relaxed) >= limit
                || bytes >= 8 << 20
                || destinations.contains(path)
                || old.is_some_and(|old| destinations.contains(&old))
            {
                written |= commit(&turn, &mut staged, jobs, &mut results, pool);
                destinations.clear();
                bytes = 0;
            }
            // ENFILE and EMFILE are 23 and 24 on Linux and macOS.
            let mut result = stage(index, job, path, flush);
            if !staged.is_empty()
                && let Err(XmpError::Io { source, .. }) = &result
                && matches!(source.raw_os_error(), Some(23 | 24))
            {
                written |= commit(&turn, &mut staged, jobs, &mut results, pool);
                destinations.clear();
                bytes = 0;
                result = stage(index, job, path, flush);
            }
            match result {
                Ok(Prepared::Pending(saved)) => {
                    destinations.insert(saved.path.clone());
                    bytes +=
                        saved.doc.len() + saved.original.as_ref().map_or(0, |(_, text)| text.len());
                    staged.push(saved);
                }
                Ok(Prepared::Unchanged(saved)) => results[index] = Some(Ok(*saved)),
                Err(error) => results[index] = Some(Err(error)),
            }
        }
        written |= commit(&turn, &mut staged, jobs, &mut results, pool);
        if written && let Err(error) = turn.sync_all() {
            for (index, _) in indices {
                if results[index].as_ref().is_some_and(Result::is_ok) {
                    results[index] = Some(Err(XmpError::Io {
                        path: jobs[index].asset.sidecar_path(),
                        source: io::Error::new(error.kind(), error.to_string()),
                    }));
                }
            }
        }
        drop(turn);
    }
    results
        .into_iter()
        .map(|r| r.expect("every job ran"))
        .collect()
}

/// One change for [`write_batch`].
#[derive(Clone, Copy)]
pub struct Job<'a> {
    pub asset: &'a Asset,
    pub change: &'a SidecarChange,
    /// The photo's file the change is for, if it is not for whichever one has the name.
    pub file: Option<FileStamp>,
    /// Whether the change may still go over what the sidecar holds, and since when it does.
    /// It is not asked if there is no sidecar.
    pub expects: Option<&'a Expects<'a>>,
}

/// See [`Job::expects`].
pub type Expects<'a> = dyn Fn(&Sidecar, Option<SystemTime>) -> bool + 'a;

impl<'a> Job<'a> {
    pub fn unbound(asset: &'a Asset, change: &'a SidecarChange) -> Job<'a> {
        Job {
            asset,
            change,
            file: None,
            expects: None,
        }
    }
}

// A writer can finish staging its current job before it sees another writer hit the limit.
static STAGED_FILES: AtomicUsize = AtomicUsize::new(0);

fn staging_limit() -> usize {
    const MAX: usize = 32;
    #[cfg(target_os = "linux")]
    {
        // Four folder writers can each need a lock, a photo and a temporary file
        // at the same time. Leave as much again for readers and the desktop.
        const RESERVED: usize = 24;
        static LIMIT: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
            let soft = fs::read_to_string("/proc/self/limits")
                .ok()
                .and_then(|limits| {
                    let row = limits
                        .lines()
                        .find_map(|line| line.strip_prefix("Max open files"))?;
                    row.split_whitespace().next()?.parse::<usize>().ok()
                });
            soft.map_or(MAX, |n| n.saturating_sub(RESERVED).clamp(1, MAX))
        });
        *LIMIT
    }
    #[cfg(not(target_os = "linux"))]
    MAX
}

/// A job's patched document in a temporary file beside its sidecar, waiting for [`commit`].
struct Staged {
    index: usize,
    photo: FileStamp,
    path: PathBuf,
    temp: Temporary,
    original: Option<(PathBuf, String)>,
    doc: String,
}

impl Drop for Staged {
    fn drop(&mut self) {
        STAGED_FILES.fetch_sub(1, Ordering::Relaxed);
    }
}

fn open_photo(asset: &Asset, file: Option<FileStamp>) -> Result<(fs::File, FileStamp), XmpError> {
    let photo = asset.primary().path();
    let error = |source| XmpError::Io {
        path: photo.to_path_buf(),
        source,
    };
    let handle = crate::open_regular(photo).map_err(error)?;
    let now = FileStamp::of_file(&handle).map_err(error)?;
    if file.is_some_and(|expected| now != expected) {
        return Err(XmpError::Replaced(photo.to_path_buf()));
    }
    Ok((handle, now))
}

enum Prepared {
    Unchanged(Box<Sidecar>),
    Pending(Staged),
}

/// Even a no-op must not acknowledge a stale version of the sidecar.
fn check_current(
    asset: &Asset,
    path: &Path,
    photo: FileStamp,
    original: Option<&(PathBuf, String)>,
) -> Result<(), XmpError> {
    if follow_links(&asset.sidecar_path())? != path
        || sidecar_for_write(asset, Duration::ZERO)?.as_ref() != original
    {
        return Err(XmpError::Outdated(path.to_owned()));
    }
    open_photo(asset, Some(photo))?;
    Ok(())
}

fn stage(index: usize, job: &Job, path: &Path, flush: Flush) -> Result<Prepared, XmpError> {
    let asset = job.asset;
    if follow_links(&asset.sidecar_path())? != path {
        return Err(XmpError::Outdated(path.to_owned()));
    }
    // Keep one descriptor available for the final photo and sidecar checks. If opening
    // the temporary runs out of handles, releasing this one lets the batch commit.
    let (_handle, photo) = open_photo(asset, job.file)?;
    let original = sidecar_for_write(asset, EMPTY_WAIT)?;
    let embedded = if original.is_none() {
        embedded_seed(asset)?
    } else {
        None
    };
    if let (Some(expects), Some((source, doc))) = (job.expects, &original)
        && !expects(&parse(doc)?, written_at(source))
    {
        return Err(XmpError::Outdated(path.to_owned()));
    }
    let current = original
        .as_ref()
        .map(|(_, text)| text.as_str())
        .or(embedded.as_deref());
    let patched = patch(current.unwrap_or(MINIMAL_DOCUMENT), job.change)?;
    if current == Some(patched.as_str()) {
        let saved = parse(&patched)?;
        check_current(asset, path, photo, original.as_ref())?;
        return Ok(Prepared::Unchanged(Box::new(saved)));
    }
    let source = source_file(asset);
    let doc = patch_with_source(&patched, &SidecarChange::default(), Some(&source))?;
    let error = |source| XmpError::Io {
        path: path.to_owned(),
        source,
    };
    if doc.len() as u64 > MOST_XMP_BYTES {
        return Err(error(crate::untrusted::too_large(MOST_XMP_BYTES)));
    }
    let temp = Temporary::write(path, doc.as_bytes(), 0o666, flush).map_err(error)?;
    STAGED_FILES.fetch_add(1, Ordering::Relaxed);
    Ok(Prepared::Pending(Staged {
        photo,
        original,
        temp,
        index,
        path: path.to_owned(),
        doc,
    }))
}

/// Renames the staged temporaries into place once the drive holds them, so a crash leaves
/// each sidecar old or new, and records each job's result. Returns whether any sidecar was
/// replaced, which leaves the directory needing an fsync.
///
/// Each temporary must reach storage before the directory flush. On Apple storage
/// O_SYNC writes let the whole batch share one expensive drive-cache flush.
fn commit(
    dir: &fs::File,
    staged: &mut Vec<Staged>,
    jobs: &[Job],
    results: &mut [Option<Result<Sidecar, XmpError>>],
    pool: Option<&rayon::ThreadPool>,
) -> bool {
    if staged.is_empty() {
        return false;
    }
    if let Some(pool) = pool {
        let synced: Vec<_> =
            pool.install(|| staged.par_iter_mut().map(|s| s.temp.sync()).collect());
        for (s, result) in staged.iter().zip(synced) {
            if let Err(source) = result {
                results[s.index] = Some(Err(XmpError::Io {
                    path: s.path.clone(),
                    source,
                }));
            }
        }
    }
    let flushed = dir.sync_all();
    let mut written = false;
    for mut s in staged.drain(..) {
        if results[s.index].is_some() {
            continue;
        }
        let job = &jobs[s.index];
        let error = |source| XmpError::Io {
            path: s.path.clone(),
            source,
        };
        let mut publish = || {
            if let Err(e) = &flushed {
                return Err(error(io::Error::new(e.kind(), e.to_string())));
            }
            let saved = parse(&s.doc)?;
            check_current(job.asset, &s.path, s.photo, s.original.as_ref())?;
            if !s.temp.matches(s.doc.as_bytes()).map_err(error)? {
                return Err(XmpError::Outdated(s.path.clone()));
            }
            s.temp.publish(&s.path).map_err(error)?;
            Ok(saved)
        };
        let result = publish();
        written |= result.is_ok();
        results[s.index] = Some(result);
    }
    written
}

/// An exclusive advisory lock on `dir`, held until the handle drops. Waits up to
/// [`LOCK_WAIT`] for another process to let go. Filesystems without locks are refused.
fn lock_dir(dir: &Path) -> io::Result<fs::File> {
    let handle = fs::File::open(dir)?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match handle.try_lock() {
            Ok(()) => return Ok(handle),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(fs::TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "another program has held this folder's lock for {} seconds; try again once it is done",
                        LOCK_WAIT.as_secs()
                    ),
                ));
            }
            Err(fs::TryLockError::Error(e)) if locks_unsupported(&e) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this filesystem cannot lock the folder; sidecars cannot be written safely",
                ));
            }
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Whether a lock error means the filesystem has no locks (NFS without lockd, some SMB
/// mounts) rather than a failure to report. ENOLCK is 77 on macOS and the BSDs, 37 on Linux.
fn locks_unsupported(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
    ) || e.raw_os_error() == Some(if cfg!(target_os = "linux") { 37 } else { 77 })
}
