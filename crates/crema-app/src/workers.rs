//! The viewer's worker threads: one decodes, one renders, one takes out
//! noise, and one finds the sky or the subject. Each is one long-lived thread behind a mailbox with one slot per session on screen, so each session's newest request
//! wins and nothing queues up. Compare shows two sessions; neither cancels the other.
//!
//! A flick through ten files must not run ten decodes. The decoder takes the request that
//! waits and checks that its session is still on screen; a request that was replaced or
//! closed is skipped, and a decode that finished for a closed session is dropped. A picture
//! too big to hold whole comes back shrunk, and a session zoomed past it asks for detail: a
//! full-resolution part decoded the same way. The preview and the info run on a helper
//! beside the decode. The decode itself cannot be stopped (rawler has no cancellation), so a
//! picture opened while another decodes waits for that one to finish: up to one extra decode
//! of latency, the price of never running two full decodes at once.
//!
//! Beside the pyramids on screen, the decoder holds two more: the picture last left, for
//! going back to it, and the one the viewer is likely to open next, read while nothing
//! waits. Either is served only if its file has not changed since. The guess cannot be
//! stopped either, so a request made during it waits, as above. Someone going back and forth
//! between two pictures would wait on a new guess at every turn, so the guess then stays.
//!
//! The renderer runs whatever waits as soon as the last render is done, without a round
//! trip through the UI thread, so drafts pipeline at the display's frame rate.

use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use crema_core::{AreaKind, EditParams};
use crema_io::{FileStamp, LensCorrection, Parts};
use crema_library::{ModelStore, caught};
use crema_pipeline::{NoiseProfile, Pyramid, Window, clean, clean_part};

use crate::app::Message;
use crate::disk;
use crate::mailbox::{self, Mailbox};
use crate::viewer::{Detail, DetailAsk, Opened, RenderJob};

pub struct Renderer {
    waiting: Mailbox<Box<RenderJob>>,
}

impl Renderer {
    /// Starts the worker; it reports through `send`.
    pub fn new(send: impl Fn(Message) + Send + 'static) -> Renderer {
        let waiting = Mailbox::worker(move |session, job: Box<RenderJob>| {
            // A panic must still answer, or the viewer waits on this render forever.
            let result = panic::catch_unwind(AssertUnwindSafe(|| job.run()))
                .map_err(|_| "the render crashed".to_string());
            send(Message::Rendered {
                session,
                generation: job.generation,
                result,
            });
        });
        Self { waiting }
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

/// Takes the noise out of pictures, one at a time: each keeps every core busy for seconds.
pub struct Cleaner {
    waiting: Mailbox<Arc<Pyramid>>,
}

impl Cleaner {
    /// Starts the worker; it reports through `send`.
    pub fn new(send: impl Fn(Message) + Send + 'static) -> Cleaner {
        let waiting = Mailbox::worker(move |session, source: Arc<Pyramid>| {
            let cleaned = || Pyramid::shrunk(clean(source.top()), source.size());
            let result = panic::catch_unwind(AssertUnwindSafe(cleaned))
                .map(Arc::new)
                .map_err(|_| "reducing the noise crashed".to_string());
            send(Message::Cleaned {
                session,
                source,
                result,
            });
        });
        Self { waiting }
    }

    /// Asks for `source`, the picture `session` shows, without its noise.
    pub fn clean(&self, session: u64, source: Arc<Pyramid>) {
        self.waiting.put(session, source);
    }

    /// Drops the waiting pictures of sessions no longer on screen.
    pub fn watch(&self, live: &[u64]) {
        self.waiting.retain(live);
    }
}

/// A part of the picture to look for, for a mask of it.
pub struct Search {
    pub request: u64,
    pub of: AreaKind,
    pub source: Arc<Pyramid>,
    pub edits: Box<EditParams>,
}

/// Looks for skies and subjects, one at a time: a subject takes 2 GB while it is looked for.
pub struct Finder {
    waiting: Mailbox<Search>,
}

impl Finder {
    /// Starts the worker; it reports through `send`.
    pub fn new(models: ModelStore, send: impl Fn(Message) + Send + 'static) -> Finder {
        let waiting = Mailbox::worker(move |session, search: Search| {
            let Search {
                request,
                of,
                source,
                edits,
            } = search;
            let find = || disk::find_area(of, &models, &source, &edits);
            let found = panic::catch_unwind(AssertUnwindSafe(find))
                .unwrap_or_else(|_| Err("image analysis failed".to_string()));
            send(Message::AreaFound {
                session,
                request,
                of,
                found,
            });
        });
        Self { waiting }
    }

    /// Asks for `search`, in place of any its session still has waiting.
    pub fn find(&self, session: u64, search: Search) {
        self.waiting.put(session, search);
    }

    /// Drops the waiting searches of sessions no longer on screen.
    pub fn watch(&self, live: &[u64]) {
        self.waiting.retain(live);
    }
}

/// Decodes details, and remembers the noise of the last picture it cleaned one of: that is
/// measured in a part of the picture all of them share.
#[derive(Default)]
pub struct DetailReader {
    noise: Option<(PathBuf, FileStamp, LensCorrection, NoiseProfile)>,
}

impl DetailReader {
    pub fn read(
        &mut self,
        path: &Path,
        ask: DetailAsk,
        lens: LensCorrection,
    ) -> Result<Detail, String> {
        let stamp = FileStamp::read(path).ok();
        let profile = ask
            .noise
            .map(|sample| self.profile(path, stamp, sample, lens))
            .transpose()?;
        let image = disk::decode_detail(path, ask.rect, lens)?;
        check_unchanged(path, stamp)?;
        Ok(Detail {
            rect: ask.rect,
            cleaned: profile.map(|profile| clean_part(&image, &profile)),
            image,
        })
    }

    fn profile(
        &mut self,
        path: &Path,
        now: Option<FileStamp>,
        sample: Window,
        lens: LensCorrection,
    ) -> Result<NoiseProfile, String> {
        let known = self
            .noise
            .as_ref()
            .filter(|(p, stamp, l, _)| p == path && Some(*stamp) == now && *l == lens);
        if let Some((.., profile)) = known {
            return Ok(*profile);
        }
        let profile = NoiseProfile::measure(&disk::decode_detail(path, sample, lens)?);
        self.noise = now.map(|stamp| (path.to_path_buf(), stamp, lens, profile));
        Ok(profile)
    }
}

/// What a session asks the decoder for.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// The picture, with its preview and info meanwhile, and the one likely to follow it.
    Open(PathBuf, Option<PathBuf>, LensCorrection),
    /// A part of the upright picture at full resolution.
    Detail(PathBuf, DetailAsk, LensCorrection),
}

pub struct Decoder {
    waiting: Mailbox<Request>,
    /// The sessions on screen.
    live: Arc<Mutex<Vec<u64>>>,
    shelf: Arc<Mutex<Shelf>>,
}

/// A decoded picture, and its file as it stood before the decode.
struct Picture {
    path: PathBuf,
    stamp: FileStamp,
    lens: LensCorrection,
    parts: Parts,
    pyramid: Arc<Pyramid>,
}

fn check_unchanged(path: &Path, stamp: Option<FileStamp>) -> Result<(), String> {
    if stamp.is_some() && FileStamp::read(path).ok() != stamp {
        return Err(format!(
            "{} changed while it was being decoded",
            path.display()
        ));
    }
    Ok(())
}

/// The pictures an open can be served from without a decode. The UI thread waits on its
/// lock, and freeing a big picture takes a while, so every method hands back what it lets go
/// of, to be dropped elsewhere.
#[derive(Default)]
struct Shelf {
    /// Those on screen, by session.
    shown: Vec<(u64, Picture)>,
    /// Those whose session has left, oldest first. An open keeps only the newest.
    left: Vec<Picture>,
    /// The one decoded before anyone asked.
    ahead: Option<Picture>,
    /// The last open went back to a picture that had been left.
    went_back: bool,
}

/// What `Shelf::take` found for an open.
struct Taken {
    picture: Option<Picture>,
    /// Those given up to make room for the next decode.
    dropped: Vec<Picture>,
    /// The guess held stays, so none is to be decoded.
    keeps_guess: bool,
}

impl Shelf {
    /// The held picture of `path` decoded with `lens` if its file still has `stamp`.
    fn take(&mut self, path: &Path, stamp: Option<FileStamp>, lens: LensCorrection) -> Taken {
        let asked = |p: &Picture| p.path == path && Some(p.stamp) == stamp && p.lens == lens;
        let at = self.left.iter().position(asked);
        let went_back = std::mem::replace(&mut self.went_back, at.is_some());
        let picture = match at {
            Some(at) => Some(self.left.remove(at)),
            None => self.ahead.take_if(|p| asked(p)),
        };
        let keeps_guess = went_back && at.is_some() && self.ahead.is_some();
        let guess = self.ahead.take_if(|_| !keeps_guess);
        let extra = self.left.len().saturating_sub(1);
        Taken {
            picture,
            dropped: self.left.drain(..extra).chain(guess).collect(),
            keeps_guess,
        }
    }

    /// Notes that `session` shows `picture` in place of the one it showed, unless it has
    /// left the screen meanwhile. Hands back what it lets go of.
    fn show(&mut self, live: &[u64], session: u64, picture: Picture) -> Vec<Picture> {
        let mut gone: Vec<Picture> = self
            .shown
            .extract_if(.., |(shown, _)| *shown == session)
            .map(|(_, picture)| picture)
            .collect();
        if live.contains(&session) {
            self.shown.push((session, picture));
        } else {
            gone.push(picture);
        }
        gone
    }

    /// Holds `picture` for the open expected next, unless every session has left. `watch`
    /// empties the shelf after changing the sessions, so a viewer closed during the decode
    /// cannot leave a picture behind.
    fn expect(&mut self, live: &[u64], picture: Picture) -> Option<Picture> {
        if live.is_empty() {
            return Some(picture);
        }
        self.ahead.replace(picture)
    }

    /// Sets aside the pictures of sessions not in `live`, or gives up all when none is.
    fn leave(&mut self, live: &[u64]) -> Vec<Picture> {
        let gone = self
            .shown
            .extract_if(.., |(session, _)| !live.contains(session));
        self.left.extend(gone.map(|(_, picture)| picture));
        if !live.is_empty() {
            return Vec::new();
        }
        self.left.drain(..).chain(self.ahead.take()).collect()
    }
}

/// Image processing after decoding also runs on the shared viewer worker. A failed
/// picture must leave the worker available for the next one.
fn picture_work<T>(path: &Path, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    caught(work)
        .map_err(|reason| format!("{}: image processing crashed: {reason}", path.display()))?
}

/// `path` decoded with `lens`, and as a picture to hold, unless its file has no date to know
/// it by.
fn read(path: PathBuf, lens: LensCorrection) -> Result<(Opened, Option<Picture>), String> {
    let stamp = FileStamp::read(&path).ok();
    let (pyramid, parts) = picture_work(&path, || {
        disk::decode_pyramid(&path, disk::HELD_PIXELS, lens)
    })?;
    check_unchanged(&path, stamp)?;
    let pyramid = Arc::new(pyramid);
    let opened = Opened {
        pyramid: Arc::clone(&pyramid),
        lens,
        parts,
    };
    let picture = stamp.map(|stamp| Picture {
        path,
        stamp,
        lens,
        parts,
        pyramid,
    });
    Ok((opened, picture))
}

impl Decoder {
    /// Starts the worker; it reports through `send`.
    pub fn new(send: impl Fn(Message) + Send + Sync + 'static) -> Decoder {
        let send = Arc::new(send);
        let (waiting, inbox) = mailbox::channel();
        let live = Arc::new(Mutex::new(Vec::new()));
        let shelf = Arc::new(Mutex::new(Shelf::default()));
        let decoder = Decoder {
            waiting,
            live: Arc::clone(&live),
            shelf: Arc::clone(&shelf),
        };
        thread::spawn(move || {
            let sessions = live;
            let mut wanted: Option<PathBuf> = None;
            let mut details = DetailReader::default();
            loop {
                if let Some(path) = wanted.take()
                    && inbox.is_idle()
                    && !sessions.lock().unwrap().is_empty()
                {
                    // Nobody asked for this file, so a failure costs only the guess, and
                    // the open that follows decodes it again and reports for itself.
                    if let Ok((_, Some(picture))) = read(path, LensCorrection::On) {
                        let mut shelf = shelf.lock().unwrap();
                        let unwanted = shelf.expect(&sessions.lock().unwrap(), picture);
                        drop(shelf);
                        drop(unwanted);
                    }
                }
                let Some((session, request)) = inbox.take() else {
                    break;
                };
                let live = || sessions.lock().unwrap().contains(&session);
                if !live() {
                    continue;
                }
                match request {
                    Request::Open(path, next, lens) => {
                        let now = FileStamp::read(&path).ok();
                        let taken = shelf.lock().unwrap().take(&path, now, lens);
                        wanted = next.filter(|_| !taken.keeps_guess);
                        // The preview and info are a tenth of the decode; they run beside
                        // it rather than before it, and the viewer ignores a preview that
                        // lands after the decode. A held picture needs none.
                        let previewed = taken.picture.is_none();
                        let (aside, send_aside) = (path.clone(), Arc::clone(&send));
                        let shown = Arc::clone(&sessions);
                        let helper = thread::Builder::new().spawn(move || {
                            let live = || shown.lock().unwrap().contains(&session);
                            let result = picture_work(&aside, || {
                                if previewed
                                    && let Some(preview) = disk::preview(&aside)
                                    && live()
                                {
                                    send_aside(Message::Previewed { session, preview });
                                }
                                disk::info(&aside)
                            });
                            if live() {
                                send_aside(Message::Info { session, result });
                            }
                        });
                        if let Err(error) = helper
                            && live()
                        {
                            send(Message::Info {
                                session,
                                result: Err(format!(
                                    "{}: cannot start reading photo information: {error}",
                                    path.display()
                                )),
                            });
                        }
                        drop(taken.dropped);
                        let opened = match taken.picture {
                            Some(held) => Ok((
                                Opened {
                                    pyramid: Arc::clone(&held.pyramid),
                                    lens: held.lens,
                                    parts: held.parts,
                                },
                                Some(held),
                            )),
                            None => read(path, lens),
                        };
                        if !live() {
                            continue;
                        }
                        let result = opened.map(|(opened, picture)| {
                            if let Some(picture) = picture {
                                let mut shelf = shelf.lock().unwrap();
                                let gone = shelf.show(&sessions.lock().unwrap(), session, picture);
                                drop(shelf);
                                drop(gone);
                            }
                            opened
                        });
                        send(Message::Decoded { session, result });
                    }
                    Request::Detail(path, ask, lens) => {
                        let result =
                            picture_work(&path, || details.read(&path, ask, lens)).map(Arc::new);
                        if live() {
                            send(Message::Detailed {
                                session,
                                ask,
                                lens,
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
    pub fn open(&self, session: u64, path: PathBuf, next: Option<PathBuf>, lens: LensCorrection) {
        self.waiting.put(session, Request::Open(path, next, lens));
    }

    /// Asks for a part of `session`'s upright picture at full resolution, in place of any
    /// request the session still has waiting.
    pub fn detail(&self, session: u64, path: PathBuf, ask: DetailAsk, lens: LensCorrection) {
        self.waiting.put(session, Request::Detail(path, ask, lens));
    }

    /// Tells the worker which sessions are on screen now, dropping the others' requests.
    pub fn watch(&self, live: &[u64]) {
        *self.live.lock().unwrap() = live.to_vec();
        self.waiting.retain(live);
        let dropped = self.shelf.lock().unwrap().leave(live);
        if !dropped.is_empty() {
            let _ = thread::Builder::new().spawn(move || drop(dropped));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc;
    use std::time::{Duration, Instant, SystemTime};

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

    #[test]
    fn closing_the_viewer_workers_releases_their_report_channel() {
        let (reports, receive) = mpsc::channel::<Message>();
        let send = move |message| {
            let _ = reports.send(message);
        };
        let decoder = Decoder::new(send.clone());
        let renderer = Renderer::new(send.clone());
        let cleaner = Cleaner::new(send.clone());
        let finder = Finder::new(ModelStore::new(PathBuf::from("no models")), send);
        drop((decoder, renderer, cleaner, finder));
        assert!(matches!(
            receive.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn a_crash_after_decoding_names_the_photo_and_the_next_picture_still_opens() {
        let dir = TempDir::new("processing-failure");
        let path = dir.path().join("picture.jpg");
        image::RgbImage::new(24, 16).save(&path).unwrap();
        let failed: Result<(), String> = picture_work(&path, || {
            disk::decode_pyramid(&path, disk::HELD_PIXELS, LensCorrection::On)?;
            panic!("processing stopped")
        });
        let reason = failed.unwrap_err();
        assert!(reason.contains("picture.jpg") && reason.contains("processing stopped"));
        assert_eq!(
            read(path, LensCorrection::On).unwrap().0.pyramid.size(),
            (24, 16)
        );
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
            | Message::Rendered { session, .. }
            | Message::AreaFound { session, .. } => *session,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn one_search_runs_at_a_time_and_only_the_newest_of_each_picture_on_screen_waits() {
        let picture = LinearImage::new(8, 8, vec![[0.2; 3]; 64]).unwrap();
        let picture = Arc::new(Pyramid::build(picture));
        let search = |of| Search {
            request: 42,
            of,
            source: picture.clone(),
            edits: Box::default(),
        };
        let (mut held, send) = Held::new();
        let finder = Finder::new(ModelStore::new(PathBuf::from("no models")), send);
        finder.find(1, search(AreaKind::Sky));
        assert_eq!(session_of(&held.next()), 1);
        for _ in 0..5 {
            finder.find(1, search(AreaKind::Sky));
        }
        finder.find(2, search(AreaKind::Sky));
        finder.find(1, search(AreaKind::Subject));
        finder.watch(&[1, 3]);
        finder.find(3, search(AreaKind::Sky));
        held.release();
        let Message::AreaFound {
            session,
            request: 42,
            of,
            found,
        } = held.next()
        else {
            panic!("no search");
        };
        assert_eq!((session, of), (1, AreaKind::Subject));
        assert!(found.is_err(), "the model is not there");
        assert_eq!(session_of(&held.next()), 3);
        assert!(held.reports.try_recv().is_err());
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
        decoder.open(session, fixture(name), None, LensCorrection::On);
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
            result: Ok(opened), ..
        } = last
        else {
            panic!("{last:?}");
        };
        assert_eq!(opened.pyramid.size(), (3024, 4032));
        let info = |m: &Message| matches!(m, Message::Info { session: 5, .. });
        if !messages.iter().any(info) {
            assert!(info(&held.next()), "the newest session's info arrives");
        }
        no_decode_was_left_waiting(&decoder, &held);
    }

    #[test]
    fn the_lens_switch_reaches_the_decode_of_a_picture_and_of_its_parts() {
        let (decoder, mut held) = decoder();
        held.release();
        decoder.watch(&[1]);
        let raw = fixture(ARW);
        let corner = Window {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        };
        let mut pictures = Vec::new();
        for lens in [LensCorrection::On, LensCorrection::Off, LensCorrection::On] {
            decoder.open(1, raw.clone(), None, lens);
            let Some(Message::Decoded {
                result: Ok(opened), ..
            }) = until_decoded(&held).pop()
            else {
                panic!("the RAW decodes");
            };
            assert_eq!(opened.lens, lens);
            let ask = DetailAsk {
                rect: corner,
                noise: None,
            };
            decoder.detail(1, raw.clone(), ask, lens);
            let part = loop {
                if let Message::Detailed { result, .. } = held.next() {
                    break result.unwrap();
                }
            };
            let whole = opened.pyramid.top();
            let worst = (0..64 * 64)
                .flat_map(|i| {
                    let same = whole.pixels[i / 64 * whole.width as usize + i % 64];
                    std::array::from_fn::<f32, 3, _>(|c| (part.image.pixels[i][c] - same[c]).abs())
                })
                .fold(0.0, f32::max);
            assert!(worst < 1e-3, "{lens:?}: the part is off by {worst}");
            pictures.push(opened.pyramid);
        }
        let shown = |i: usize| &pictures[i].top().pixels[..64];
        assert_ne!(shown(0), shown(1));
        assert_eq!(shown(0), shown(2));

        decoder.watch(&[2]);
        decoder.open(2, raw, None, LensCorrection::Off);
        let Some(Message::Decoded {
            result: Ok(opened), ..
        }) = until_decoded(&held).pop()
        else {
            panic!("the RAW decodes");
        };
        assert_eq!(opened.lens, LensCorrection::Off, "not the one just left");
        assert_eq!(&opened.pyramid.top().pixels[..64], shown(1));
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
        decoder.open(
            1,
            fixture(JPEG),
            Some(next.to_path_buf()),
            LensCorrection::On,
        );
        until_decoded(&held);
        held.release();
        let start = Instant::now();
        while decoder.shelf.lock().unwrap().ahead.is_none() {
            assert!(start.elapsed() < PATIENCE, "the guess lands");
            thread::sleep(Duration::from_millis(1));
        }
        (decoder, held)
    }

    /// The upright size or the error that opening `path` as a new session ends with.
    fn opened(decoder: &Decoder, held: &Held, path: &Path) -> Result<(u32, u32), String> {
        decoder.watch(&[2]);
        decoder.open(2, path.to_path_buf(), None, LensCorrection::On);
        match until_decoded(held).pop() {
            Some(Message::Decoded { result, .. }) => {
                result.map(|opened| (opened.pyramid.top().width, opened.pyramid.top().height))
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
    fn a_held_picture_comes_without_a_preview() {
        let next = fixture(JPEG);
        let (decoder, held) = guessed(&next);
        // The first open's own reports may still be on their way.
        decoder.watch(&[2]);
        decoder.open(2, next, None, LensCorrection::On);
        let (mut decoded, mut info) = (false, false);
        while !(decoded && info) {
            match held.next() {
                Message::Decoded { session: 2, .. } => decoded = true,
                Message::Info { session: 2, .. } => info = true,
                Message::Previewed { session: 1, .. } | Message::Info { session: 1, .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_picture_decoded_ahead_serves_the_open_of_its_unchanged_file() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let (decoder, held) = guessed(&next);
        let ahead = cached(&decoder, &next);
        assert!(opened(&decoder, &held, &next).is_ok());
        assert!(Arc::ptr_eq(&ahead, &cached(&decoder, &next)));
        assert!(decoder.shelf.lock().unwrap().ahead.is_none(), "served once");
    }

    #[test]
    fn a_file_rewritten_after_the_guess_is_decoded_again() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let meta = fs::metadata(&next).unwrap();
        let later = meta.modified().unwrap() + Duration::from_secs(2);
        for (length, modified) in [
            (meta.len(), meta.modified().unwrap()),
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
        let wanted = disk::decode_pyramid(&other, disk::HELD_PIXELS, LensCorrection::On)
            .unwrap()
            .0;
        assert_eq!(
            opened(&decoder, &held, &other),
            Ok((wanted.top().width, wanted.top().height))
        );
        assert!(decoder.shelf.lock().unwrap().ahead.is_none());
    }

    #[test]
    fn a_file_that_cannot_decode_leaves_nothing_held_and_its_open_reports_the_failure() {
        let dir = TempDir::new("ahead");
        let next = dir.path().join("broken.jpg");
        fs::write(&next, b"not a picture").unwrap();
        let (decoder, mut held) = decoder();
        decoder.watch(&[1]);
        decoder.open(1, fixture(JPEG), Some(next.clone()), LensCorrection::On);
        until_decoded(&held);
        held.release();
        assert!(opened(&decoder, &held, &next).is_err());
        assert!(decoder.shelf.lock().unwrap().ahead.is_none());
    }

    #[test]
    fn closing_the_viewer_lets_go_of_the_guess() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let (decoder, _held) = guessed(&next);
        decoder.watch(&[]);
        assert!(decoder.shelf.lock().unwrap().ahead.is_none());
    }

    #[test]
    fn a_guess_that_lands_after_the_viewer_closed_is_not_kept() {
        let picture = || read(fixture(JPEG), LensCorrection::On).unwrap().1.unwrap();
        let mut shelf = Shelf::default();
        assert!(shelf.expect(&[], picture()).is_some());
        assert!(shelf.ahead.is_none());
        assert!(shelf.expect(&[1], picture()).is_none());
        assert!(shelf.ahead.is_some());
    }

    /// Opens each of `paths` as a new session in place of the last, as stepping does, and
    /// says for each whether a picture came.
    fn stepped(decoder: &Decoder, held: &Held, first: u64, paths: &[&Path]) -> Vec<bool> {
        let sessions = first..;
        sessions
            .zip(paths)
            .map(|(session, path)| {
                decoder.watch(&[session]);
                decoder.open(session, path.to_path_buf(), None, LensCorrection::On);
                match until_decoded(held).pop() {
                    Some(Message::Decoded { result, .. }) => result.is_ok(),
                    other => panic!("{other:?}"),
                }
            })
            .collect()
    }

    fn copies<const N: usize>(dir: &TempDir, names: [&str; N]) -> [PathBuf; N] {
        names.map(|name| {
            let path = dir.path().join(name);
            fs::copy(fixture(JPEG), &path).unwrap();
            path
        })
    }

    fn cached(decoder: &Decoder, path: &Path) -> Arc<Pyramid> {
        let shelf = decoder.shelf.lock().unwrap();
        let picture = shelf
            .shown
            .iter()
            .map(|(_, p)| p)
            .chain(&shelf.left)
            .chain(&shelf.ahead)
            .find(|p| p.path == path)
            .unwrap();
        Arc::clone(&picture.pyramid)
    }

    #[test]
    fn a_replacement_with_the_same_size_and_date_is_not_served_from_the_guess() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let (decoder, held) = guessed(&next);
        let meta = fs::metadata(&next).unwrap();
        let replacement = dir.path().join("new.jpg");
        spoil(&replacement, meta.len(), meta.modified().unwrap());
        fs::rename(replacement, &next).unwrap();
        assert!(opened(&decoder, &held, &next).is_err());
    }

    #[test]
    fn going_back_and_forth_between_two_pictures_decodes_neither_again() {
        let dir = TempDir::new("back");
        let [a, b] = copies(&dir, ["a.jpg", "b.jpg"]);
        let (decoder, mut held) = decoder();
        held.release();
        assert_eq!(stepped(&decoder, &held, 1, &[&a, &b]), [true; 2]);
        let before = [cached(&decoder, &a), cached(&decoder, &b)];
        assert_eq!(stepped(&decoder, &held, 3, &[&a, &b, &a]), [true; 3]);
        assert!(Arc::ptr_eq(&before[0], &cached(&decoder, &a)));
        assert!(Arc::ptr_eq(&before[1], &cached(&decoder, &b)));
    }

    #[test]
    fn going_back_and_forth_keeps_the_guess_rather_than_decoding_a_new_one_each_time() {
        let dir = TempDir::new("back");
        let [before, a, b, after] = copies(&dir, ["before.jpg", "a.jpg", "b.jpg", "after.jpg"]);
        let (decoder, mut held) = decoder();
        held.release();
        let guess = || {
            let shelf = decoder.shelf.lock().unwrap();
            shelf.ahead.as_ref().map(|p| p.path.clone())
        };
        let step = |session, to: &PathBuf, next: &PathBuf| {
            decoder.watch(&[session]);
            decoder.open(session, to.clone(), Some(next.clone()), LensCorrection::On);
            until_decoded(&held);
        };
        let guessed = |path: &PathBuf| {
            let deadline = Instant::now() + PATIENCE;
            while guess().as_ref() != Some(path) {
                assert!(Instant::now() < deadline, "{} is guessed", path.display());
                thread::sleep(Duration::from_millis(5));
            }
        };
        step(1, &a, &b);
        guessed(&b);
        step(2, &b, &after);
        guessed(&after);
        step(3, &a, &before);
        guessed(&before);
        for session in 4..8 {
            let (to, next) = match session % 2 {
                0 => (&b, &after),
                _ => (&a, &before),
            };
            step(session, to, next);
            assert_eq!(guess().as_ref(), Some(&before));
        }
        step(8, &after, &b);
        guessed(&b);
    }

    #[test]
    fn only_the_picture_last_left_is_held() {
        let dir = TempDir::new("back");
        let [a, b, c] = copies(&dir, ["a.jpg", "b.jpg", "c.jpg"]);
        let (decoder, mut held) = decoder();
        held.release();
        assert_eq!(stepped(&decoder, &held, 1, &[&a, &b]), [true; 2]);
        let first = Arc::downgrade(&cached(&decoder, &a));
        let second = cached(&decoder, &b);
        assert_eq!(stepped(&decoder, &held, 3, &[&c]), [true]);
        assert!(first.upgrade().is_none());
        assert_eq!(decoder.shelf.lock().unwrap().left.len(), 1);
        assert_eq!(stepped(&decoder, &held, 4, &[&b]), [true]);
        assert!(Arc::ptr_eq(&second, &cached(&decoder, &b)));
    }

    #[test]
    fn a_picture_rewritten_after_it_was_left_is_decoded_again() {
        let dir = TempDir::new("back");
        let [a, b] = copies(&dir, ["a.jpg", "b.jpg"]);
        let (decoder, mut held) = decoder();
        held.release();
        assert_eq!(stepped(&decoder, &held, 1, &[&a, &b]), [true; 2]);
        let meta = fs::metadata(&a).unwrap();
        let later = meta.modified().unwrap() + Duration::from_secs(2);
        spoil(&a, meta.len(), later);
        assert_eq!(stepped(&decoder, &held, 3, &[&a]), [false]);
    }

    #[test]
    fn comparing_the_picture_on_screen_with_the_one_before_it_decodes_neither() {
        let dir = TempDir::new("back");
        let [a, b] = copies(&dir, ["a.jpg", "b.jpg"]);
        let (decoder, mut held) = decoder();
        held.release();
        assert_eq!(stepped(&decoder, &held, 1, &[&a, &b]), [true; 2]);
        let before = [cached(&decoder, &a), cached(&decoder, &b)];
        decoder.watch(&[3, 4]);
        decoder.open(3, b.clone(), None, LensCorrection::On);
        decoder.open(4, a.clone(), None, LensCorrection::On);
        for _ in 0..2 {
            let last = until_decoded(&held).pop();
            assert!(matches!(last, Some(Message::Decoded { result: Ok(_), .. })));
        }
        assert_eq!(decoder.shelf.lock().unwrap().shown.len(), 2);
        assert!(Arc::ptr_eq(&before[0], &cached(&decoder, &a)));
        assert!(Arc::ptr_eq(&before[1], &cached(&decoder, &b)));
    }

    #[test]
    fn closing_the_viewer_lets_go_of_every_picture() {
        let dir = TempDir::new("back");
        let [a, b, c] = copies(&dir, ["a.jpg", "b.jpg", "c.jpg"]);
        let (decoder, mut held) = decoder();
        held.release();
        assert_eq!(stepped(&decoder, &held, 1, &[&a, &b, &c]), [true; 3]);
        decoder.watch(&[]);
        let shelf = decoder.shelf.lock().unwrap();
        assert!(shelf.shown.is_empty() && shelf.left.is_empty() && shelf.ahead.is_none());
    }

    #[test]
    fn nothing_is_guessed_with_no_viewer_on_screen() {
        let dir = TempDir::new("ahead");
        let next = dir.copy(JPEG);
        let (decoder, mut held) = decoder();
        decoder.watch(&[1]);
        decoder.open(1, fixture(JPEG), Some(next), LensCorrection::On);
        until_decoded(&held);
        decoder.watch(&[]);
        held.release();
        no_decode_was_left_waiting(&decoder, &held);
        assert!(decoder.shelf.lock().unwrap().ahead.is_none());
    }

    #[test]
    fn two_sessions_on_screen_both_decode_and_a_burst_on_one_spares_the_other() {
        let (decoder, mut held) = decoder();
        decoder.watch(&[1, 2]);
        decoder.open(1, fixture(ARW), None, LensCorrection::On);
        assert!(matches!(held.next(), Message::Previewed { session: 1, .. }));
        decoder.open(2, fixture(JPEG), None, LensCorrection::On);
        for session in 3..=5 {
            decoder.watch(&[1, session]);
            decoder.open(session, fixture(JPEG), None, LensCorrection::On);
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
            cleaned: None,
            detail: None,
            edits,
            quality: Quality::Full,
            clipping: false,
            show_mask: None,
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
    fn closing_a_busy_renderer_discards_the_next_frame() {
        let (renderer, mut held) = renderer();
        renderer.render(job(1, 4));
        assert_eq!(rendered(&held, 1), [(1, 1)]);
        renderer.render(job(2, 4));
        drop(renderer);
        held.release();
        assert!(matches!(
            held.reports.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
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
    fn the_noise_of_one_picture_is_not_used_for_another_or_after_the_lens_switch() {
        let rect = Window {
            x: 900,
            y: 700,
            width: 200,
            height: 160,
        };
        let noise = Some(rect);
        let ask = DetailAsk { rect, noise };
        let read = |reader: &mut DetailReader, name: &str, lens| {
            let part = reader.read(&fixture(name), ask, lens).unwrap();
            part.cleaned.unwrap().pixels
        };
        let mut reader = DetailReader::default();
        let of = [
            (ARW, LensCorrection::On),
            (ARW, LensCorrection::Off),
            (JPEG, LensCorrection::Off),
            (ARW, LensCorrection::Off),
        ];
        for (name, lens) in of {
            let kept = read(&mut reader, name, lens);
            let fresh = read(&mut DetailReader::default(), name, lens);
            assert!(kept == fresh, "{name} {lens:?}");
        }
    }

    #[test]
    fn the_cleaner_hands_back_the_picture_it_was_given_without_its_noise() {
        let (mut held, send) = Held::new();
        let cleaner = Cleaner::new(send);
        let speckled = |i: u32| [0.4 + 0.05 * ((i * 7919) % 97) as f32 / 97.0; 3];
        let image = LinearImage::new(300, 200, (0..60_000).map(speckled).collect()).unwrap();
        let source = Arc::new(Pyramid::shrunk(image, (900, 600)));
        cleaner.clean(1, Arc::clone(&source));
        let Message::Cleaned {
            session,
            source: of,
            result,
        } = held.next()
        else {
            panic!("a clean picture");
        };
        assert_eq!(session, 1);
        assert!(Arc::ptr_eq(&of, &source));
        let cleaned = result.unwrap();
        assert_eq!(cleaned.size(), (900, 600));
        let sizes = |p: &Pyramid| -> Vec<u32> { p.levels().iter().map(|l| l.width).collect() };
        assert_eq!(sizes(&cleaned), sizes(&source));
        assert_ne!(cleaned.top().pixels, source.top().pixels);

        cleaner.clean(2, Arc::clone(&source));
        cleaner.clean(3, Arc::clone(&source));
        cleaner.watch(&[3]);
        held.release();
        let Message::Cleaned { session, .. } = held.next() else {
            panic!("a clean picture");
        };
        assert_eq!(session, 3, "2 left the screen before its turn");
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
