//! A newest-wins queue between the UI thread and a worker, one slot per viewer session.
//!
//! Each session on screen (one in the viewer, two in compare) keeps at most one request
//! waiting. A newer request from the same session takes the older one's place in line, so
//! one side flicking through files never pushes out the other side's request, and requests
//! from sessions that left the screen are dropped before they run.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

pub struct Mailbox<T> {
    inbox: Arc<Inbox<T>>,
}

pub struct Inbox<T> {
    state: Mutex<State<T>>,
    posted: Condvar,
}

struct State<T> {
    waiting: VecDeque<(u64, T)>,
    closed: bool,
}

pub fn channel<T>() -> (Mailbox<T>, Arc<Inbox<T>>) {
    let inbox = Arc::new(Inbox {
        state: Mutex::new(State {
            waiting: VecDeque::new(),
            closed: false,
        }),
        posted: Condvar::new(),
    });
    (
        Mailbox {
            inbox: Arc::clone(&inbox),
        },
        inbox,
    )
}

impl<T: Send + 'static> Mailbox<T> {
    pub fn worker(run: impl Fn(u64, T) + Send + 'static) -> Self {
        let (mailbox, inbox) = channel();
        thread::spawn(move || {
            while let Some((session, job)) = inbox.take() {
                run(session, job);
            }
        });
        mailbox
    }
}

impl<T> Mailbox<T> {
    /// Leaves `item` for the worker as `session`'s request, in place of any it has waiting.
    /// Returns what it replaced.
    pub fn put(&self, session: u64, item: T) -> Option<T> {
        let mut state = self.inbox.state.lock().unwrap();
        let waiting = &mut state.waiting;
        let replaced = match waiting.iter_mut().find(|(s, _)| *s == session) {
            Some(slot) => Some(std::mem::replace(&mut slot.1, item)),
            None => {
                waiting.push_back((session, item));
                None
            }
        };
        self.inbox.posted.notify_one();
        replaced
    }

    /// Drops the requests of sessions not in `live`.
    pub fn retain(&self, live: &[u64]) {
        let mut state = self.inbox.state.lock().unwrap();
        state.waiting.retain(|(session, _)| live.contains(session));
    }
}

impl<T> Drop for Mailbox<T> {
    fn drop(&mut self) {
        self.inbox.state.lock().unwrap().closed = true;
        self.inbox.posted.notify_one();
    }
}

impl<T> Inbox<T> {
    /// Speculative decoding can start only while the viewer still owns the mailbox.
    pub fn is_idle(&self) -> bool {
        let state = self.state.lock().unwrap();
        !state.closed && state.waiting.is_empty()
    }

    /// Finish the running job on shutdown, but never start a queued one.
    pub fn take(&self) -> Option<(u64, T)> {
        let mut state = self.state.lock().unwrap();
        while !state.closed {
            if let Some(item) = state.waiting.pop_front() {
                return Some(item);
            }
            state = self.posted.wait(state).unwrap();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_item_replaces_the_one_waiting_for_its_session() {
        let (m, inbox) = channel();
        assert_eq!(m.put(1, "a"), None);
        assert_eq!(m.put(1, "b"), Some("a"));
        assert_eq!(m.put(1, "c"), Some("b"));
        assert_eq!(inbox.take().unwrap(), (1, "c"));
        assert_eq!(m.put(1, "d"), None, "take emptied it");
    }

    #[test]
    fn sessions_wait_side_by_side_in_the_order_they_first_asked() {
        let (m, inbox) = channel();
        m.put(1, "left");
        m.put(2, "right");
        assert_eq!(
            m.put(1, "left again"),
            Some("left"),
            "only its own is replaced"
        );
        assert_eq!(
            inbox.take().unwrap(),
            (1, "left again"),
            "and it keeps its place in line"
        );
        m.put(1, "left once more");
        assert_eq!(
            inbox.take().unwrap(),
            (2, "right"),
            "the other session is not starved"
        );
        assert_eq!(inbox.take().unwrap(), (1, "left once more"));
    }

    #[test]
    fn retain_drops_the_requests_of_sessions_that_left() {
        let (m, inbox) = channel();
        m.put(1, "gone");
        m.put(2, "kept");
        m.put(3, "also gone");
        m.retain(&[2, 4]);
        assert_eq!(inbox.take().unwrap(), (2, "kept"));
        m.put(5, "new");
        assert_eq!(
            inbox.take().unwrap(),
            (5, "new"),
            "nothing else was left waiting"
        );
    }

    #[test]
    fn take_waits_for_a_put_from_another_thread() {
        let (m, inbox) = channel();
        let worker = thread::spawn(move || inbox.take());
        thread::sleep(std::time::Duration::from_millis(20));
        assert!(!worker.is_finished(), "nothing to take yet");
        m.put(7, "hello");
        assert_eq!(worker.join().unwrap(), Some((7, "hello")));
    }

    #[test]
    fn closing_discards_queued_jobs_and_stops_prefetching() {
        let (m, inbox) = channel();
        assert!(inbox.is_idle());
        m.put(7, "queued");
        assert!(!inbox.is_idle());
        drop(m);
        assert_eq!(inbox.take(), None);
        assert!(!inbox.is_idle());
    }
}
