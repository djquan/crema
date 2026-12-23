//! Measures photos for culling on a thread of its own and tells which are bursts.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crema_core::Asset;
use crema_library::{Burst, Culler, Dirs, Faces, Progress, Recognition, caught};

/// What the app asks for. `turn` numbers the passes, so that word of an earlier one can be
/// told apart.
#[derive(Clone, Debug)]
pub enum Order {
    /// Measure these photos, and tell the bursts among them, in place of any earlier pass.
    Measure {
        turn: u64,
        photos: Vec<Asset>,
        /// What is on, which says whose faces to judge by.
        recognition: Recognition,
    },
    Stop,
}

/// What comes back. Frames of a burst are positions in the photos of the order.
#[derive(Clone, Debug)]
pub enum Heard {
    Measuring {
        turn: u64,
        progress: Progress,
    },
    Bursts {
        turn: u64,
        bursts: Vec<Burst>,
    },
    /// The pass is over, or failed for this reason.
    Measured {
        turn: u64,
        result: Result<Progress, String>,
    },
}

type Tell = Arc<dyn Fn(Heard) + Send + Sync>;

/// Photos measured at once: a third of the machine stays free for whoever is using it.
fn workers() -> usize {
    let cores = thread::available_parallelism().map_or(1, usize::from);
    (cores / 4).clamp(1, 3)
}

/// How many photos are measured between one telling of the bursts and the next, so that the
/// view fills in as the pass goes and the pass is not held up by it.
const CHUNK: usize = 64;
/// How often the bursts are told while a pass runs, at most.
const EVERY: Duration = Duration::from_secs(2);

pub struct Cull {
    jobs: Sender<Job>,
    /// Set to stop the latest pass.
    cancel: Arc<AtomicBool>,
}

struct Job {
    turn: u64,
    photos: Vec<Asset>,
    recognition: Recognition,
    cancel: Arc<AtomicBool>,
}

impl Cull {
    pub fn new(dirs: &Dirs, tell: impl Fn(Heard) + Send + Sync + 'static) -> Cull {
        let (jobs, orders) = mpsc::channel();
        let (cache, sightings) = (dirs.cull(), dirs.sightings());
        let tell: Tell = Arc::new(tell);
        thread::spawn(move || run(&cache, &sightings, &orders, &tell));
        Cull {
            jobs,
            cancel: Arc::default(),
        }
    }

    pub fn run(&mut self, order: Order) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        if let Order::Measure {
            turn,
            photos,
            recognition,
        } = order
        {
            let _ = self.jobs.send(Job {
                turn,
                photos,
                recognition,
                cancel: self.cancel.clone(),
            });
        }
    }
}

fn run(cache: &Path, sightings: &Path, orders: &Receiver<Job>, tell: &Tell) {
    while let Ok(mut job) = orders.recv() {
        // Only the newest of the passes waiting is wanted.
        while let Ok(newer) = orders.try_recv() {
            job = newer;
        }
        if job.cancel.load(Ordering::Relaxed) {
            continue;
        }
        finish(&job, tell, || pass(cache, sightings, &job, tell));
    }
}

/// Runs the pass of `job` and tells how it ended, unless it was stopped. A panic in it ends
/// the pass and not the thread, which has more to do.
fn finish(job: &Job, tell: &Tell, pass: impl FnOnce() -> Result<Progress, String>) {
    let result = caught(pass).unwrap_or_else(Err);
    if !job.cancel.load(Ordering::Relaxed) {
        tell(Heard::Measured {
            turn: job.turn,
            result,
        });
    }
}

fn pass(cache: &Path, sightings: &Path, job: &Job, tell: &Tell) -> Result<Progress, String> {
    let io = |e: std::io::Error| format!("{}: {e}", cache.display());
    let mut culler = Culler::open(cache).map_err(io)?;
    let Job {
        turn,
        photos,
        recognition,
        cancel,
    } = job;
    let total = photos.len();
    let mut end = Progress {
        total,
        ..Progress::default()
    };
    let mut told = Instant::now();
    let mut tell_bursts = |culler: &Culler, force: bool| {
        if (force || told.elapsed() >= EVERY) && !cancel.load(Ordering::Relaxed) {
            let faces = Faces::read(sightings, recognition);
            tell(Heard::Bursts {
                turn: *turn,
                bursts: culler.bursts(photos, &faces),
            });
            told = Instant::now();
        }
    };
    for chunk in photos.chunks(CHUNK) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let before = end;
        let done = culler
            .measure(chunk, workers(), cancel, |inside| {
                tell(Heard::Measuring {
                    turn: *turn,
                    progress: Progress {
                        done: before.done + inside.done,
                        total,
                        failed: before.failed + inside.failed,
                    },
                });
            })
            .map_err(io)?;
        end.done += done.done;
        end.failed += done.failed;
        tell_bursts(&culler, false);
    }
    tell_bursts(&culler, true);
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_that_panics_is_told_as_a_pass_that_failed() {
        let job = Job {
            turn: 7,
            photos: Vec::new(),
            recognition: Recognition::default(),
            cancel: Arc::default(),
        };
        let (sender, heard) = mpsc::channel();
        let tell: Tell = Arc::new(move |word| {
            let _ = sender.send(word);
        });
        finish(&job, &tell, || panic!("a bug in the pass"));
        let word = heard.try_recv().unwrap();
        assert!(
            matches!(&word, Heard::Measured { turn: 7, result: Err(reason) } if reason == "a bug in the pass"),
            "{word:?}"
        );
        job.cancel.store(true, Ordering::Relaxed);
        finish(&job, &tell, || Ok(Progress::default()));
        assert!(heard.try_recv().is_err(), "a stopped pass says nothing");
    }
}
