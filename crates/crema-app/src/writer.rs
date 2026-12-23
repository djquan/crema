use std::collections::{HashMap, HashSet};
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crema_core::{Asset, AssetId};
use crema_io::xmp::{self, Sidecar, SidecarChange, XmpError};
use crema_library::{FileStamp, panic_message};

/// Folders written at once. A folder whose lock another process holds, or whose disk
/// stalls, holds up only its own writes while the others carry on.
const WORKERS: usize = 4;

/// The outcome of one sidecar write. `seq` is the newest request the write included.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub id: AssetId,
    pub seq: u64,
    /// What the sidecar holds after the write, merged with what other apps wrote, and its
    /// mtime.
    pub result: Result<(Box<Sidecar>, Option<SystemTime>), WriteFailure>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WriteFailure {
    pub reason: String,
    pub cause: Cause,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// May pass on a retry: a lock held elsewhere, a full disk, a permission fixed later.
    Failed,
    /// The sidecar's folder is gone, as when its volume was ejected.
    FolderMissing,
    /// Another file has the photo's name now, as on a memory card used again.
    Replaced,
    /// The sidecar's edits were written by a newer Crema or cannot be read, so this
    /// version must not replace them. Its rating, flag, and keywords can still be written.
    EditsLocked,
}

/// Threads that write sidecars, keyed by asset. Requests for an asset that arrive within
/// `debounce` of each other merge into one write, the newest value of each property winning.
/// A folder is written by one thread at a time, so no two writes ever touch the same file at
/// once.
pub struct SidecarWriter {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    debounce: Duration,
    write: WriteBatch,
}

/// Writes one folder's jobs, a result for each: `xmp::write_batch`.
type WriteBatch = fn(&[(&Asset, &SidecarChange)]) -> Vec<Result<Sidecar, XmpError>>;

#[derive(Default)]
struct State {
    pending: HashMap<AssetId, Job>,
    /// Folders a thread is writing now.
    busy: HashSet<PathBuf>,
    /// Every job is due at once, as while quitting.
    urgent: bool,
    closing: bool,
}

struct Job {
    asset: Asset,
    folder: PathBuf,
    change: SidecarChange,
    /// Write only while the photo is this file.
    file: Option<FileStamp>,
    seq: u64,
    due: Instant,
}

impl Job {
    /// Whether another file took the photo's name. One that is away may come back.
    fn replaced(&self) -> bool {
        let now = FileStamp::read(self.asset.primary().path());
        self.file
            .is_some_and(|file| now.is_ok_and(|now| now != file))
    }
}

impl SidecarWriter {
    pub fn new(
        debounce: Duration,
        done: impl Fn(Written) + Send + Sync + 'static,
    ) -> SidecarWriter {
        SidecarWriter::writing_with(xmp::write_batch, debounce, done)
    }

    fn writing_with(
        write: WriteBatch,
        debounce: Duration,
        done: impl Fn(Written) + Send + Sync + 'static,
    ) -> SidecarWriter {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
            debounce,
            write,
        });
        let done = Arc::new(done);
        let threads = (0..WORKERS)
            .map(|_| {
                let shared = Arc::clone(&shared);
                let done = Arc::clone(&done);
                thread::spawn(move || run(&shared, &*done))
            })
            .collect();
        SidecarWriter { shared, threads }
    }

    /// With `file` the change is refused if the photo is another file by then.
    pub fn submit(
        &self,
        id: AssetId,
        asset: Asset,
        change: SidecarChange,
        file: Option<FileStamp>,
        seq: u64,
    ) {
        let due = Instant::now() + self.shared.debounce;
        let mut state = lock(&self.shared);
        match state.pending.get_mut(&id) {
            Some(job) => {
                job.change = std::mem::take(&mut job.change).then(change);
                job.folder = folder_of(&asset);
                job.asset = asset;
                job.file = file.or(job.file);
                job.seq = job.seq.max(seq);
                job.due = due;
            }
            None => {
                state.pending.insert(
                    id,
                    Job {
                        folder: folder_of(&asset),
                        asset,
                        change,
                        file,
                        seq,
                        due,
                    },
                );
            }
        }
        drop(state);
        self.shared.wake.notify_all();
    }

    /// Writes everything pending, and everything submitted from now on, without waiting
    /// out the debounce.
    pub fn flush(&self) {
        lock(&self.shared).urgent = true;
        self.shared.wake.notify_all();
    }

    /// Stops without writing what is pending or waiting for a write that is running. A
    /// write cut short by the process ending leaves the old sidecar, since every write
    /// replaces the file atomically.
    pub fn abandon(mut self) {
        {
            let mut state = lock(&self.shared);
            state.pending.clear();
            state.closing = true;
        }
        self.shared.wake.notify_all();
        self.threads.clear();
    }

    fn close(&mut self) {
        lock(&self.shared).closing = true;
        self.shared.wake.notify_all();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for SidecarWriter {
    /// A rating must not be lost on quit, so dropping flushes like `finish`.
    fn drop(&mut self) {
        self.close();
    }
}

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.state.lock().expect("sidecar writer lock")
}

fn folder_of(asset: &Asset) -> PathBuf {
    asset
        .sidecar_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

fn run(shared: &Shared, done: &(impl Fn(Written) + ?Sized)) {
    loop {
        let (folder, jobs) = {
            let mut state = lock(shared);
            loop {
                let now = Instant::now();
                let hurry = state.urgent || state.closing;
                let next = state
                    .pending
                    .values()
                    .filter(|job| !state.busy.contains(&job.folder))
                    .min_by_key(|job| job.due)
                    .map(|job| (job.folder.clone(), job.due));
                match next {
                    Some((folder, due)) if hurry || due <= now => {
                        let ids: Vec<AssetId> = state
                            .pending
                            .iter()
                            .filter(|(_, job)| job.folder == folder && (hurry || job.due <= now))
                            .map(|(&id, _)| id)
                            .collect();
                        let jobs: Vec<(AssetId, Job)> = ids
                            .into_iter()
                            .filter_map(|id| state.pending.remove(&id).map(|job| (id, job)))
                            .collect();
                        state.busy.insert(folder.clone());
                        break (folder, jobs);
                    }
                    Some((_, due)) => {
                        state = shared
                            .wake
                            .wait_timeout(state, due - now)
                            .expect("sidecar writer lock")
                            .0;
                    }
                    None if state.closing && state.pending.is_empty() => return,
                    None => state = shared.wake.wait(state).expect("sidecar writer lock"),
                }
            }
        };
        let (replaced, jobs): (Vec<_>, Vec<_>) =
            jobs.into_iter().partition(|(_, job)| job.replaced());
        let batch: Vec<(&Asset, &SidecarChange)> = jobs
            .iter()
            .map(|(_, job)| (&job.asset, &job.change))
            .collect();
        // A panic must not leave the folder busy, which would hold its writes back for good
        // and hang quit waiting for them.
        let results = match panic::catch_unwind(AssertUnwindSafe(|| (shared.write)(&batch))) {
            Ok(results) => jobs
                .iter()
                .zip(results)
                .map(|((_, job), result)| outcome(job, result))
                .collect(),
            Err(payload) => {
                let failure = WriteFailure {
                    reason: format!(
                        "writing the sidecar crashed: {}",
                        panic_message(payload.as_ref())
                    ),
                    cause: Cause::Failed,
                };
                vec![Err(failure); jobs.len()]
            }
        };
        let refused = replaced.into_iter().map(|job| {
            let failure = WriteFailure {
                reason: "another file has its name now".into(),
                cause: Cause::Replaced,
            };
            (job, Err(failure))
        });
        let delivered = panic::catch_unwind(AssertUnwindSafe(|| {
            for ((id, job), result) in jobs.into_iter().zip(results).chain(refused) {
                done(Written {
                    id,
                    seq: job.seq,
                    result,
                });
            }
        }));
        lock(shared).busy.remove(&folder);
        shared.wake.notify_all();
        if let Err(payload) = delivered {
            panic::resume_unwind(payload);
        }
    }
}

fn outcome(
    job: &Job,
    result: Result<Sidecar, XmpError>,
) -> Result<(Box<Sidecar>, Option<SystemTime>), WriteFailure> {
    match result {
        Ok(sidecar) => {
            let mtime = fs::metadata(job.asset.sidecar_path())
                .and_then(|m| m.modified())
                .ok();
            Ok((Box::new(sidecar), mtime))
        }
        Err(e) => Err(WriteFailure {
            reason: reason(&e),
            cause: match e {
                XmpError::EditsLocked(_) => Cause::EditsLocked,
                _ if !job.folder.is_dir() => Cause::FolderMissing,
                _ => Cause::Failed,
            },
        }),
    }
}

/// Why a write failed, in words for the person and without the sidecar's path: the file it
/// was for is shown beside it, and failures with one cause read alike.
fn reason(error: &XmpError) -> String {
    use std::io::ErrorKind;
    match error {
        XmpError::Io { source, .. } => match source.kind() {
            ErrorKind::PermissionDenied => {
                "permission denied: the sidecar or its folder is read-only".into()
            }
            ErrorKind::ReadOnlyFilesystem => "the volume is read-only".into(),
            ErrorKind::StorageFull => "the disk is full".into(),
            ErrorKind::NotFound => "the photo is not there any more".into(),
            _ => source.to_string(),
        },
        XmpError::NotUtf8(_) => "the sidecar is not UTF-8 text".into(),
        XmpError::Empty(_) => {
            "the sidecar is empty; another program may be writing it, else delete it".into()
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, asset_at};
    use crema_core::{Flag, Rating};
    use std::sync::mpsc;

    fn rate(stars: u8) -> SidecarChange {
        SidecarChange {
            rating: Rating::new(stars),
            ..SidecarChange::default()
        }
    }

    fn flag(flag: Flag) -> SidecarChange {
        SidecarChange {
            flag: Some(flag),
            ..SidecarChange::default()
        }
    }

    #[test]
    fn requests_within_the_debounce_merge_into_one_write() {
        let dir = TempDir::new("writer-merge");
        let asset = asset_at(&dir.copy("IMG_4002.JPG"));
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::from_secs(60), move |w| tx.send(w).unwrap());
        writer.submit(asset.id(), asset.clone(), rate(2), None, 1);
        writer.submit(asset.id(), asset.clone(), flag(Flag::Picked), None, 2);
        writer.submit(asset.id(), asset.clone(), rate(4), None, 3);
        drop(writer);

        let written: Vec<Written> = rx.into_iter().collect();
        assert_eq!(written.len(), 1, "{written:?}");
        assert_eq!(written[0].id, asset.id());
        assert_eq!(written[0].seq, 3);
        let (sidecar, mtime) = written[0].result.clone().unwrap();
        assert_eq!(
            sidecar.rating,
            Rating::new(4).unwrap(),
            "the result is what landed"
        );
        assert_eq!(
            mtime,
            Some(
                fs::metadata(asset.sidecar_path())
                    .unwrap()
                    .modified()
                    .unwrap()
            )
        );
        let sidecar = xmp::read(&asset).unwrap();
        assert_eq!(
            sidecar.rating,
            Rating::new(4).unwrap(),
            "the newest rating wins"
        );
        assert_eq!(
            sidecar.flag,
            Flag::Picked,
            "the flag from the middle request survives"
        );
    }

    #[test]
    fn keyword_changes_fold_together_and_other_properties_survive() {
        let dir = TempDir::new("writer-keywords");
        let asset = asset_at(&dir.copy("IMG_4002.JPG"));
        let paths = |names: &[&str]| {
            names
                .iter()
                .map(|n| crema_core::KeywordPath::parse(n).unwrap())
                .collect()
        };
        let keywords = |add: &[&str], remove: &[&str]| SidecarChange {
            keywords: xmp::KeywordChange {
                add: paths(add),
                remove: paths(remove),
            },
            ..SidecarChange::default()
        };
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::from_secs(60), move |w| tx.send(w).unwrap());
        writer.submit(
            asset.id(),
            asset.clone(),
            keywords(&["Beach", "Dog"], &[]),
            None,
            1,
        );
        writer.submit(asset.id(), asset.clone(), rate(3), None, 2);
        writer.submit(
            asset.id(),
            asset.clone(),
            keywords(&["Animals > Dog"], &["Dog"]),
            None,
            3,
        );
        drop(writer);

        assert_eq!(rx.into_iter().count(), 1, "one write");
        let sidecar = xmp::read(&asset).unwrap();
        assert_eq!(sidecar.rating, Rating::new(3).unwrap());
        let read: Vec<String> = sidecar.keywords.iter().map(ToString::to_string).collect();
        assert_eq!(read, ["Animals > Dog", "Beach"]);
    }

    #[test]
    fn different_assets_get_their_own_writes() {
        let dir = TempDir::new("writer-keyed");
        let a = asset_at(&dir.copy("IMG_4002.JPG"));
        let b = asset_at(&dir.copy("IMG_4095.DNG"));
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |w| tx.send(w).unwrap());
        writer.submit(a.id(), a.clone(), rate(1), None, 1);
        writer.submit(b.id(), b.clone(), flag(Flag::Rejected), None, 2);
        drop(writer);

        let mut ids: Vec<AssetId> = rx.into_iter().map(|w| w.id).collect();
        ids.sort();
        let mut expected = vec![a.id(), b.id()];
        expected.sort();
        assert_eq!(ids, expected);
        assert_eq!(xmp::read(&a).unwrap().rating, Rating::new(1).unwrap());
        assert_eq!(xmp::read(&b).unwrap().flag, Flag::Rejected);
    }

    #[test]
    fn a_zero_debounce_writes_without_waiting_for_finish() {
        let dir = TempDir::new("writer-prompt");
        let asset = asset_at(&dir.copy("IMG_4002.JPG"));
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |w| tx.send(w).unwrap());
        writer.submit(asset.id(), asset.clone(), rate(5), None, 7);
        let written = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!((written.id, written.seq), (asset.id(), 7));
        assert_eq!(xmp::read(&asset).unwrap().rating, Rating::MAX);
        drop(writer);
    }

    #[test]
    fn a_failed_write_reports_its_error() {
        let dir = TempDir::new("writer-fail");
        let path = dir.copy("IMG_4002.JPG");
        let asset = asset_at(&path);
        fs::create_dir(asset.sidecar_path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |w| tx.send(w).unwrap());
        writer.submit(asset.id(), asset.clone(), rate(3), None, 1);
        drop(writer);
        let written = rx.recv().unwrap();
        assert!(written.result.is_err(), "{written:?}");
    }

    #[test]
    fn a_write_that_panics_fails_its_jobs_and_frees_its_folder() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static PANICKED: AtomicBool = AtomicBool::new(false);
        fn panics_once(batch: &[(&Asset, &SidecarChange)]) -> Vec<Result<Sidecar, XmpError>> {
            if !PANICKED.swap(true, Ordering::SeqCst) {
                panic!("boom");
            }
            xmp::write_batch(batch)
        }
        let dir = TempDir::new("writer-panic");
        let a = asset_at(&dir.copy("IMG_4002.JPG"));
        let (tx, rx) = mpsc::channel();
        let writer =
            SidecarWriter::writing_with(panics_once, Duration::ZERO, move |w| tx.send(w).unwrap());
        writer.submit(a.id(), a.clone(), rate(1), None, 1);
        let failed = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            failed.result,
            Err(WriteFailure {
                reason: "writing the sidecar crashed: boom".into(),
                cause: Cause::Failed,
            })
        );
        writer.submit(a.id(), a.clone(), rate(2), None, 2);
        let saved = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(saved.result.is_ok(), "the folder is free again: {saved:?}");
        assert_eq!(xmp::read(&a).unwrap().rating, Rating::new(2).unwrap());
        let quitting = Instant::now();
        drop(writer);
        assert!(
            quitting.elapsed() < Duration::from_secs(5),
            "quit does not hang"
        );
    }

    #[test]
    fn a_folder_locked_by_another_process_holds_up_only_its_own_writes() {
        let dir = TempDir::new("writer-locked");
        let (x, y) = (dir.path().join("x"), dir.path().join("y"));
        fs::create_dir(&x).unwrap();
        fs::create_dir(&y).unwrap();
        let a = asset_at(&copy_into(&x, "IMG_4002.JPG"));
        let b = asset_at(&copy_into(&y, "IMG_4002.JPG"));
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |w| tx.send(w).unwrap());
        // Declared after the writer, so a failing assertion drops it first and the
        // writer's flush on drop cannot wait on it forever.
        let holder = fs::File::open(&x).unwrap();
        holder.lock().unwrap();
        writer.submit(a.id(), a.clone(), rate(1), None, 1);
        writer.submit(b.id(), b.clone(), rate(2), None, 2);
        let first = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(first.id, b.id(), "the unlocked folder is written first");
        assert!(first.result.is_ok(), "{first:?}");
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "the locked folder waits for its lock"
        );
        assert!(!a.sidecar_path().exists());

        holder.unlock().unwrap();
        let second = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(second.id, a.id());
        assert!(second.result.is_ok(), "{second:?}");
        assert_eq!(xmp::read(&a).unwrap().rating, Rating::new(1).unwrap());
        assert_eq!(xmp::read(&b).unwrap().rating, Rating::new(2).unwrap());
    }

    #[test]
    fn a_write_into_a_vanished_folder_says_the_folder_is_missing() {
        let dir = TempDir::new("writer-gone");
        let folder = dir.path().join("volume");
        fs::create_dir(&folder).unwrap();
        let asset = asset_at(&copy_into(&folder, "IMG_4002.JPG"));
        fs::remove_dir_all(&folder).unwrap();
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |w| tx.send(w).unwrap());
        writer.submit(asset.id(), asset.clone(), rate(3), None, 1);
        drop(writer);
        let failure = rx.recv().unwrap().result.unwrap_err();
        assert_eq!(failure.cause, Cause::FolderMissing, "{failure:?}");

        let read_only = TempDir::new("writer-dir-sidecar");
        let asset = asset_at(&read_only.copy("IMG_4002.JPG"));
        fs::create_dir(asset.sidecar_path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |w| tx.send(w).unwrap());
        writer.submit(asset.id(), asset.clone(), rate(3), None, 1);
        drop(writer);
        let failure = rx.recv().unwrap().result.unwrap_err();
        assert_eq!(
            failure.cause,
            Cause::Failed,
            "the folder is there: {failure:?}"
        );
    }

    const NEWER_EDITS: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crema="https://crema.photo/ns/1.0/" xmp:Rating="1" crema:Version="4" crema:Edits="{}"/></rdf:RDF></x:xmpmeta>"#;

    fn failure_of(asset: &Asset, change: SidecarChange) -> WriteFailure {
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |w| tx.send(w).unwrap());
        writer.submit(asset.id(), asset.clone(), change, None, 1);
        drop(writer);
        rx.recv().unwrap().result.unwrap_err()
    }

    #[test]
    fn refusals_say_why_in_words() {
        let dir = TempDir::new("writer-reasons");
        let asset = asset_at(&dir.copy("IMG_4002.JPG"));
        fs::write(asset.sidecar_path(), NEWER_EDITS).unwrap();
        let edits = SidecarChange {
            edits: Some(crema_core::EditParams::default()),
            ..SidecarChange::default()
        };
        let failure = failure_of(&asset, edits);
        assert_eq!(failure.cause, Cause::EditsLocked);
        assert_eq!(
            failure.reason,
            "the sidecar's edits were written by a newer Crema (version 4) and can only be read"
        );

        fs::write(asset.sidecar_path(), "").unwrap();
        let failure = failure_of(&asset, rate(2));
        assert_eq!(
            (failure.cause, failure.reason.as_str()),
            (
                Cause::Failed,
                "the sidecar is empty; another program may be writing it, else delete it"
            )
        );

        fs::write(asset.sidecar_path(), NEWER_EDITS).unwrap();
        let mut permissions = fs::metadata(asset.sidecar_path()).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(asset.sidecar_path(), permissions).unwrap();
        let failure = failure_of(&asset, rate(2));
        assert_eq!(
            failure.reason,
            "permission denied: the sidecar or its folder is read-only"
        );
    }

    #[test]
    fn flush_writes_at_once_instead_of_after_the_debounce() {
        let dir = TempDir::new("writer-flush");
        let asset = asset_at(&dir.copy("IMG_4002.JPG"));
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::from_secs(600), move |w| tx.send(w).unwrap());
        writer.submit(asset.id(), asset.clone(), rate(4), None, 1);
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        writer.flush();
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap().seq, 1);
        writer.submit(asset.id(), asset.clone(), rate(5), None, 2);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)).unwrap().seq,
            2,
            "a write after a flush skips the debounce too"
        );
        assert_eq!(xmp::read(&asset).unwrap().rating, Rating::MAX);
        drop(writer);
    }

    #[test]
    fn abandoning_drops_pending_writes_without_writing_them() {
        let dir = TempDir::new("writer-abandon");
        let asset = asset_at(&dir.copy("IMG_4002.JPG"));
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::from_secs(600), move |w| tx.send(w).unwrap());
        writer.submit(asset.id(), asset.clone(), rate(2), None, 1);
        writer.abandon();
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        assert!(!asset.sidecar_path().exists());
    }

    fn copy_into(folder: &Path, name: &str) -> PathBuf {
        let dest = folder.join(name);
        fs::copy(crate::testing::fixture(name), &dest).unwrap();
        dest
    }

    #[test]
    fn dropping_flushes_pending_writes() {
        let dir = TempDir::new("writer-drop");
        let asset = asset_at(&dir.copy("IMG_4002.JPG"));
        let writer = SidecarWriter::new(Duration::from_secs(60), |_| {});
        writer.submit(asset.id(), asset.clone(), rate(2), None, 1);
        drop(writer);
        assert_eq!(xmp::read(&asset).unwrap().rating, Rating::new(2).unwrap());
    }
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    use crate::testing::{TempDir, asset_at};
    use crema_core::Rating;
    use std::sync::mpsc;

    #[test]
    fn a_folders_write_acknowledgements_arrive_in_write_order() {
        let dir = TempDir::new("writer-order");
        let path = dir.path().join("A.JPG");
        image::RgbImage::from_pixel(8, 8, image::Rgb([80, 90, 100]))
            .save(&path)
            .unwrap();
        let asset = asset_at(&path);
        let (entered, blocked) = mpsc::channel();
        let (go, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |written| {
            if written.seq == 1 {
                entered.send(()).unwrap();
                wait.lock().unwrap().recv().unwrap();
            }
            tx.send(written).unwrap();
        });
        let rate = |n| SidecarChange {
            rating: Rating::new(n),
            ..Default::default()
        };
        writer.submit(asset.id(), asset.clone(), rate(1), None, 1);
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        writer.submit(asset.id(), asset.clone(), rate(2), None, 2);
        let early = rx.recv_timeout(Duration::from_millis(200)).ok();
        go.send(()).unwrap();
        drop(writer);
        let order: Vec<u64> = early.into_iter().chain(rx).map(|w| w.seq).collect();
        assert_eq!(
            order,
            [1, 2],
            "a newer save must not be acknowledged before an older one"
        );
        assert_eq!(xmp::read(&asset).unwrap().rating.stars(), 2);
    }

    #[test]
    fn a_panicked_acknowledgement_does_not_leave_the_folder_busy() {
        let dir = TempDir::new("writer-ack-panic");
        let path = dir.path().join("A.JPG");
        image::RgbImage::from_pixel(8, 8, image::Rgb([80, 90, 100]))
            .save(&path)
            .unwrap();
        let asset = asset_at(&path);
        let (entered, failed) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |written| {
            if written.seq == 1 {
                entered.send(()).unwrap();
                panic!("the consumer panicked");
            }
            tx.send(written).unwrap();
        });
        let rate = |n| SidecarChange {
            rating: Rating::new(n),
            ..Default::default()
        };
        writer.submit(asset.id(), asset.clone(), rate(1), None, 1);
        failed.recv_timeout(Duration::from_secs(5)).unwrap();
        writer.submit(asset.id(), asset.clone(), rate(2), None, 2);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().seq, 2);
        assert_eq!(xmp::read(&asset).unwrap().rating.stars(), 2);
        drop(writer);
    }
}
