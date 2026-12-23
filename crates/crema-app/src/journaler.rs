//! Keeps the recovery journal on a thread of its own, so that a slow disk never holds up the
//! window.

use std::fs::File;
use std::iter;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use crema_library::{Journal, Kept, Note, OpenedJournal, caught};
use iced::futures::channel::oneshot;

/// How often a journal that cannot be written is tried again.
const RETRY: Duration = if cfg!(test) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(30)
};
/// How often a sync under way is asked how it went.
const SYNCING: Duration = Duration::from_secs(1);

/// What comes back.
#[derive(Clone, Debug)]
pub enum Heard {
    /// What the last session left, once the journal was read, and later what this one could
    /// not save because another file took the photo's name.
    Found(Vec<Kept>),
    /// Part of the last session's journal cannot be read. The whole of it is here.
    Unread(PathBuf),
    /// How many of the calls to [`Journaler::note`] a crash can no longer undo, or why the
    /// newest are in memory only.
    Recording(Result<u64, String>),
}

enum Order {
    Note(Vec<Note>),
    Flush(oneshot::Sender<Result<(), String>>),
}

pub struct Journaler {
    tx: Sender<Order>,
}

impl Journaler {
    pub fn new(dir: &Path, tell: impl Fn(Heard) + Send + 'static) -> Journaler {
        let (tx, rx) = mpsc::channel();
        let dir = dir.to_path_buf();
        thread::spawn(move || {
            if let Err(reason) = caught(|| run(&dir, &rx, &tell)) {
                tell(Heard::Recording(Err(reason)));
            }
        });
        Journaler { tx }
    }

    pub fn note(&self, notes: Vec<Note>) {
        let _ = self.tx.send(Order::Note(notes));
    }

    /// Answers once everything noted so far was written, or could not be. Which of the two it
    /// is comes as [`Heard::Recording`].
    pub fn flush(&self) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        if let Err(mpsc::SendError(Order::Flush(tx))) = self.tx.send(Order::Flush(tx)) {
            let _ = tx.send(Ok(()));
        }
        rx
    }
}

fn run(dir: &Path, rx: &Receiver<Order>, tell: &impl Fn(Heard)) {
    let mut journal: Option<Journal> = None;
    let mut syncer = Syncer::new();
    let mut notes = Vec::new();
    let mut flushes: Vec<oneshot::Sender<Result<(), String>>> = Vec::new();
    let mut taken = 0;
    let mut said = Ok(0);
    let mut say = |now: Result<u64, String>| {
        if now != said {
            tell(Heard::Recording(now.clone()));
            said = now;
        }
    };
    loop {
        let mut trouble = None;
        if journal.is_none() {
            match Journal::open(dir) {
                Ok(OpenedJournal {
                    journal: opened,
                    found,
                    trouble: unwritten,
                }) => {
                    tell(Heard::Found(found));
                    journal = Some(opened);
                    trouble = unwritten;
                }
                Err(e) => trouble = Some(e),
            }
        }
        if let Some(journal) = &mut journal {
            if syncer.failed() {
                journal.distrust();
            }
            if trouble.is_none() {
                trouble = journal.note(std::mem::take(&mut notes)).err();
            }
            let stranded = journal.take_stranded();
            if !stranded.is_empty() {
                tell(Heard::Found(stranded));
            }
            if let Some(path) = journal.take_aside() {
                tell(Heard::Unread(path));
            }
        }
        let behind = trouble.is_some();
        say(trouble.map_or(Ok(taken), |e| Err(e.to_string())));
        if let Some(journal) = &mut journal {
            match journal.unsynced() {
                Ok(None) => {}
                Ok(Some(file)) => syncer.sync(file),
                Err(e) => say(Err(e.to_string())),
            }
        }

        for reply in flushes.drain(..) {
            let _ = reply.send(Ok(()));
        }
        let first = if syncer.busy() {
            rx.recv_timeout(SYNCING)
        } else if behind {
            rx.recv_timeout(RETRY)
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        if let Err(RecvTimeoutError::Disconnected) = first {
            return;
        }
        for order in first.into_iter().chain(rx.try_iter()) {
            match order {
                Order::Note(more) => {
                    taken += 1;
                    notes.extend(more);
                }
                Order::Flush(reply) => flushes.push(reply),
            }
        }
    }
}

/// Syncs the journal's file beside the thread that writes it. What is written outlives Crema
/// at once, so the next change must not wait for the disk to have the last one.
struct Syncer {
    files: Sender<File>,
    done: Receiver<(usize, bool)>,
    out: usize,
}

impl Syncer {
    fn new() -> Syncer {
        let (files, rx) = mpsc::channel::<File>();
        let (tx, done) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(first) = rx.recv() {
                // The newest has what the others have, or took their place already synced.
                let files: Vec<File> = iter::once(first).chain(rx.try_iter()).collect();
                let synced = files.last().is_none_or(|file| file.sync_data().is_ok());
                if tx.send((files.len(), synced)).is_err() {
                    return;
                }
            }
        });
        Syncer {
            files,
            done,
            out: 0,
        }
    }

    fn sync(&mut self, file: File) {
        self.out += usize::from(self.files.send(file).is_ok());
    }

    fn busy(&self) -> bool {
        self.out > 0
    }

    /// Whether a sync that ended since the last call failed.
    fn failed(&mut self) -> bool {
        let mut failed = false;
        for (files, synced) in self.done.try_iter() {
            self.out -= files;
            failed |= !synced;
        }
        failed
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::SystemTime;

    use crema_core::Rating;
    use crema_io::xmp::SidecarChange;
    use crema_library::{FileStamp, Past, Unsaved};

    use super::*;
    use crate::testing::TempDir;

    fn rated(name: &str, stars: u8) -> Note {
        let rating = |stars| SidecarChange {
            rating: Rating::new(stars),
            ..SidecarChange::default()
        };
        Note::Keep(Box::new(Unsaved {
            photo: Path::new("/p").join(name),
            file: FileStamp {
                modified: SystemTime::UNIX_EPOCH,
                size: 0,
            },
            past: Past::default(),
            was: rating(0),
            change: rating(stars),
        }))
    }

    fn started(dir: &Path) -> (Journaler, Receiver<Heard>) {
        let (tx, rx) = mpsc::channel();
        let journaler = Journaler::new(dir, move |heard| {
            let _ = tx.send(heard);
        });
        (journaler, rx)
    }

    fn next(heard: &Receiver<Heard>) -> Heard {
        heard.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    fn found(heard: &Receiver<Heard>) -> Vec<PathBuf> {
        match next(heard) {
            Heard::Found(kept) => kept.into_iter().map(|kept| kept.photo).collect(),
            other => panic!("{other:?}"),
        }
    }

    fn recording(heard: &Receiver<Heard>) -> Result<u64, String> {
        match next(heard) {
            Heard::Recording(result) => result,
            other => panic!("{other:?}"),
        }
    }

    fn flushed(journaler: &Journaler) {
        iced::futures::executor::block_on(journaler.flush())
            .unwrap()
            .unwrap();
    }

    /// Waits until the last one let go of the journal.
    fn ended(journaler: Journaler, heard: Receiver<Heard>) {
        drop(journaler);
        while heard.recv_timeout(Duration::from_secs(20)).is_ok() {}
    }

    #[test]
    fn what_is_noted_is_told_to_be_down_and_found_by_the_next_session() {
        let dir = TempDir::new("journaler");
        let (journaler, heard) = started(dir.path());
        assert!(found(&heard).is_empty());
        journaler.note(vec![rated("a.jpg", 3)]);
        assert_eq!(recording(&heard), Ok(1));
        journaler.note(vec![rated("b.jpg", 4)]);
        assert_eq!(recording(&heard), Ok(2));
        ended(journaler, heard);
        let (_journaler, heard) = started(dir.path());
        assert_eq!(found(&heard).len(), 2);
    }

    #[test]
    fn what_is_stranded_comes_back_as_found_in_this_session_and_the_next() {
        let dir = TempDir::new("journaler-stranded");
        let (journaler, heard) = started(dir.path());
        assert!(found(&heard).is_empty());
        journaler.note(vec![rated("a.jpg", 3), rated("b.jpg", 4)]);
        assert_eq!(recording(&heard), Ok(1));
        let stranded = Path::new("/p/a.jpg").to_path_buf();
        journaler.note(vec![Note::Stranded(stranded.clone())]);
        assert_eq!(found(&heard), std::slice::from_ref(&stranded));
        // What is said of the name from here on is about the other file.
        journaler.note(vec![Note::Saved(stranded.clone())]);
        ended(journaler, heard);
        let (_journaler, heard) = started(dir.path());
        assert_eq!(found(&heard), [stranded, "/p/b.jpg".into()]);
    }

    #[test]
    fn a_flush_answers_after_what_was_noted_before_it_is_in_the_file() {
        let dir = TempDir::new("journaler-flush");
        let (journaler, _heard) = started(dir.path());
        for n in 0..200 {
            let name = format!("{n:03}.jpg");
            journaler.note(vec![rated(&name, 3)]);
            flushed(&journaler);
            let log = fs::read(dir.path().join("recovery.log")).unwrap();
            assert!(String::from_utf8_lossy(&log).contains(&name), "{name}");
        }
    }

    #[test]
    fn a_journal_that_cannot_be_opened_is_told_and_opened_once_it_can_be() {
        let dir = TempDir::new("journaler-closed");
        let data = dir.path().join("data");
        fs::write(&data, "a file where the folder goes").unwrap();
        let (journaler, heard) = started(&data);
        assert!(recording(&heard).is_err());
        journaler.note(vec![rated("a.jpg", 3)]);
        flushed(&journaler);
        fs::remove_file(&data).unwrap();
        journaler.note(vec![rated("b.jpg", 4)]);
        assert!(found(&heard).is_empty());
        assert_eq!(recording(&heard), Ok(2), "both, the older one too");
        ended(journaler, heard);
        let (_journaler, heard) = started(&data);
        assert_eq!(found(&heard).len(), 2);
    }

    #[test]
    fn a_second_crema_takes_the_journal_over_when_the_first_is_gone() {
        let dir = TempDir::new("journaler-two");
        let (first, first_heard) = started(dir.path());
        assert!(found(&first_heard).is_empty());
        let (second, second_heard) = started(dir.path());
        let refused = recording(&second_heard).unwrap_err();
        assert!(refused.contains("another Crema"), "{refused}");
        first.note(vec![rated("a.jpg", 3)]);
        assert_eq!(recording(&first_heard), Ok(1));
        ended(first, first_heard);
        second.note(vec![rated("b.jpg", 4)]);
        assert_eq!(found(&second_heard), [Path::new("/p/a.jpg")]);
        assert_eq!(recording(&second_heard), Ok(1));
    }

    #[test]
    fn a_journal_that_cannot_be_written_still_tells_what_it_holds() {
        let dir = TempDir::new("journaler-full");
        let (journaler, heard) = started(dir.path());
        assert!(found(&heard).is_empty());
        journaler.note(vec![rated("a.jpg", 3)]);
        assert_eq!(recording(&heard), Ok(1));
        ended(journaler, heard);

        let file = dir.path().join("recovery.log");
        let damaged = [fs::read(&file).unwrap(), b"damage".to_vec()].concat();
        fs::write(&file, damaged).unwrap();
        let blocked = dir.path().join("recovery.new");
        fs::create_dir(&blocked).unwrap();
        let (journaler, heard) = started(dir.path());
        assert_eq!(found(&heard).len(), 1);
        assert!(recording(&heard).is_err());
        journaler.note(vec![rated("b.jpg", 4)]);
        flushed(&journaler);
        fs::remove_dir(&blocked).unwrap();
        assert!(matches!(next(&heard), Heard::Unread(_)));
        assert_eq!(recording(&heard), Ok(1), "tried again without being asked");
    }

    #[test]
    fn a_journal_that_cannot_be_read_is_told_by_its_new_name() {
        let dir = TempDir::new("journaler-unread");
        fs::write(dir.path().join("recovery.log"), "something else").unwrap();
        let (_journaler, heard) = started(dir.path());
        assert!(found(&heard).is_empty());
        let Heard::Unread(path) = next(&heard) else {
            panic!("part of it was not read");
        };
        assert_eq!(fs::read_to_string(path).unwrap(), "something else");
    }

    #[test]
    fn a_sync_that_fails_is_noticed_and_one_that_works_is_not() {
        let dir = TempDir::new("syncer");
        let path = dir.path().join("file");
        fs::write(&path, "x").unwrap();
        let ended = |syncer: &mut Syncer| {
            let mut failed = false;
            while syncer.busy() {
                failed |= syncer.failed();
                thread::yield_now();
            }
            failed
        };
        let mut syncer = Syncer::new();
        syncer.sync(File::open(&path).unwrap());
        syncer.sync(File::open(&path).unwrap());
        assert!(!ended(&mut syncer));
        // A pipe has nothing to sync, which the system answers with an error.
        let (read, _write) = std::io::pipe().unwrap();
        syncer.sync(File::from(std::os::fd::OwnedFd::from(read)));
        assert!(ended(&mut syncer));
    }
}
