use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;

use crema_library::Config;
use iced::futures::channel::oneshot;

enum Command {
    Save(Box<Config>),
    Flush(oneshot::Sender<Result<(), String>>),
}

pub struct ConfigWriter {
    tx: Sender<Command>,
}

impl ConfigWriter {
    pub fn new(path: PathBuf, saved: impl Fn(Result<(), String>) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut latest: Option<Box<Config>> = None;
            let mut result = Ok(());
            for command in rx {
                match command {
                    Command::Save(config) => {
                        latest = Some(config);
                        result = latest
                            .as_ref()
                            .unwrap()
                            .save(&path)
                            .map_err(|e| e.to_string());
                        saved(result.clone());
                    }
                    Command::Flush(reply) => {
                        if let Some(config) = &latest {
                            result = config.save(&path).map_err(|e| e.to_string());
                        }
                        let _ = reply.send(result.clone());
                    }
                }
            }
        });
        Self { tx }
    }

    pub fn submit(&self, config: Box<Config>) {
        let _ = self.tx.send(Command::Save(config));
    }

    pub fn flush(&self) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        let _ = self.tx.send(Command::Flush(tx));
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use crema_library::AlbumKind;
    use std::collections::BTreeSet;

    #[test]
    fn the_latest_album_snapshot_is_durable_after_flush() {
        let dir = TempDir::new("ordered-settings");
        let path = dir.path().join("config.toml");
        let writer = ConfigWriter::new(path.clone(), |_| {});
        let mut config = Config::default();
        for i in 0..40 {
            config
                .organization
                .create(
                    format!("Album {i}"),
                    AlbumKind::Manual {
                        members: BTreeSet::new(),
                    },
                )
                .unwrap();
            writer.submit(Box::new(config.clone()));
        }
        iced::futures::executor::block_on(writer.flush())
            .unwrap()
            .unwrap();
        assert_eq!(Config::load(&path).config, config);
    }

    #[test]
    fn a_failed_save_keeps_the_latest_snapshot_for_retry() {
        let dir = TempDir::new("retry-settings");
        let parent = dir.path().join("settings");
        std::fs::write(&parent, "blocks directory").unwrap();
        let path = parent.join("config.toml");
        let writer = ConfigWriter::new(path.clone(), |_| {});
        let mut config = Config::default();
        config
            .organization
            .create(
                "Keep me".into(),
                AlbumKind::Manual {
                    members: BTreeSet::new(),
                },
            )
            .unwrap();
        writer.submit(Box::new(config.clone()));
        assert!(
            iced::futures::executor::block_on(writer.flush())
                .unwrap()
                .is_err()
        );
        std::fs::remove_file(&parent).unwrap();
        iced::futures::executor::block_on(writer.flush())
            .unwrap()
            .unwrap();
        assert_eq!(Config::load(&path).config, config);
    }
}
