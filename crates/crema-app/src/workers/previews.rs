//! Read previews and photo information alongside the full decode.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use crema_io::FileStamp;

use super::{check_unchanged, picture_work};
use crate::app::Message;
use crate::disk;
use crate::mailbox::{self, Mailbox};

struct Photo {
    path: PathBuf,
    stamp: Option<FileStamp>,
    preview: bool,
}

pub(super) struct Readers {
    waiting: Option<Mailbox<Photo>>,
    sessions: Arc<Mutex<Vec<u64>>>,
    send: Arc<dyn Fn(Message) + Send + Sync>,
}

impl Readers {
    pub(super) fn new(
        sessions: Arc<Mutex<Vec<u64>>>,
        send: Arc<dyn Fn(Message) + Send + Sync>,
    ) -> Self {
        Self {
            waiting: None,
            sessions,
            send,
        }
    }

    pub(super) fn request(
        &mut self,
        session: u64,
        path: &Path,
        stamp: Option<FileStamp>,
        preview: bool,
    ) -> io::Result<()> {
        let waiting = match &self.waiting {
            Some(waiting) => waiting,
            None => self.waiting.insert(self.start()?),
        };
        let sessions = self.sessions.lock().unwrap();
        waiting.retain(&sessions);
        if sessions.contains(&session) {
            waiting.put(
                session,
                Photo {
                    path: path.to_owned(),
                    stamp,
                    preview,
                },
            );
        }
        Ok(())
    }

    fn start(&self) -> io::Result<Mailbox<Photo>> {
        let (waiting, inbox) = mailbox::channel::<Photo>();
        // A slow read on one side of Compare must leave a reader for the other.
        for index in 0..2 {
            let inbox = inbox.clone();
            let send = self.send.clone();
            let sessions = self.sessions.clone();
            let started = thread::Builder::new().spawn(move || {
                while let Some((session, photo)) = inbox.take() {
                    let live = || sessions.lock().unwrap().contains(&session);
                    if !live() {
                        continue;
                    }
                    let result = picture_work(&photo.path, || {
                        if photo.preview
                            && let Some(preview) = disk::preview(&photo.path)
                            && live()
                        {
                            check_unchanged(&photo.path, photo.stamp)?;
                            send(Message::Previewed { session, preview });
                        }
                        let info = disk::info(&photo.path)?;
                        check_unchanged(&photo.path, photo.stamp)?;
                        Ok(info)
                    });
                    if live() {
                        send(Message::Info { session, result });
                    }
                }
            });
            if index == 0 {
                started?;
            }
        }
        Ok(waiting)
    }
}
