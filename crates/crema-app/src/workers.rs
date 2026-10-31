//! The viewer's worker threads: one decodes, one renders. Each is one long-lived thread
//! behind a mailbox with one slot per session on screen, so each session's newest request
//! wins and nothing queues up. Compare shows two sessions; neither cancels the other.
//!
//! A flick through ten files must not run ten decodes. The decoder takes the request that
//! waits and checks that its session is still on screen; a request that was replaced or
//! closed is skipped, and a decode that finished for a closed session is dropped. So
//! memory holds at most one pyramid per session on screen, and the one held ahead. A picture too big to hold whole
//! comes back shrunk, and a session zoomed past it asks for detail: a full-resolution part
//! decoded the same way. The preview and the info run on a helper beside the decode. The decode itself
//! cannot be stopped (rawler has no cancellation), so a picture opened while another
//! decodes waits for that one to finish: up to one extra decode of latency, the price of
//! never holding two full decodes at once.
//!
//! While nothing waits, the decoder reads the picture the viewer is likely to open next and
//! holds that one pyramid, serving it only if the file has not changed since. The guess
//! cannot be stopped either, so a request made during it waits, as above.
//!
//! The renderer runs whatever waits as soon as the last render is done, without a round
//! trip through the UI thread, so drafts pipeline at the display's frame rate.

use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use std::{fs, thread};

use crema_pipeline::{Pyramid, Window};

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

/// What a session asks the decoder for.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// The picture, with its preview and info meanwhile, and the one likely to follow it.
    Open(PathBuf, Option<PathBuf>),
    /// A part of the upright picture at full resolution.
    Detail(PathBuf, Window),
}

pub struct Decoder {
    waiting: Arc<Mailbox<Request>>,
    /// The sessions on screen.
    live: Arc<Mutex<Vec<u64>>>,
    ahead: Arc<Mutex<Option<Ahead>>>,
}

/// A picture decoded before anyone asked, and its file as it stood before the decode.
struct Ahead {
    path: PathBuf,
    stamp: (u64, SystemTime),
    pyramid: Pyramid,
}

fn stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// Keeps `picture` unless every session has left. `watch` empties `held` after changing
/// `sessions`, so a viewer closed during the decode cannot leave a picture behind.
fn hold(held: &Mutex<Option<Ahead>>, sessions: &Mutex<Vec<u64>>, picture: Ahead) {
    let mut held = held.lock().unwrap();
    if !sessions.lock().unwrap().is_empty() {
        *held = Some(picture);
    }
}

impl Decoder {
    /// Starts the worker; it reports through `send`.
    pub fn new(send: impl Fn(Message) + Send + Sync + 'static) -> Decoder {
        let send = Arc::new(send);
        let waiting = Arc::new(Mailbox::default());
        let live = Arc::new(Mutex::new(Vec::new()));
        let ahead = Arc::new(Mutex::new(None::<Ahead>));
        let decoder = Decoder {
            waiting: Arc::clone(&waiting),
            live: Arc::clone(&live),
            ahead: Arc::clone(&ahead),
        };
        thread::spawn(move || {
            let sessions = live;
            let mut wanted: Option<PathBuf> = None;
            loop {
                if let Some(path) = wanted.take()
                    && waiting.is_empty()
                    && !sessions.lock().unwrap().is_empty()
                    && let Some(stamp) = stamp(&path)
                {
                    // Nobody asked for this file, so a failure costs only the guess, and
                    // the open that follows decodes it again and reports for itself.
                    let decoded = panic::catch_unwind(AssertUnwindSafe(|| {
                        disk::decode_pyramid(&path, disk::HELD_PIXELS)
                    }));
                    if let Ok(Ok(pyramid)) = decoded {
                        let picture = Ahead {
                            path,
                            stamp,
                            pyramid,
                        };
                        hold(&ahead, &sessions, picture);
                    }
                }
                let (session, request) = waiting.take();
                let live = || sessions.lock().unwrap().contains(&session);
                if !live() {
                    continue;
                }
                match request {
                    Request::Open(path, next) => {
                        // The preview and info are a tenth of the decode; they run beside
                        // it rather than before it, and the viewer ignores a preview that
                        // lands after the decode.
                        let (aside, send_aside) = (path.clone(), Arc::clone(&send));
                        let shown = Arc::clone(&sessions);
                        thread::spawn(move || {
                            let live = || shown.lock().unwrap().contains(&session);
                            if let Some(preview) = disk::preview(&aside)
                                && live()
                            {
                                send_aside(Message::Previewed { session, preview });
                            }
                            let result = disk::info(&aside);
                            if live() {
                                send_aside(Message::Info { session, result });
                            }
                        });
                        let held = ahead.lock().unwrap().take();
                        let decoded = match held {
                            Some(held) if held.path == path && stamp(&path) == Some(held.stamp) => {
                                Ok(held.pyramid)
                            }
                            held => {
                                drop(held);
                                disk::decode_pyramid(&path, disk::HELD_PIXELS)
                            }
                        };
                        wanted = next;
                        if !live() {
                            continue;
                        }
                        send(Message::Decoded {
                            session,
                            result: decoded.map(Arc::new),
                        });
                    }
                    Request::Detail(path, rect) => {
                        let result = disk::decode_detail(&path, rect);
                        if live() {
                            send(Message::Detailed {
                                session,
                                rect,
                                result,
                            });
                        }
                    }
                }
            }
        });
        decoder
    }

    /// Asks for `path` as `session`, which `watch` has put on screen.
    pub fn open(&self, session: u64, path: PathBuf, next: Option<PathBuf>) {
        self.waiting.put(session, Request::Open(path, next));
    }

    /// Asks for `rect` of `session`'s upright picture at full resolution, in place of any
    /// request the session still has waiting.
    pub fn detail(&self, session: u64, path: PathBuf, rect: Window) {
        self.waiting.put(session, Request::Detail(path, rect));
    }

    /// Tells the worker which sessions are on screen now, dropping the others' requests.
    pub fn watch(&self, live: &[u64]) {
        *self.live.lock().unwrap() = live.to_vec();
        self.waiting.retain(live);
        if live.is_empty() {
            self.ahead.lock().unwrap().take();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use crema_core::{EditParams, LinearImage};

    use crema_pipeline::Pyramid;

    use super::*;
    use crate::testing::{TempDir, fixture};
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
        fn new() -> (Held, impl Fn(Message) + Send + Sync + 'static) {
            let (tx, reports) = mpsc::channel();
            let (go, wait) = mpsc::channel::<()>();
            let wait = Mutex::new(wait);
            let send = move |message| {
                let _ = tx.send(message);
                let _ = wait.lock().unwrap().recv();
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
        decoder.open(session, fixture(name), None);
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
        assert_eq!(pyramid.size(), (3024, 4032));
        let info = |m: &Message| matches!(m, Message::Info { session: 5, .. });
        if !messages.iter().any(info) {
            assert!(info(&held.next()), "the newest session's info arrives");
        }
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

    /// Opens JPEG with `next` after it, and returns once the guess is held.
    fn guessed(next: &Path) -> (Decoder, Held) {
        let (decoder, mut held) = decoder();
        decoder.watch(&[1]);
        decoder.open(1, fixture(JPEG), Some(next.to_path_buf()));
        until_decoded(&held);
        held.release();
        let start = Instant::now();
        while decoder.ahead.lock().unwrap().is_none() {
            assert!(start.elapsed() < PATIENCE, "the guess lands");
            thread::sleep(Duration::from_millis(1));
        }
        (decoder, held)
    }

    /// The upright size or the error that opening `path` as a new session ends with.
    fn opened(decoder: &Decoder, held: &Held, path: &Path) -> Result<(u32, u32), String> {
        decoder.watch(&[2]);
        decoder.open(2, path.to_path_buf(), None);
        match until_decoded(held).pop() {
            Some(Message::Decoded { result, .. }) => {
                result.map(|pyramid| (pyramid.top().width, pyramid.top().height))
            }
            other => panic!("{other:?}"),
        }
    }

    /// Replaces `path` with `length` bytes that cannot decode, dated `modified`.
    fn spoil(path: &Path, length: u64, modified: SystemTime) {
        fs::write(path, vec![0; length as usize]).unwrap();
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(modified).unwrap();
    }

    #[test]
    fn a_picture_decoded_ahead_serves_the_open_of_its_unchanged_file() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let (decoder, held) = guessed(&next);
        let meta = fs::metadata(&next).unwrap();
        // Spoiled bytes under the same size and date: only the held picture can answer.
        spoil(&next, meta.len(), meta.modified().unwrap());
        assert!(opened(&decoder, &held, &next).is_ok());
        assert!(decoder.ahead.lock().unwrap().is_none(), "served once");
    }

    #[test]
    fn a_file_rewritten_after_the_guess_is_decoded_again() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let meta = fs::metadata(&next).unwrap();
        let later = meta.modified().unwrap() + Duration::from_secs(2);
        for (length, modified) in [
            (meta.len(), later),
            (meta.len() + 1, meta.modified().unwrap()),
        ] {
            fs::copy(fixture(JPEG), &next).unwrap();
            fs::File::options()
                .write(true)
                .open(&next)
                .unwrap()
                .set_modified(meta.modified().unwrap())
                .unwrap();
            let (decoder, held) = guessed(&next);
            spoil(&next, length, modified);
            assert!(opened(&decoder, &held, &next).is_err());
        }
    }

    #[test]
    fn a_vanished_file_is_not_served_from_the_guess() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let (decoder, held) = guessed(&next);
        fs::remove_file(&next).unwrap();
        assert!(opened(&decoder, &held, &next).is_err());
    }

    #[test]
    fn opening_another_file_drops_the_guess_and_decodes_what_was_asked() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let other = dir.copy(ARW);
        let (decoder, held) = guessed(&next);
        let wanted = disk::decode_pyramid(&other, disk::HELD_PIXELS).unwrap();
        assert_eq!(
            opened(&decoder, &held, &other),
            Ok((wanted.top().width, wanted.top().height))
        );
        assert!(decoder.ahead.lock().unwrap().is_none());
    }

    #[test]
    fn a_file_that_cannot_decode_leaves_nothing_held_and_its_open_reports_the_failure() {
        let dir = TempDir::new("ahead");
        let next = dir.path().join("broken.jpg");
        fs::write(&next, b"not a picture").unwrap();
        let (decoder, mut held) = decoder();
        decoder.watch(&[1]);
        decoder.open(1, fixture(JPEG), Some(next.clone()));
        until_decoded(&held);
        held.release();
        assert!(opened(&decoder, &held, &next).is_err());
        assert!(decoder.ahead.lock().unwrap().is_none());
    }

    #[test]
    fn closing_the_viewer_lets_go_of_the_guess() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let (decoder, _held) = guessed(&next);
        decoder.watch(&[]);
        assert!(decoder.ahead.lock().unwrap().is_none());
    }

    #[test]
    fn a_guess_that_lands_after_the_viewer_closed_is_not_kept() {
        let picture = || Ahead {
            path: fixture(JPEG),
            stamp: stamp(&fixture(JPEG)).unwrap(),
            pyramid: disk::decode_pyramid(&fixture(JPEG), disk::HELD_PIXELS).unwrap(),
        };
        let (ahead, sessions) = (Mutex::new(None), Mutex::new(Vec::new()));
        hold(&ahead, &sessions, picture());
        assert!(ahead.lock().unwrap().is_none());
        sessions.lock().unwrap().push(1);
        hold(&ahead, &sessions, picture());
        assert!(ahead.lock().unwrap().is_some());
    }

    #[test]
    fn nothing_is_guessed_with_no_viewer_on_screen() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let (decoder, mut held) = decoder();
        decoder.watch(&[1]);
        decoder.open(1, fixture(JPEG), Some(next));
        until_decoded(&held);
        decoder.watch(&[]);
        held.release();
        no_decode_was_left_waiting(&decoder, &held);
        assert!(decoder.ahead.lock().unwrap().is_none());
    }

    #[test]
    fn two_sessions_on_screen_both_decode_and_a_burst_on_one_spares_the_other() {
        let (decoder, mut held) = decoder();
        decoder.watch(&[1, 2]);
        decoder.open(1, fixture(ARW), None);
        assert!(matches!(held.next(), Message::Previewed { session: 1, .. }));
        decoder.open(2, fixture(JPEG), None);
        for session in 3..=5 {
            decoder.watch(&[1, session]);
            decoder.open(session, fixture(JPEG), None);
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
            detail: None,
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
