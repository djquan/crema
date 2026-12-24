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
        finish(&job, tell, || pass(cache, sightings, &job, tell, EVERY));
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

/// Measures the photos of `job`, telling the bursts found so far after a chunk when `every`
/// has gone by, and all of them at the end.
fn pass(
    cache: &Path,
    sightings: &Path,
    job: &Job,
    tell: &Tell,
    every: Duration,
) -> Result<Progress, String> {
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
    let mut interval = every;
    let mut faces: Option<Faces> = None;
    let mut tell_bursts = |culler: &Culler, measured: &[Asset]| {
        if !cancel.load(Ordering::Relaxed) {
            if let Some(faces) = &mut faces {
                faces.refresh();
            }
            let faces = faces.get_or_insert_with(|| Faces::read(sightings, recognition));
            tell(Heard::Bursts {
                turn: *turn,
                bursts: culler.bursts(measured, faces),
            });
        }
    };
    for chunk in photos.chunks(CHUNK) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let before = end;
        let done = culler
            .measure_chunk(chunk, workers(), cancel, |inside| {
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
        if end.done < total && told.elapsed() >= interval {
            let started = Instant::now();
            tell_bursts(&culler, &photos[..end.done]);
            // Spend at most a tenth of a long pass on intermediate rankings.
            interval = every.max(started.elapsed().saturating_mul(9));
            told = Instant::now();
        }
    }
    tell_bursts(&culler, photos);
    Ok(end)
}

#[cfg(test)]
mod tests {
    use crema_core::group_into_assets;

    use super::*;
    use crate::testing::TempDir;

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

    #[test]
    fn the_bursts_found_so_far_are_told_while_the_rest_is_measured() {
        let dir = TempDir::new("culler");
        let files: Vec<_> = (0..CHUNK + 1)
            .map(|i| dir.path().join(format!("{i:03}.jpg")))
            .collect();
        for (i, file) in files.iter().enumerate() {
            std::fs::write(file, format!("not a picture {i}")).unwrap();
        }
        let job = Job {
            turn: 1,
            photos: group_into_assets(files),
            recognition: Recognition::default(),
            cancel: Arc::default(),
        };
        let measured_when_told = |every| {
            let (sender, heard) = mpsc::channel();
            let tell: Tell = Arc::new(move |word| {
                let _ = sender.send(word);
            });
            let (cache, sightings) = (dir.path().join("cache"), dir.path().join("sightings"));
            let end = pass(&cache, &sightings, &job, &tell, every).unwrap();
            assert_eq!(end.failed, CHUNK + 1);
            drop(tell);
            let (mut done, mut at) = (0, Vec::new());
            for word in heard {
                match word {
                    Heard::Measuring { progress, .. } => done = progress.done,
                    Heard::Bursts { .. } => at.push(done),
                    Heard::Measured { .. } => {}
                }
            }
            at
        };
        assert_eq!(measured_when_told(Duration::ZERO), [CHUNK, CHUNK + 1]);
        assert_eq!(measured_when_told(Duration::MAX), [CHUNK + 1]);
    }
}
