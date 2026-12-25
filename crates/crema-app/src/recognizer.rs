//! Looks for people and pets in the photos, and fetches the models that do it, each on
//! threads of its own.

use std::collections::VecDeque;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crema_library::{
    Cast, Dirs, Index, ModelError, ModelFile, ModelStore, People, Progress, Recognition, Root,
    Sightings, Spot, cut_out, look_through, open_eyes, panic_message, photos, unseen,
};
use iced::futures::channel::oneshot;
use iced::widget::image::Handle;

use crate::disk::rgba_handle;
use crate::latest_writer::LatestWriter;

/// The names as of one change to them, which numbers them.
#[derive(Clone, Debug)]
pub struct Names {
    pub revision: u64,
    pub people: People,
}

/// What the app asks for. `turn` numbers the looks, so that word of an earlier one can be
/// told apart.
#[derive(Clone, Debug)]
pub enum Order {
    /// Look at every photo under `roots` not looked at yet, in place of any earlier look.
    Look {
        turn: u64,
        wanted: Recognition,
        roots: Vec<Root>,
        names: Names,
    },
    StopLooking,
    /// Work out again who is who.
    Regroup {
        turn: u64,
        names: Names,
    },
    CheckModels,
    Download(Vec<ModelFile>),
    CancelDownload,
    /// Delete the models and everything seen with them. Names stay.
    DeleteData,
    /// Cut these faces out of their photos.
    Faces {
        turn: u64,
        wanted: Vec<(Spot, Vec<PathBuf>)>,
    },
    /// The faces asked for and not here yet are no longer wanted.
    DropFaces,
    SaveNames(Box<People>),
}

/// What comes back.
#[derive(Clone, Debug)]
pub enum Heard {
    /// Usable models and whether there is anything to delete, even an unfinished download.
    Models {
        here: Vec<ModelFile>,
        stored: bool,
    },
    /// How many bytes of a download are here.
    Downloading(u64),
    /// A download ended, with the reason if it failed and `None` for one cancelled.
    Downloaded(Result<(), Option<String>>),
    Looking {
        turn: u64,
        progress: Progress,
    },
    Cast {
        turn: u64,
        revision: u64,
        cast: Box<Cast>,
    },
    Looked {
        turn: u64,
        result: Result<Progress, String>,
    },
    Face {
        turn: u64,
        spot: Spot,
        picture: Option<Handle>,
    },
    Deleted(Result<(), String>),
    NamesSaved(Result<(), String>),
}

fn inventory(models: &ModelStore, sightings: &Path) -> Heard {
    let here = models.here();
    let stored = !here.is_empty() || Sightings::has_data(sightings) || models.has_data();
    Heard::Models { here, stored }
}

type Tell = Arc<dyn Fn(Heard) + Send + Sync>;

/// Pixels a side of a face on screen, twice what the page lays out for sharp displays.
const FACE_EDGE: u32 = 176;
const FACE_THREADS: usize = 2;
/// How often a running look tells who has been found so far, at most.
const REGROUP: Duration = Duration::from_secs(10);
/// The part of the time working out who is who may take: one in this many.
const REGROUP_SHARE: u32 = 10;

pub struct Recognizer {
    tell: Tell,
    jobs: Sender<Job>,
    models: ModelStore,
    sightings: PathBuf,
    names: LatestWriter<People>,
    /// Set to stop the latest look, download, or batch of faces.
    look: Arc<AtomicBool>,
    download: Arc<AtomicBool>,
    faces: Arc<AtomicBool>,
}

impl Recognizer {
    pub fn new(dirs: &Dirs, tell: impl Fn(Heard) + Send + Sync + 'static) -> Recognizer {
        let tell: Tell = Arc::new(tell);
        let (jobs, orders) = mpsc::channel();
        let models = ModelStore::new(dirs.models());
        let looker = Looker {
            tell: tell.clone(),
            orders,
            waiting: VecDeque::new(),
            models: models.clone(),
            sightings: dirs.sightings(),
        };
        thread::spawn(move || looker.run());
        let names = {
            let (file, tell) = (dirs.people_file(), tell.clone());
            LatestWriter::new(
                move |people: &People| people.save(&file).map_err(|e| e.to_string()),
                move |result| tell(Heard::NamesSaved(result)),
            )
        };
        Recognizer {
            tell,
            jobs,
            models,
            sightings: dirs.sightings(),
            names,
            look: Arc::default(),
            download: Arc::default(),
            faces: Arc::default(),
        }
    }

    pub fn run(&mut self, order: Order) {
        match order {
            Order::Look {
                turn,
                wanted,
                roots,
                names,
            } => {
                renew(&mut self.look);
                self.send(Job::Look(Look {
                    turn,
                    wanted,
                    roots,
                    names,
                    cancel: self.look.clone(),
                }));
            }
            Order::StopLooking => renew(&mut self.look),
            Order::Regroup { turn, names } => self.send(Job::Regroup { turn, names }),
            Order::CheckModels => (self.tell)(inventory(&self.models, &self.sightings)),
            Order::Download(files) => {
                renew(&mut self.download);
                self.fetch(files);
            }
            Order::CancelDownload => renew(&mut self.download),
            Order::DeleteData => {
                renew(&mut self.look);
                renew(&mut self.download);
                renew(&mut self.faces);
                self.send(Job::Delete);
            }
            Order::Faces { turn, wanted } => self.cut(turn, wanted),
            Order::DropFaces => renew(&mut self.faces),
            Order::SaveNames(people) => self.names.submit(people),
        }
    }

    /// Resolves once the names given so far are on disk, or cannot be.
    pub fn flush_names(&self) -> oneshot::Receiver<Result<(), String>> {
        self.names.flush()
    }

    fn send(&self, job: Job) {
        let _ = self.jobs.send(job);
    }

    fn fetch(&self, files: Vec<ModelFile>) {
        let (tell, models, cancel) = (
            self.tell.clone(),
            self.models.clone(),
            self.download.clone(),
        );
        let sightings = self.sightings.clone();
        thread::spawn(move || {
            const EVERY: Duration = Duration::from_millis(100);
            let mut told: Option<Instant> = None;
            let mut before = 0;
            let mut result = Ok(());
            for file in files {
                result = models.download(&file, &cancel, |bytes| {
                    if told.is_none_or(|at| at.elapsed() >= EVERY) {
                        told = Some(Instant::now());
                        tell(Heard::Downloading(before + bytes));
                    }
                });
                if result.is_err() {
                    break;
                }
                before += file.bytes;
            }
            tell(Heard::Downloaded(result.map_err(|e| match e {
                ModelError::Cancelled => None,
                e => Some(e.to_string()),
            })));
            tell(inventory(&models, &sightings));
        });
    }

    fn cut(&self, turn: u64, wanted: Vec<(Spot, Vec<PathBuf>)>) {
        let wanted = Arc::new(Mutex::new(wanted.into_iter()));
        for _ in 0..FACE_THREADS {
            let (tell, cancel, wanted) = (self.tell.clone(), self.faces.clone(), wanted.clone());
            thread::spawn(move || {
                let next = || wanted.lock().unwrap_or_else(PoisonError::into_inner).next();
                while !cancel.load(Ordering::Relaxed)
                    && let Some((spot, paths)) = next()
                {
                    let cut = paths.iter().find_map(|path| {
                        if cancel.load(Ordering::Relaxed) {
                            return None;
                        }
                        catch_unwind(AssertUnwindSafe(|| cut_out(path, &spot, FACE_EDGE)))
                            .ok()?
                            .ok()
                    });
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    tell(Heard::Face {
                        turn,
                        spot,
                        picture: cut.map(|cut| rgba_handle(&cut)),
                    });
                }
            });
        }
    }
}

/// Stops what `flag` was given to, and has a new one ready for the next.
fn renew(flag: &mut Arc<AtomicBool>) {
    flag.store(true, Ordering::Relaxed);
    *flag = Arc::default();
}

enum Job {
    Look(Look),
    Regroup { turn: u64, names: Names },
    Delete,
}

struct Look {
    turn: u64,
    wanted: Recognition,
    roots: Vec<Root>,
    names: Names,
    cancel: Arc<AtomicBool>,
}

/// What the latest look saw, for working out again who is who.
struct Seen {
    turn: u64,
    index: Index,
    paths: Vec<PathBuf>,
}

impl Seen {
    fn tell(&self, names: &Names, tell: &Tell) {
        tell(Heard::Cast {
            turn: self.turn,
            revision: names.revision,
            cast: Box::new(Cast::of(&self.index, &names.people, &self.paths)),
        });
    }
}

/// The one thread that reads and writes what has been seen.
struct Looker {
    tell: Tell,
    orders: Receiver<Job>,
    /// Jobs taken in during a look, for after it.
    waiting: VecDeque<Job>,
    models: ModelStore,
    sightings: PathBuf,
}

impl Looker {
    fn run(mut self) {
        let mut seen: Option<Seen> = None;
        while let Some(job) = self.waiting.pop_front().or_else(|| self.orders.recv().ok()) {
            match job {
                Job::Look(look) => {
                    seen = None;
                    let turn = look.turn;
                    let looked = catch_unwind(AssertUnwindSafe(|| self.look(look)));
                    match looked.unwrap_or_else(|panic| Err(panic_message(panic.as_ref()))) {
                        Ok(whole) => seen = Some(whole),
                        Err(reason) => (self.tell)(Heard::Looked {
                            turn,
                            result: Err(reason),
                        }),
                    }
                }
                Job::Regroup { turn, mut names } => {
                    self.waiting.extend(self.orders.try_iter());
                    if let Some(newer) = newest_names(&mut self.waiting) {
                        names = newer;
                    }
                    if let Some(seen) = seen.as_ref().filter(|seen| seen.turn == turn) {
                        seen.tell(&names, &self.tell);
                    }
                }
                Job::Delete => {
                    seen = None;
                    (self.tell)(Heard::Deleted(self.delete()));
                    (self.tell)(inventory(&self.models, &self.sightings));
                }
            }
        }
    }

    /// Looks at what is new. Once cancelled this says nothing more, as a newer look or none
    /// at all is wanted.
    fn look(&mut self, look: Look) -> Result<Seen, String> {
        let Look {
            turn,
            wanted,
            roots,
            mut names,
            cancel,
        } = look;
        let text = |e: io::Error| format!("{}: {e}", self.sightings.display());
        let index = Index::open(&self.sightings, &wanted).map_err(text)?;
        let everything = photos(&roots, &cancel);
        let mut seen = Seen {
            turn,
            index,
            paths: everything
                .iter()
                .map(|photo| photo.primary().path().to_path_buf())
                .collect(),
        };
        let new = unseen(&mut seen.index, everything, &cancel);
        if cancel.load(Ordering::Relaxed) {
            return Ok(seen);
        }
        seen.tell(&names, &self.tell);
        let mut end = Progress::default();
        if !new.is_empty() {
            let cores = thread::available_parallelism().map_or(1, usize::from);
            // Two thirds of the machine stay free for whoever is using it.
            let eyes = open_eyes(&self.models, &wanted, (cores / 3).clamp(1, 4))
                .map_err(|e| e.to_string())?;
            let Seen { index, paths, .. } = &mut seen;
            let mut due = Instant::now() + REGROUP;
            end = look_through(index, &eyes, &new, &cancel, |progress, index| {
                (self.tell)(Heard::Looking { turn, progress });
                self.waiting.extend(self.orders.try_iter());
                if let Some(newer) = newest_names(&mut self.waiting) {
                    names = newer;
                    due = Instant::now();
                }
                let now = Instant::now();
                if now >= due && !cancel.load(Ordering::Relaxed) {
                    let cast = Cast::of(index, &names.people, &*paths);
                    due = Instant::now() + REGROUP.max(now.elapsed() * REGROUP_SHARE);
                    (self.tell)(Heard::Cast {
                        turn,
                        revision: names.revision,
                        cast: Box::new(cast),
                    });
                }
            })
            .map_err(text)?;
        }
        if !cancel.load(Ordering::Relaxed) {
            if end.total > 0 {
                seen.tell(&names, &self.tell);
            }
            (self.tell)(Heard::Looked {
                turn,
                result: Ok(end),
            });
        }
        Ok(seen)
    }

    fn delete(&self) -> Result<(), String> {
        let logs = Sightings::delete_all(&self.sightings)
            .map_err(|e| format!("{}: {e}", self.sightings.display()));
        let models = self.models.keep_only(&[]).map_err(|e| e.to_string());
        match (logs, models) {
            (Err(a), Err(b)) => Err(format!("{a}. {b}")),
            (a, b) => a.and(b),
        }
    }
}

/// Takes the regroupings at the front of `waiting`, of which only the last one's names count.
fn newest_names(waiting: &mut VecDeque<Job>) -> Option<Names> {
    let mut newest = None;
    while let Some(Job::Regroup { .. }) = waiting.front() {
        if let Some(Job::Regroup { names, .. }) = waiting.pop_front() {
            newest = Some(names);
        }
    }
    newest
}
