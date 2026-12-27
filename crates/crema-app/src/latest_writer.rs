use std::iter;
use std::sync::mpsc::{self, Sender};
use std::thread;

use crema_library::{Config, ConfigLease};
use iced::futures::channel::oneshot;

enum Command<T> {
    Save(Box<T>),
    Flush(oneshot::Sender<Result<(), String>>),
}

/// Saves a file on its own thread, such as the settings. Versions that queue up during one
/// save become a single save of the newest.
pub struct LatestWriter<T> {
    tx: Sender<Command<T>>,
}

impl<T: Send + 'static> LatestWriter<T> {
    pub fn new(
        save: impl Fn(&T) -> Result<(), String> + Send + 'static,
        saved: impl Fn(Result<(), String>) + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut latest: Option<Box<T>> = None;
            let mut result = Ok(());
            while let Ok(first) = rx.recv() {
                let mut waiting = Vec::new();
                let mut submitted = false;
                for command in iter::once(first).chain(rx.try_iter()) {
                    match command {
                        Command::Save(version) => {
                            latest = Some(version);
                            submitted = true;
                        }
                        Command::Flush(reply) => waiting.push(reply),
                    }
                }
                if let Some(version) = &latest {
                    result = crema_library::caught(|| save(version))
                        .map_err(|reason| format!("Saving crashed: {reason}"))
                        .flatten();
                    if result.is_ok() {
                        latest = None;
                    }
                }
                if submitted {
                    saved(result.clone());
                }
                for reply in waiting {
                    let _ = reply.send(result.clone());
                }
            }
        });
        Self { tx }
    }

    pub fn submit(&self, version: Box<T>) {
        let _ = self.tx.send(Command::Save(version));
    }

    pub fn flush(&self) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        let _ = self.tx.send(Command::Flush(tx));
        rx
    }
}

impl LatestWriter<Config> {
    pub fn settings(
        lease: ConfigLease,
        saved: impl Fn(Result<(), String>) + Send + 'static,
    ) -> Self {
        LatestWriter::new(
            move |config: &Config| config.save(lease.path()).map_err(|e| e.to_string()),
            saved,
        )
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
        let writer = LatestWriter::settings(ConfigLease::acquire(&path).unwrap(), |_| {});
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
    fn flushing_saved_settings_does_not_overwrite_later_disk_changes() {
        let dir = TempDir::new("saved-settings");
        let path = dir.path().join("config.toml");
        let writer = LatestWriter::settings(ConfigLease::acquire(&path).unwrap(), |_| {});
        let flush = || {
            iced::futures::executor::block_on(writer.flush())
                .unwrap()
                .unwrap()
        };
        writer.submit(Box::default());
        flush();
        assert_eq!(Config::load(&path).config, Config::default());
        std::fs::write(&path, "thumbnail_size = 300\n").unwrap();
        flush();
        assert_eq!(Config::load(&path).config.thumbnail_size, 300);
    }

    #[test]
    fn snapshots_that_queue_up_during_a_save_are_saved_once() {
        let dir = TempDir::new("queued-settings");
        let path = dir.path().join("config.toml");
        let (saved, observed) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let writer = LatestWriter::settings(ConfigLease::acquire(&path).unwrap(), move |result| {
            saved.send(result).unwrap();
            released.recv().unwrap();
        });
        let mut config = Config::default();
        writer.submit(Box::new(config.clone()));
        observed.recv().unwrap().unwrap();
        for size in 100..140 {
            config.thumbnail_size = size;
            writer.submit(Box::new(config.clone()));
        }
        release.send(()).unwrap();
        observed.recv().unwrap().unwrap();
        assert_eq!(Config::load(&path).config, config);
        release.send(()).unwrap();
        drop(release);
        iced::futures::executor::block_on(writer.flush())
            .unwrap()
            .unwrap();
        assert!(observed.try_recv().is_err(), "one save for all of them");
    }

    #[test]
    fn a_failed_save_keeps_the_latest_snapshot_for_retry() {
        let dir = TempDir::new("retry-settings");
        let parent = dir.path().join("settings");
        let path = parent.join("config.toml");
        let writer = LatestWriter::settings(ConfigLease::acquire(&path).unwrap(), |_| {});
        std::fs::create_dir(&path).unwrap();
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
        std::fs::remove_dir(&path).unwrap();
        iced::futures::executor::block_on(writer.flush())
            .unwrap()
            .unwrap();
        assert_eq!(Config::load(&path).config, config);
    }

    #[test]
    fn a_config_lease_stays_held_until_the_writer_finishes() {
        let dir = TempDir::new("settings-lease-lifetime");
        let path = dir.path().join("config.toml");
        let (saved, observed) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let writer = LatestWriter::settings(ConfigLease::acquire(&path).unwrap(), move |result| {
            saved.send(result).unwrap();
            released.recv().unwrap();
        });
        let config = Config::default();
        writer.submit(Box::new(config.clone()));
        observed
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        drop(writer);
        assert!(matches!(
            ConfigLease::acquire(&path),
            Err(crema_library::ConfigError::InUse { .. })
        ));
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let _lease = loop {
            match ConfigLease::acquire(&path) {
                Ok(lease) => break lease,
                Err(crema_library::ConfigError::InUse { .. }) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the finished writer releases its lease"
                    );
                    thread::yield_now();
                }
                Err(error) => panic!("{error}"),
            }
        };
        assert_eq!(Config::load(&path).config, config);
    }

    #[test]
    fn a_save_that_panics_reports_the_problem_and_retries_the_same_settings() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = TempDir::new("settings-panic");
        let path = dir.path().join("config.toml");
        let lease = ConfigLease::acquire(&path).unwrap();
        let first = AtomicBool::new(true);
        let (saved, observed) = mpsc::channel();
        let writer = LatestWriter::new(
            move |config: &Config| {
                assert!(!first.swap(false, Ordering::Relaxed), "interrupted save");
                config.save(lease.path()).map_err(|e| e.to_string())
            },
            move |result| saved.send(result).unwrap(),
        );
        let config = Config {
            thumbnail_size: 310,
            ..Config::default()
        };
        writer.submit(Box::new(config.clone()));
        let error = observed
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap_err();
        assert!(error.contains("interrupted save"));
        assert!(!path.exists());
        iced::futures::executor::block_on(writer.flush())
            .unwrap()
            .unwrap();
        assert_eq!(Config::load(&path).config, config);
    }
}
