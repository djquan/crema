use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crema_core::{AssetMeta, EditParams, Flag, Rating, RatingFilter, group_into_assets};
use crema_io::xmp::SidecarChange;
use crema_io::{FileStamp, LensCorrection, xmp};
use crema_library::{
    Config, ExportItem, ExportSettings, JobPanicked, Journal, Kept, ModelStore, Note,
    OpenedJournal, Root, Scanned,
};
use crema_pipeline::Pyramid;
use iced::keyboard::key::Named;
use iced::widget::image::Handle;

use super::*;
use crate::disk::TrashFailure;
use crate::export::FormEdit;
use crate::keymap::{KeySpec, Mods};
use crate::panel::{Knob, Section};
use crate::recognizer::Order;
use crate::relocator;
use crate::shell::{ThumbJob, thumb_messages};
use crate::testing::TempDir;
use crate::viewer::NextPhoto;
use crate::viewer::{
    Detail, DetailAsk, Frame, LensState, Opened, Panel, Picker, Pointer, RenderJob,
};
use crate::workers::DetailReader;
use crate::writer::SidecarWriter;
use crate::{culler, disk, journaler};

const WINDOW: Size = Size::new(1280.0, 860.0);

/// The App plus just enough of a shell to carry out its disk effects for real: scans walk
/// the temp folder, sidecar writes go through the real writer, rechecks read real files.
/// Thumbnails, trash, and config saves are recorded rather than performed.
struct Harness {
    app: App,
    dir: TempDir,
    writes: Vec<Effect>,
    thumbs: Vec<Effect>,
    trash: Vec<Vec<Doomed>>,
    saved: Vec<Config>,
    scrolls: Vec<f32>,
    /// Decodes and renders wait here until a test runs them, so it can interleave them.
    opens: Vec<(u64, PathBuf, LensCorrection)>,
    /// The file the latest open asked to decode ahead.
    next: Option<NextPhoto>,
    renders: Vec<RenderJob>,
    auto: Vec<Effect>,
    searches: Vec<Effect>,
    /// The full-resolution parts the viewer asked for, each decoded at once.
    details: Vec<DetailAsk>,
    /// Pictures to take the noise out of wait here until a test does it.
    cleans: Vec<(u64, Arc<Pyramid>)>,
    /// The most pixels `load` holds of a picture, as the decoder's `HELD_PIXELS`.
    hold: u64,
    /// Export batches wait here until a test runs them; cancels and reveals are recorded.
    exports: Vec<(u64, Vec<ExportItem>, ExportSettings)>,
    cancels: Vec<u64>,
    reveals: Vec<Vec<PathBuf>>,
    /// Text fields the app asked to focus.
    focuses: Vec<&'static str>,
    unfocuses: usize,
    /// Retry timers the app set, as (round, delay); flushes and exits it asked for.
    retries: Vec<(u32, Duration)>,
    flushes: usize,
    exits: usize,
    /// Exits that wait for nothing.
    exits_now: usize,
    /// Timed checks of the open folders, run by `tick_root`.
    root_timers: Vec<(u64, Vec<PathBuf>)>,
    /// How many files each reread of the library covered.
    rechecks: Vec<usize>,
    /// While set, answers of rereads wait here.
    rereads: Option<Vec<Message>>,
    /// The rechecks of new photos that are to come.
    settling: Vec<Message>,
    /// When the notices on screen go away.
    notice_timers: Vec<(u64, Duration)>,
    /// What the recognizer was asked for.
    orders: Vec<Order>,
    /// What the culling pass was asked for.
    culls: Vec<culler::Order>,
    /// The recovery journal, in a data folder that a restart keeps.
    data: TempDir,
    journal: Journal,
    /// How often it was told something.
    noted: u64,
    /// Whether the app hears that it was written.
    answers: bool,
    /// Whether every note fails, as after a sync that did: what is there can only be written
    /// over in place.
    fails: bool,
    /// While set, looks at recovered changes wait here for `look`.
    looks: Option<Vec<Vec<Kept>>>,
    /// What the look for moved album photos was asked for.
    relocations: Vec<relocator::Order>,
}

/// Opens the journal in `data`. A program that another test starts at this moment holds what is
/// open in this one until it runs, the lock of a journal that was just closed included.
fn open_journal(data: &Path) -> OpenedJournal {
    let wait = |e: &std::io::Error| e.kind() == std::io::ErrorKind::WouldBlock;
    for _ in 0..100 {
        match Journal::open(data) {
            Err(e) if wait(&e) => std::thread::sleep(Duration::from_millis(10)),
            opened => return opened.unwrap(),
        }
    }
    panic!("the journal stays locked");
}

impl Harness {
    fn fixtures() -> Harness {
        let dir = TempDir::new("app");
        dir.copy_all();
        Harness::open(dir)
    }

    /// A folder of small generated JPEGs named `names`.
    fn generated(names: &[&str]) -> Harness {
        let dir = TempDir::new("generated");
        for name in names {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            image::RgbImage::from_pixel(8, 8, image::Rgb([80, 90, 100]))
                .save(path)
                .unwrap();
        }
        Harness::open(dir)
    }

    /// Finds what the folder holds now, as a scan would that is still going.
    fn rescan(&mut self) {
        let roots = vec![self.app.config.roots[0].clone()];
        let mut arrivals = Vec::new();
        crema_library::scan(&roots, |batch| {
            arrivals.extend(disk::arrivals(batch).0);
            ControlFlow::Continue(())
        });
        self.send(Message::Scanned {
            generation: self.app.scan.generation,
            arrivals,
            warnings: Vec::new(),
        });
    }

    fn open(dir: TempDir) -> Harness {
        Harness::start(dir, TempDir::new("data"), None)
    }

    /// Ends the app where it stands, as a crash does, and starts it again.
    fn crash(self) -> Harness {
        let Harness {
            dir, data, journal, ..
        } = self;
        drop(journal);
        Harness::start(dir, data, None)
    }

    /// The same, with every look at a recovered change held back until `look`.
    fn crash_and_hold(self) -> Harness {
        let Harness {
            dir, data, journal, ..
        } = self;
        drop(journal);
        Harness::start(dir, data, Some(Vec::new()))
    }

    fn look(&mut self) {
        for kept in self.looks.take().unwrap_or_default() {
            self.send(Message::KeptChecked(crema_library::check_kept(&kept)));
        }
    }

    /// Opens the folder with a journal that is not read yet.
    fn unread(dir: TempDir) -> Harness {
        Harness::begin(dir, TempDir::new("data"), None).0
    }

    fn start(dir: TempDir, data: TempDir, looks: Option<Vec<Vec<Kept>>>) -> Harness {
        let (mut harness, found) = Harness::begin(dir, data, looks);
        let aside = harness.journal.take_aside();
        harness.send(Message::Journal(journaler::Heard::Found(found)));
        if let Some(path) = aside {
            harness.send(Message::Journal(journaler::Heard::Unread(path)));
        }
        harness
    }

    fn begin(dir: TempDir, data: TempDir, looks: Option<Vec<Vec<Kept>>>) -> (Harness, Vec<Kept>) {
        let OpenedJournal { journal, found, .. } = open_journal(data.path());
        let (app, effects) = App::new(Config::default(), vec![dir.path().to_path_buf()], WINDOW);
        let mut harness = Harness {
            app,
            dir,
            writes: Vec::new(),
            thumbs: Vec::new(),
            trash: Vec::new(),
            saved: Vec::new(),
            scrolls: Vec::new(),
            opens: Vec::new(),
            next: None,
            renders: Vec::new(),
            auto: Vec::new(),
            searches: Vec::new(),
            details: Vec::new(),
            cleans: Vec::new(),
            hold: disk::HELD_PIXELS,
            exports: Vec::new(),
            cancels: Vec::new(),
            reveals: Vec::new(),
            focuses: Vec::new(),
            unfocuses: 0,
            retries: Vec::new(),
            flushes: 0,
            exits: 0,
            exits_now: 0,
            root_timers: Vec::new(),
            rechecks: Vec::new(),
            rereads: None,
            settling: Vec::new(),
            notice_timers: Vec::new(),
            orders: Vec::new(),
            culls: Vec::new(),
            data,
            journal,
            noted: 0,
            answers: true,
            fails: false,
            looks,
            relocations: Vec::new(),
        };
        harness.perform(effects);
        harness.settle();
        (harness, found)
    }

    fn send(&mut self, message: Message) {
        let effects = self.app.update(message);
        self.perform(effects);
    }

    fn key(&mut self, chord: &str) {
        let (key, mods) = keymap::parse_chord(chord).unwrap();
        self.send(Message::Key(key, mods));
    }

    fn click(&mut self, index: usize, mods: Mods) {
        let id = self.app.library.shown()[index];
        self.send(Message::Modifiers(mods));
        self.send(Message::CellPressed(id));
        self.send(Message::Modifiers(Mods::NONE));
    }

    fn perform(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Scan { generation, roots } => {
                    let mut messages = Vec::new();
                    crema_library::scan(&roots, |batch| {
                        let (arrivals, warnings) = disk::arrivals(batch);
                        messages.push(Message::Scanned {
                            generation,
                            arrivals,
                            warnings,
                        });
                        ControlFlow::Continue(())
                    });
                    messages.push(Message::ScanFinished {
                        generation,
                        at: SystemTime::now(),
                    });
                    for message in messages {
                        self.send(message);
                    }
                }
                Effect::WaitForCopies {
                    generation, ids, ..
                } => self.settling.push(Message::CheckCopies { generation, ids }),
                Effect::Recheck {
                    generation,
                    entries,
                    ..
                } => {
                    self.rechecks.push(entries.len());
                    let answer = Message::Reread {
                        generation,
                        read: Ok(disk::recheck(entries)),
                    };
                    match &mut self.rereads {
                        Some(held) => held.push(answer),
                        None => self.send(answer),
                    }
                }
                Effect::Write { .. } => self.writes.push(effect),
                Effect::Thumbs { .. } => self.thumbs.push(effect),
                Effect::Trash(assets) => self.trash.push(assets),
                Effect::SaveConfig(config) => self.saved.push(*config),
                Effect::ScrollTo(y) => self.scrolls.push(y),
                Effect::ScrollHelp(_) => {}
                Effect::CancelThumbs => {}
                Effect::Open {
                    session,
                    path,
                    next,
                    lens,
                } => {
                    self.opens.push((session, path, lens));
                    self.next = next;
                }
                Effect::Render(job) => self.renders.push(*job),
                Effect::AutoAdjust { .. } => self.auto.push(effect),
                Effect::FindArea { .. } => self.searches.push(effect),
                Effect::Detail {
                    session,
                    path,
                    ask,
                    lens,
                } => {
                    self.details.push(ask);
                    let read = DetailReader::default().read(&path, ask, lens);
                    self.send(Message::Detailed {
                        session,
                        ask,
                        lens,
                        result: read.map(Arc::new),
                    });
                }
                Effect::Clean { session, source } => self.cleans.push((session, source)),
                Effect::Present { session, frame } => {
                    self.send(Message::Presented { session, frame })
                }
                Effect::SampleWhite {
                    request,
                    session,
                    source,
                    edits,
                    point,
                } => self.send(Message::Sampled {
                    request,
                    session,
                    white_balance: Ok(disk::sample_white(&source, &edits, point)),
                }),
                Effect::Export {
                    batch,
                    items,
                    settings,
                } => self.exports.push((batch, items, settings)),
                Effect::CancelExport(batch) => self.cancels.push(batch),
                Effect::Reveal(paths) => self.reveals.push(paths),
                Effect::Recognize(order) => self.orders.push(order),
                Effect::Cull(order) => self.culls.push(order),
                Effect::Journal(notes) => {
                    self.noted += 1;
                    if self.fails {
                        self.journal.distrust();
                    }
                    let result = self.journal.note(notes).map(|()| self.noted);
                    assert!(self.fails || result.is_ok(), "{result:?}");
                    if self.answers {
                        let result = result.map_err(|e| e.to_string());
                        self.send(Message::Journal(journaler::Heard::Recording(result)));
                    }
                }
                Effect::TimeLooks(_) => {}
                Effect::CheckKept(kept) => match &mut self.looks {
                    Some(looks) => looks.push(kept),
                    None => self.send(Message::KeptChecked(crema_library::check_kept(&kept))),
                },
                Effect::Relocate(order) => self.relocations.push(order),
                Effect::CheckPick {
                    ticket,
                    asset,
                    file,
                    sources,
                } => self.send(Message::PickChecked {
                    ticket,
                    result: disk::check_pick(&asset, file, &sources),
                }),
                Effect::Focus(id) => self.focuses.push(id),
                Effect::Unfocus => self.unfocuses += 1,
                Effect::RetryWrites { round, after } => self.retries.push((round, after)),
                Effect::FlushWrites => self.flushes += 1,
                Effect::CheckRoots {
                    generation,
                    folders,
                    by: RootCheck::Focus,
                } => self.send(Message::RootsChecked {
                    generation,
                    folders: disk::FolderChecks::default().present(folders),
                    by: RootCheck::Focus,
                }),
                Effect::CheckRoots {
                    generation,
                    folders,
                    by: RootCheck::Timer,
                } => self.root_timers.push((generation, folders)),
                Effect::ExpireNotice { serial, after } => self.notice_timers.push((serial, after)),
                Effect::PickFolder | Effect::PickExportFolder(_) => {}
                Effect::ProbeFolder(path) => match disk::canonical_folder(&path) {
                    Ok(path) => self.send(Message::FolderProbed {
                        is_folder: true,
                        path,
                    }),
                    Err(reason) => self.send(Message::FolderPicked(Err(reason))),
                },
                Effect::Exit => self.exits += 1,
                Effect::ExitNow => self.exits_now += 1,
            }
        }
    }

    fn run_auto(&mut self) {
        for effect in std::mem::take(&mut self.auto) {
            let Effect::AutoAdjust {
                session,
                request,
                source,
                edits,
            } = effect
            else {
                unreachable!()
            };
            let result = disk::auto_adjust(&source, &edits)
                .ok_or_else(|| "the picture has no usable tonal range for Auto".to_string());
            self.send(Message::AutoAdjusted {
                session,
                request,
                result,
            });
        }
    }

    fn find_areas(&mut self) {
        for effect in std::mem::take(&mut self.searches) {
            let Effect::FindArea {
                request,
                of,
                session,
                source,
                edits,
            } = effect
            else {
                unreachable!()
            };
            let models = ModelStore::new(PathBuf::from("no models"));
            let found = disk::find_area(of, &models, &source, &edits);
            self.send(Message::AreaFound {
                session,
                request,
                of,
                found,
            });
        }
    }

    /// Reads the new photos again, as is due some time after a scan.
    fn settle(&mut self) {
        for message in std::mem::take(&mut self.settling) {
            self.send(message);
        }
    }

    /// Has the answers of rereads that were held back arrive.
    fn answer_rereads(&mut self) {
        for answer in self.rereads.take().unwrap_or_default() {
            self.send(answer);
        }
    }

    /// Fires the timed folder checks waiting now.
    fn tick_root(&mut self) {
        for (generation, folders) in std::mem::take(&mut self.root_timers) {
            self.send(Message::RootsChecked {
                generation,
                folders: disk::FolderChecks::default().present(folders),
                by: RootCheck::Timer,
            });
        }
    }

    /// Runs the waiting export batches for real, reporting each file and the end.
    fn run_exports(&mut self) {
        for (batch, items, settings) in std::mem::take(&mut self.exports) {
            let mut results = Vec::new();
            let cancelled = crema_library::export_batch(
                &items,
                &settings,
                &std::sync::atomic::AtomicBool::new(false),
                |index, result| {
                    results.push(result.map_err(|reason| {
                        crate::export::ExportFailure::from_item(
                            &items[index],
                            &settings.folder,
                            &reason,
                        )
                    }))
                },
            );
            for result in results {
                self.send(Message::Exported { batch, result });
            }
            self.send(Message::ExportDone { batch, cancelled });
        }
    }

    /// Decodes what the viewer opened, for real.
    fn load(&mut self) {
        for (session, path, lens) in std::mem::take(&mut self.opens) {
            self.send(Message::Info {
                session,
                result: disk::info(&path),
            });
            self.send(Message::Decoded {
                session,
                result: opened(&path, self.hold, lens),
            });
        }
    }

    /// Runs the newest waiting render, as the worker's mailbox would, dropping the older
    /// ones of its session, and reports it back.
    fn render_one(&mut self) -> Option<u64> {
        let job = self.renders.pop()?;
        self.renders.retain(|j| j.session != job.session);
        let frame = job.run();
        self.send(Message::Rendered {
            session: job.session,
            generation: job.generation,
            result: Ok(frame),
        });
        Some(job.generation)
    }

    /// Runs renders until none are waiting; returns the generations run, in order.
    fn render_all(&mut self) -> Vec<u64> {
        std::iter::from_fn(|| self.render_one()).collect()
    }

    fn viewer(&self) -> &Viewer {
        self.app.viewer().expect("the viewer is open")
    }

    /// Opens `name` in the viewer and lets it decode and render.
    fn view(&mut self, name: &str) {
        self.send(Message::CellOpened(self.id(name)));
        self.load();
        self.render_all();
        assert!(self.viewer().settled(), "{name} is on screen");
    }

    /// Let writes reach disk before the window receives their replies.
    fn write_replies(&mut self) -> Vec<Message> {
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = SidecarWriter::new(Duration::ZERO, move |w| tx.send(w).unwrap());
        for effect in self.writes.drain(..) {
            if let Effect::Write {
                id,
                asset,
                change,
                file,
                seq,
                waited,
            } = effect
            {
                writer.submit_after(waited, id, asset, *change, file, seq);
            }
        }
        drop(writer);
        rx.into_iter().map(Message::Written).collect()
    }

    fn flush_writes(&mut self) {
        for reply in self.write_replies() {
            self.send(reply);
        }
    }

    /// The oldest write lands, and those sent after it are still on their way.
    fn land_first(&mut self) {
        if self.writes.is_empty() {
            return;
        }
        let rest = self.writes.split_off(1);
        self.flush_writes();
        self.writes.splice(..0, rest);
    }

    fn names(&self) -> Vec<String> {
        self.app
            .library
            .shown()
            .iter()
            .map(|&id| name(&self.app, id))
            .collect()
    }

    fn selected(&self) -> Vec<String> {
        self.app
            .selection
            .in_order(self.app.library.shown())
            .into_iter()
            .map(|id| name(&self.app, id))
            .collect()
    }

    fn focused(&self) -> Option<String> {
        self.app.selection.focus().map(|id| name(&self.app, id))
    }

    fn id(&self, name: &str) -> AssetId {
        self.app
            .library
            .assets()
            .iter()
            .find(|a| a.primary().name() == name)
            .unwrap_or_else(|| panic!("no asset {name}"))
            .id()
    }

    /// The asset the viewer shows, if it is open.
    fn viewing(&self) -> Option<String> {
        self.app.viewer().map(|v| name(&self.app, v.asset))
    }

    /// The ticket of the thumbnail request waiting for `id`.
    fn ticket(&self, id: AssetId) -> u64 {
        ticket(&self.app, id)
    }

    fn meta(&self, name: &str) -> &AssetMeta {
        self.app.library.meta(self.id(name)).unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }
}

/// The decode a worker would answer an open with, done for real.
fn opened(path: &Path, held: u64, lens: LensCorrection) -> Result<Opened, String> {
    let (pyramid, parts) = disk::decode_pyramid(path, held, lens)?;
    Ok(Opened {
        pyramid: Arc::new(pyramid),
        lens,
        parts,
    })
}

pub(super) fn ticket(app: &App, id: AssetId) -> u64 {
    match app.thumbs.get(&id) {
        Some(Thumb::Pending { ticket, .. }) => *ticket,
        other => panic!("no request waiting for {id:?}: {other:?}"),
    }
}

fn name(app: &App, id: AssetId) -> String {
    app.library
        .asset(id)
        .unwrap()
        .primary()
        .name()
        .to_string_lossy()
        .into_owned()
}

const FIXTURES: [&str; 7] = [
    "DSC00294.ARW",
    "IMG_3324.HEIC",
    "IMG_4002.JPG",
    "IMG_4095.DNG",
    "IMG_4103.DNG",
    "P8020007.ORF",
    "P8050110.ORF",
];

#[test]
fn a_folder_on_the_command_line_becomes_a_root_and_is_scanned() {
    let h = Harness::fixtures();
    assert_eq!(h.names(), FIXTURES);
    assert!(h.app.scan_done());
    assert_eq!(h.app.config.roots.len(), 1);
    assert_eq!(h.app.config.roots[0].path, h.dir.path());
    assert_eq!(
        h.saved.first().map(|c| c.roots.clone()),
        Some(h.app.config.roots.clone()),
        "the new root is saved"
    );
    assert_eq!(h.app.status(), "7 Items; 0 Selected; Sort: Name ↑");
}

#[test]
fn a_configured_root_opens_without_saving_again() {
    let dir = TempDir::new("app-config");
    dir.copy("IMG_4002.JPG");
    let config = Config {
        roots: vec![Root {
            path: dir.path().to_path_buf(),
            subfolders: true,
        }],
        ..Config::default()
    };
    let (_, effects) = App::new(config, Vec::new(), WINDOW);
    assert!(effects.iter().any(|e| matches!(e, Effect::Scan { .. })));
    assert!(!effects.iter().any(|e| matches!(e, Effect::SaveConfig(_))));

    let (app, effects) = App::new(Config::default(), Vec::new(), WINDOW);
    assert!(effects.is_empty(), "no roots, nothing to scan");
    assert_eq!(app.folder_index(), None);
}

#[test]
fn rating_applies_to_the_whole_selection_and_writes_only_the_rating() {
    let mut h = Harness::fixtures();
    h.click(0, Mods::NONE);
    h.click(2, Mods::SHIFT);
    assert_eq!(
        h.selected(),
        ["DSC00294.ARW", "IMG_3324.HEIC", "IMG_4002.JPG"]
    );
    h.key("3");

    for name in &FIXTURES[..3] {
        assert_eq!(h.meta(name).rating, Rating::new(3).unwrap(), "{name}");
    }
    assert_eq!(h.meta("IMG_4095.DNG").rating, Rating::UNRATED);
    let written: Vec<(AssetId, SidecarChange)> = h
        .writes
        .iter()
        .map(|e| match e {
            Effect::Write { id, change, .. } => (*id, (**change).clone()),
            _ => unreachable!(),
        })
        .collect();
    let rate3 = SidecarChange {
        rating: Rating::new(3),
        ..SidecarChange::default()
    };
    assert_eq!(
        written,
        FIXTURES[..3]
            .iter()
            .map(|n| (h.id(n), rate3.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(h.app.writes_pending(), 3);
    assert_eq!(h.app.status(), "Item 3 of 7; 3 Selected; Sort: Name ↑");

    h.flush_writes();
    assert_eq!(h.app.writes_pending(), 0);
    for name in &FIXTURES[..3] {
        let asset = h.app.library.asset(h.id(name)).unwrap();
        assert_eq!(xmp::read(asset).unwrap().rating, Rating::new(3).unwrap());
        assert_eq!(
            h.app.library.sidecar_mtime(h.id(name)),
            disk::sidecar_mtime(asset),
            "the app knows its own write, so a focus check will not read it back"
        );
    }
}

#[test]
fn rating_an_asset_again_with_the_same_value_writes_nothing() {
    let mut h = Harness::fixtures();
    h.click(1, Mods::NONE);
    h.key("2");
    h.key("2");
    assert_eq!(h.writes.len(), 1);
}

#[test]
fn flag_reject_and_unflag_cover_the_selection() {
    let mut h = Harness::fixtures();
    h.click(3, Mods::NONE);
    h.click(5, Mods::COMMAND);
    h.key("p");
    assert_eq!(h.meta("IMG_4095.DNG").flag, Flag::Picked);
    assert_eq!(h.meta("P8020007.ORF").flag, Flag::Picked);
    assert_eq!(h.meta("IMG_4103.DNG").flag, Flag::None, "not selected");
    h.key("x");
    assert_eq!(h.meta("IMG_4095.DNG").flag, Flag::Rejected);
    assert_eq!(h.meta("P8020007.ORF").flag, Flag::Rejected);
    h.key("u");
    assert_eq!(h.meta("IMG_4095.DNG").flag, Flag::None);
    assert_eq!(h.writes.len(), 6);
    assert!(h.writes.iter().all(|e| matches!(
        e,
        Effect::Write { change, .. } if change.rating.is_none() && change.flag.is_some()
    )));
}

#[test]
fn keys_do_nothing_without_a_selection() {
    let mut h = Harness::fixtures();
    for key in ["3", "p", "x", "Backspace"] {
        h.key(key);
    }
    assert!(h.writes.is_empty());
    assert_eq!(h.app.dialog, None);
}

#[test]
fn every_filter_menu_item_round_trips_and_filters() {
    let mut h = Harness::fixtures();
    let set = |h: &mut Harness, index: usize, key: &str| {
        h.click(index, Mods::NONE);
        h.key(key);
    };
    set(&mut h, 0, "1");
    set(&mut h, 1, "2");
    set(&mut h, 2, "5");
    set(&mut h, 3, "p");
    set(&mut h, 4, "x");
    set(&mut h, 4, "4");

    let unrated: &[&str] = &["IMG_4095.DNG", "P8020007.ORF", "P8050110.ORF"];
    let top: &[&str] = &["IMG_4002.JPG", "IMG_4103.DNG"];
    let ratings: [&[&str]; 11] = [
        &FIXTURES,
        unrated,
        &[
            "DSC00294.ARW",
            "IMG_3324.HEIC",
            "IMG_4002.JPG",
            "IMG_4103.DNG",
        ],
        &["IMG_3324.HEIC", "IMG_4002.JPG", "IMG_4103.DNG"],
        top,
        top,
        &["IMG_4002.JPG"],
        &["DSC00294.ARW"],
        &["IMG_3324.HEIC"],
        &[],
        &["IMG_4103.DNG"],
    ];
    for (item, expected) in RuleRating::ALL.into_iter().zip(ratings) {
        h.send(Message::FilterRating(item));
        assert_eq!(h.names(), expected, "{item}");
        assert_eq!(
            RuleRating::from_filter(h.app.config.last_query.rating),
            item
        );
        assert_eq!(
            h.saved.last().unwrap().last_query,
            h.app.config.last_query,
            "{item} is saved"
        );
    }
    h.send(Message::FilterRating(RuleRating::Any));
    let flags: [&[&str]; 4] = [
        &FIXTURES,
        &["IMG_4095.DNG"],
        &["IMG_4103.DNG"],
        &[
            "DSC00294.ARW",
            "IMG_3324.HEIC",
            "IMG_4002.JPG",
            "P8020007.ORF",
            "P8050110.ORF",
        ],
    ];
    for (item, expected) in RuleFlag::ALL.into_iter().zip(flags) {
        h.send(Message::FilterFlag(item));
        assert_eq!(h.names(), expected, "{item}");
        assert_eq!(RuleFlag::from_flag(h.app.config.last_query.flag), item);
        assert_eq!(
            h.saved.last().unwrap().last_query,
            h.app.config.last_query,
            "{item} is saved"
        );
    }
    assert_eq!(
        RuleRating::ALL.map(|i| i.to_string()),
        [
            "Any rating",
            "Unrated",
            "1 star or more",
            "2 stars or more",
            "3 stars or more",
            "4 stars or more",
            "5 stars",
            "Only 1 star",
            "Only 2 stars",
            "Only 3 stars",
            "Only 4 stars"
        ]
    );
    assert_eq!(
        RuleFlag::ALL.map(|i| i.to_string()),
        ["Any flag", "Flagged", "Rejected", "Unflagged"]
    );
}

#[test]
fn rating_without_a_matching_filter_keeps_thumbnail_requests_alive() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.click(0, Mods::NONE);
    let ticket = h.ticket(h.id("b.jpg"));
    h.key("4");
    h.key("x");
    assert_eq!(h.ticket(h.id("b.jpg")), ticket);
    assert_eq!(h.meta("a.jpg").rating, Rating::new(4).unwrap());
    assert_eq!(h.meta("a.jpg").flag, Flag::Rejected);
    h.send(Message::FilterRating(RuleRating::Unrated));
    h.click(0, Mods::NONE);
    h.key("3");
    assert_eq!(h.focused().as_deref(), Some("c.jpg"));
    assert_eq!(h.names(), ["c.jpg"]);
}

#[test]
fn a_rating_that_stays_above_the_filter_keeps_thumbnail_requests_alive() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.click(0, Mods::NONE);
    h.key("4");
    h.click(1, Mods::NONE);
    h.key("4");
    h.send(Message::FilterRating(RuleRating::AtLeast(
        Rating::new(4).unwrap(),
    )));
    h.click(0, Mods::NONE);
    let ticket = h.ticket(h.id("b.jpg"));
    h.key("5");
    assert_eq!(h.ticket(h.id("b.jpg")), ticket);
    assert_eq!(h.names(), ["a.jpg", "b.jpg"]);
    h.key("3");
    assert_eq!(h.names(), ["b.jpg"]);
    assert_eq!(h.focused().as_deref(), Some("b.jpg"));
}

#[test]
fn rating_under_a_filter_moves_the_focus_to_the_next_asset() {
    let mut h = Harness::fixtures();
    h.send(Message::FilterRating(RuleRating::Unrated));
    h.click(1, Mods::NONE);
    assert_eq!(h.focused().as_deref(), Some("IMG_3324.HEIC"));
    h.key("4");
    assert!(!h.names().contains(&"IMG_3324.HEIC".to_string()));
    assert_eq!(h.focused().as_deref(), Some("IMG_4002.JPG"));
    assert_eq!(h.selected(), ["IMG_4002.JPG"]);
    h.key("End");
    h.key("1");
    assert_eq!(
        h.focused().as_deref(),
        Some("P8020007.ORF"),
        "the last one hands the focus back"
    );
}

#[test]
fn file_name_search_matches_any_part_of_either_file() {
    let mut h = Harness::fixtures();
    h.send(Message::Search("img_40".into()));
    assert_eq!(h.names(), ["IMG_4002.JPG", "IMG_4095.DNG"]);
    h.send(Message::Search("P8050110.J".into()));
    assert_eq!(
        h.names(),
        ["P8050110.ORF"],
        "the JPEG half of the pair matches"
    );
    h.send(Message::Search("4002".into()));
    assert_eq!(h.names(), ["IMG_4002.JPG"]);
    h.send(Message::Search("4002x".into()));
    assert!(h.names().is_empty());
    assert_eq!(h.app.status(), "0 Items; 0 Selected; Sort: Name ↑");
    h.send(Message::Search(String::new()));
    assert_eq!(h.names().len(), 7);
}

#[test]
fn sort_by_modified_and_direction() {
    let dir = TempDir::new("app-sort");
    let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for (name, offset) in [
        ("IMG_4002.JPG", 30),
        ("IMG_4095.DNG", 10),
        ("IMG_4103.DNG", 20),
    ] {
        let path = dir.copy(name);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(base + Duration::from_secs(offset))
            .unwrap();
    }
    let mut h = Harness::open(dir);
    h.send(Message::Sort(SortChoice(SortKey::Modified)));
    assert_eq!(h.names(), ["IMG_4095.DNG", "IMG_4103.DNG", "IMG_4002.JPG"]);
    assert_eq!(h.app.status(), "3 Items; 0 Selected; Sort: Modified Date ↑");
    h.send(Message::ToggleDirection);
    assert_eq!(h.names(), ["IMG_4002.JPG", "IMG_4103.DNG", "IMG_4095.DNG"]);
    assert_eq!(h.app.status(), "3 Items; 0 Selected; Sort: Modified Date ↓");
    h.send(Message::Sort(SortChoice(SortKey::Name)));
    assert_eq!(h.names(), ["IMG_4103.DNG", "IMG_4095.DNG", "IMG_4002.JPG"]);
    assert_eq!(
        h.saved.last().unwrap().last_query.dir,
        Direction::Descending,
        "the direction is saved"
    );
}

#[test]
fn keys_cycle_the_sort_and_reverse_it_in_the_grid() {
    let mut h = Harness::fixtures();
    let status = |h: &Harness| h.app.status().rsplit("; ").next().unwrap().to_owned();
    assert_eq!(status(&h), "Sort: Name ↑");
    h.key("o");
    assert_eq!(status(&h), "Sort: Capture Date ↑");
    h.key("o");
    assert_eq!(status(&h), "Sort: Modified Date ↑");
    h.key("shift+o");
    assert_eq!(status(&h), "Sort: Modified Date ↓");
    h.key("o");
    assert_eq!(status(&h), "Sort: Rating ↓");
    h.key("o");
    assert_eq!(status(&h), "Sort: File Size ↓");
    h.key("o");
    assert_eq!(status(&h), "Sort: Name ↓", "round to the first key");
    assert_eq!(h.saved.last().unwrap().last_query.sort, SortKey::Name);

    h.view("IMG_4002.JPG");
    h.key("o");
    assert_eq!(status(&h), "Sort: Name ↓", "not from the viewer");
}

#[test]
fn sort_by_capture_date_follows_exif() {
    let mut h = Harness::fixtures();
    h.send(Message::Sort(SortChoice(SortKey::Captured)));
    let captured: Vec<_> = h.names().iter().map(|n| h.meta(n).captured).collect();
    let dated: Vec<_> = captured.iter().flatten().collect();
    assert!(
        dated.len() >= 5,
        "the fixtures carry EXIF dates: {captured:?}"
    );
    assert!(dated.windows(2).all(|w| w[0] <= w[1]), "{captured:?}");
    let first_undated = captured
        .iter()
        .position(Option::is_none)
        .unwrap_or(captured.len());
    assert!(
        captured[first_undated..].iter().all(Option::is_none),
        "undated last"
    );
}

#[test]
fn arrows_move_the_focus_through_the_grid() {
    let mut h = Harness::fixtures();
    assert_eq!(
        h.app.layout().columns,
        5,
        "1280 wide window, 192 px thumbnails"
    );
    h.key("Right");
    assert_eq!(
        h.focused().as_deref(),
        Some("DSC00294.ARW"),
        "first move lands on the first"
    );
    let steps = [
        ("Right", "IMG_3324.HEIC"),
        ("Down", "P8050110.ORF"),
        ("Down", "P8050110.ORF"),
        ("Up", "IMG_3324.HEIC"),
        ("Up", "IMG_3324.HEIC"),
        ("Left", "DSC00294.ARW"),
        ("Left", "DSC00294.ARW"),
        ("End", "P8050110.ORF"),
        ("Home", "DSC00294.ARW"),
    ];
    for (key, expected) in steps {
        h.key(key);
        assert_eq!(h.focused().as_deref(), Some(expected), "after {key}");
        assert_eq!(
            h.selected(),
            [expected],
            "a plain move selects only the focus"
        );
    }
    h.key("Right");
    h.key("Right");
    h.key("Down");
    assert_eq!(
        h.focused().as_deref(),
        Some("P8050110.ORF"),
        "down from a column with nothing below lands on the last item"
    );
}

#[test]
fn shift_arrows_and_select_all_build_ranges() {
    let mut h = Harness::fixtures();
    h.click(1, Mods::NONE);
    h.key("shift+Right");
    h.key("shift+Right");
    assert_eq!(
        h.selected(),
        ["IMG_3324.HEIC", "IMG_4002.JPG", "IMG_4095.DNG"]
    );
    h.key("shift+Left");
    h.key("shift+Left");
    h.key("shift+Left");
    assert_eq!(
        h.selected(),
        ["DSC00294.ARW", "IMG_3324.HEIC"],
        "the range flips over the anchor"
    );
    h.key("shift+End");
    assert_eq!(h.selected(), &FIXTURES[1..]);
    h.key("cmd+a");
    assert_eq!(h.selected(), FIXTURES);
    assert_eq!(h.app.status(), "Item 7 of 7; 7 Selected; Sort: Name ↑");
    h.click(4, Mods::COMMAND);
    assert_eq!(h.selected().len(), 6);
}

#[test]
fn the_viewer_decodes_ahead_in_the_direction_it_moves() {
    let mut h = Harness::fixtures();
    let shown = |h: &Harness, at: usize| {
        let id = h.app.library.shown()[at];
        NextPhoto {
            path: h
                .app
                .library
                .asset(id)
                .unwrap()
                .primary()
                .path()
                .to_path_buf(),
            lens: LensCorrection::On,
        }
    };
    h.click(2, Mods::NONE);
    h.key("Enter");
    assert_eq!(h.next, Some(shown(&h, 3)), "the first open guesses forward");
    h.key("Right");
    assert_eq!(h.next, Some(shown(&h, 4)));
    h.key("Left");
    assert_eq!(h.next, Some(shown(&h, 1)), "a step back guesses back");
    h.key("Left");
    assert_eq!(h.next, Some(shown(&h, 0)));
    h.key("Left");
    assert_eq!(h.next, None, "nothing lies before the first picture");
    let last = h.app.library.shown().len() - 1;
    h.key("Escape");
    h.send(Message::CellOpened(h.app.library.shown()[last]));
    assert_eq!(h.next, None, "nothing lies after the last picture");
}

#[test]
fn a_step_back_prepares_the_next_picture_with_its_own_lens_edit() {
    let mut h = Harness::fixtures();
    h.click(2, Mods::NONE);
    h.key("Enter");
    let path = h.viewer().path.clone();
    h.send(Message::ToggleSection(Section::Lens));
    h.key("Right");
    h.key("Right");
    h.key("Left");
    assert_eq!(
        h.next,
        Some(NextPhoto {
            path,
            lens: LensCorrection::Off
        })
    );
    h.key("Left");
    let (_, opened, lens) = h.opens.last().unwrap();
    assert_eq!((opened, *lens), (&h.viewer().path, LensCorrection::Off));
}

#[test]
fn the_jpeg_side_of_a_pair_guesses_nothing() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id("P8050110.ORF")));
    h.send(Message::ToggleSide);
    assert_eq!(h.opens.last().unwrap().1, h.path("P8050110.JPG"));
    assert_eq!(h.next, None);
}

#[test]
fn enter_opens_the_viewer_and_arrows_walk_it() {
    let mut h = Harness::fixtures();
    h.key("Enter");
    assert_eq!(h.viewing(), None, "nothing focused, nothing to open");
    h.click(2, Mods::NONE);
    h.key("Enter");
    assert_eq!(h.viewing().as_deref(), Some("IMG_4002.JPG"));
    assert_eq!(h.app.scope(), Scope::Viewer);
    h.key("Right");
    assert_eq!(h.viewing().as_deref(), Some("IMG_4095.DNG"));
    h.key("Down");
    assert_eq!(
        h.viewing().as_deref(),
        Some("IMG_4095.DNG"),
        "no rows in the viewer"
    );
    h.key("5");
    assert_eq!(
        h.meta("IMG_4095.DNG").rating,
        Rating::MAX,
        "culling works in the viewer"
    );
    h.key("Escape");
    assert_eq!(h.viewing(), None);
    assert_eq!(h.focused().as_deref(), Some("IMG_4095.DNG"));

    h.send(Message::CellOpened(h.id("P8020007.ORF")));
    assert_eq!(h.viewing().as_deref(), Some("P8020007.ORF"));
    let Some(Effect::Thumbs { visible, .. }) = h.thumbs.last() else {
        panic!("the viewer asks for the filmstrip's thumbnails");
    };
    assert_eq!(*visible, 0..7, "the filmstrip has room for all seven");
}

#[test]
fn a_focused_text_field_keeps_the_keys_it_passes_on() {
    let mut h = Harness::fixtures();
    h.click(2, Mods::NONE);
    h.send(Message::TextFocus(true));
    h.key("Enter");
    assert_eq!(h.viewing(), None, "Enter in the search field opens nothing");
    h.key("Down");
    h.key("PageDown");
    assert_eq!(h.focused().as_deref(), Some(FIXTURES[2]));
    h.key("cmd+e");
    assert_eq!(h.app.dialog, None);
    h.send(Message::TextFocus(false));
    h.key("Enter");
    assert_eq!(h.viewing().as_deref(), Some(FIXTURES[2]));

    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.send(Message::TextFocus(true));
    h.key("cmd+z");
    assert_eq!(
        h.app
            .viewer()
            .unwrap()
            .history()
            .current()
            .tone
            .params
            .exposure_ev,
        1.0,
        "Cmd+Z in the folder field undoes nothing in the viewer"
    );
    h.key("Enter");
    assert_eq!(h.viewing().as_deref(), Some(FIXTURES[2]));
}

fn rate_then_trash(h: &mut Harness, name: &str, sidecar: &str) {
    let other = h.id("IMG_4095.DNG");
    h.send(Message::CellPressed(other));
    h.key("2");
    h.send(Message::CellPressed(h.id(name)));
    h.key("5");
    assert_eq!(h.app.writes_pending(), 2);
    h.key("Delete");
    h.key("Enter");
    assert!(h.trash.is_empty(), "the move waits for the write");
    assert_eq!(h.app.writes_pending(), 2, "both changes stay tracked");
    h.flush_writes();
    assert_eq!(h.trash.len(), 1);
    let batches = std::mem::take(&mut h.trash);
    for batch in batches {
        for Doomed { id, asset, .. } in batch {
            assert_eq!(xmp::read(&asset).unwrap().rating, Rating::MAX);
            let result = disk::trash_paths(&asset)
                .unwrap()
                .into_iter()
                .try_for_each(fs::remove_file)
                .map_err(|e| TrashFailure {
                    reason: e.to_string(),
                    rescan: true,
                });
            h.send(Message::Trashed(vec![(id, result)]));
        }
    }
    h.flush_writes();
    assert!(
        !h.path(sidecar).exists(),
        "no sidecar recreated after the move"
    );
    assert_eq!(
        xmp::read(h.app.library.asset(other).unwrap())
            .unwrap()
            .rating,
        Rating::new(2).unwrap(),
        "the other asset's write still lands"
    );
    assert_eq!(h.app.writes_pending(), 0);
}

#[test]
fn trashing_an_asset_waits_for_its_pending_jpeg_write() {
    let mut h = Harness::fixtures();
    rate_then_trash(&mut h, "IMG_4002.JPG", "IMG_4002.JPG.xmp");
}

#[test]
fn trashing_an_asset_waits_for_its_pending_raw_write() {
    let mut h = Harness::fixtures();
    rate_then_trash(&mut h, "P8020007.ORF", "P8020007.xmp");
}

#[test]
fn changes_are_blocked_while_the_trash_runs() {
    let mut h = Harness::fixtures();
    let id = h.id("IMG_4002.JPG");
    h.send(Message::CellPressed(id));
    h.key("Delete");
    h.key("Enter");
    h.key("4");
    h.send(Message::CellPressed(h.id("IMG_4095.DNG")));
    h.key("3");
    assert_eq!(h.app.writes_pending(), 0);
    assert!(
        h.writes.is_empty(),
        "no write can recreate a sidecar after the move"
    );
    h.send(Message::Trashed(vec![(id, Ok(()))]));
    assert_eq!(h.app.writes_pending(), 0);
}

#[test]
fn delete_asks_first_and_trashes_the_selection_with_its_pairs() {
    let mut h = Harness::fixtures();
    h.click(5, Mods::NONE);
    h.click(6, Mods::SHIFT);
    h.key("Backspace");
    let pair = h.id("P8050110.ORF");
    let single = h.id("P8020007.ORF");
    assert_eq!(h.app.dialog, Some(Dialog::Trash(vec![single, pair])));
    assert_eq!(h.app.scope(), Scope::Dialog);
    h.key("3");
    assert!(h.writes.is_empty(), "the dialog swallows culling keys");
    h.key("Escape");
    assert_eq!(h.app.dialog, None);
    assert!(h.trash.is_empty());

    h.key("Delete");
    h.key("Enter");
    assert_eq!(h.app.dialog, None);
    let batch = h.trash.pop().expect("confirmed");
    assert_eq!(
        batch.iter().map(|photo| photo.id).collect::<Vec<_>>(),
        [single, pair]
    );
    let pair_asset = &batch[1].asset;
    let mut paths = disk::trash_paths(pair_asset).unwrap();
    paths.sort();
    assert_eq!(
        paths,
        [
            h.path("P8050110.JPG"),
            h.path("P8050110.ORF"),
            h.path("P8050110.xmp")
        ]
    );

    h.send(Message::Trashed(vec![
        (single, Ok(())),
        (
            pair,
            Err(TrashFailure {
                reason: "P8050110.xmp is locked".into(),
                rescan: false,
            }),
        ),
    ]));
    assert_eq!(h.names().len(), 6);
    assert!(!h.names().contains(&"P8020007.ORF".to_string()));
    assert_eq!(
        h.app.notice_words(),
        Some("Not moved to the Trash: P8050110.xmp is locked")
    );
    assert_eq!(h.focused().as_deref(), Some("P8050110.ORF"));
}

#[test]
fn a_trash_that_moved_part_of_an_asset_rescans_the_folder() {
    let mut h = Harness::fixtures();
    let pair = h.id("P8050110.ORF");
    let single = h.id("P8020007.ORF");
    fs::remove_file(h.path("P8050110.ORF")).unwrap();
    h.send(Message::Trashed(vec![
        (
            pair,
            Err(TrashFailure {
                reason: "P8050110.JPG: denied".into(),
                rescan: true,
            }),
        ),
        (
            single,
            Err(TrashFailure {
                reason: "P8020007.xmp is locked".into(),
                rescan: false,
            }),
        ),
    ]));
    assert_eq!(
        h.app.notice_words(),
        Some("2 items not moved to the Trash: P8050110.JPG: denied")
    );
    assert!(
        h.names().contains(&"P8050110.JPG".to_string()),
        "the rescan shows what is left: {:?}",
        h.names()
    );
    assert!(!h.names().contains(&"P8050110.ORF".to_string()), "no ghost");
}

#[test]
fn a_sidecar_changed_by_another_app_is_read_when_the_window_regains_focus() {
    let mut h = Harness::fixtures();
    let asset = h.app.library.asset(h.id("IMG_4103.DNG")).unwrap().clone();
    xmp::write(
        &asset,
        &SidecarChange {
            rating: Rating::new(2),
            flag: Some(Flag::Rejected),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    h.click(0, Mods::NONE);
    h.key("5");
    let other = h.app.library.asset(h.id("DSC00294.ARW")).unwrap().clone();
    xmp::write(
        &other,
        &SidecarChange {
            rating: Rating::new(1),
            ..SidecarChange::default()
        },
    )
    .unwrap();

    h.send(Message::WindowFocused);
    assert_eq!(h.meta("IMG_4103.DNG").rating, Rating::new(2).unwrap());
    assert_eq!(h.meta("IMG_4103.DNG").flag, Flag::Rejected);
    assert_eq!(
        h.meta("DSC00294.ARW").rating,
        Rating::MAX,
        "an asset with a write in flight keeps the app's value"
    );
    assert_eq!(
        h.app.library.sidecar_mtime(h.id("IMG_4103.DNG")),
        disk::sidecar_mtime(&asset)
    );
}

#[test]
fn a_reread_that_races_a_new_rating_keeps_the_rating() {
    let mut h = Harness::fixtures();
    let asset = h.app.library.asset(h.id("IMG_4002.JPG")).unwrap().clone();
    xmp::write(
        &asset,
        &SidecarChange {
            rating: Rating::new(1),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let recheck = h.app.update(Message::WindowFocused);
    h.click(2, Mods::NONE);
    h.key("4");
    h.perform(recheck);
    assert_eq!(
        h.meta("IMG_4002.JPG").rating,
        Rating::new(4).unwrap(),
        "the reread was issued before the rating and must not undo it"
    );
}

pub(super) fn picture(value: u8) -> ThumbImage {
    ThumbImage {
        handle: Handle::from_rgba(1, 1, vec![value, value, value, 255]),
        width: 1,
        height: 1,
    }
}

#[test]
fn reopening_the_same_folder_ignores_a_thumbnail_from_the_previous_scan() {
    let mut h = Harness::generated(&["first.jpg"]);
    let id = h.id("first.jpg");
    let old = h.ticket(id);
    h.send(Message::Refresh);
    let new = h.ticket(id);
    assert_ne!(new, old);
    h.send(Message::Thumb {
        id,
        ticket: old,
        result: Ok(picture(0)),
    });
    assert_eq!(h.ticket(id), new);
}

#[test]
fn stale_scan_batches_and_thumbnails_are_ignored() {
    let mut h = Harness::fixtures();
    let id = h.id("IMG_4002.JPG");
    let ticket = h.ticket(id);
    h.send(Message::Thumb {
        ticket: ticket - 1,
        id,
        result: Ok(picture(0)),
    });
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Pending { .. })),
        "another request's ticket"
    );

    let stranger = group_into_assets([PathBuf::from("/elsewhere/X.jpg")])[0].id();
    h.send(Message::Thumb {
        ticket,
        id: stranger,
        result: Ok(picture(0)),
    });
    assert!(h.app.thumbs.get(&stranger).is_none(), "not in the library");

    h.send(Message::Thumb {
        ticket,
        id,
        result: Ok(picture(0)),
    });
    assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Ready(_))));
    h.send(Message::Thumb {
        ticket,
        id,
        result: Err("late".into()),
    });
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Ready(_))),
        "an answered request takes no second answer"
    );

    let heic = h.id("IMG_3324.HEIC");
    h.send(Message::Thumb {
        ticket: h.ticket(heic),
        id: heic,
        result: Err("Heic thumbnails are not supported yet".into()),
    });
    assert!(matches!(
        h.app.thumbs.get(&heic),
        Some(Thumb::Failed { reason, .. }) if reason.contains("Heic")
    ));

    let current = h.app.scan.generation;
    let warnings = h.app.scan_warnings.clone();
    h.send(Message::Scanned {
        generation: current - 1,
        arrivals: Vec::new(),
        warnings: vec![ScanNote {
            path: PathBuf::from("old"),
            text: "old".into(),
        }],
    });
    assert_eq!(h.app.scan_warnings, warnings);
}

#[test]
fn an_arrow_goes_on_from_a_cell_ctrl_click_took_out_of_the_selection() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg", "d.jpg"]);
    h.click(1, Mods::NONE);
    h.click(2, Mods::COMMAND);
    h.click(2, Mods::COMMAND);
    h.key("Right");
    assert_eq!(h.app.selection.focus(), Some(h.id("d.jpg")));
}

#[test]
fn deselect_all_clears_the_selection_from_either_key() {
    let mut h = Harness::fixtures();
    for key in ["shift+cmd+a", "Escape"] {
        h.key("cmd+a");
        assert!(h.selected().len() > 1);
        h.key(key);
        assert!(h.selected().is_empty(), "{key}");
    }
}

#[test]
fn the_quick_filter_key_goes_round_and_cmd_f_focuses_the_search() {
    let mut h = Harness::fixtures();
    let item = |h: &Harness| (h.app.config.last_query.rating, h.app.config.last_query.flag);
    let any = RatingFilter::default();
    assert_eq!(item(&h), (any, None));
    for (want, words) in [
        ((any, Some(Flag::Picked)), "Filter: Flagged"),
        ((RatingFilter::Unrated, None), "Filter: Unrated"),
        ((any, Some(Flag::Rejected)), "Filter: Rejected"),
        ((any, Some(Flag::None)), "Filter: Unflagged"),
        ((any, None), "Filter: All ratings and flags"),
    ] {
        h.key("f");
        assert_eq!(item(&h), want);
        assert_eq!(h.app.notice_words(), Some(words));
    }
    h.send(Message::FilterRating(RuleRating::AtLeast(Rating::MAX)));
    h.send(Message::FilterFlag(RuleFlag::Unflagged));
    h.key("f");
    assert_eq!(item(&h), (any, None), "the round restarts");
    assert_eq!(h.app.library.shown().len(), h.app.library.total());
    h.key("cmd+f");
    assert_eq!(h.focuses, [crate::view::SEARCH]);
}

#[test]
fn repairing_a_sidecar_keeps_the_warning_for_the_damaged_photo() {
    let dir = TempDir::new("photo-still-damaged");
    let photo = dir.path().join("cut.jpg");
    fs::write(&photo, [0xff, 0xd8, 0xff, 0xe1, 0, 64, b'E', b'x']).unwrap();
    let sidecar = dir.path().join("cut.jpg.xmp");
    fs::write(&sidecar, [0xff]).unwrap();
    let mut h = Harness::open(dir);
    let id = h.id("cut.jpg");
    assert_eq!(h.app.scan_warnings.len(), 2, "{:?}", h.app.scan_warnings);
    assert!(h.app.scan_warnings.iter().any(|note| note.path == sidecar));
    assert!(h.app.warned.contains_key(&id));
    let photo_note = h
        .app
        .scan_warnings
        .iter()
        .find(|note| note.path == photo)
        .unwrap()
        .clone();
    fs::remove_file(&sidecar).unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.app.warned.get(&id), Some(&photo_note.text));
    assert_eq!(h.app.scan_warnings, [photo_note]);
    assert!(!h.app.unknown_metadata.contains(&id));
}

#[test]
fn edits_that_become_unreadable_get_a_warning_until_they_are_fixed() {
    let dir = TempDir::new("bad-edits-on-focus");
    image::RgbImage::new(8, 4)
        .save(dir.path().join("a.png"))
        .unwrap();
    let mut h = Harness::open(dir);
    let id = h.id("a.png");
    let sidecar = h.app.library.asset(id).unwrap().sidecar_path();
    let broken = saving::NEWER_EDITS
        .replace(r#"crema:Version="4""#, r#"crema:Version="1""#)
        .replace(r#"crema:Edits="{}""#, r#"crema:Edits="= broken""#);
    fs::write(&sidecar, &broken).unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.meta("a.png").rating, Rating::new(1).unwrap());
    assert!(h.app.saves().edits_locked(id).is_some());
    assert_eq!(h.app.scan_warnings.len(), 1);
    assert_eq!(h.app.scan_warnings[0].path, sidecar);
    assert_eq!(h.app.warned[&id], h.app.scan_warnings[0].text);
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), broken);
    fs::remove_file(sidecar).unwrap();
    h.send(Message::WindowFocused);
    assert!(h.app.saves().edits_locked(id).is_none());
    assert!(h.app.scan_warnings.is_empty());
    assert!(!h.app.warned.contains_key(&id));
}

#[test]
fn each_sidecar_failure_keeps_its_own_badge_across_scans_and_repairs() {
    let dir = TempDir::new("many-broken-sidecars");
    let photo = dir.path().join("0.png");
    image::RgbImage::new(8, 4).save(&photo).unwrap();
    for i in 1..300 {
        fs::copy(&photo, dir.path().join(format!("{i}.png"))).unwrap();
    }
    let mut h = Harness::open(dir);
    for i in 0..300 {
        let asset = h.app.library.asset(h.id(&format!("{i}.png"))).unwrap();
        fs::write(asset.sidecar_path(), [0xff]).unwrap();
    }
    h.send(Message::WindowFocused);
    h.send(Message::WindowFocused);
    assert_eq!(h.app.scan_warnings.len(), 300);
    assert_eq!(h.app.warned.len(), 300);
    for i in (0..300).step_by(2) {
        let asset = h.app.library.asset(h.id(&format!("{i}.png"))).unwrap();
        fs::remove_file(asset.sidecar_path()).unwrap();
    }
    h.send(Message::WindowFocused);
    assert_eq!(h.app.scan_warnings.len(), 150);
    for i in 0..300 {
        let id = h.id(&format!("{i}.png"));
        assert_eq!(h.app.warned.contains_key(&id), i % 2 == 1);
        assert_eq!(h.app.unknown_metadata.contains(&id), i % 2 == 1);
    }
}

#[test]
fn a_malformed_sidecar_names_its_file_and_marks_its_tile_until_it_is_fixed() {
    let dir = TempDir::new("app-malformed");
    let raw = dir.path().join("P1.ORF");
    fs::copy(crate::testing::fixture("P8020007.ORF"), &raw).unwrap();
    assert_repaired(dir, "P1.ORF");
}

#[test]
fn a_bare_xmp_wrapper_keeps_the_warning_until_the_raw_sidecar_is_repaired() {
    let dir = TempDir::new("app-repaired");
    fs::write(
        dir.path().join("P1.DNG"),
        dng::with_preview(dng::Photometric::Linear, 1),
    )
    .unwrap();
    assert_repaired(dir, "P1.DNG");
}

fn assert_repaired(dir: TempDir, picture: &str) {
    let sidecar = dir.path().join("P1.xmp");
    fs::write(
        &sidecar,
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><aux:broken/></x:xmpmeta>",
    )
    .unwrap();
    let mut h = Harness::open(dir);
    let id = h.id(picture);
    assert_eq!(h.app.scan_warnings.len(), 1);
    assert_eq!(h.app.scan_warnings[0].path, sidecar);
    assert!(h.app.warned[&id].contains("aux"), "{:?}", h.app.warned);

    h.send(Message::ShowScanWarnings);
    assert_eq!(h.app.dialog, Some(Dialog::ScanWarnings(0)));
    h.key("Escape");
    assert_eq!(h.app.dialog, None);

    fs::write(&sidecar, "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>").unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.app.scan_warnings.len(), 1);
    assert!(h.app.warned[&id].contains("rdf:Description"));

    fs::remove_file(&sidecar).unwrap();
    let rating = Rating::new(3).unwrap();
    xmp::write(
        h.app.library.asset(id).unwrap(),
        &SidecarChange {
            rating: Some(rating),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.meta(picture).rating, rating);
    assert!(
        h.app.warned.is_empty(),
        "the badge goes with the fault: {:?}",
        h.app.scan_warnings
    );
    assert!(h.app.scan_warnings.is_empty());
    h.send(Message::ShowScanWarnings);
    assert_eq!(h.app.dialog, None, "nothing left to list");
}

#[test]
fn a_failed_thumbnail_is_asked_for_again_when_its_asset_changes() {
    let dir = TempDir::new("app-thumb-retry");
    let raw = dir.path().join("IMG_1.ORF");
    fs::copy(crate::testing::fixture("P8020007.ORF"), &raw).unwrap();
    let mut h = Harness::open(dir);
    let id = h.id("IMG_1.ORF");
    h.send(Message::Thumb {
        ticket: h.ticket(id),
        id,
        result: Err("unreadable".into()),
    });
    assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Failed { .. })));
    h.rescan();
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Failed { .. })),
        "the same files fail the same way, so no second try"
    );

    fs::copy(crate::testing::fixture("IMG_4002.JPG"), h.path("IMG_1.JPG")).unwrap();
    h.rescan();
    assert!(matches!(h.app.library.asset(id), Some(Asset::Pair { .. })));
    let ticket = h.ticket(id);
    assert!(
        h.thumbs.iter().any(|e| matches!(
            e,
            Effect::Thumbs { requests, .. } if requests.iter().any(|r| r.ticket == ticket)
        )),
        "the pair is asked for"
    );

    h.send(Message::Thumb {
        ticket,
        id,
        result: Err("still unreadable".into()),
    });
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Failed { .. })),
        "SetKnob without a viewer edits nothing"
    );
    h.send(Message::CellOpened(id));
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Pending { .. })),
        "new edits are asked for again"
    );
}

#[test]
fn a_panicked_thumbnail_job_fails_only_the_request_it_was() {
    let mut h = Harness::fixtures();
    let id = h.id("IMG_4002.JPG");
    let asset = h.app.library.asset(id).unwrap().clone();
    let panicked = |ticket| {
        let messages = thumb_messages(
            id,
            Err(JobPanicked {
                job: ThumbJob {
                    ticket,
                    asset: asset.clone(),
                    edits: EditParams::default(),
                },
                message: "boom".into(),
            }),
        );
        let [message] = <[Message; 1]>::try_from(messages).unwrap();
        message
    };
    let ticket = h.ticket(id);
    h.send(panicked(ticket - 1));
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Pending { .. })),
        "an older request's panic does not touch this one"
    );
    h.send(panicked(ticket));
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Failed { reason, .. }) if reason == "the job panicked: boom")
    );
}

#[test]
fn a_thumbnail_cache_failure_shows_as_a_notice() {
    let mut h = Harness::fixtures();
    h.send(Message::NotCached("No space left on device".into()));
    assert_eq!(
        h.app.notice_words(),
        Some("Thumbnails are not being cached: No space left on device")
    );
}

#[test]
fn switching_folders_starts_a_new_generation() {
    let mut h = Harness::fixtures();
    let other = TempDir::new("app-other");
    other.copy("IMG_4002.JPG");
    h.send(Message::FolderInput(other.path().display().to_string()));
    let before = h.app.scan.generation;
    h.send(Message::AddFolder);
    assert_eq!(h.app.scan.generation, before + 1);
    assert_eq!(h.names(), ["IMG_4002.JPG"]);
    assert_eq!(h.app.folder_index(), Some(1));
    assert_eq!(h.app.folder_input, "");
    h.send(Message::SelectFolder(0));
    assert_eq!(h.names().len(), 7);
    h.send(Message::RemoveFolder(0));
    assert_eq!(h.app.folder_index(), Some(0));
    assert_eq!(h.names(), ["IMG_4002.JPG"]);
    assert_eq!(h.saved.last().unwrap().roots.len(), 1);
}

#[test]
fn the_subfolders_toggle_rescans_with_or_without_children() {
    let dir = TempDir::new("app-nested");
    dir.copy("IMG_4002.JPG");
    fs::create_dir(dir.path().join("day2")).unwrap();
    fs::copy(
        crate::testing::fixture("IMG_4095.DNG"),
        dir.path().join("day2/IMG_4095.DNG"),
    )
    .unwrap();
    let mut h = Harness::open(dir);
    assert_eq!(h.names(), ["IMG_4002.JPG", "IMG_4095.DNG"]);
    h.send(Message::ToggleSubfolders(0));
    assert!(!h.app.config.roots[0].subfolders);
    assert_eq!(h.names(), ["IMG_4002.JPG"]);
    assert!(!h.saved.last().unwrap().roots[0].subfolders);
    h.send(Message::ToggleSubfolders(0));
    assert_eq!(h.names().len(), 2);
}

#[test]
fn thumbnail_size_steps_and_clamps() {
    let mut h = Harness::fixtures();
    assert_eq!(h.app.config.thumbnail_size, 192);
    h.key("cmd+=");
    assert_eq!(h.app.config.thumbnail_size, 224);
    assert_eq!(h.app.layout().columns, 4);
    h.send(Message::ThumbSize(10_000));
    assert_eq!(h.app.config.thumbnail_size, grid::MAX_THUMB);
    h.send(Message::ThumbSize(0));
    assert_eq!(h.app.config.thumbnail_size, grid::MIN_THUMB);
    h.key("cmd+-");
    assert_eq!(h.app.config.thumbnail_size, grid::MIN_THUMB);
    assert_eq!(h.saved.last().unwrap().thumbnail_size, grid::MIN_THUMB);
}

/// Waits until a write gets a later modification time than the last one. Linux stamps files
/// from a clock that ticks every 1 to 10 ms.
fn next_mtime() {
    std::thread::sleep(Duration::from_millis(20));
}

/// A large folder built from real `Asset`s with default metadata; no files are needed
/// because nothing here reads them.
pub(super) fn big_library(count: usize) -> App {
    let paths = (0..count).map(|i| PathBuf::from(format!("/big/IMG_{i:05}.jpg")));
    let arrivals = group_into_assets(paths)
        .into_iter()
        .map(|asset| Scanned {
            key: None,
            file: FileStamp {
                modified: SystemTime::UNIX_EPOCH,
                size: 0,
                device: 0,
                inode: 0,
                changed: (0, 0),
            },
            companion: None,
            sidecar: None,
            metadata_readable: true,
            asset,
            meta: AssetMeta {
                rating: Rating::UNRATED,
                flag: Flag::None,
                keywords: Default::default(),
                edits: EditParams::default(),
                captured: None,
                modified: SystemTime::UNIX_EPOCH,
                size: 0,
                camera: None,
                exposure: None,
            },
            edits_lock: None,
        })
        .collect();
    let config = Config {
        roots: vec![Root {
            path: PathBuf::from("/big"),
            subfolders: true,
        }],
        ..Config::default()
    };
    let (mut app, _) = App::new(config, Vec::new(), WINDOW);
    let generation = app.scan.generation;
    app.update(Message::Scanned {
        generation,
        arrivals,
        warnings: Vec::new(),
    });
    app.update(Message::ScanFinished {
        generation,
        at: SystemTime::now(),
    });
    app
}

#[test]
fn moving_the_focus_off_screen_scrolls_to_it() {
    let mut app = big_library(3456);
    let effects = app.update(Message::Key(KeySpec::Named(Named::End), Mods::NONE));
    let y = effects
        .iter()
        .find_map(|e| match e {
            Effect::ScrollTo(y) => Some(*y),
            _ => None,
        })
        .expect("scrolls to the end");
    let layout = app.layout();
    let rows = layout.visible_rows(y, app.grid_size.height, 3456);
    assert_eq!(rows.end, layout.rows(3456), "the last row is visible");
    assert_eq!(app.scroll_y, y);
    assert_eq!(
        app.status(),
        "Item 3,456 of 3,456; 1 Selected; Sort: Name ↑"
    );

    let effects = app.update(Message::Key(KeySpec::Named(Named::Home), Mods::NONE));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::ScrollTo(y) if *y == 0.0))
    );
}

#[test]
fn script_scroll_clamps_to_the_content() {
    let mut app = big_library(100);
    app.update(Message::ScrollTo(1e9));
    let end = app.layout().content_height(100) - app.grid_size.height;
    assert_eq!(app.scroll_y, end);
    app.update(Message::ScrollTo(-5.0));
    assert_eq!(app.scroll_y, 0.0);
}

#[test]
fn thousands_groups_digits() {
    assert_eq!(thousands(0), "0");
    assert_eq!(thousands(999), "999");
    assert_eq!(thousands(3358), "3,358");
    assert_eq!(thousands(1_234_567), "1,234,567");
}

fn strip_attributes(doc: &str, properties: &[&str]) -> String {
    let mut out = doc.to_string();
    for prop in properties {
        while let Some(start) = out.find(&format!("{prop}=\"")) {
            let value = start + prop.len() + 2;
            let end = value + out[value..].find('"').unwrap() + 1;
            let mut from = start;
            while out[..from].ends_with([' ', '\n', '\t']) {
                from -= 1;
            }
            out.replace_range(from..end, "");
        }
    }
    out
}

fn original_document(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

/// Milestone 5's check: rate, flag, and reject three files, then confirm their sidecars
/// differ from the originals only in `xmp:Rating` and the `crema:` properties.
#[test]
fn culling_changes_only_the_rating_and_crema_properties() {
    let mut h = Harness::fixtures();
    let lightroom_raw = original_document(&h.path("DSC00294.xmp"));
    let lightroom_pair = original_document(&h.path("P8050110.xmp"));
    let embedded = crema_io::embedded_xmp(&h.path("IMG_4002.JPG"))
        .unwrap()
        .expect("the JPEG fixture carries XMP");

    h.click(0, Mods::NONE);
    h.key("3");
    h.click(6, Mods::NONE);
    h.key("p");
    h.click(2, Mods::NONE);
    h.key("x");
    h.flush_writes();

    for (sidecar, before) in [
        ("DSC00294.xmp", &lightroom_raw),
        ("P8050110.xmp", &lightroom_pair),
        ("IMG_4002.JPG.xmp", &embedded),
    ] {
        let after = fs::read_to_string(h.path(sidecar)).unwrap();
        assert_ne!(&after, before, "{sidecar} changed");
        assert_eq!(
            strip_attributes(
                &after,
                &[
                    "xmlns:crema",
                    "crema:Version",
                    "crema:Flag",
                    "crema:SourceFile",
                    "xmp:Rating"
                ]
            ),
            strip_attributes(
                before,
                &[
                    "xmlns:crema",
                    "crema:Version",
                    "crema:Flag",
                    "crema:SourceFile",
                    "xmp:Rating"
                ]
            ),
            "{sidecar}: only xmp:Rating and crema: properties differ"
        );
    }
    let raw = xmp::parse(&fs::read_to_string(h.path("DSC00294.xmp")).unwrap()).unwrap();
    assert_eq!(
        (raw.rating, raw.flag),
        (Rating::new(3).unwrap(), Flag::None)
    );
    let pair = xmp::parse(&fs::read_to_string(h.path("P8050110.xmp")).unwrap()).unwrap();
    assert_eq!(pair.flag, Flag::Picked);
    let jpeg = xmp::parse(&fs::read_to_string(h.path("IMG_4002.JPG.xmp")).unwrap()).unwrap();
    assert_eq!(jpeg.flag, Flag::Rejected);
}

mod cleaning;
mod comparing;
mod cropping;
mod culling;
#[path = "../../../crema-io/tests/common/dng.rs"]
mod dng;
mod editing;
mod exporting;
mod grid_undo;
mod heic;
mod keywording;
mod lensing;
mod masking;
mod notices;
mod pasting;
mod presets;
mod recognition;
mod recovering;
mod relocating;
mod replacing;
mod reviewing;
mod saving;
mod screen;
mod scrolling;
mod settings;
mod spotting;

#[test]
fn keys_reach_the_sidebar_the_filter_and_a_pairs_jpeg() {
    use crate::viewer::Side;
    let mut h = Harness::fixtures();
    assert!(h.app.sidebar);
    h.key("alt+cmd+s");
    assert!(!h.app.sidebar, "the sidebar hides");
    h.send(Message::FilterRating(RuleRating::AtLeast(Rating::MAX)));
    h.key("cmd+l");
    assert!(!h.app.config().last_query.filters_metadata());
    h.view("P8050110.ORF");
    h.key("r");
    assert_eq!(h.viewer().side, Side::Jpeg, "r shows the pair's JPEG");
    h.key("r");
    assert_eq!(h.viewer().side, Side::Raw);
}

mod auto;
mod organization;
mod viewing;
