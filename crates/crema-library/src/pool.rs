use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::fmt;
use std::ops::Range;
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use crema_core::AssetId;

/// Jobs keyed by asset, run on a fixed set of threads nearest-the-viewport first. Results
/// arrive on the receiver returned by `new`, tagged with the asset's id. A job that panics
/// arrives as `Err(JobPanicked)`, holding the job so the caller can tell which request it
/// was, and its worker carries on.
///
/// ```text
///   index:     6  7  8  9 [10 11] 12 13 14
///   distance:  4  3  2  1   0  0   1  2  3
///   kept:            |<- visible ± visible.len() ->|
/// ```
pub struct PriorityPool<J> {
    shared: Arc<Shared<J>>,
    workers: Vec<JoinHandle<()>>,
}

/// A job that panicked instead of returning a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobPanicked<J> {
    pub job: J,
    pub message: String,
}

impl<J> fmt::Display for JobPanicked<J> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the job panicked: {}", self.message)
    }
}

/// Where a pool's results arrive, tagged with their asset's id.
pub type PoolResults<J, R> = Receiver<(AssetId, Result<R, JobPanicked<J>>)>;

struct Shared<J> {
    state: Mutex<State<J>>,
    ready: Condvar,
}

struct State<J> {
    pending: HashMap<AssetId, Pending<J>>,
    /// Lazily deleted: an entry whose `seq` no longer matches `pending` is skipped.
    heap: BinaryHeap<Reverse<(usize, usize, u64, AssetId)>>,
    visible: Option<Range<usize>>,
    next_seq: u64,
    closing: Closing,
}

struct Pending<J> {
    index: usize,
    seq: u64,
    job: J,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Closing {
    Open,
    /// Run what is pending, then exit.
    Drain,
    /// Exit after the jobs in flight.
    Stop,
}

fn distance(visible: &Option<Range<usize>>, index: usize) -> usize {
    match visible {
        None => index,
        Some(v) if index < v.start => v.start - index,
        Some(v) if index >= v.end => index + 1 - v.end,
        Some(_) => 0,
    }
}

impl<J> State<J> {
    fn push(&mut self, id: AssetId, index: usize, seq: u64) {
        let distance = distance(&self.visible, index);
        self.heap.push(Reverse((distance, index, seq, id)));
    }

    fn pop(&mut self) -> Option<(AssetId, J)> {
        while let Some(Reverse((_, _, seq, id))) = self.heap.pop() {
            if self.pending.get(&id).is_some_and(|p| p.seq == seq) {
                return self.pending.remove(&id).map(|p| (id, p.job));
            }
        }
        None
    }
}

impl<J: Send + 'static> PriorityPool<J> {
    pub fn new<R: Send + 'static>(
        workers: usize,
        work: impl Fn(&J) -> R + Send + Sync + 'static,
    ) -> (PriorityPool<J>, PoolResults<J, R>) {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                pending: HashMap::new(),
                heap: BinaryHeap::new(),
                visible: None,
                next_seq: 0,
                closing: Closing::Open,
            }),
            ready: Condvar::new(),
        });
        let work = Arc::new(work);
        let (tx, rx) = mpsc::channel();
        let workers = (0..workers.max(1))
            .map(|_| {
                let (shared, work, tx) = (Arc::clone(&shared), Arc::clone(&work), tx.clone());
                thread::spawn(move || run(&shared, &*work, &tx))
            })
            .collect();
        (PriorityPool { shared, workers }, rx)
    }

    /// Queues `job` for the asset at grid position `index`, replacing any job for the same
    /// asset that has not started.
    pub fn request(&self, id: AssetId, index: usize, job: J) {
        let mut state = self.lock();
        let seq = state.next_seq;
        state.next_seq += 1;
        state.pending.insert(id, Pending { index, seq, job });
        state.push(id, index, seq);
        drop(state);
        self.shared.ready.notify_one();
    }

    /// Reorders waiting jobs by distance from `visible` and drops those further than one
    /// screen (`visible.len()` positions) above or below it. An empty `visible`, from a grid
    /// not laid out yet, has no screen to measure by and leaves the queue as it is.
    pub fn reprioritize(&self, visible: Range<usize>) {
        if visible.is_empty() {
            return;
        }
        let mut state = self.lock();
        let margin = visible.len();
        let visible = Some(visible);
        state
            .pending
            .retain(|_, p| distance(&visible, p.index) <= margin);
        state.visible = visible;
        let kept: Vec<(AssetId, usize, u64)> = state
            .pending
            .iter()
            .map(|(&id, p)| (id, p.index, p.seq))
            .collect();
        state.heap.clear();
        for (id, index, seq) in kept {
            state.push(id, index, seq);
        }
    }

    /// Drops every job that has not started.
    pub fn clear(&self) {
        let mut state = self.lock();
        state.pending.clear();
        state.heap.clear();
    }

    pub fn pending(&self) -> usize {
        self.lock().pending.len()
    }

    /// Runs everything still pending, then stops the workers and waits for them.
    pub fn finish(mut self) {
        self.close(Closing::Drain);
    }
}

impl<J> PriorityPool<J> {
    fn lock(&self) -> MutexGuard<'_, State<J>> {
        self.shared.state.lock().expect("pool state lock")
    }

    fn close(&mut self, how: Closing) {
        self.lock().closing = how;
        self.shared.ready.notify_all();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

impl<J> Drop for PriorityPool<J> {
    /// Discards pending jobs and waits for the ones in flight.
    fn drop(&mut self) {
        self.close(Closing::Stop);
    }
}

fn run<J, R>(
    shared: &Shared<J>,
    work: &impl Fn(&J) -> R,
    tx: &Sender<(AssetId, Result<R, JobPanicked<J>>)>,
) {
    loop {
        let (id, job) = {
            let mut state = shared.state.lock().expect("pool state lock");
            loop {
                if state.closing == Closing::Stop {
                    return;
                }
                if let Some(next) = state.pop() {
                    break next;
                }
                if state.closing == Closing::Drain {
                    return;
                }
                state = shared.ready.wait(state).expect("pool state lock");
            }
        };
        let result =
            panic::catch_unwind(AssertUnwindSafe(|| work(&job))).map_err(|payload| JobPanicked {
                job,
                message: payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "no message".to_string()),
            });
        if tx.send((id, result)).is_err() {
            return;
        }
    }
}

/// Workers for the thumbnail pool: half the cores, at least two. Most jobs read an embedded
/// preview or decode a JPEG on one thread; `ThumbCache` bounds the RAW develops among them.
pub fn thumb_workers() -> usize {
    thread::available_parallelism().map_or(2, |n| (n.get() / 2).max(2))
}
