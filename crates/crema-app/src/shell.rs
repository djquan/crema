//! The iced program: `App` plus the threads that do its effects. `App::update` decides,
//! `Shell::run` carries the decision out and turns results back into messages.

use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crema_core::{Asset, AssetId, EditParams};
use crema_library::{Config, JobPanicked, PriorityPool, THUMB_WORKERS, ThumbCache, export_batch};
use iced::futures::channel::{mpsc, oneshot};
use iced::widget::operation::{AbsoluteOffset, scroll_to};
use iced::window::{self, Screenshot};
use iced::{Element, Point, Size, Subscription, Task, Theme, event, keyboard};

use crate::app::{App, Effect, Message, ThumbImage};
use crate::disk;
use crate::keymap::{self, KeySpec, Mods};
use crate::script::{Op, Script};
use crate::style;
use crate::view::GRID;
use crate::writer::SidecarWriter;

/// Ratings typed in quick succession on one asset become one sidecar write.
const WRITE_DEBOUNCE: Duration = Duration::from_millis(120);

pub struct Options {
    pub open: Vec<PathBuf>,
    pub config_file: Option<PathBuf>,
    pub thumbs: PathBuf,
    pub window: Size,
    pub script: Option<Script>,
}

pub(crate) struct ThumbJob {
    pub ticket: u64,
    pub asset: Asset,
    pub edits: EditParams,
}

type ThumbOutcome = (u64, Result<ThumbImage, String>);

/// A pool result as the message `App` takes. A job that panicked fails the request it was.
pub(crate) fn thumb_message(
    id: AssetId,
    outcome: Result<ThumbOutcome, JobPanicked<ThumbJob>>,
) -> Message {
    let (ticket, result) = match outcome {
        Ok(outcome) => outcome,
        Err(panicked) => (panicked.job.ticket, Err(panicked.to_string())),
    };
    Message::Thumb { ticket, id, result }
}

pub struct Shell {
    app: App,
    pool: PriorityPool<ThumbJob>,
    writer: Option<SidecarWriter>,
    config_file: Option<PathBuf>,
    window: Option<window::Id>,
    script: Option<Script>,
    view_time: Cell<Duration>,
    /// The cancel flag of each export batch still running.
    exports: HashMap<u64, Arc<AtomicBool>>,
}

#[derive(Clone, Debug)]
pub enum Event {
    App(Message),
    Opened(window::Id, Option<Point>, Size),
    Frame(Instant),
    Shot(PathBuf, Screenshot),
    ShotSaved(Result<PathBuf, String>),
    CloseRequested(window::Id),
}

impl Shell {
    pub fn new(options: Options, config: Config) -> (Shell, Task<Event>) {
        let cache = ThumbCache::new(options.thumbs);
        let (pool, results) =
            PriorityPool::new(THUMB_WORKERS, move |job: &ThumbJob| -> ThumbOutcome {
                (
                    job.ticket,
                    disk::thumb_image(cache.thumbnail(&job.asset, &job.edits)),
                )
            });
        let (thumb_tx, thumb_rx) = mpsc::unbounded();
        thread::spawn(move || {
            for (id, outcome) in results {
                if thumb_tx.unbounded_send(thumb_message(id, outcome)).is_err() {
                    break;
                }
            }
        });
        let (write_tx, write_rx) = mpsc::unbounded();
        let writer = SidecarWriter::new(WRITE_DEBOUNCE, move |written| {
            let _ = write_tx.unbounded_send(Message::Written(written));
        });

        let (app, effects) = App::new(config, options.open, options.window);
        let mut shell = Shell {
            app,
            pool,
            writer: Some(writer),
            config_file: options.config_file,
            window: None,
            script: options.script,
            view_time: Cell::new(Duration::ZERO),
            exports: HashMap::new(),
        };
        let mut tasks = vec![
            Task::run(thumb_rx, Event::App),
            Task::run(write_rx, Event::App),
        ];
        tasks.extend(effects.into_iter().map(|e| shell.run(e)));
        (shell, Task::batch(tasks))
    }

    pub fn title(&self) -> String {
        "Crema".into()
    }

    pub fn theme(&self) -> Theme {
        style::theme()
    }

    pub fn view(&self) -> Element<'_, Event> {
        let started = Instant::now();
        let element = self.app.view().map(Event::App);
        self.view_time.set(started.elapsed());
        element
    }

    pub fn update(&mut self, event: Event) -> Task<Event> {
        match event {
            Event::App(message) => {
                if let Message::ExportDone { batch, .. } = message {
                    self.exports.remove(&batch);
                }
                self.dispatch(message)
            }
            Event::Opened(id, position, size) => {
                self.window = Some(id);
                let moved =
                    position.map_or_else(Task::none, |p| self.dispatch(Message::WindowMoved(p)));
                Task::batch([
                    moved,
                    self.dispatch(Message::WindowResized(size)),
                    window::scale_factor(id).map(|f| Event::App(Message::ScaleFactor(f))),
                ])
            }
            Event::Frame(now) => self.tick(now),
            Event::Shot(path, shot) => background(move || Event::ShotSaved(save_png(&path, &shot))),
            Event::ShotSaved(result) => {
                match result {
                    Ok(path) => eprintln!("crema: screenshot {}", path.display()),
                    Err(e) => eprintln!("crema: screenshot failed: {e}"),
                }
                if let Some(script) = &mut self.script {
                    script.shot_saved();
                }
                Task::none()
            }
            Event::CloseRequested(id) => {
                for effect in self.app.update(Message::Closing) {
                    match effect {
                        Effect::SaveConfig(config) => {
                            if let Some(path) = &self.config_file
                                && let Err(e) = config.save(path)
                            {
                                eprintln!("crema: {e}");
                            }
                        }
                        Effect::Write { .. } => {
                            let _ = self.run(effect);
                        }
                        _ => {}
                    }
                }
                self.finish();
                window::close(id).chain(iced::exit())
            }
        }
    }

    pub fn subscription(&self) -> Subscription<Event> {
        let input = event::listen_with(|event, status, id| match event {
            iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. })
                if status == event::Status::Ignored =>
            {
                KeySpec::from_iced(&key)
                    .map(|key| Event::App(Message::Key(key, Mods::from_iced(modifiers))))
            }
            iced::Event::Keyboard(keyboard::Event::KeyReleased { key, .. }) => {
                KeySpec::from_iced(&key)
                    .filter(|&key| keymap::held(key))
                    .map(|key| Event::App(Message::KeyReleased(key)))
            }
            iced::Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                Some(Event::App(Message::Modifiers(Mods::from_iced(modifiers))))
            }
            iced::Event::Window(window::Event::Opened { position, size }) => {
                Some(Event::Opened(id, position, size))
            }
            iced::Event::Window(window::Event::Moved(position)) => {
                Some(Event::App(Message::WindowMoved(position)))
            }
            iced::Event::Window(window::Event::Resized(size)) => {
                Some(Event::App(Message::WindowResized(size)))
            }
            iced::Event::Window(window::Event::Focused) => Some(Event::App(Message::WindowFocused)),
            iced::Event::Window(window::Event::Unfocused) => {
                Some(Event::App(Message::WindowUnfocused))
            }
            iced::Event::Window(window::Event::Rescaled(factor)) => {
                Some(Event::App(Message::ScaleFactor(factor)))
            }
            iced::Event::Window(window::Event::CloseRequested) => Some(Event::CloseRequested(id)),
            _ => None,
        });
        let frames = match self.script {
            Some(_) => window::frames().map(Event::Frame),
            None => Subscription::none(),
        };
        Subscription::batch([input, frames])
    }

    fn dispatch(&mut self, message: Message) -> Task<Event> {
        let effects = self.app.update(message);
        Task::batch(effects.into_iter().map(|e| self.run(e)))
    }

    fn run(&mut self, effect: Effect) -> Task<Event> {
        match effect {
            Effect::Scan { generation, root } => {
                let (tx, rx) = mpsc::unbounded();
                thread::spawn(move || {
                    crema_library::scan(&[root], |batch| {
                        let (arrivals, warnings) = disk::arrivals(batch);
                        let _ = tx.unbounded_send(Message::Scanned {
                            generation,
                            arrivals,
                            warnings,
                        });
                    });
                    let _ = tx.unbounded_send(Message::ScanFinished { generation });
                });
                Task::run(rx, Event::App)
            }
            Effect::Thumbs { requests, visible } => {
                self.pool.reprioritize(visible);
                for request in requests {
                    self.pool.request(
                        request.id,
                        request.index,
                        ThumbJob {
                            ticket: request.ticket,
                            asset: request.asset,
                            edits: request.edits,
                        },
                    );
                }
                Task::none()
            }
            Effect::CancelThumbs => {
                self.pool.clear();
                Task::none()
            }
            Effect::Write {
                id,
                asset,
                change,
                seq,
            } => {
                if let Some(writer) = &self.writer {
                    writer.submit(id, asset, *change, seq);
                }
                Task::none()
            }
            Effect::Recheck {
                generation,
                entries,
            } => background(move || {
                Event::App(Message::Reread {
                    generation,
                    rereads: disk::recheck(entries),
                })
            }),
            Effect::DropWrites(ids) => {
                if let Some(writer) = &self.writer {
                    writer.cancel(&ids);
                }
                Task::none()
            }
            Effect::Trash(assets) => {
                background(move || Event::App(Message::Trashed(disk::trash(assets))))
            }
            Effect::SaveConfig(config) => match self.config_file.clone() {
                Some(path) => background(move || config.save(&path)).then(|result| match result {
                    Ok(()) => Task::none(),
                    Err(e) => Task::done(Event::App(Message::Failed(e.to_string()))),
                }),
                None => Task::none(),
            },
            Effect::ScrollTo(y) => scroll_to(GRID, AbsoluteOffset { x: 0.0, y }),
            Effect::Open { session, path } => {
                let (tx, rx) = mpsc::unbounded();
                let send = move |tx: &mpsc::UnboundedSender<Message>, message| {
                    let _ = tx.unbounded_send(message);
                };
                let (preview_tx, preview_path) = (tx.clone(), path.clone());
                thread::spawn(move || {
                    if let Some(preview) = disk::preview(&preview_path) {
                        send(&preview_tx, Message::Previewed { session, preview });
                    }
                    let result = disk::info(&preview_path);
                    send(&preview_tx, Message::Info { session, result });
                });
                thread::spawn(move || {
                    let result = disk::load(&path);
                    send(&tx, Message::Decoded { session, result });
                });
                Task::run(rx, Event::App)
            }
            Effect::Render(job) => background(move || {
                // A panic must still answer, or the viewer waits on this render forever.
                let result = panic::catch_unwind(AssertUnwindSafe(|| job.run()))
                    .map_err(|_| "the render crashed".to_string());
                Event::App(Message::Rendered {
                    session: job.session,
                    generation: job.generation,
                    result,
                })
            }),
            Effect::SampleWhite {
                session,
                source,
                edits,
                point,
            } => background(move || {
                Event::App(Message::Sampled {
                    session,
                    white_balance: disk::sample_white(&source, &edits, point),
                })
            }),
            Effect::Export {
                batch,
                items,
                settings,
            } => {
                let cancel = Arc::new(AtomicBool::new(false));
                self.exports.insert(batch, cancel.clone());
                let (tx, rx) = mpsc::unbounded();
                thread::spawn(move || {
                    let cancelled = export_batch(&items, &settings, &cancel, |_, result| {
                        let _ = tx.unbounded_send(Message::Exported { batch, result });
                    });
                    let _ = tx.unbounded_send(Message::ExportDone { batch, cancelled });
                });
                Task::run(rx, Event::App)
            }
            Effect::CancelExport(batch) => {
                if let Some(cancel) = self.exports.remove(&batch) {
                    cancel.store(true, Ordering::Relaxed);
                }
                Task::none()
            }
            Effect::Reveal(paths) => {
                background(move || disk::reveal(&paths)).then(|result| match result {
                    Ok(()) => Task::none(),
                    Err(e) => Task::done(Event::App(Message::Failed(e))),
                })
            }
        }
    }

    /// Lands pending sidecar writes and stops running exports after their current file.
    fn finish(&mut self) {
        if let Some(writer) = self.writer.take() {
            writer.finish();
        }
        for cancel in self.exports.values() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    fn tick(&mut self, now: Instant) -> Task<Event> {
        let Some(script) = &mut self.script else {
            return Task::none();
        };
        let ops = script.tick(&self.app, now, self.view_time.get());
        let mut tasks = Vec::new();
        for op in ops {
            match op {
                Op::Dispatch(message) => tasks.push(self.dispatch(message)),
                Op::Screenshot(path) => match self.window {
                    Some(id) => tasks.push(
                        window::screenshot(id).map(move |shot| Event::Shot(path.clone(), shot)),
                    ),
                    None => tasks.push(window::latest().then(move |id| match id {
                        Some(id) => {
                            let path = path.clone();
                            window::screenshot(id).map(move |shot| Event::Shot(path.clone(), shot))
                        }
                        None => Task::done(Event::ShotSaved(Err("no window".into()))),
                    })),
                },
                Op::Dump(path, text) => {
                    if let Err(e) = fs::write(&path, text) {
                        eprintln!("crema: {}: {e}", path.display());
                    }
                }
                Op::Image(path, width, height, rgba) => {
                    let saved = image::RgbaImage::from_raw(width, height, rgba)
                        .ok_or_else(|| "size does not match the pixels".to_string())
                        .and_then(|image| image.save(&path).map_err(|e| e.to_string()));
                    if let Err(e) = saved {
                        eprintln!("crema: {}: {e}", path.display());
                    }
                }
                Op::Log(text) => eprintln!("crema: {text}"),
                Op::Fail(reason) => {
                    eprintln!("crema: script failed: {reason}");
                    std::process::exit(1);
                }
                Op::Exit => {
                    self.finish();
                    tasks.push(iced::exit());
                }
            }
        }
        Task::batch(tasks)
    }
}

/// Runs blocking work on its own thread and delivers the result as a task.
fn background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Task<T> {
    let (tx, rx) = oneshot::channel();
    thread::spawn(move || {
        let _ = tx.send(work());
    });
    Task::future(rx).then(|result| match result {
        Ok(value) => Task::done(value),
        Err(_) => Task::none(),
    })
}

fn save_png(path: &Path, shot: &Screenshot) -> Result<PathBuf, String> {
    let image = image::RgbaImage::from_raw(shot.size.width, shot.size.height, shot.rgba.to_vec())
        .ok_or("screenshot size does not match its pixels")?;
    image.save(path).map_err(|e| e.to_string())?;
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use crema_io::{ExportFormat, JpegQuality};
    use crema_library::ExportSettings;

    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn a_finished_export_batch_lets_go_of_its_cancel_flag() {
        let dir = TempDir::new("shell-exports");
        let options = Options {
            open: Vec::new(),
            config_file: None,
            thumbs: dir.path().join("thumbs"),
            window: Size::new(800.0, 600.0),
            script: None,
        };
        let (mut shell, _) = Shell::new(options, Config::default());
        let settings = ExportSettings {
            format: ExportFormat::Jpeg(JpegQuality::new(90).unwrap()),
            long_edge: None,
            folder: dir.path().join("out"),
        };
        for batch in [1, 2] {
            let _ = shell.run(Effect::Export {
                batch,
                items: Vec::new(),
                settings: settings.clone(),
            });
        }
        assert_eq!(shell.exports.len(), 2);
        let _ = shell.update(Event::App(Message::ExportDone {
            batch: 1,
            cancelled: false,
        }));
        assert_eq!(shell.exports.keys().collect::<Vec<_>>(), [&2]);
    }
}
