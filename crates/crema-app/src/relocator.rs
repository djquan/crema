//! Looks for album photos that moved, and records what the others hold, on a thread of its
//! own.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use crema_library::{Dirs, KeyBook, Look, Report, Request, caught, learn, look};

/// What the app asks for. `turn` numbers the looks, so that the answers to an earlier one can
/// be told apart.
#[derive(Clone, Debug)]
pub enum Order {
    /// Look for the members of these albums that moved, in place of any earlier look, and
    /// then record what the ones that are there hold.
    Look { turn: u64, request: Request },
}

/// What comes back.
#[derive(Clone, Debug)]
pub enum Heard {
    /// Which members moved, and which could not be followed.
    Looked { turn: u64, report: Box<Report> },
    /// The look and the recording after it are over.
    Settled { turn: u64 },
    /// Album photos cannot be followed, for this reason.
    Unavailable { turn: u64, reason: String },
    /// A key file that could not be read whole was renamed to this.
    SetAside(PathBuf),
}

type Tell = Arc<dyn Fn(Heard) + Send + Sync>;

pub struct Relocator {
    jobs: Sender<Job>,
    /// Set to stop the latest look.
    cancel: Arc<AtomicBool>,
}

struct Job {
    turn: u64,
    request: Request,
    cancel: Arc<AtomicBool>,
}

impl Relocator {
    pub fn new(dirs: &Dirs, tell: impl Fn(Heard) + Send + Sync + 'static) -> Relocator {
        let (jobs, orders) = mpsc::channel();
        let file = dirs.album_keys();
        let tell: Tell = Arc::new(tell);
        thread::spawn(move || run(&file, &orders, &tell));
        Relocator {
            jobs,
            cancel: Arc::default(),
        }
    }

    pub fn run(&mut self, order: Order) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        let Order::Look { turn, request } = order;
        let _ = self.jobs.send(Job {
            turn,
            request,
            cancel: self.cancel.clone(),
        });
    }
}

fn run(file: &Path, orders: &Receiver<Job>, tell: &Tell) {
    let mut book = None;
    while let Ok(mut job) = orders.recv() {
        // Only the newest look waiting is wanted.
        while let Ok(newer) = orders.try_recv() {
            job = newer;
        }
        if job.cancel.load(Ordering::Relaxed) {
            continue;
        }
        let ended = caught(|| pass(file, &mut book, &job, &mut |heard| tell(heard)));
        if let Err(reason) = ended
            && !job.cancel.load(Ordering::Relaxed)
        {
            tell(Heard::Unavailable {
                turn: job.turn,
                reason,
            });
            tell(Heard::Settled { turn: job.turn });
        }
    }
}

/// One look, told to `tell` as it goes. The key file is opened by the first look that can,
/// and kept for the next ones. A look that was stopped says nothing more.
#[cfg(test)]
pub(crate) fn pass_once(
    file: &Path,
    book: &mut Option<KeyBook>,
    turn: u64,
    request: &Request,
    cancel: &Arc<AtomicBool>,
    tell: &mut dyn FnMut(Heard),
) {
    let job = Job {
        turn,
        request: request.clone(),
        cancel: cancel.clone(),
    };
    pass(file, book, &job, tell);
}

fn pass(file: &Path, book: &mut Option<KeyBook>, job: &Job, tell: &mut dyn FnMut(Heard)) {
    let turn = job.turn;
    if book.is_none() {
        match KeyBook::open(file) {
            Ok((opened, aside)) => {
                *book = Some(opened);
                tell_unless_stopped(job, tell, aside.map(Heard::SetAside));
            }
            Err(e) => {
                let reason = format!("{}: {e}", file.display());
                tell_unless_stopped(job, tell, Some(Heard::Unavailable { turn, reason }));
                tell_unless_stopped(job, tell, Some(Heard::Settled { turn }));
                return;
            }
        }
    }
    let Some(book) = book.as_mut() else {
        return;
    };
    let Look { report, present } = look(book, &job.request, &job.cancel);
    let recording = report.recording.clone();
    tell_unless_stopped(
        job,
        tell,
        Some(Heard::Looked {
            turn,
            report: Box::new(report),
        }),
    );
    let failure = match learn(book, &present, &job.cancel) {
        Ok(_) => recording,
        Err(e) => Some(e.to_string()),
    };
    if let Some(reason) = failure {
        let reason = format!("what the photos hold could not be recorded: {reason}");
        tell_unless_stopped(job, tell, Some(Heard::Unavailable { turn, reason }));
    }
    tell_unless_stopped(job, tell, Some(Heard::Settled { turn }));
}

fn tell_unless_stopped(job: &Job, tell: &mut dyn FnMut(Heard), heard: Option<Heard>) {
    if let Some(heard) = heard
        && !job.cancel.load(Ordering::Relaxed)
    {
        tell(heard);
    }
}
