//! The viewer's worker threads: one decodes, one renders. Each is one long-lived thread
//! behind a mailbox with one slot per session on screen, so each session's newest request
//! wins and nothing queues up. Compare shows two sessions; neither cancels the other.
//!
//! A flick through ten files must not run ten decodes. The decoder takes the request that
//! waits, and at each costly step (the decode, then the pyramid) checks that its session
//! is still on screen; a request that was replaced or closed is skipped, and a decode that
//! finished for a closed session is dropped before its pyramid is built. So at most one
//! pyramid is built per session on screen, and memory holds two at most. The decode itself
//! cannot be stopped (rawler has no cancellation), so a picture opened while another
//! decodes waits for that one to finish: up to one extra decode of latency, the price of
//! never holding two full decodes at once.
//!
//! The renderer runs whatever waits as soon as the last render is done, without a round
//! trip through the UI thread, so drafts pipeline at the display's frame rate.

use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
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
                let (_, job) = waiting.take();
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

    /// Asks for `job`, in place of any render its session still has waiting.
    pub fn render(&self, job: Box<RenderJob>) {
        self.waiting.put(job.session, job);
    }

    /// Drops the waiting renders of sessions no longer on screen.
    pub fn watch(&self, live: &[u64]) {
        self.waiting.retain(live);
    }
}

pub struct Decoder {
    waiting: Arc<Mailbox<PathBuf>>,
    /// The sessions on screen.
    live: Arc<Mutex<Vec<u64>>>,
}

impl Decoder {
    /// Starts the worker; it reports through `send`.
    pub fn new(send: impl Fn(Message) + Send + 'static) -> Decoder {
        let waiting = Arc::new(Mailbox::default());
        let live = Arc::new(Mutex::new(Vec::new()));
        let decoder = Decoder {
            waiting: Arc::clone(&waiting),
            live: Arc::clone(&live),
        };
        thread::spawn(move || {
            loop {
                let (session, path) = waiting.take();
                let live = || live.lock().unwrap().contains(&session);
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

    /// Asks for `path` as `session`, which `watch` has put on screen.
    pub fn open(&self, session: u64, path: PathBuf) {
        self.waiting.put(session, path);
    }

    /// Tells the worker which sessions are on screen now, dropping the others' requests.
    pub fn watch(&self, live: &[u64]) {
        *self.live.lock().unwrap() = live.to_vec();
        self.waiting.retain(live);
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
    const PATIENCE: Duration = Duration::from_secs(60);

    /// A worker's reports, delivered while the worker waits inside `send` for the test's
    /// go-ahead. Between a report and the go-ahead the worker is known to be busy, so
    /// whatever the test asks for meanwhile is waiting in its mailbox together. Dropping
    /// `go` lets the worker run freely from then on.
    struct Held {
        reports: mpsc::Receiver<Message>,
        go: Option<mpsc::Sender<()>>,
    }

    impl Held {
        fn new() -> (Held, impl Fn(Message) + Send + 'static) {
            let (tx, reports) = mpsc::channel();
            let (go, wait) = mpsc::channel::<()>();
            let send = move |message| {
                let _ = tx.send(message);
                let _ = wait.recv();
            };
            (
                Held {
                    reports,
                    go: Some(go),
                },
                send,
            )
        }

        fn next(&self) -> Message {
            self.reports
                .recv_timeout(PATIENCE)
                .expect("a report arrives")
        }

        fn release(&mut self) {
            self.go = None;
        }
    }

    fn decoder() -> (Decoder, Held) {
        let (held, send) = Held::new();
        (Decoder::new(send), held)
    }

    /// Reports up to and including the first `Decoded`.
    fn until_decoded(held: &Held) -> Vec<Message> {
        let mut seen = Vec::new();
        loop {
            let message = held.next();
            let done = matches!(message, Message::Decoded { .. });
            seen.push(message);
            if done {
                return seen;
            }
        }
    }

    fn session_of(message: &Message) -> u64 {
        match message {
            Message::Previewed { session, .. }
            | Message::Info { session, .. }
            | Message::Decoded { session, .. }
            | Message::Rendered { session, .. } => *session,
            other => panic!("{other:?}"),
        }
    }

    fn decoded_sessions(messages: &[Message]) -> Vec<u64> {
        messages
            .iter()
            .filter(|m| matches!(m, Message::Decoded { .. }))
            .map(session_of)
            .collect()
    }

    /// Opens a fresh session and checks that its reports are the next to arrive: the
    /// mailbox runs requests in order, so anything left over from before would come first.
    fn no_decode_was_left_waiting(decoder: &Decoder, held: &Held) {
        open(decoder, 99, JPEG);
        let sessions: Vec<u64> = until_decoded(held).iter().map(session_of).collect();
        assert!(sessions.iter().all(|&s| s == 99), "{sessions:?}");
    }

    /// Puts `session` on screen in place of the others and opens `name` for it, as the
    /// shell does when the viewer moves to another file.
    fn open(decoder: &Decoder, session: u64, name: &str) {
        decoder.watch(&[session]);
        decoder.open(session, fixture(name));
    }

    #[test]
    fn a_burst_of_opens_decodes_only_the_newest() {
        let (decoder, mut held) = decoder();
        held.release();
        for session in 1..=5 {
            open(&decoder, session, JPEG);
        }
        let messages = until_decoded(&held);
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
        no_decode_was_left_waiting(&decoder, &held);
    }

    #[test]
    fn a_session_closed_while_it_decodes_never_lands_and_the_next_open_does() {
        let (decoder, mut held) = decoder();
        open(&decoder, 1, ARW);
        assert!(matches!(held.next(), Message::Previewed { session: 1, .. }));
        decoder.watch(&[]);
        open(&decoder, 2, JPEG);
        held.release();
        let messages = until_decoded(&held);
        assert_eq!(decoded_sessions(&messages), [2], "{messages:?}");
        no_decode_was_left_waiting(&decoder, &held);
    }

    #[test]
    fn a_preview_comes_before_the_decode() {
        let (decoder, mut held) = decoder();
        held.release();
        open(&decoder, 7, ARW);
        let kinds: Vec<&str> = until_decoded(&held)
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

    #[test]
    fn two_sessions_on_screen_both_decode_and_a_burst_on_one_spares_the_other() {
        let (decoder, mut held) = decoder();
        decoder.watch(&[1, 2]);
        decoder.open(1, fixture(ARW));
        assert!(matches!(held.next(), Message::Previewed { session: 1, .. }));
        decoder.open(2, fixture(JPEG));
        for session in 3..=5 {
            decoder.watch(&[1, session]);
            decoder.open(session, fixture(JPEG));
        }
        held.release();
        let mut decoded = decoded_sessions(&until_decoded(&held));
        decoded.extend(decoded_sessions(&until_decoded(&held)));
        assert_eq!(
            decoded,
            [1, 5],
            "the session that stayed and the newest of the other"
        );
        no_decode_was_left_waiting(&decoder, &held);
    }

    fn renderer() -> (Renderer, Held) {
        let (held, send) = Held::new();
        (Renderer::new(send), held)
    }

    fn job(generation: u64, size: u32) -> Box<RenderJob> {
        job_for(1, generation, size)
    }

    fn job_for(session: u64, generation: u64, size: u32) -> Box<RenderJob> {
        let pixels = vec![[0.5; 3]; (size * size) as usize];
        let source = Arc::new(Pyramid::build(
            LinearImage::new(size, size, pixels).unwrap(),
        ));
        let edits = EditParams::default();
        let v = view(Zoom::Fit, (size, size), (64.0, 64.0));
        Box::new(RenderJob {
            session,
            generation,
            plan: plan(&[(size, size)], &edits, &v, Quality::Full),
            source,
            edits,
            quality: Quality::Full,
            clipping: false,
        })
    }

    /// The next `count` renders reported, as (session, generation).
    fn rendered(held: &Held, count: usize) -> Vec<(u64, u64)> {
        (0..count)
            .map(|_| match held.next() {
                Message::Rendered {
                    session,
                    generation,
                    ..
                } => (session, generation),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    /// Asks for one more render and checks it is the next reported: the mailbox runs
    /// requests in order, so anything left over would come first.
    fn no_render_was_left_waiting(renderer: &Renderer, held: &Held) {
        renderer.render(job_for(99, 1, 4));
        assert_eq!(rendered(held, 1), [(99, 1)]);
    }

    #[test]
    fn a_burst_while_the_worker_is_busy_runs_only_the_newest() {
        let (renderer, mut held) = renderer();
        renderer.render(job(1, 4));
        let first = held.next();
        let Message::Rendered {
            generation: 1,
            result: Ok(frame),
            ..
        } = first
        else {
            panic!("{first:?}");
        };
        assert_eq!((frame.width, frame.height), (4, 4), "fit never enlarges");
        for generation in 2..=6 {
            renderer.render(job(generation, 4));
        }
        held.release();
        assert_eq!(rendered(&held, 1), [(1, 6)]);
        no_render_was_left_waiting(&renderer, &held);
    }

    #[test]
    fn two_sessions_each_keep_their_newest_render() {
        let (renderer, mut held) = renderer();
        renderer.render(job_for(1, 1, 4));
        assert_eq!(rendered(&held, 1), [(1, 1)]);
        for generation in 2..=4 {
            renderer.render(job_for(1, generation, 4));
            renderer.render(job_for(2, generation, 4));
        }
        held.release();
        assert_eq!(
            rendered(&held, 2),
            [(1, 4), (2, 4)],
            "each session's newest, in the order the sessions first asked"
        );
        no_render_was_left_waiting(&renderer, &held);
    }

    #[test]
    fn a_session_that_left_the_screen_loses_its_waiting_render() {
        let (renderer, mut held) = renderer();
        renderer.render(job_for(1, 1, 4));
        assert_eq!(rendered(&held, 1), [(1, 1)]);
        renderer.render(job_for(2, 1, 4));
        renderer.render(job_for(3, 1, 4));
        renderer.watch(&[1, 3]);
        held.release();
        assert_eq!(rendered(&held, 1), [(3, 1)]);
        no_render_was_left_waiting(&renderer, &held);
    }
}
