//! The viewer's worker threads: one decodes, one renders, one takes out
//! noise, and one finds the sky or the subject. Each is one long-lived thread behind a mailbox with one slot per session on screen, so each session's newest request
//! wins and nothing queues up. Compare shows two sessions; neither cancels the other.
//!
//! A flick through ten files must not run ten decodes. The decoder takes the request that
//! waits and checks that its session is still on screen; a request that was replaced or
//! closed is skipped, and a decode that finished for a closed session is dropped. A picture
//! too big to hold whole comes back shrunk, and a session zoomed past it asks for detail: a
//! full-resolution part decoded the same way. Two readers handle previews and photo information
//! alongside the decode. The decode itself cannot be stopped (rawler has no cancellation), so a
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

mod previews;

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
use crate::viewer::{Detail, DetailAsk, NextPhoto, Opened, RenderJob};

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
    Open(PathBuf, Option<NextPhoto>, LensCorrection),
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
    read_at(path, lens, stamp)
}

fn read_at(
    path: PathBuf,
    lens: LensCorrection,
    stamp: Option<FileStamp>,
) -> Result<(Opened, Option<Picture>), String> {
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
            let mut previews = previews::Readers::new(sessions.clone(), send.clone());
            let mut wanted: Option<(u64, NextPhoto)> = None;
            let mut details = DetailReader::default();
            loop {
                if let Some((session, next)) = wanted.take()
                    && inbox.is_idle()
                    && sessions.lock().unwrap().contains(&session)
                {
                    // Nobody asked for this file, so a failure costs only the guess, and
                    // the open that follows decodes it again and reports for itself.
                    if let Ok((_, Some(picture))) = read(next.path, next.lens) {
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
                        wanted = next
                            .filter(|_| !taken.keeps_guess)
                            .map(|next| (session, next));
                        if let Err(error) =
                            previews.request(session, &path, now, taken.picture.is_none())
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
                            None => read_at(path, lens, now),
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
    pub fn open(&self, session: u64, path: PathBuf, next: Option<NextPhoto>, lens: LensCorrection) {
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
mod tests;
