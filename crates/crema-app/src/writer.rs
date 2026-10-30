use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crema_core::{Asset, AssetId};
use crema_io::xmp::{self, SidecarChange};

/// The outcome of one sidecar write. `seq` is the newest request the write included.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub id: AssetId,
    pub seq: u64,
    /// The sidecar's mtime after the write.
    pub result: Result<Option<SystemTime>, String>,
}

/// One thread that writes sidecars, keyed by asset. Requests for an asset that arrive within
/// `debounce` of each other merge into one write, the newest value of each property winning.
/// With a single writer, no two writes ever touch the same file at once.
pub struct SidecarWriter {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    debounce: Duration,
}

#[derive(Default)]
struct State {
    pending: HashMap<AssetId, Job>,
    closing: bool,
}

struct Job {
    asset: Asset,
    change: SidecarChange,
    seq: u64,
    due: Instant,
}

impl SidecarWriter {
    pub fn new(debounce: Duration, done: impl Fn(Written) + Send + 'static) -> SidecarWriter {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
            debounce,
        });
        let thread = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || run(&shared, &done))
        };
        SidecarWriter {
            shared,
            thread: Some(thread),
        }
    }

    pub fn submit(&self, id: AssetId, asset: Asset, change: SidecarChange, seq: u64) {
        let due = Instant::now() + self.shared.debounce;
        let mut state = lock(&self.shared);
        match state.pending.get_mut(&id) {
            Some(job) => {
                job.change = SidecarChange {
                    rating: change.rating.or(job.change.rating),
                    flag: change.flag.or(job.change.flag),
                    keywords: change.keywords.or(job.change.keywords.take()),
                    edits: change.edits.or(job.change.edits.take()),
                };
                job.asset = asset;
                job.seq = job.seq.max(seq);
                job.due = due;
            }
            None => {
                state.pending.insert(
                    id,
                    Job {
                        asset,
                        change,
                        seq,
                        due,
                    },
                );
            }
        }
        drop(state);
        self.shared.wake.notify_one();
    }

    /// Drops the writes waiting for `ids`, as for assets about to be trashed. A write
    /// already running finishes.
    pub fn cancel(&self, ids: &[AssetId]) {
        let mut state = lock(&self.shared);
        for id in ids {
            state.pending.remove(id);
        }
    }

    /// Writes everything pending without waiting out the debounce, then stops.
    pub fn finish(mut self) {
        self.close();
    }

    fn close(&mut self) {
        lock(&self.shared).closing = true;
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.take() {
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

fn run(shared: &Shared, done: &impl Fn(Written)) {
    loop {
        let (id, job) = {
            let mut state = lock(shared);
            loop {
                let now = Instant::now();
                let next = state
                    .pending
                    .iter()
                    .min_by_key(|(_, job)| job.due)
                    .map(|(&id, job)| (id, job.due));
                match next {
                    Some((id, due)) if state.closing || due <= now => {
                        let job = state.pending.remove(&id).expect("just found");
                        break (id, job);
                    }
                    Some((_, due)) => {
                        state = shared
                            .wake
                            .wait_timeout(state, due - now)
                            .expect("sidecar writer lock")
                            .0;
                    }
                    None if state.closing => return,
                    None => state = shared.wake.wait(state).expect("sidecar writer lock"),
                }
            }
        };
        let result = xmp::write(&job.asset, &job.change)
            .map(|()| {
                fs::metadata(job.asset.sidecar_path())
                    .and_then(|m| m.modified())
                    .ok()
            })
            .map_err(|e| e.to_string());
        done(Written {
            id,
            seq: job.seq,
            result,
        });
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
        writer.submit(asset.id(), asset.clone(), rate(2), 1);
        writer.submit(asset.id(), asset.clone(), flag(Flag::Picked), 2);
        writer.submit(asset.id(), asset.clone(), rate(4), 3);
        writer.finish();

        let written: Vec<Written> = rx.into_iter().collect();
        assert_eq!(written.len(), 1, "{written:?}");
        assert_eq!(written[0].id, asset.id());
        assert_eq!(written[0].seq, 3);
        let mtime = written[0].result.clone().unwrap();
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
    fn the_newest_keyword_set_wins_and_other_properties_survive() {
        let dir = TempDir::new("writer-keywords");
        let asset = asset_at(&dir.copy("IMG_4002.JPG"));
        let keywords = |names: &[&str]| SidecarChange {
            keywords: Some(
                names
                    .iter()
                    .map(|n| crema_core::KeywordPath::parse(n).unwrap())
                    .collect(),
            ),
            ..SidecarChange::default()
        };
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::from_secs(60), move |w| tx.send(w).unwrap());
        writer.submit(asset.id(), asset.clone(), keywords(&["Beach", "Dog"]), 1);
        writer.submit(asset.id(), asset.clone(), rate(3), 2);
        writer.submit(asset.id(), asset.clone(), keywords(&["Animals > Dog"]), 3);
        writer.finish();

        assert_eq!(rx.into_iter().count(), 1, "one write");
        let sidecar = xmp::read(&asset).unwrap();
        assert_eq!(sidecar.rating, Rating::new(3).unwrap());
        let read: Vec<String> = sidecar.keywords.iter().map(ToString::to_string).collect();
        assert_eq!(read, ["Animals > Dog"]);
    }

    #[test]
    fn different_assets_get_their_own_writes() {
        let dir = TempDir::new("writer-keyed");
        let a = asset_at(&dir.copy("IMG_4002.JPG"));
        let b = asset_at(&dir.copy("IMG_4095.DNG"));
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |w| tx.send(w).unwrap());
        writer.submit(a.id(), a.clone(), rate(1), 1);
        writer.submit(b.id(), b.clone(), flag(Flag::Rejected), 2);
        writer.finish();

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
        writer.submit(asset.id(), asset.clone(), rate(5), 7);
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
        writer.submit(asset.id(), asset.clone(), rate(3), 1);
        writer.finish();
        let written = rx.recv().unwrap();
        assert!(written.result.is_err(), "{written:?}");
    }

    #[test]
    fn a_cancelled_write_never_runs() {
        let dir = TempDir::new("writer-cancel");
        let a = asset_at(&dir.copy("IMG_4002.JPG"));
        let b = asset_at(&dir.copy("IMG_4095.DNG"));
        let (tx, rx) = mpsc::channel();
        let writer = SidecarWriter::new(Duration::from_secs(60), move |w| tx.send(w).unwrap());
        writer.submit(a.id(), a.clone(), rate(2), 1);
        writer.submit(b.id(), b.clone(), rate(3), 2);
        writer.cancel(&[a.id()]);
        writer.finish();
        let ids: Vec<AssetId> = rx.into_iter().map(|w| w.id).collect();
        assert_eq!(ids, [b.id()]);
        assert!(
            !a.sidecar_path().exists(),
            "no sidecar for the cancelled write"
        );
        assert_eq!(xmp::read(&b).unwrap().rating, Rating::new(3).unwrap());
    }

    #[test]
    fn dropping_flushes_pending_writes() {
        let dir = TempDir::new("writer-drop");
        let asset = asset_at(&dir.copy("IMG_4002.JPG"));
        let writer = SidecarWriter::new(Duration::from_secs(60), |_| {});
        writer.submit(asset.id(), asset.clone(), rate(2), 1);
        drop(writer);
        assert_eq!(xmp::read(&asset).unwrap().rating, Rating::new(2).unwrap());
    }
}
