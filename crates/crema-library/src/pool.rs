use std::any::Any;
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
/// A job whose light run says it needs a heavy one goes back in the queue at its place, and
/// no more than `Work::HEAVY` heavy runs go at once. The rest stay queued, where `clear`,
/// `reprioritize`, and a drop reach them, and every other worker keeps running light jobs.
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

/// A pool's result for one asset.
type Delivery<J, R> = (AssetId, Result<R, JobPanicked<J>>);

/// Where a pool's results arrive, tagged with their asset's id.
pub type PoolResults<J, R> = Receiver<Delivery<J, R>>;

/// What a pool's workers do with a job.
pub trait Work<J>: Send + Sync + 'static {
    type Output: Send + 'static;
    /// Heavy runs the pool lets go at once.
    const HEAVY: usize;
    /// Runs `job`, or returns `None` when only a heavy run can.
    fn light(&self, job: &J) -> Option<Self::Output>;
    fn heavy(&self, job: &J) -> Self::Output;
}

/// A plain function is all light work.
impl<J, R: Send + 'static, F: Fn(&J) -> R + Send + Sync + 'static> Work<J> for F {
    type Output = R;
    const HEAVY: usize = 0;

    fn light(&self, job: &J) -> Option<R> {
        Some(self(job))
    }

    fn heavy(&self, job: &J) -> R {
        self(job)
    }
}

struct Shared<J> {
    state: Mutex<State<J>>,
    ready: Condvar,
}

struct State<J> {
    pending: HashMap<AssetId, Pending<J>>,
    /// Light and heavy jobs, each nearest first. Lazily deleted: an entry whose `seq` no
    /// longer matches `pending` is skipped.
    queues: [BinaryHeap<Reverse<Key>>; 2],
    visible: Option<Range<usize>>,
    next_seq: u64,
    heavy_running: usize,
    heavy_limit: usize,
    /// Counts `clear` calls, so a light run that comes back after one queues nothing.
    clears: u64,
    closing: Closing,
}

/// (distance from the viewport, index, seq, asset).
type Key = (usize, usize, u64, AssetId);

struct Pending<J> {
    index: usize,
    seq: u64,
    run: Run,
    job: J,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Run {
    Light = 0,
    Heavy = 1,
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
    fn insert(&mut self, id: AssetId, index: usize, run: Run, job: J) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.pending.insert(
            id,
            Pending {
                index,
                seq,
                run,
                job,
            },
        );
        self.push(id, index, seq, run);
    }

    /// Whether a job at `index` lies within one screen of the viewport, as `reprioritize`
    /// keeps.
    fn near(&self, index: usize) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|v| distance(&self.visible, index) <= v.len())
    }

    fn push(&mut self, id: AssetId, index: usize, seq: u64, run: Run) {
        let distance = distance(&self.visible, index);
        self.queues[run as usize].push(Reverse((distance, index, seq, id)));
    }

    /// The nearest job a worker may start: any light one, or a heavy one while fewer than
    /// the limit run.
    fn pop(&mut self) -> Option<(AssetId, Pending<J>)> {
        for queue in &mut self.queues {
            while let Some(Reverse((_, _, seq, id))) = queue.peek()
                && self.pending.get(id).is_none_or(|p| p.seq != *seq)
            {
                queue.pop();
            }
        }
        let light = self.queues[Run::Light as usize].peek();
        let heavy = self.queues[Run::Heavy as usize]
            .peek()
            .filter(|_| self.heavy_running < self.heavy_limit);
        let run = match (light, heavy) {
            (Some(l), Some(h)) if h < l => Run::Heavy,
            (Some(_), _) => Run::Light,
            (None, Some(_)) => Run::Heavy,
            (None, None) => return None,
        };
        let Reverse((_, _, _, id)) = self.queues[run as usize].pop()?;
        if run == Run::Heavy {
            self.heavy_running += 1;
        }
        self.pending.remove(&id).map(|p| (id, p))
    }
}

impl<J: Send + 'static> PriorityPool<J> {
    pub fn new<W: Work<J>>(
        workers: usize,
        work: W,
    ) -> (PriorityPool<J>, PoolResults<J, W::Output>) {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                pending: HashMap::new(),
                queues: [BinaryHeap::new(), BinaryHeap::new()],
                visible: None,
                next_seq: 0,
                heavy_running: 0,
                heavy_limit: W::HEAVY,
                clears: 0,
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
        self.lock().insert(id, index, Run::Light, job);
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
        let kept: Vec<(AssetId, usize, u64, Run)> = state
            .pending
            .iter()
            .map(|(&id, p)| (id, p.index, p.seq, p.run))
            .collect();
        state.queues.iter_mut().for_each(BinaryHeap::clear);
        for (id, index, seq, run) in kept {
            state.push(id, index, seq, run);
        }
    }

    /// Drops every job that has not started.
    pub fn clear(&self) {
        let mut state = self.lock();
        state.pending.clear();
        state.queues.iter_mut().for_each(BinaryHeap::clear);
        state.clears += 1;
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

fn run<J, W: Work<J>>(shared: &Shared<J>, work: &W, tx: &Sender<Delivery<J, W::Output>>) {
    loop {
        let (
            id,
            Pending {
                index, run, job, ..
            },
            clears,
        ) = {
            let mut state = shared.state.lock().expect("pool state lock");
            loop {
                if state.closing == Closing::Stop {
                    return;
                }
                if let Some((id, pending)) = state.pop() {
                    break (id, pending, state.clears);
                }
                if state.closing == Closing::Drain {
                    return;
                }
                state = shared.ready.wait(state).expect("pool state lock");
            }
        };
        let ran = panic::catch_unwind(AssertUnwindSafe(|| match run {
            Run::Light => work.light(&job),
            Run::Heavy => Some(work.heavy(&job)),
        }));
        let result = match ran {
            Ok(Some(output)) => Ok(output),
            Ok(None) => {
                let mut state = shared.state.lock().expect("pool state lock");
                if state.clears == clears && state.near(index) && !state.pending.contains_key(&id) {
                    state.insert(id, index, Run::Heavy, job);
                }
                continue;
            }
            Err(payload) => Err(JobPanicked {
                job,
                message: panic_message(payload.as_ref()),
            }),
        };
        if run == Run::Heavy {
            shared.state.lock().expect("pool state lock").heavy_running -= 1;
            shared.ready.notify_all();
        }
        if tx.send((id, result)).is_err() {
            return;
        }
    }
}

/// Runs `work`, with a panic in it as an error that says what the panic said.
pub fn caught<T>(work: impl FnOnce() -> T) -> Result<T, String> {
    panic::catch_unwind(AssertUnwindSafe(work)).map_err(|payload| panic_message(payload.as_ref()))
}

/// What a caught panic said: its `&str` or `String` payload.
pub fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_string())
}

/// Workers for the thumbnail pool: half the cores, at least two. Most jobs read an embedded
/// preview or decode a JPEG on one thread; the RAW develops among them run as heavy work.
pub fn thumb_workers() -> usize {
    thread::available_parallelism().map_or(2, |n| (n.get() / 2).max(2))
}
