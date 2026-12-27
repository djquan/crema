//! Face requests can arrive in many small batches. Downloads serialize on the
//! model store. Neither needs a fresh set of threads for every request.

use std::io;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

type Job = Box<dyn FnOnce() + Send>;

pub(super) struct Workers {
    count: usize,
    sender: Option<Sender<Job>>,
}

impl Workers {
    pub(super) fn new(count: usize) -> Self {
        Self {
            count,
            sender: None,
        }
    }

    pub(super) fn submit(&mut self, run: impl FnOnce() + Send + 'static) -> io::Result<()> {
        let sender = match &self.sender {
            Some(sender) => sender,
            None => self.sender.insert(start(self.count)?),
        };
        if sender.send(Box::new(run)).is_err() {
            self.sender = None;
            return Err(io::Error::other("recognition workers stopped"));
        }
        Ok(())
    }
}

fn start(count: usize) -> io::Result<Sender<Job>> {
    let (tx, rx) = mpsc::channel::<Job>();
    let queue = Arc::new(Mutex::new(rx));
    for index in 0..count {
        let queue = queue.clone();
        let result = thread::Builder::new().spawn(move || {
            loop {
                // Release the receiver before doing any work so the next job can start.
                let next = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
                let Ok(run) = next else { break };
                run();
            }
        });
        if let Err(error) = result {
            if index == 0 {
                return Err(error);
            }
            break;
        }
    }
    Ok(tx)
}
