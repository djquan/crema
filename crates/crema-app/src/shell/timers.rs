//! One sleeping thread for delayed messages, including when a burst of edits replaces
//! a notice many times before the first one expires.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use iced::futures::channel::oneshot;

type Wake = oneshot::Sender<()>;

pub(super) struct Timers(Sender<(Instant, Wake)>);

impl Timers {
    pub(super) fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut waiting = BTreeMap::<Instant, Vec<Wake>>::new();
            loop {
                let next = match waiting.first_key_value() {
                    Some((&deadline, _)) if deadline <= Instant::now() => {
                        for wake in waiting.pop_first().unwrap().1 {
                            let _ = wake.send(());
                        }
                        continue;
                    }
                    Some((&deadline, _)) => {
                        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    }
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match next {
                    Ok((deadline, wake)) => waiting.entry(deadline).or_default().push(wake),
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Self(tx)
    }

    pub(super) fn wait(&self, after: Duration) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        if after.is_zero() {
            let _ = tx.send(());
        } else {
            let _ = self.0.send((Instant::now() + after, tx));
        }
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::executor::block_on;

    #[test]
    fn a_later_request_can_wake_first_and_the_rest_stop_with_the_window() {
        let timers = Timers::new();
        let mut later = timers.wait(Duration::from_secs(60));
        let start = Instant::now();
        let pause = Duration::from_millis(5);
        let sooner = timers.wait(pause);
        block_on(timers.wait(Duration::ZERO)).unwrap();
        block_on(sooner).unwrap();
        assert!(start.elapsed() >= pause);
        assert_eq!(later.try_recv(), Ok(None));
        drop(timers);
        assert!(block_on(later).is_err());
    }

    #[test]
    fn every_timer_in_a_burst_wakes_even_if_some_were_cancelled() {
        let timers = Timers::new();
        let waits: Vec<_> = (0..2000)
            .map(|_| timers.wait(Duration::from_millis(5)))
            .collect();
        for wait in waits.into_iter().step_by(2) {
            block_on(wait).unwrap();
        }
    }
}
