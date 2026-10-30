//! A one-entry, newest-wins queue between the UI thread and a worker.

use std::sync::{Condvar, Mutex};

pub struct Mailbox<T> {
    slot: Mutex<Option<T>>,
    posted: Condvar,
}

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        Mailbox {
            slot: Mutex::new(None),
            posted: Condvar::new(),
        }
    }
}

impl<T> Mailbox<T> {
    /// Leaves `item` for the worker, in place of anything still waiting. Returns what it
    /// replaced.
    pub fn put(&self, item: T) -> Option<T> {
        let replaced = self.slot.lock().unwrap().replace(item);
        self.posted.notify_one();
        replaced
    }

    /// Blocks until something waits, then takes it.
    pub fn take(&self) -> T {
        let mut slot = self.slot.lock().unwrap();
        loop {
            if let Some(item) = slot.take() {
                return item;
            }
            slot = self.posted.wait(slot).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use super::*;

    #[test]
    fn the_newest_item_replaces_the_one_waiting() {
        let m = Mailbox::default();
        assert_eq!(m.put(1), None);
        assert_eq!(m.put(2), Some(1));
        assert_eq!(m.put(3), Some(2));
        assert_eq!(m.take(), 3);
        assert_eq!(m.put(4), None, "take emptied it");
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
        m.put("hello");
        assert_eq!(worker.join().unwrap(), "hello");
    }
}
