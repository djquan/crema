//! Looks for album photos that moved, and records what the others hold, on a thread of its
//! own.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use crema_library::{
    Chosen, Dirs, KeyBook, Membership, Report, Request, caught, look, scan_photos,
};
use iced::futures::channel::oneshot;

use crate::app::ScanNote;
use crate::disk;
use crate::library::Arrival;

/// What the app asks for. Any order stops the look under way, so a look has to follow every
/// `Mark` sooner or later.
#[derive(Clone, Debug)]
pub enum Order {
    /// Record what the members of these albums hold and look for the ones that moved. `turn`
    /// numbers the orders, so that the answers to an earlier one can be told apart. The photos
    /// in `missing` are read if they are back.
    Look {
        turn: u64,
        request: Request,
        missing: BTreeSet<PathBuf>,
    },
    Mark(Mark),
}

/// What the person decided about members of albums, or knows of them. Unlike a look, it is
/// never left out, and it is written down before Crema closes.
#[derive(Clone, Debug)]
pub enum Mark {
    /// These are not to be followed: their repair was undone, or they went to the Trash.
    Decline(Vec<Membership>),
    /// These photos were put in albums.
    Choose(Vec<Chosen>),
    /// The person was told that another file has the names of these.
    Told(Vec<Membership>),
}

/// What comes back.
#[derive(Clone, Debug)]
pub enum Heard {
    /// Which members moved, and which could not be followed.
    Looked {
        turn: u64,
        report: Box<Report>,
        /// The photos that were found again, as they are there.
        arrivals: Vec<Arrival>,
        notes: Vec<ScanNote>,
    },
    /// The look is over.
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

enum Job {
    Look(LookJob),
    Mark(Mark),
    Flush(oneshot::Sender<Result<(), String>>),
}

struct LookJob {
    turn: u64,
    request: Request,
    missing: BTreeSet<PathBuf>,
    cancel: Arc<AtomicBool>,
}

impl Relocator {
    pub fn new(dirs: &Dirs, tell: impl Fn(Heard) + Send + Sync + 'static) -> Relocator {
        let (jobs, orders) = mpsc::channel();
        let keys = Keys::new(dirs.album_keys());
        let tell: Tell = Arc::new(tell);
        thread::spawn(move || run(keys, &orders, &tell));
        Relocator {
            jobs,
            cancel: Arc::default(),
        }
    }

    pub fn run(&mut self, order: Order) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        let _ = self.jobs.send(match order {
            Order::Look {
                turn,
                request,
                missing,
            } => Job::Look(LookJob {
                turn,
                request,
                missing,
                cancel: self.cancel.clone(),
            }),
            Order::Mark(mark) => Job::Mark(mark),
        });
    }

    /// Stops the look under way, and answers when everything else asked for is on disk, or why
    /// it is not.
    pub fn flush(&self) -> oneshot::Receiver<Result<(), String>> {
        self.cancel.store(true, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        if let Err(mpsc::SendError(Job::Flush(tx))) = self.jobs.send(Job::Flush(tx)) {
            let _ = tx.send(Ok(()));
        }
        rx
    }
}

fn run(mut keys: Keys, orders: &Receiver<Job>, tell: &Tell) {
    while let Ok(job) = orders.recv() {
        // Only the newest look waiting is wanted.
        let mut newest = None;
        for job in std::iter::once(job).chain(orders.try_iter()) {
            match job {
                Job::Look(look) => newest = Some(look),
                Job::Mark(mark) => keys.mark(mark, &mut |heard| tell(heard)),
                Job::Flush(done) => {
                    let _ = done.send(keys.write_down(&mut |heard| tell(heard)));
                }
            }
        }
        let Some(job) = newest.filter(|look| !look.cancel.load(Ordering::Relaxed)) else {
            continue;
        };
        let ended = caught(|| keys.pass(&job, &mut |heard| tell(heard)));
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

/// The key file, which the first job that can opens and which is kept for the next ones.
pub(crate) struct Keys {
    file: PathBuf,
    book: Option<KeyBook>,
    /// What the person decided while the file could not be opened.
    decided: Vec<Mark>,
}

impl Keys {
    pub(crate) fn new(file: PathBuf) -> Keys {
        Keys {
            file,
            book: None,
            decided: Vec::new(),
        }
    }

    fn opened(&mut self, tell: &mut dyn FnMut(Heard)) -> Result<&mut KeyBook, String> {
        if self.book.is_none() {
            let (opened, aside) =
                KeyBook::open(&self.file).map_err(|e| format!("{}: {e}", self.file.display()))?;
            self.book = Some(opened);
            if let Some(aside) = aside {
                tell(Heard::SetAside(aside));
            }
        }
        let book = self.book.as_mut().ok_or("no key file")?;
        for mark in self.decided.drain(..) {
            // The book keeps what it cannot write and tries again whenever it writes.
            let _ = match mark {
                Mark::Decline(members) => book.decline(&members),
                Mark::Choose(chosen) => book.choose(&chosen),
                Mark::Told(members) => book.told(&members),
            };
        }
        Ok(book)
    }

    /// Writes down all that was decided and recorded so far.
    fn write_down(&mut self, tell: &mut dyn FnMut(Heard)) -> Result<(), String> {
        if self.book.is_none() && self.decided.is_empty() {
            return Ok(());
        }
        let written = self.opened(tell)?.write_down();
        written.map_err(|e| format!("{}: {e}", self.file.display()))
    }

    fn mark(&mut self, mark: Mark, tell: &mut dyn FnMut(Heard)) {
        self.decided.push(mark);
        if let Err(reason) = self.write_down(tell) {
            tell(Heard::Unavailable { turn: 0, reason });
        }
    }

    /// One look, told to `tell` as it goes. A look that was stopped says nothing more.
    fn pass(&mut self, job: &LookJob, tell: &mut dyn FnMut(Heard)) {
        let turn = job.turn;
        let book = match self.opened(tell) {
            Ok(book) => book,
            Err(reason) => {
                tell_unless_stopped(job, tell, Heard::Unavailable { turn, reason });
                tell_unless_stopped(job, tell, Heard::Settled { turn });
                return;
            }
        };
        let report = look(book, &job.request, &job.cancel);
        let mut found: BTreeSet<PathBuf> = report.repairs.iter().map(|r| r.to.clone()).collect();
        if !job.cancel.load(Ordering::Relaxed) {
            found.extend(job.missing.iter().filter(|path| path.is_file()).cloned());
        }
        let (mut arrivals, mut notes) = (Vec::new(), Vec::new());
        for batch in scan_photos(&found) {
            let (read, warnings) = disk::arrivals(batch);
            arrivals.extend(read);
            notes.extend(warnings);
        }
        tell_unless_stopped(
            job,
            tell,
            Heard::Looked {
                turn,
                report: Box::new(report),
                arrivals,
                notes,
            },
        );
        tell_unless_stopped(job, tell, Heard::Settled { turn });
    }

    /// Carries out `order` at once, as the thread does.
    #[cfg(test)]
    pub(crate) fn carry_out(&mut self, order: Order, tell: &mut dyn FnMut(Heard)) {
        match order {
            Order::Look {
                turn,
                request,
                missing,
            } => {
                let cancel = Arc::default();
                let job = LookJob {
                    turn,
                    request,
                    missing,
                    cancel,
                };
                self.pass(&job, tell);
            }
            Order::Mark(mark) => self.mark(mark, tell),
        }
    }
}

fn tell_unless_stopped(job: &LookJob, tell: &mut dyn FnMut(Heard), heard: Heard) {
    if !job.cancel.load(Ordering::Relaxed) {
        tell(heard);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc::RecvTimeoutError;
    use std::thread;
    use std::time::{Duration, Instant};

    use crema_library::{AlbumId, Left, Root};
    use iced::futures::executor::block_on;

    use super::*;
    use crate::testing::TempDir;

    const ALBUM: AlbumId = AlbumId(1);

    struct World {
        dir: TempDir,
        relocator: Relocator,
        heard: Receiver<Heard>,
    }

    fn dirs(dir: &TempDir) -> Dirs {
        let own = |name: &str| dir.path().join("crema").join(name);
        Dirs {
            config: own("config"),
            cache: own("cache"),
            data: own("data"),
        }
    }

    impl World {
        fn new() -> World {
            let dir = TempDir::new("relocator");
            fs::create_dir_all(dir.path().join("photos")).unwrap();
            World::on(dir)
        }

        fn on(dir: TempDir) -> World {
            let (tell, heard) = mpsc::channel();
            let relocator = Relocator::new(&dirs(&dir), move |word| {
                let _ = tell.send(word);
            });
            World {
                dir,
                relocator,
                heard,
            }
        }

        /// Crema closes and starts again.
        fn restart(self) -> World {
            let World {
                dir,
                relocator,
                heard,
            } = self;
            flushed(&relocator);
            drop(relocator);
            while heard.recv_timeout(Duration::from_secs(20)).is_ok() {}
            World::on(dir)
        }

        fn photo(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.dir.path().join("photos").join(name);
            fs::write(&path, bytes).unwrap();
            path
        }

        fn ask(&mut self, turn: u64, members: &[&PathBuf]) {
            let request = Request {
                roots: vec![Root {
                    path: self.dir.path().join("photos"),
                    subfolders: true,
                }],
                albums: [(ALBUM, members.iter().map(|&path| path.clone()).collect())].into(),
                ..Request::default()
            };
            self.relocator.run(Order::Look {
                turn,
                request,
                missing: BTreeSet::new(),
            });
        }

        fn next(&self) -> Heard {
            self.heard.recv_timeout(Duration::from_secs(60)).unwrap()
        }

        /// Everything told until look `turn` is over.
        fn until_settled(&self, turn: u64) -> Vec<Heard> {
            let mut told = Vec::new();
            loop {
                match self.next() {
                    Heard::Settled { turn: over } if over == turn => return told,
                    word => told.push(word),
                }
            }
        }

        fn report(&self, turn: u64) -> Report {
            let told = self.until_settled(turn);
            match told.as_slice() {
                [
                    Heard::Looked {
                        turn: of, report, ..
                    },
                ] if *of == turn => (**report).clone(),
                other => panic!("{other:?}"),
            }
        }
    }

    fn flushed(relocator: &Relocator) {
        assert_eq!(block_on(relocator.flush()).unwrap(), Ok(()));
    }

    #[test]
    fn a_photo_recorded_in_one_session_is_found_in_the_next() {
        let mut w = World::new();
        let one = w.photo("one.jpg", &[1; 5000]);
        w.ask(1, &[&one]);
        assert_eq!(w.report(1).repairs, []);
        let mut w = w.restart();
        let two = w.dir.path().join("photos/two.jpg");
        fs::rename(&one, &two).unwrap();
        w.ask(1, &[&one]);
        let repairs = w.report(1).repairs;
        assert_eq!((repairs.len(), &repairs[0].to), (1, &two));
    }

    #[test]
    fn a_new_look_stops_the_one_under_way_which_then_says_nothing_more() {
        let mut w = World::new();
        let photos: Vec<PathBuf> = (0..12_u8)
            .map(|n| w.photo(&format!("{n}.jpg"), &vec![n; 16 << 20]))
            .collect();
        w.ask(1, &photos.iter().collect::<Vec<_>>());
        let keys = dirs(&w.dir).album_keys();
        let started = Instant::now();
        while fs::metadata(&keys).map_or(0, |meta| meta.len()) < 100 {
            assert!(started.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(1));
        }
        for turn in 2..5 {
            w.ask(turn, &[&photos[0]]);
        }
        let told = w.until_settled(4);
        let of_the_first = |word: &Heard| {
            matches!(
                word,
                Heard::Settled { turn: 1 } | Heard::Looked { turn: 1, .. }
            )
        };
        assert!(!told.iter().any(of_the_first), "{told:?}");
        assert!(matches!(
            w.heard.recv_timeout(Duration::from_millis(200)),
            Err(RecvTimeoutError::Timeout)
        ));
    }

    #[test]
    fn a_decline_right_before_crema_closes_is_kept_though_a_look_was_under_way() {
        let mut w = World::new();
        let one = w.photo("one.jpg", &[1; 5000]);
        let big: Vec<PathBuf> = (0..12_u8)
            .map(|n| w.photo(&format!("{n}.jpg"), &vec![n; 16 << 20]))
            .collect();
        w.ask(1, &[&one]);
        w.report(1);
        w.ask(2, &big.iter().collect::<Vec<_>>());
        w.relocator
            .run(Order::Mark(Mark::Decline(vec![Membership::new(
                ALBUM, &one,
            )])));
        w.ask(3, &big.iter().collect::<Vec<_>>());
        let mut w = w.restart();
        fs::rename(&one, w.dir.path().join("photos/moved.jpg")).unwrap();
        w.ask(1, &[&one]);
        let report = w.report(1);
        assert_eq!(report.repairs, []);
        assert_eq!(report.left[&Membership::new(ALBUM, &one)], Left::Declined);
    }

    #[test]
    fn an_exit_does_not_wait_for_a_look_to_end() {
        let mut w = World::new();
        let big: Vec<PathBuf> = (0..12_u8)
            .map(|n| w.photo(&format!("{n}.jpg"), &vec![n; 16 << 20]))
            .collect();
        w.ask(1, &big.iter().collect::<Vec<_>>());
        flushed(&w.relocator);
        drop(w.relocator);
        let told = w.heard.iter().count();
        assert_eq!(told, 0, "a look that was stopped has nothing to say");
    }

    #[test]
    fn a_key_file_that_cannot_be_opened_is_told_and_tried_again_by_the_next_look() {
        let mut w = World::new();
        let one = w.photo("one.jpg", &[1; 5000]);
        let data = dirs(&w.dir).album_keys();
        let data = data.parent().unwrap().to_path_buf();
        fs::create_dir_all(data.parent().unwrap()).unwrap();
        fs::write(&data, b"a file where the folder should be").unwrap();
        w.ask(1, &[&one]);
        let told = w.until_settled(1);
        assert!(matches!(told[..], [Heard::Unavailable { turn: 1, .. }]));
        w.relocator
            .run(Order::Mark(Mark::Decline(vec![Membership::new(
                ALBUM, &one,
            )])));
        assert!(matches!(w.next(), Heard::Unavailable { turn: 0, .. }));
        fs::remove_file(&data).unwrap();
        w.ask(2, &[&one]);
        assert_eq!(w.report(2).left, Default::default());
        assert!(data.join("album-keys.log").is_file());
    }

    #[test]
    fn a_key_file_that_was_damaged_is_told_by_its_new_name() {
        let mut w = World::new();
        let one = w.photo("one.jpg", &[1; 5000]);
        let file = dirs(&w.dir).album_keys();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, b"damaged").unwrap();
        w.ask(1, &[&one]);
        let told = w.until_settled(1);
        let Heard::SetAside(aside) = &told[0] else {
            panic!("{told:?}");
        };
        assert_eq!(fs::read(aside).unwrap(), b"damaged");
    }

    #[test]
    fn a_flush_answers_while_nothing_was_asked() {
        flushed(&World::new().relocator);
    }

    #[test]
    fn an_exit_hears_that_a_decision_is_not_on_disk_until_it_is() {
        let mut w = World::new();
        let one = w.photo("one.jpg", &[1; 5000]);
        w.ask(1, &[&one]);
        w.report(1);
        let data = dirs(&w.dir).data;
        let aside = data.with_file_name("aside");
        let World {
            dir,
            relocator,
            heard,
        } = w;
        flushed(&relocator);
        drop(relocator);
        while heard.recv().is_ok() {}
        fs::rename(&data, &aside).unwrap();
        fs::write(&data, b"a file where the folder should be").unwrap();
        let mut w = World::on(dir);
        flushed(&w.relocator);
        let decline = Mark::Decline(vec![Membership::new(ALBUM, &one)]);
        w.relocator.run(Order::Mark(decline));
        for _ in 0..2 {
            assert!(block_on(w.relocator.flush()).unwrap().is_err());
        }
        fs::remove_file(&data).unwrap();
        fs::rename(&aside, &data).unwrap();
        let mut w = w.restart();
        fs::rename(&one, w.dir.path().join("photos/moved.jpg")).unwrap();
        w.ask(2, &[&one]);
        let left = w.report(2).left;
        assert_eq!(left[&Membership::new(ALBUM, &one)], Left::Declined);
    }

    /// Runs `test` alone in a process that may write no file larger than half a kilobyte, as
    /// if the drive were full. Says whether this is that process.
    fn on_a_full_drive(test: &str) -> bool {
        const FULL: &str = "CREMA_TEST_DRIVE_IS_FULL";
        if std::env::var_os(FULL).is_some() {
            return true;
        }
        let out = std::process::Command::new("sh")
            .args(["-c", "trap '' XFSZ; ulimit -f 1; exec \"$@\"", "sh"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(FULL, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        false
    }

    #[test]
    fn an_exit_hears_that_the_drive_is_too_full_for_a_decision() {
        if !on_a_full_drive(
            "relocator::tests::an_exit_hears_that_the_drive_is_too_full_for_a_decision",
        ) {
            return;
        }
        let mut w = World::new();
        let photos = [1, 2, 3, 4, 5, 6, 7, 8].map(|n| w.photo(&format!("{n}.jpg"), &[n; 100]));
        w.ask(1, &photos.each_ref());
        assert!(w.report(1).recording.is_some(), "not all could be recorded");
        let members = photos.map(|photo| Membership::new(ALBUM, &photo));
        w.relocator
            .run(Order::Mark(Mark::Decline(members.to_vec())));
        assert!(matches!(w.next(), Heard::Unavailable { turn: 0, .. }));
        for _ in 0..2 {
            assert!(block_on(w.relocator.flush()).unwrap().is_err());
        }
    }

    #[test]
    fn an_exit_does_not_wait_for_a_pipe_with_the_name_of_a_photo() {
        let mut w = World::new();
        let pipe = w.dir.path().join("photos/slow.jpg");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        w.ask(1, &[&pipe]);
        w.until_settled(1);
        flushed(&w.relocator);
    }
}
