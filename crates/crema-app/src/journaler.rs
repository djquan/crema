//! Keeps the recovery journal on a thread of its own, so that a slow disk never holds up the
//! window.

use std::iter;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use crema_library::{Journal, Kept, Note, OpenedJournal, caught};
use iced::futures::channel::oneshot;

/// What comes back.
#[derive(Clone, Debug)]
pub enum Heard {
    /// What the last session left, and where its journal was put if part of it could not be
    /// read.
    Found {
        kept: Vec<Kept>,
        aside: Option<PathBuf>,
    },
    /// Whether unsaved changes are on disk now, or why not. Said when it changes.
    Recording(Result<(), String>),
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
            if let Err(reason) = caught(|| run(&dir, &rx, &tell)).flatten() {
                tell(Heard::Recording(Err(reason)));
            }
        });
        Journaler { tx }
    }

    pub fn note(&self, notes: Vec<Note>) {
        let _ = self.tx.send(Order::Note(notes));
    }

    /// Answers once everything noted so far was written, or could not be. Either way the app
    /// has been told, so a quit has nothing more to ask.
    pub fn flush(&self) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        if let Err(mpsc::SendError(Order::Flush(tx))) = self.tx.send(Order::Flush(tx)) {
            let _ = tx.send(Ok(()));
        }
        rx
    }
}

fn run(dir: &Path, rx: &Receiver<Order>, tell: &impl Fn(Heard)) -> Result<(), String> {
    let OpenedJournal {
        mut journal,
        found,
        aside,
    } = Journal::open(dir).map_err(|e| e.to_string())?;
    if !found.is_empty() || aside.is_some() {
        tell(Heard::Found { kept: found, aside });
    }
    let mut last = Ok(());
    while let Ok(first) = rx.recv() {
        let mut notes = Vec::new();
        let mut waiting = Vec::new();
        for order in iter::once(first).chain(rx.try_iter()) {
            match order {
                Order::Note(more) => notes.extend(more),
                Order::Flush(reply) => waiting.push(reply),
            }
        }
        if !notes.is_empty() {
            let result = journal.note(notes).map_err(|e| e.to_string());
            if result != last {
                tell(Heard::Recording(result.clone()));
                last = result;
            }
        }
        for reply in waiting {
            let _ = reply.send(Ok(()));
        }
    }
    Ok(())
}
