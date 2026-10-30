//! The viewer's worker threads: one decodes, one renders. Each is one long-lived thread
//! behind a one-entry mailbox, so the newest request wins and nothing queues up.
//!
//! A flick through ten files must not run ten decodes. The decoder takes the request that
//! waits, and at each costly step (the decode, then the pyramid) checks that its session
//! is still the one on screen; a request that was replaced or closed is skipped, and a
//! decode that finished for a closed session is dropped before its pyramid is built.
//!
//! The renderer runs whatever waits as soon as the last render is done, without a round
//! trip through the UI thread, so drafts pipeline at the display's frame rate.

use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use crema_pipeline::Pyramid;

use crate::app::Message;
use crate::disk;
use crate::mailbox::Mailbox;
use crate::viewer::RenderJob;

pub struct Renderer {
    waiting: Arc<Mailbox<Box<RenderJob>>>,
}

impl Renderer {
    /// Starts the worker; it reports through `send`.
    pub fn new(send: impl Fn(Message) + Send + 'static) -> Renderer {
        let waiting = Arc::new(Mailbox::default());
        let renderer = Renderer {
            waiting: Arc::clone(&waiting),
        };
        thread::spawn(move || {
            loop {
                let job = waiting.take();
                // A panic must still answer, or the viewer waits on this render forever.
                let result = panic::catch_unwind(AssertUnwindSafe(|| job.run()))
                    .map_err(|_| "the render crashed".to_string());
                send(Message::Rendered {
                    session: job.session,
                    generation: job.generation,
                    result,
                });
            }
        });
        renderer
    }

    /// Asks for `job`, in place of any render still waiting.
    pub fn render(&self, job: Box<RenderJob>) {
        self.waiting.put(job);
    }
}

struct Open {
    session: u64,
    path: PathBuf,
}

pub struct Decoder {
    waiting: Arc<Mailbox<Open>>,
    /// The session on screen, or 0 when the viewer is closed.
    current: Arc<AtomicU64>,
}

impl Decoder {
    /// Starts the worker; it reports through `send`.
    pub fn new(send: impl Fn(Message) + Send + 'static) -> Decoder {
        let waiting = Arc::new(Mailbox::default());
        let current = Arc::new(AtomicU64::new(0));
        let decoder = Decoder {
            waiting: Arc::clone(&waiting),
            current: Arc::clone(&current),
        };
        thread::spawn(move || {
            loop {
                let Open { session, path } = waiting.take();
                let live = || current.load(Ordering::Acquire) == session;
                if !live() {
                    continue;
                }
                if let Some(preview) = disk::preview(&path) {
                    send(Message::Previewed { session, preview });
                }
                send(Message::Info {
                    session,
                    result: disk::info(&path),
                });
                if !live() {
                    continue;
                }
                let decoded = disk::decode_upright(&path);
                if !live() {
                    continue;
                }
                send(Message::Decoded {
                    session,
                    result: decoded.map(|image| Arc::new(Pyramid::build(image))),
                });
            }
        });
        decoder
    }

    /// Asks for `path` as `session`, which is now the one on screen.
    pub fn open(&self, session: u64, path: PathBuf) {
        self.current.store(session, Ordering::Release);
        self.waiting.put(Open { session, path });
    }

    /// Tells the worker which session is on screen now, if any.
    pub fn watch(&self, session: Option<u64>) {
        self.current.store(session.unwrap_or(0), Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use crema_core::{EditParams, LinearImage};

    use super::*;
    use crate::testing::fixture;
    use crate::viewer::{Quality, Zoom, plan, view};

    const ARW: &str = "DSC00294.ARW";
    const JPEG: &str = "IMG_4002.JPG";

    fn decoder() -> (Decoder, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel();
        let decoder = Decoder::new(move |message| {
            let _ = tx.send(message);
        });
        (decoder, rx)
    }

    /// Messages up to and including the first `Decoded`.
    fn until_decoded(rx: &mpsc::Receiver<Message>) -> Vec<Message> {
        let mut seen = Vec::new();
        loop {
            let message = rx
                .recv_timeout(Duration::from_secs(60))
                .expect("a decode arrives");
            let done = matches!(message, Message::Decoded { .. });
            seen.push(message);
            if done {
                return seen;
            }
        }
    }

    fn decoded_sessions(messages: &[Message]) -> Vec<u64> {
        messages
            .iter()
            .filter_map(|m| match m {
                Message::Decoded { session, .. } => Some(*session),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_burst_of_opens_decodes_only_the_newest() {
        let (decoder, rx) = decoder();
        for session in 1..=5 {
            decoder.open(session, fixture(JPEG));
        }
        let messages = until_decoded(&rx);
        assert_eq!(decoded_sessions(&messages), [5]);
        let last = messages.last().unwrap();
        let Message::Decoded {
            result: Ok(pyramid),
            ..
        } = last
        else {
            panic!("{last:?}");
        };
        assert_eq!((pyramid.full().width, pyramid.full().height), (3024, 4032));
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::Info { session: 5, .. })),
            "the newest session's info arrives before its decode"
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "nothing more comes for the sessions that were replaced"
        );
    }

    #[test]
    fn a_closed_session_is_never_decoded_and_the_next_open_is() {
        let (decoder, rx) = decoder();
        decoder.open(1, fixture(ARW));
        decoder.watch(None);
        decoder.open(2, fixture(JPEG));
        let messages = until_decoded(&rx);
        assert_eq!(decoded_sessions(&messages), [2]);
        assert!(
            rx.recv_timeout(Duration::from_secs(2)).is_err(),
            "the closed session's decode never lands"
        );
    }

    #[test]
    fn a_preview_comes_before_the_decode() {
        let (decoder, rx) = decoder();
        decoder.open(7, fixture(ARW));
        let messages = until_decoded(&rx);
        let kinds: Vec<&str> = messages
            .iter()
            .map(|m| match m {
                Message::Previewed { session: 7, .. } => "preview",
                Message::Info { session: 7, .. } => "info",
                Message::Decoded { session: 7, .. } => "decoded",
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(kinds, ["preview", "info", "decoded"]);
    }

    fn renderer() -> (Renderer, mpsc::Receiver<Message>) {
        let (tx, rx) = mpsc::channel();
        let renderer = Renderer::new(move |message| {
            let _ = tx.send(message);
        });
        (renderer, rx)
    }

    fn job(generation: u64, size: u32) -> Box<RenderJob> {
        let pixels = vec![[0.5; 3]; (size * size) as usize];
        let source = Arc::new(Pyramid::build(
            LinearImage::new(size, size, pixels).unwrap(),
        ));
        let edits = EditParams::default();
        let v = view(Zoom::Fit, (size, size), (64.0, 64.0));
        Box::new(RenderJob {
            session: 1,
            generation,
            plan: plan(&[(size, size)], &edits, &v, Quality::Full),
            source,
            edits,
            quality: Quality::Full,
            clipping: false,
        })
    }

    #[test]
    fn renders_run_one_after_another_and_a_burst_keeps_only_the_newest() {
        let (renderer, rx) = renderer();
        renderer.render(job(1, 4));
        let first = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let Message::Rendered {
            generation: 1,
            result: Ok(frame),
            ..
        } = first
        else {
            panic!("{first:?}");
        };
        assert_eq!((frame.width, frame.height), (4, 4), "fit never enlarges");
        // The worker is busy with a big render while the rest arrive.
        renderer.render(job(2, 2000));
        for generation in 3..=6 {
            renderer.render(job(generation, 4));
        }
        let mut seen = Vec::new();
        while let Ok(Message::Rendered { generation, .. }) =
            rx.recv_timeout(Duration::from_secs(10))
        {
            seen.push(generation);
            if generation == 6 {
                break;
            }
        }
        assert!(
            seen == [2, 6] || seen == [6],
            "only the newest of the waiting renders ran: {seen:?}"
        );
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }
}
