//! A newest-wins queue between the UI thread and a worker, one slot per viewer session.
//!
//! Each session on screen (one in the viewer, two in compare) keeps at most one request
//! waiting. A newer request from the same session takes the older one's place in line, so
//! one side flicking through files never pushes out the other side's request, and requests
//! from sessions that left the screen are dropped before they run.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

pub struct Mailbox<T> {
    waiting: Mutex<VecDeque<(u64, T)>>,
    posted: Condvar,
}

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        Mailbox {
            waiting: Mutex::new(VecDeque::new()),
            posted: Condvar::new(),
        }
    }
}

impl<T> Mailbox<T> {
    /// Leaves `item` for the worker as `session`'s request, in place of any it has waiting.
    /// Returns what it replaced.
    pub fn put(&self, session: u64, item: T) -> Option<T> {
        let mut waiting = self.waiting.lock().unwrap();
        let replaced = match waiting.iter_mut().find(|(s, _)| *s == session) {
            Some(slot) => Some(std::mem::replace(&mut slot.1, item)),
            None => {
                waiting.push_back((session, item));
                None
            }
        };
        self.posted.notify_one();
        replaced
    }

    /// Drops the requests of sessions not in `live`.
    pub fn retain(&self, live: &[u64]) {
        self.waiting
            .lock()
            .unwrap()
            .retain(|(session, _)| live.contains(session));
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.lock().unwrap().is_empty()
    }

    /// Blocks until something waits, then takes the request that has waited longest.
    pub fn take(&self) -> (u64, T) {
        let mut waiting = self.waiting.lock().unwrap();
        loop {
            if let Some(item) = waiting.pop_front() {
                return item;
            }
            waiting = self.posted.wait(waiting).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use super::*;

    #[test]
    fn the_newest_item_replaces_the_one_waiting_for_its_session() {
        let m = Mailbox::default();
        assert_eq!(m.put(1, "a"), None);
        assert_eq!(m.put(1, "b"), Some("a"));
        assert_eq!(m.put(1, "c"), Some("b"));
        assert_eq!(m.take(), (1, "c"));
        assert_eq!(m.put(1, "d"), None, "take emptied it");
    }

    #[test]
    fn sessions_wait_side_by_side_in_the_order_they_first_asked() {
        let m = Mailbox::default();
        m.put(1, "left");
        m.put(2, "right");
        assert_eq!(
            m.put(1, "left again"),
            Some("left"),
            "only its own is replaced"
        );
        assert_eq!(
            m.take(),
            (1, "left again"),
            "and it keeps its place in line"
        );
        m.put(1, "left once more");
        assert_eq!(m.take(), (2, "right"), "the other session is not starved");
        assert_eq!(m.take(), (1, "left once more"));
    }

    #[test]
    fn retain_drops_the_requests_of_sessions_that_left() {
        let m = Mailbox::default();
        m.put(1, "gone");
        m.put(2, "kept");
        m.put(3, "also gone");
        m.retain(&[2, 4]);
        assert_eq!(m.take(), (2, "kept"));
        m.put(5, "new");
        assert_eq!(m.take(), (5, "new"), "nothing else was left waiting");
    }

    #[test]
    fn take_waits_for_a_put_from_another_thread() {
        let m = Arc::new(Mailbox::default());
        let worker = {
            let m = Arc::clone(&m);
            thread::spawn(move || m.take())
        };
        thread::sleep(std::time::Duration::from_millis(20));
        assert!(!worker.is_finished(), "nothing to take yet");
        m.put(7, "hello");
        assert_eq!(worker.join().unwrap(), (7, "hello"));
    }
}
