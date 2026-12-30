//! The iced program: `App` plus the threads that do its effects. `App::update` decides,
//! `Shell::run` carries the decision out and turns results back into messages.

mod capture;
mod picker;
mod timers;

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crema_core::{Asset, AssetId, EditParams};
use crema_library::{
    Config, ConfigLease, Dirs, JobPanicked, ModelStore, People, PriorityPool, Root, Scanned,
    ThumbCache, ThumbError, Thumbnail, Work, export_batch, thumb_workers,
};
use iced::futures::channel::{mpsc, oneshot};
use iced::widget::operation::{AbsoluteOffset, focus, scroll_to};
use iced::window::{self, Screenshot};
use iced::{Element, Point, Size, Subscription, Task, Theme, event, keyboard};

use self::capture::Capture;
use crate::app::{App, Effect, Message, Quit, Recognizing, ScanNote, Severity, ThumbImage};
use crate::culler;
use crate::disk;
use crate::export::ExportFailure;
use crate::journaler::Journaler;
use crate::keymap::{self, KeySpec, Mods};
use crate::latest_writer::LatestWriter;
use crate::recognizer::Recognizer;
use crate::relocator::Relocator;
use crate::script::{Op, Script};
use crate::style;
use crate::view::GRID;
use crate::workers::{Cleaner, Decoder, Finder, Renderer, Search};
use crate::writer::SidecarWriter;

/// Ratings typed in quick succession on one asset become one sidecar write.
const WRITE_DEBOUNCE: Duration = Duration::from_millis(120);

pub struct Options {
    pub open: Vec<PathBuf>,
    pub config_lease: Option<ConfigLease>,
    pub dirs: Dirs,
    pub window: Size,
    pub script: Option<Script>,
    /// Shown in the status bar at launch: the config file could not be read whole.
    pub notice: Option<String>,
}

pub(crate) struct ThumbJob {
    pub ticket: u64,
    pub asset: Asset,
    pub edits: EditParams,
}

pub(crate) struct ThumbOutcome {
    ticket: u64,
    result: Result<ThumbImage, String>,
    /// Why the cache could not store the thumbnail, the first time since it last could.
    not_cached: Option<String>,
}

impl ThumbOutcome {
    fn of(job: &ThumbJob, made: Result<Thumbnail, ThumbError>) -> ThumbOutcome {
        ThumbOutcome {
            ticket: job.ticket,
            not_cached: made.as_ref().ok().and_then(|t| t.not_cached.clone()),
            result: disk::thumb_image(made),
        }
    }
}

/// The thumbnail cache's work, carrying each job's ticket through.
struct Thumbs(ThumbCache);

impl Work<ThumbJob> for Thumbs {
    type Output = ThumbOutcome;
    const HEAVY: usize = <ThumbCache as Work<(Asset, EditParams)>>::HEAVY;

    fn light(&self, job: &ThumbJob) -> Option<ThumbOutcome> {
        let made = self.0.without_develop(&job.asset, &job.edits).transpose()?;
        Some(ThumbOutcome::of(job, made))
    }

    fn heavy(&self, job: &ThumbJob) -> ThumbOutcome {
        ThumbOutcome::of(job, self.0.develop(&job.asset, &job.edits))
    }
}

/// A pool result as the messages `App` takes: the thumbnail, then any cache failure. A job
/// that panicked fails the request it was.
pub(crate) fn thumb_messages(
    id: AssetId,
    outcome: Result<ThumbOutcome, JobPanicked<ThumbJob>>,
) -> Vec<Message> {
    let outcome = outcome.unwrap_or_else(|panicked| ThumbOutcome {
        ticket: panicked.job.ticket,
        result: Err(panicked.to_string()),
        not_cached: None,
    });
    let thumb = Message::Thumb {
        ticket: outcome.ticket,
        id,
        result: outcome.result,
    };
    std::iter::once(thumb)
        .chain(outcome.not_cached.map(Message::NotCached))
        .collect()
}

pub struct Shell {
    app: App,
    pool: PriorityPool<ThumbJob>,
    watched: Vec<u64>,
    decoder: Decoder,
    renderer: Renderer,
    cleaner: Cleaner,
    finder: Finder,
    writer: Option<SidecarWriter>,
    journaler: Journaler,
    config_writer: Option<LatestWriter<Config>>,
    recognizer: Recognizer,
    culler: culler::Cull,
    relocator: Relocator,
    window: Option<window::Id>,
    script: Option<Script>,
    view_time: Cell<Duration>,
    /// The cancel flag of each export batch still running.
    exports: HashMap<u64, Arc<AtomicBool>>,
    /// The generation `App` still wants batches of; a scan of another one stops.
    wanted_scan: Arc<AtomicU64>,
    folder_checks: disk::FolderChecks,
    timers: timers::Timers,
    /// Counts the exits asked for. One called off may still be answered later.
    exits: u64,
}

#[derive(Clone, Debug)]
pub enum Event {
    App(Message),
    Opened(window::Id, Option<Point>, Size),
    Frame(Instant),
    Shot(PathBuf, Screenshot),
    ShotSaved(Result<PathBuf, String>),
    CloseRequested(window::Id),
    /// The settings are saved, or not, for the exit of this number.
    ExitReady(u64, Result<(), String>),
}

impl Shell {
    pub fn new(options: Options, config: Config) -> (Shell, Task<Event>) {
        let (pool, results) = PriorityPool::new(
            thumb_workers(),
            Thumbs(ThumbCache::new(options.dirs.thumbs())),
        );
        let (thumb_tx, thumb_rx) = mpsc::unbounded();
        thread::spawn(move || {
            for (id, outcome) in results {
                for message in thumb_messages(id, outcome) {
                    if thumb_tx.unbounded_send(message).is_err() {
                        return;
                    }
                }
            }
        });
        let (worker_tx, worker_rx) = mpsc::unbounded();
        let decoder = {
            let tx = worker_tx.clone();
            Decoder::new(move |message| {
                let _ = tx.unbounded_send(message);
            })
        };
        let cleaner = {
            let tx = worker_tx.clone();
            Cleaner::new(move |message| {
                let _ = tx.unbounded_send(message);
            })
        };
        let finder = {
            let tx = worker_tx.clone();
            Finder::new(ModelStore::new(options.dirs.models()), move |message| {
                let _ = tx.unbounded_send(message);
            })
        };
        let renderer = Renderer::new(move |message| {
            let _ = worker_tx.unbounded_send(message);
        });
        let (write_tx, write_rx) = mpsc::unbounded();
        let config_tx = write_tx.clone();
        let config_writer = options.config_lease.map(|lease| {
            LatestWriter::settings(lease, move |result| {
                let _ = config_tx.unbounded_send(Message::SettingsSaved(result));
            })
        });
        let (heard_tx, heard_rx) = mpsc::unbounded();
        let culler = {
            let tx = heard_tx.clone();
            culler::Cull::new(&options.dirs, move |heard| {
                let _ = tx.unbounded_send(Message::Culled(heard));
            })
        };
        let journaler = {
            let tx = heard_tx.clone();
            Journaler::new(&options.dirs.data, move |heard| {
                let _ = tx.unbounded_send(Message::Journal(heard));
            })
        };
        let relocator = {
            let tx = heard_tx.clone();
            Relocator::new(&options.dirs, move |heard| {
                let _ = tx.unbounded_send(Message::Relocated(heard));
            })
        };
        let recognizer = Recognizer::new(&options.dirs, move |heard| {
            let _ = heard_tx.unbounded_send(Message::Heard(heard));
        });
        let writer = SidecarWriter::new(WRITE_DEBOUNCE, move |written| {
            let _ = write_tx.unbounded_send(Message::Written(written));
        });

        let (mut app, effects) = App::new(config, options.open, options.window);
        let models = ModelStore::new(options.dirs.models());
        app.recognition = Recognizing::new(
            People::load(&options.dirs.people_file()).map_err(|e| e.to_string()),
            models.here(),
        );
        if let Some(notice) = options.notice {
            app.tell(Severity::Error, notice);
        }
        let wanted_scan = Arc::new(AtomicU64::new(app.scan.generation));
        let mut shell = Shell {
            app,
            pool,
            watched: Vec::new(),
            decoder,
            renderer,
            cleaner,
            finder,
            writer: Some(writer),
            journaler,
            config_writer,
            recognizer,
            culler,
            relocator,
            window: None,
            script: options.script,
            view_time: Cell::new(Duration::ZERO),
            exports: HashMap::new(),
            wanted_scan,
            folder_checks: disk::FolderChecks::default(),
            timers: timers::Timers::new(),
            exits: 0,
        };
        let mut tasks = vec![
            Task::run(thumb_rx, Event::App),
            Task::run(worker_rx, Event::App),
            Task::run(write_rx, Event::App),
            Task::run(heard_rx, Event::App),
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

    /// What has to answer before the window may close.
    fn exit_waits(&self) -> Vec<oneshot::Receiver<Result<(), String>>> {
        self.config_writer
            .iter()
            .map(LatestWriter::flush)
            .chain([
                self.recognizer.flush_names(),
                self.journaler.flush(),
                self.relocator.flush(),
            ])
            .collect()
    }

    /// Ends the program, dropping the sidecar writes that have not started.
    fn close(&mut self) -> Task<Event> {
        if let Some(writer) = self.writer.take() {
            writer.abandon();
        }
        match self.window {
            Some(id) => window::close(id).chain(iced::exit()),
            None => iced::exit(),
        }
    }

    pub fn update(&mut self, event: Event) -> Task<Event> {
        match event {
            Event::ExitReady(exit, _) if exit != self.exits => Task::none(),
            Event::ExitReady(_, Ok(())) if self.app.quit() == Some(Quit::Settings) => self.close(),
            Event::ExitReady(_, Ok(())) => Task::none(),
            Event::ExitReady(_, Err(reason)) => self.dispatch(Message::ExitFailed(reason)),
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
            Event::Shot(path, shot) => {
                let capture = Capture::new(&self.app, path);
                Task::perform(
                    background("saving the screenshot", move || {
                        capture.and_then(|out| {
                            out.image(shot.size.width, shot.size.height, &shot.rgba)
                        })
                    }),
                    |result| Event::ShotSaved(result.flatten()),
                )
            }
            Event::ShotSaved(result) => {
                if let Some(script) = &mut self.script {
                    script.shot_saved();
                    match result {
                        Ok(path) => eprintln!("crema: screenshot {}", path.display()),
                        Err(e) => script.fail(format!("screenshot failed: {e}")),
                    }
                }
                Task::none()
            }
            Event::CloseRequested(id) => {
                self.window = Some(id);
                self.close_requested()
            }
        }
    }

    pub fn subscription(&self) -> Subscription<Event> {
        let input = event::listen_with(heard);
        let frames = match self.script {
            Some(_) => window::frames().map(Event::Frame),
            None => Subscription::none(),
        };
        Subscription::batch([input, frames])
    }

    fn close_requested(&mut self) -> Task<Event> {
        let effects = self.app.update(Message::Closing);
        let tasks: Vec<_> = effects.into_iter().map(|effect| self.run(effect)).collect();
        Task::batch(tasks)
    }

    fn dispatch(&mut self, message: Message) -> Task<Event> {
        let effects = self.app.update(message);
        self.wanted_scan
            .store(self.app.scan.generation, Ordering::Relaxed);
        if self.app.live_sessions().ne(self.watched.iter().copied()) {
            self.watched.clear();
            self.watched.extend(self.app.live_sessions());
            self.decoder.watch(&self.watched);
            self.renderer.watch(&self.watched);
            self.cleaner.watch(&self.watched);
            self.finder.watch(&self.watched);
        }
        Task::batch(effects.into_iter().map(|e| self.run(e)))
    }

    fn timer(&self, after: Duration, message: Message) -> Task<Event> {
        Task::perform(self.timers.wait(after), move |_| Event::App(message))
    }

    fn run(&mut self, effect: Effect) -> Task<Event> {
        match effect {
            Effect::Scan { generation, roots } => {
                let wanted = self.wanted_scan.clone();
                stream(
                    "The photo scan",
                    move |tx| scan_batches(&roots, generation, &wanted, tx),
                    move |result| {
                        let mut finished = Vec::new();
                        if let Err(reason) = result {
                            finished.push(Message::ScanFailed { generation, reason });
                        }
                        finished.push(Message::ScanFinished {
                            generation,
                            at: SystemTime::now(),
                        });
                        finished
                    },
                )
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
                file,
                seq,
                waited,
            } => {
                if let Some(writer) = &self.writer {
                    writer.submit_after(waited, id, asset, *change, file, seq);
                }
                Task::none()
            }
            Effect::WaitForCopies {
                generation,
                ids,
                after,
            } => self.timer(after, Message::CheckCopies { generation, ids }),
            Effect::Recheck {
                generation,
                entries,
            } => Task::perform(
                background("rereading sidecars", move || disk::recheck(entries)),
                move |read| Event::App(Message::Reread { generation, read }),
            ),
            Effect::FlushWrites => {
                if let Some(writer) = &self.writer {
                    writer.flush();
                }
                Task::none()
            }
            Effect::CheckRoots {
                generation,
                folders,
                by,
            } => {
                let checks = self.folder_checks.clone();
                let wanted = self.wanted_scan.clone();
                let wait = self.timers.wait(by.delay());
                Task::future(async move {
                    wait.await.ok()?;
                    if generation != wanted.load(Ordering::Relaxed) {
                        return None;
                    }
                    let folders =
                        background("checking the folders", move || checks.present(folders))
                            .await
                            .flatten();
                    Some(Event::App(Message::RootsChecked {
                        generation,
                        by,
                        folders,
                    }))
                })
                .and_then(Task::done)
            }
            Effect::RetryWrites { round, after } => self.timer(after, Message::RetryWrites(round)),
            Effect::Exit => {
                self.exits += 1;
                let exit = self.exits;
                let waits = self.exit_waits();
                Task::perform(
                    async move {
                        for saved in waits {
                            saved
                                .await
                                .unwrap_or_else(|_| Err("Settings writer stopped".into()))?;
                        }
                        Ok(())
                    },
                    move |result| Event::ExitReady(exit, result),
                )
            }
            Effect::ExitNow => self.close(),
            Effect::PickExportFolder(ticket) => {
                picker::pick_folder(self.window, "Choose an export folder")
                    .map(move |result| Event::App(Message::ExportFolderPicked { ticket, result }))
            }
            Effect::PickFolder => picker::pick_folder(self.window, "Add a photo folder")
                .map(|result| Event::App(Message::FolderPicked(result))),
            Effect::ProbeFolder(path) => Task::perform(
                background("checking the folder", move || {
                    let path = disk::canonical_folder(&path)?;
                    Ok(Message::FolderProbed {
                        is_folder: path.is_dir(),
                        path,
                    })
                }),
                |result| {
                    Event::App(
                        result
                            .flatten()
                            .unwrap_or_else(|error| Message::FolderPicked(Err(error))),
                    )
                },
            ),
            Effect::Journal(notes) => {
                self.journaler.note(notes);
                Task::none()
            }
            Effect::CheckKept(kept) => {
                let ids: Vec<_> = kept.iter().map(|entry| entry.id).collect();
                Task::perform(
                    background("checking recovered changes", move || {
                        crema_library::check_kept(&kept)
                    }),
                    move |checked| {
                        let verdicts = checked.unwrap_or_else(|reason| {
                            ids.into_iter()
                                .map(|id| (id, crema_library::Verdict::Waiting(reason.clone())))
                                .collect()
                        });
                        Event::App(Message::KeptChecked(verdicts))
                    },
                )
            }
            Effect::TimeLooks(after) => self.timer(after, Message::LooksTimed),
            Effect::CheckPick {
                ticket,
                asset,
                file,
                sources,
            } => Task::perform(
                background("checking the suggested frame", move || {
                    disk::check_pick(&asset, file, &sources)
                }),
                move |result| {
                    Event::App(Message::PickChecked {
                        ticket,
                        result: result.flatten(),
                    })
                },
            ),
            Effect::ExpireNotice { serial, after } => {
                self.timer(after, Message::NoticeExpired(serial))
            }
            Effect::Trash(assets) => {
                let ids = assets.iter().map(|photo| photo.id).collect();
                Task::perform(
                    background("moving to the Trash", move || disk::trash(assets)),
                    move |result| Event::App(trash_end(ids, result)),
                )
            }
            Effect::SaveConfig(config) => {
                if let Some(writer) = &self.config_writer {
                    writer.submit(config);
                }
                Task::none()
            }
            Effect::ScrollTo(y) => scroll_to(GRID, AbsoluteOffset { x: 0.0, y }),
            Effect::ScrollHelp(y) => scroll_to(crate::view::HELP, AbsoluteOffset { x: 0.0, y }),
            Effect::Open {
                session,
                path,
                next,
                lens,
            } => {
                self.decoder.open(session, path, next, lens);
                Task::none()
            }
            Effect::Render(job) => {
                self.renderer.render(job);
                Task::none()
            }
            Effect::Detail {
                session,
                path,
                ask,
                lens,
            } => {
                self.decoder.detail(session, path, ask, lens);
                Task::none()
            }
            Effect::Clean { session, source } => {
                self.cleaner.clean(session, source);
                Task::none()
            }
            Effect::Present { session, frame } => {
                iced::widget::image::allocate(frame.image.clone()).map(move |allocation| {
                    let mut frame = frame.clone();
                    frame.allocation = allocation.ok();
                    Event::App(Message::Presented { session, frame })
                })
            }
            Effect::AutoAdjust {
                session,
                request,
                source,
                edits,
            } => Task::perform(
                background("Auto adjustment", move || {
                    disk::auto_adjust(&source, &edits)
                }),
                move |result| {
                    Event::App(Message::AutoAdjusted {
                        session,
                        request,
                        result: result.and_then(|adjustments| {
                            adjustments.ok_or_else(|| {
                                "the picture has no usable tonal range for Auto".to_string()
                            })
                        }),
                    })
                },
            ),
            Effect::FindArea {
                request,
                of,
                session,
                source,
                edits,
            } => {
                self.finder.find(
                    session,
                    Search {
                        request,
                        of,
                        source,
                        edits,
                    },
                );
                Task::none()
            }
            Effect::SampleWhite {
                request,
                session,
                source,
                edits,
                point,
            } => Task::perform(
                background("sampling white balance", move || {
                    disk::sample_white(&source, &edits, point)
                }),
                move |white_balance| {
                    Event::App(Message::Sampled {
                        request,
                        session,
                        white_balance,
                    })
                },
            ),
            Effect::Export {
                batch,
                items,
                settings,
            } => {
                let cancel = Arc::new(AtomicBool::new(false));
                self.exports.insert(batch, cancel.clone());
                stream(
                    "the export",
                    move |tx| {
                        export_batch(&items, &settings, &cancel, |index, result| {
                            let result = result.map_err(|reason| {
                                ExportFailure::from_item(&items[index], &settings.folder, &reason)
                            });
                            let _ = tx.unbounded_send(Message::Exported { batch, result });
                        })
                    },
                    move |ran| export_end(batch, ran),
                )
            }
            Effect::CancelExport(batch) => {
                if let Some(cancel) = self.exports.remove(&batch) {
                    cancel.store(true, Ordering::Relaxed);
                }
                Task::none()
            }
            Effect::Reveal(paths) => Task::future(background("revealing the export", move || {
                disk::reveal(&paths)
            }))
            .then(|result| match result.flatten() {
                Ok(()) => Task::none(),
                Err(reason) => Task::done(Event::App(Message::Failed(reason))),
            }),
            Effect::Recognize(order) => {
                self.recognizer.run(order);
                Task::none()
            }
            Effect::Cull(order) => {
                self.culler.run(order);
                Task::none()
            }
            Effect::Relocate(order) => {
                self.relocator.run(order);
                Task::none()
            }
            Effect::Focus(id) => focus(id),
            Effect::Unfocus => iced::advanced::widget::operate(
                iced::advanced::widget::operation::focusable::unfocus(),
            ),
        }
    }

    fn fail_script(&self, reason: String) {
        if let Some(script) = &self.script {
            script.fail(reason);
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
                    if let Err(e) =
                        Capture::new(&self.app, path).and_then(|out| out.write(text.as_bytes()))
                    {
                        self.fail_script(e);
                        break;
                    }
                }
                Op::Image(path, width, height, rgba) => {
                    if let Err(e) = Capture::new(&self.app, path)
                        .and_then(|out| out.image(width, height, &rgba))
                    {
                        self.fail_script(e);
                        break;
                    }
                }
                Op::Log(text) => eprintln!("crema: {text}"),
                Op::Fail(reason) => {
                    self.fail_script(reason);
                    break;
                }
                Op::Exit => match self.app.quit() {
                    None => tasks.push(self.close_requested()),
                    Some(
                        Quit::Saving | Quit::StoppingExport | Quit::Recording | Quit::Settings,
                    ) => {}
                    Some(Quit::Export) => {
                        self.fail_script("quit blocked: an export is running".into());
                        tasks.push(self.dispatch(Message::StopExportAndQuit));
                    }
                    Some(Quit::AskingSettings | Quit::Asking) => {
                        let reason = self
                            .app
                            .unsaved_notice()
                            .or_else(|| self.app.notice_words().map(str::to_owned));
                        self.fail_script(format!("quit blocked: {}", reason.unwrap_or_default()));
                        tasks.push(self.dispatch(Message::QuitAnyway));
                    }
                },
            }
        }
        Task::batch(tasks)
    }
}

/// How a batch ends, panic or not: the sheet and a waiting quit both need its `ExportDone`.
fn export_end(batch: u64, ran: Result<bool, String>) -> Vec<Message> {
    match ran {
        Ok(cancelled) => vec![Message::ExportDone { batch, cancelled }],
        Err(reason) => vec![
            Message::Failed(reason),
            Message::ExportDone {
                batch,
                cancelled: true,
            },
        ],
    }
}

pub(crate) fn trash_end(ids: Vec<AssetId>, result: Result<disk::TrashResults, String>) -> Message {
    Message::Trashed(result.unwrap_or_else(|reason| {
        ids.into_iter()
            .map(|id| {
                (
                    id,
                    Err(disk::TrashFailure {
                        reason: reason.clone(),
                        rescan: true,
                    }),
                )
            })
            .collect()
    }))
}

/// Sends the photos under `roots` batch by batch while `wanted` is still this `generation`.
fn scan_batches(
    roots: &[Root],
    generation: u64,
    wanted: &AtomicU64,
    tx: &mpsc::UnboundedSender<Message>,
) {
    let current = || wanted.load(Ordering::Relaxed) == generation && !tx.is_closed();
    if !current() {
        return;
    }
    let send = |(arrivals, warnings)| {
        let _ = tx.unbounded_send(Message::Scanned {
            generation,
            arrivals,
            warnings,
        });
    };
    let mut found = Found::default();
    crema_library::scan(roots, |batch| {
        if !current() {
            return ControlFlow::Break(());
        }
        found.add(disk::arrivals(batch));
        if let Some(due) = found.due(Instant::now()) {
            send(due);
        }
        ControlFlow::Continue(())
    });
    if current() && !(found.rest.0.is_empty() && found.rest.1.is_empty()) {
        send(found.rest);
    }
}

/// The caller delivers the same completion message on success and failure so that
/// only the matching request is retired.
fn background<T: Send + 'static>(
    what: &'static str,
    work: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = Result<T, String>> {
    let (tx, rx) = oneshot::channel();
    let started = thread::Builder::new()
        .spawn(move || {
            let result =
                crema_library::caught(work).map_err(|reason| format!("{what} crashed: {reason}"));
            let _ = tx.send(result);
        })
        .map_err(|error| format!("Cannot start {what}: {error}"));
    async move {
        started?;
        rx.await
            .map_err(|_| format!("{what} stopped without a result"))?
    }
}

/// Start the worker before draining its progress messages. Deliver its final answer
/// only once the last progress message has reached the app.
fn stream<T: Send + 'static>(
    what: &'static str,
    work: impl FnOnce(&mpsc::UnboundedSender<Message>) -> T + Send + 'static,
    finish: impl FnOnce(Result<T, String>) -> Vec<Message> + Send + 'static,
) -> Task<Event> {
    let (tx, rx) = mpsc::unbounded();
    let finished = background(what, move || work(&tx));
    Task::run(rx, Event::App).chain(
        Task::future(async move { finish(finished.await) })
            .then(|messages| Task::run(iced::futures::stream::iter(messages), Event::App)),
    )
}

/// What a scan found, held back so that the app takes it in a few times a second. Each
/// time costs it a pass over the whole library, however little is new.
#[derive(Default)]
struct Found {
    rest: (Vec<Scanned>, Vec<ScanNote>),
    sent: Option<Instant>,
}

impl Found {
    const EVERY: Duration = Duration::from_millis(100);

    fn add(&mut self, (arrivals, warnings): (Vec<Scanned>, Vec<ScanNote>)) {
        self.rest.0.extend(arrivals);
        self.rest.1.extend(warnings);
    }

    /// Everything held, when it is time to send it: the first at once, so that a folder
    /// shows its pictures right away.
    fn due(&mut self, now: Instant) -> Option<(Vec<Scanned>, Vec<ScanNote>)> {
        if self
            .sent
            .is_some_and(|sent| now.duration_since(sent) < Self::EVERY)
        {
            return None;
        }
        self.sent = Some(now);
        Some(std::mem::take(&mut self.rest))
    }
}

/// What the app hears of the window's events, after the widgets.
fn heard(event: iced::Event, status: event::Status, id: window::Id) -> Option<Event> {
    match event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modified_key,
            modifiers,
            repeat,
            ..
        }) => {
            let escape = key == keyboard::Key::Named(keyboard::key::Named::Escape);
            if escape && repeat {
                return None;
            }
            let mods = Mods::from_iced(modifiers);
            // The field has already reported losing focus by the time this reaches App.
            // A sheet still needs Cancel, but the grid and viewer must not see another Escape.
            if status == event::Status::Captured {
                return (escape && mods == Mods::NONE)
                    .then_some(Event::App(Message::Action(keymap::Action::Cancel)));
            }
            KeySpec::pressed(&key, &modified_key, mods)
                .filter(|&key| !repeat || !keymap::once_per_press(key, mods))
                .map(|key| Event::App(Message::Key(key, mods)))
        }
        iced::Event::Keyboard(keyboard::Event::KeyReleased { key, .. }) => KeySpec::from_iced(&key)
            .filter(|&key| keymap::held(key))
            .map(|key| Event::App(Message::KeyReleased(key))),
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
        iced::Event::Window(window::Event::Unfocused) => Some(Event::App(Message::WindowUnfocused)),
        iced::Event::Window(window::Event::Rescaled(factor)) => {
            Some(Event::App(Message::ScaleFactor(factor)))
        }
        iced::Event::Window(window::Event::CloseRequested) => Some(Event::CloseRequested(id)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use crema_io::{ExportFormat, JpegQuality};
    use crema_library::{ActiveSource, ExportSettings};

    use super::*;
    use crate::relocator::Order;
    use crate::testing::TempDir;

    fn dirs(dir: &TempDir) -> Dirs {
        Dirs {
            config: dir.path().join("config"),
            cache: dir.path().join("cache"),
            data: dir.path().join("data"),
        }
    }

    #[test]
    fn a_thumbnail_the_cache_cannot_store_arrives_with_one_notice() {
        let dir = TempDir::new("shell-not-cached");
        let blocked = dir.path().join("thumbs");
        fs::write(&blocked, b"a file where the cache folder goes").unwrap();
        let thumbs = Thumbs(ThumbCache::new(blocked));
        let jpeg = dir.path().join("a.jpg");
        fs::copy(crate::testing::fixture("IMG_4002.JPG"), &jpeg).unwrap();
        let job = |ticket| ThumbJob {
            ticket,
            asset: crate::testing::asset_at(&jpeg),
            edits: EditParams::default(),
        };
        let id = job(0).asset.id();
        let first = thumb_messages(id, Ok(thumbs.light(&job(1)).unwrap()));
        let [
            Message::Thumb { result: Ok(_), .. },
            Message::NotCached(reason),
        ] = first.as_slice()
        else {
            panic!("{first:?}");
        };
        assert!(!reason.is_empty());
        let second = thumb_messages(id, Ok(thumbs.light(&job(2)).unwrap()));
        assert!(
            matches!(second.as_slice(), [Message::Thumb { result: Ok(_), .. }]),
            "said once: {second:?}"
        );
    }

    #[test]
    fn a_scan_reports_its_first_batch_at_once_and_gathers_the_ones_that_follow() {
        let note = |name: &str| {
            let note = ScanNote {
                path: name.into(),
                text: name.into(),
            };
            (Vec::new(), vec![note])
        };
        let start = Instant::now();
        let mut found = Found::default();
        let mut sent = |name: &str, at: Instant| {
            found.add(note(name));
            let due = found.due(at)?;
            Some(due.1.into_iter().map(|note| note.text).collect::<String>())
        };
        assert_eq!(sent("a", start).as_deref(), Some("a"));
        assert_eq!(sent("b", start + Found::EVERY / 2), None);
        assert_eq!(sent("c", start + Found::EVERY).as_deref(), Some("bc"));
        assert_eq!(sent("d", start + Found::EVERY), None);
        assert_eq!(found.rest.1, note("d").1, "sent when the scan ends");
    }

    #[test]
    fn shift_and_slash_arrive_as_the_question_mark_that_opens_the_help() {
        let press = keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("/".into()),
            modified_key: keyboard::Key::Character("?".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Slash),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::SHIFT,
            text: Some("?".into()),
            repeat: false,
        };
        let event = iced::Event::Keyboard(press);
        let heard = heard(event, event::Status::Ignored, window::Id::unique());
        let Some(Event::App(Message::Key(key, mods))) = heard else {
            panic!("{heard:?}");
        };
        assert_eq!(
            keymap::lookup(key, mods, keymap::Scope::Grid),
            Some(keymap::Action::Help)
        );
    }

    #[test]
    fn escape_consumed_by_a_text_field_can_cancel_a_sheet_but_cannot_clear_the_grid() {
        use keyboard::key::{Code, Named, Physical};
        let press = |status, repeat| {
            let key = keyboard::Key::Named(Named::Escape);
            let event = keyboard::Event::KeyPressed {
                modified_key: key.clone(),
                key,
                physical_key: Physical::Code(Code::Escape),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::empty(),
                text: None,
                repeat,
            };
            heard(iced::Event::Keyboard(event), status, window::Id::unique())
        };
        assert!(matches!(
            press(event::Status::Captured, false),
            Some(Event::App(Message::Action(keymap::Action::Cancel)))
        ));
        assert!(matches!(
            press(event::Status::Ignored, false),
            Some(Event::App(Message::Key(
                KeySpec::Named(Named::Escape),
                Mods::NONE
            )))
        ));
        for status in [event::Status::Captured, event::Status::Ignored] {
            assert!(press(status, true).is_none());
        }
    }

    #[test]
    fn arrows_repeat_but_photo_marks_and_compare_switches_do_not() {
        use keyboard::key::{Code, Named, Physical};
        use keyboard::{Key, Modifiers};
        let repeat = |key: Key, code, modifiers| {
            let press = keyboard::Event::KeyPressed {
                modified_key: key.clone(),
                key,
                physical_key: Physical::Code(code),
                location: keyboard::Location::Standard,
                modifiers,
                text: None,
                repeat: true,
            };
            heard(
                iced::Event::Keyboard(press),
                event::Status::Ignored,
                window::Id::unique(),
            )
        };
        for (text, code) in [("j", Code::KeyJ), ("k", Code::KeyK)] {
            assert!(repeat(Key::Character(text.into()), code, Modifiers::empty()).is_none());
        }
        for (text, code) in [
            ("x", Code::KeyX),
            ("p", Code::KeyP),
            ("u", Code::KeyU),
            ("s", Code::KeyS),
        ] {
            for mods in [Modifiers::empty(), Modifiers::SHIFT] {
                assert!(repeat(Key::Character(text.into()), code, mods).is_none());
            }
        }
        for mods in [Modifiers::empty(), Modifiers::SHIFT] {
            assert!(repeat(Key::Character("4".into()), Code::Digit4, mods).is_none());
        }
        assert!(
            repeat(
                Key::Named(Named::ArrowRight),
                Code::ArrowRight,
                Modifiers::empty()
            )
            .is_some()
        );
    }

    #[test]
    fn background_failures_reach_the_caller_with_the_job_name() {
        use iced::futures::executor::block_on;
        let crashed = block_on(background("rereading sidecars", || panic!("boom")));
        assert_eq!(crashed.unwrap_err(), "rereading sidecars crashed: boom");
        assert_eq!(block_on(background("a successful job", || 3)), Ok(3));
    }

    #[test]
    fn opening_another_folder_stops_the_scan_of_the_last() {
        use iced::futures::StreamExt;
        let dir = TempDir::new("shell-scan");
        for name in ["a", "b", "c"] {
            let folder = dir.path().join(name);
            fs::create_dir(&folder).unwrap();
            image::RgbImage::new(4, 4)
                .save(folder.join("photo.png"))
                .unwrap();
        }
        let root = |path: &Path| Root {
            path: path.to_path_buf(),
            subfolders: true,
        };
        let options = Options {
            open: Vec::new(),
            config_lease: None,
            dirs: dirs(&dir),
            window: Size::new(800.0, 600.0),
            script: None,
            notice: None,
        };
        let config = Config {
            roots: vec![root(dir.path()), root(&dir.path().join("c"))],
            ..Config::default()
        };
        let (mut shell, _) = Shell::new(options, config);
        let found = |shell: &Shell, generation| {
            let (tx, rx) = mpsc::unbounded();
            scan_batches(&[root(dir.path())], generation, &shell.wanted_scan, &tx);
            drop(tx);
            let messages: Vec<Message> = iced::futures::executor::block_on(rx.collect());
            messages
                .iter()
                .map(|message| match message {
                    Message::Scanned { arrivals, .. } => arrivals.len(),
                    other => panic!("{other:?}"),
                })
                .sum::<usize>()
        };
        let first = shell.app.scan.generation;
        assert_eq!(found(&shell, first), 3);
        let folder = ActiveSource::Folder(dir.path().join("c"));
        let _ = shell.update(Event::App(Message::SelectSource(folder)));
        assert_ne!(shell.app.scan.generation, first);
        assert_eq!(found(&shell, first), 0, "an obsolete scan delivers nothing");
        assert_eq!(found(&shell, shell.app.scan.generation), 3);
    }

    #[test]
    fn a_quit_called_off_does_not_answer_for_the_next_one() {
        let dir = TempDir::new("shell-quit-twice");
        let options = Options {
            open: Vec::new(),
            config_lease: None,
            dirs: dirs(&dir),
            window: Size::new(800.0, 600.0),
            script: None,
            notice: None,
        };
        let (mut shell, _) = Shell::new(options, Config::default());
        let close = || Event::App(Message::Closing);
        let _ = shell.update(close());
        assert_eq!(shell.app.quit(), Some(Quit::Settings));
        let called_off = shell.exits;
        let _ = shell.update(Event::App(Message::Action(keymap::Action::Cancel)));
        assert_eq!(shell.app.quit(), None);
        let _ = shell.update(close());
        assert_eq!(shell.app.quit(), Some(Quit::Settings));

        let _ = shell.update(Event::ExitReady(called_off, Ok(())));
        assert!(
            shell.writer.is_some(),
            "still open: newer settings may wait"
        );
        let _ = shell.update(Event::ExitReady(shell.exits, Ok(())));
        assert!(shell.writer.is_none(), "closed");
    }

    #[test]
    fn an_exit_waits_until_the_journal_has_what_is_unsaved() {
        let dir = TempDir::new("shell-journal");
        let photos = dir.path().join("photos");
        fs::create_dir(&photos).unwrap();
        image::RgbImage::new(4, 4)
            .save(photos.join("a.png"))
            .unwrap();
        // Its sidecar cannot be written, so the change stays unsaved.
        fs::create_dir(photos.join("a.png.xmp")).unwrap();
        let options = Options {
            open: vec![photos.clone()],
            config_lease: None,
            dirs: dirs(&dir),
            window: Size::new(800.0, 600.0),
            script: None,
            notice: None,
        };
        let (mut shell, _) = Shell::new(options, Config::default());
        let roots = shell.app.config.roots.clone();
        let mut arrivals = Vec::new();
        crema_library::scan(&roots, |batch| {
            arrivals.extend(disk::arrivals(batch).0);
            ControlFlow::Continue(())
        });
        let id = arrivals[0].asset.id();
        let generation = shell.app.scan.generation;
        for message in [
            Message::Scanned {
                generation,
                arrivals,
                warnings: Vec::new(),
            },
            Message::CellPressed(id),
        ] {
            let _ = shell.update(Event::App(message));
        }
        // The journal is fast, so a wait that is left out shows only now and then.
        for round in 0..100 {
            let stars = round % 5 + 1;
            let rate = Message::Action(keymap::Action::Rate(stars));
            let _ = shell.update(Event::App(rate));
            for wait in shell.exit_waits() {
                iced::futures::executor::block_on(wait).unwrap().unwrap();
            }
            let journal = fs::read(dir.path().join("data/recovery.log")).unwrap();
            let journal = String::from_utf8_lossy(&journal);
            let newest = journal.rfind("[change]").map(|at| &journal[at..]);
            let newest = newest.unwrap_or_else(|| panic!("{journal}"));
            assert!(
                newest.contains(&format!("rating = {stars}")),
                "{round}: {newest}"
            );
        }
    }

    #[test]
    fn an_exit_waits_until_a_photo_is_down_as_not_to_be_followed() {
        let dir = TempDir::new("shell-decline");
        let album = crema_library::AlbumId(1);
        let photos: Vec<_> = (0..12_u8)
            .map(|n| {
                let path = dir.path().join(format!("{n}.png"));
                fs::write(&path, vec![n; 16 << 20]).unwrap();
                path
            })
            .collect();
        let options = Options {
            open: Vec::new(),
            config_lease: None,
            dirs: dirs(&dir),
            window: Size::new(800.0, 600.0),
            script: None,
            notice: None,
        };
        let (mut shell, _) = Shell::new(options, Config::default());
        let keys = dirs(&dir).album_keys();
        let look = |shell: &mut Shell, turn: u64| {
            shell.relocator.run(Order::Look {
                turn,
                request: crema_library::Request {
                    albums: [(album, photos.iter().cloned().collect())].into(),
                    ..Default::default()
                },
                missing: Default::default(),
            });
        };
        let size = || fs::metadata(&keys).map_or(0, |meta| meta.len());
        look(&mut shell, 1);
        let started = Instant::now();
        while size() < 100 {
            assert!(started.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(5));
        }
        // So many that the one that counts is not written down at once.
        let member = |path: &Path| crema_library::Membership::new(album, path);
        let mut declined = vec![member(Path::new("/nowhere")); 300_000];
        declined.push(member(&photos[0]));
        let decline = Order::Mark(crate::relocator::Mark::Decline(declined));
        shell.relocator.run(decline);
        look(&mut shell, 2);
        for wait in shell.exit_waits() {
            iced::futures::executor::block_on(wait).unwrap().unwrap();
        }
        let (mut book, _) = crema_library::KeyBook::open(&keys).unwrap();
        fs::remove_file(&photos[0]).unwrap();
        let request = crema_library::Request {
            roots: vec![Root {
                path: dir.path().to_path_buf(),
                subfolders: false,
            }],
            albums: [(album, [photos[0].clone()].into())].into(),
            ..Default::default()
        };
        let report = crema_library::look(&mut book, &request, &AtomicBool::new(false));
        assert_eq!(
            report.left[&crema_library::Membership::new(album, &photos[0])],
            crema_library::Left::Declined
        );
    }

    #[test]
    fn a_quit_asks_when_a_decision_about_an_album_photo_is_not_on_disk() {
        let dir = TempDir::new("shell-decline-lost");
        let options = Options {
            open: Vec::new(),
            config_lease: None,
            dirs: dirs(&dir),
            window: Size::new(800.0, 600.0),
            script: None,
            notice: None,
        };
        let (mut shell, _) = Shell::new(options, Config::default());
        let keys = dirs(&dir).album_keys();
        fs::create_dir_all(&keys).unwrap();
        fs::write(keys.join("in the way"), b"").unwrap();
        let photo = crema_library::Membership::new(crema_library::AlbumId(1), Path::new("/a.arw"));
        let decline = crate::relocator::Mark::Decline(vec![photo]);
        shell.relocator.run(Order::Mark(decline));
        let _ = shell.update(Event::App(Message::Closing));
        let mut answers = shell.exit_waits().into_iter();
        let failed =
            answers.find_map(|wait| iced::futures::executor::block_on(wait).unwrap().err());
        let _ = shell.update(Event::ExitReady(shell.exits, Err(failed.unwrap())));
        assert_eq!(shell.app.quit(), Some(Quit::AskingSettings));
        assert!(shell.writer.is_some(), "still open");
    }

    #[test]
    fn a_batch_that_panics_still_ends() {
        let ended = export_end(
            7,
            iced::futures::executor::block_on(background("the export", || panic!("boom"))),
        );
        let [
            Message::Failed(notice),
            Message::ExportDone {
                batch: 7,
                cancelled: true,
            },
        ] = ended.as_slice()
        else {
            panic!("{ended:?}");
        };
        assert_eq!(notice, "the export crashed: boom");
        assert!(matches!(
            export_end(8, Ok(false)).as_slice(),
            [Message::ExportDone {
                batch: 8,
                cancelled: false
            }]
        ));
    }

    #[test]
    fn a_finished_export_batch_lets_go_of_its_cancel_flag() {
        let dir = TempDir::new("shell-exports");
        let options = Options {
            open: Vec::new(),
            config_lease: None,
            dirs: dirs(&dir),
            window: Size::new(800.0, 600.0),
            script: None,
            notice: None,
        };
        let (mut shell, _) = Shell::new(options, Config::default());
        let settings = ExportSettings {
            metadata: crema_library::MetadataPolicy::Strip,
            format: ExportFormat::Jpeg(JpegQuality::new(90).unwrap()),
            long_edge: None,
            border: None,
            dpi: crema_io::Dpi::default(),
            copyright: None,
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
