use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crema_core::{AssetMeta, Flag, Rating, group_into_assets};
use crema_io::{LensCorrection, xmp};
use crema_library::{Config, JobPanicked, Journal, Kept, ModelStore, OpenedJournal, Root, Scanned};
use iced::keyboard::key::Named;

use super::*;
use crate::disk;
use crate::keymap::{KeySpec, Mods};
use crate::relocator;
use crate::shell::{ThumbJob, thumb_messages};
use crate::testing::TempDir;
use crate::viewer::LensState;
use crate::workers::DetailReader;
use crate::writer::SidecarWriter;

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
    next: Option<PathBuf>,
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
    settling: Vec<Effect>,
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
            generation: self.app.scan_generation,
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
                Effect::Recheck { after, .. } if !after.is_zero() => self.settling.push(effect),
                Effect::Recheck {
                    generation,
                    entries,
                    ..
                } => {
                    self.rechecks.push(entries.len());
                    let answer = Message::Reread {
                        generation,
                        read: disk::recheck(entries),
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
                    white_balance: disk::sample_white(&source, &edits, point),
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
                Effect::PickFolder => {}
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
        for effect in std::mem::take(&mut self.settling) {
            let Effect::Recheck {
                generation,
                entries,
                ..
            } = effect
            else {
                unreachable!()
            };
            self.send(Message::Reread {
                generation,
                read: disk::recheck(entries),
            });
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
                |_, result| results.push(result),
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

    /// Runs the queued sidecar writes through a real writer and reports them back.
    fn flush_writes(&mut self) {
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
        for written in rx {
            self.send(Message::Written(written));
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

fn ticket(app: &App, id: AssetId) -> u64 {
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

    let cases: [(FilterItem, &[&str]); 9] = [
        (
            FilterItem::Unrated,
            &["IMG_4095.DNG", "P8020007.ORF", "P8050110.ORF"],
        ),
        (FilterItem::UnratedOrBetter, &FIXTURES),
        (
            FilterItem::AtLeast(1),
            &[
                "DSC00294.ARW",
                "IMG_3324.HEIC",
                "IMG_4002.JPG",
                "IMG_4103.DNG",
            ],
        ),
        (
            FilterItem::AtLeast(2),
            &["IMG_3324.HEIC", "IMG_4002.JPG", "IMG_4103.DNG"],
        ),
        (FilterItem::AtLeast(3), &["IMG_4002.JPG", "IMG_4103.DNG"]),
        (FilterItem::AtLeast(4), &["IMG_4002.JPG", "IMG_4103.DNG"]),
        (FilterItem::Five, &["IMG_4002.JPG"]),
        (FilterItem::Flagged, &["IMG_4095.DNG"]),
        (FilterItem::Rejected, &["IMG_4103.DNG"]),
    ];
    for (item, expected) in cases {
        h.send(Message::Filter(item));
        assert_eq!(h.names(), expected, "{item}");
        assert_eq!(FilterItem::of(&h.app.config.last_query), Some(item));
        assert_eq!(
            h.saved.last().map(|c| c.last_query.clone()),
            Some(h.app.config.last_query.clone()),
            "{item} is saved"
        );
    }
    assert_eq!(
        FilterItem::ALL.map(|i| i.to_string()),
        [
            "Unrated",
            "Unrated or Better",
            "★ or Better",
            "★★ or Better",
            "★★★ or Better",
            "★★★★ or Better",
            "★★★★★",
            "Flagged",
            "Rejected"
        ]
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
    h.send(Message::Filter(FilterItem::Unrated));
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
    h.send(Message::Filter(FilterItem::AtLeast(4)));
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
    h.send(Message::Filter(FilterItem::Unrated));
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
        h.app
            .library
            .asset(id)
            .unwrap()
            .primary()
            .path()
            .to_path_buf()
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

fn picture(value: u8) -> ThumbImage {
    ThumbImage {
        handle: Handle::from_rgba(1, 1, vec![value, value, value, 255]),
        width: 1,
        height: 1,
    }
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
    assert!(!h.app.thumbs.contains_key(&stranger), "not in the library");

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

    let current = h.app.scan_generation;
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
    let item = |h: &Harness| FilterItem::of(&h.app.config.last_query);
    assert_eq!(item(&h), Some(FilterItem::UnratedOrBetter));
    for (want, words) in [
        (FilterItem::Flagged, "Filter: Flagged"),
        (FilterItem::Unrated, "Filter: Unrated"),
        (FilterItem::Rejected, "Filter: Rejected"),
        (FilterItem::UnratedOrBetter, "Filter: Unrated or Better"),
    ] {
        h.key("f");
        assert_eq!(item(&h), Some(want));
        assert_eq!(h.app.notice_words(), Some(words));
    }
    h.send(Message::Filter(FilterItem::Five));
    h.key("f");
    assert_eq!(
        item(&h),
        Some(FilterItem::UnratedOrBetter),
        "the round restarts"
    );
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
    assert_eq!(h.app.dialog, Some(Dialog::ScanWarnings));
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
    let before = h.app.scan_generation;
    h.send(Message::AddFolder);
    assert_eq!(h.app.scan_generation, before + 1);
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
fn big_library(count: usize) -> App {
    let paths = (0..count).map(|i| PathBuf::from(format!("/big/IMG_{i:05}.jpg")));
    let arrivals = group_into_assets(paths)
        .into_iter()
        .map(|asset| Arrival {
            scanned: Scanned {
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
            },
            sidecar_mtime: None,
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
    let generation = app.scan_generation;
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

fn thumbs_effect(effects: &[Effect]) -> Option<(Range<usize>, Vec<usize>)> {
    effects.iter().find_map(|e| match e {
        Effect::Thumbs {
            visible, requests, ..
        } => Some((visible.clone(), requests.iter().map(|r| r.index).collect())),
        _ => None,
    })
}

#[test]
fn scrolling_asks_for_the_visible_rows_and_one_screen_around_them() {
    let mut app = big_library(3456);
    let layout = app.layout();
    let viewport = app.grid_size;
    assert_eq!(layout.columns, 5);
    let rows_visible = layout.visible_rows(0.0, viewport.height, 3456);
    assert_eq!(rows_visible.start, 0);

    let y = layout.row_top(100);
    let effects = app.update(Message::Scrolled {
        offset_y: y,
        viewport,
    });
    let (visible, requested) = thumbs_effect(&effects).expect("a scroll asks for thumbnails");
    let rows = layout.visible_rows(y, viewport.height, 3456);
    assert_eq!(rows.start, 100);
    assert_eq!(visible, rows.start * 5..rows.end * 5);
    let margin = visible.len();
    let want: Vec<usize> = (visible.start - margin..visible.end + margin).collect();
    let mut requested_sorted = requested.clone();
    requested_sorted.sort_unstable();
    assert_eq!(requested_sorted, want);

    let again = app.update(Message::Scrolled {
        offset_y: y,
        viewport,
    });
    assert!(
        thumbs_effect(&again).is_none(),
        "the same viewport asks for nothing new"
    );

    let near = app.update(Message::Scrolled {
        offset_y: y + layout.row_h,
        viewport,
    });
    let (_, more) = thumbs_effect(&near).unwrap();
    assert_eq!(more.len(), 5, "one row further needs one new row");
}

fn scroll_to_row(app: &mut App, row: usize) {
    let viewport = app.grid_size;
    let offset_y = app.layout().row_top(row);
    app.update(Message::Scrolled { offset_y, viewport });
}

/// Answers every thumbnail still pending.
fn deliver_pending(app: &mut App) {
    let pending: Vec<(AssetId, u64)> = app
        .thumbs
        .iter()
        .filter_map(|(&id, thumb)| match thumb {
            Thumb::Pending { ticket, .. } => Some((id, *ticket)),
            _ => None,
        })
        .collect();
    for (id, ticket) in pending {
        app.update(Message::Thumb {
            ticket,
            id,
            result: Ok(picture(0)),
        });
    }
}

fn ready(app: &App) -> usize {
    let ready = |t: &&Thumb| matches!(t, Thumb::Ready(_));
    app.thumbs.values().filter(ready).count()
}

#[test]
fn a_list_that_shrinks_under_the_scroll_brings_the_grid_back_and_asks_for_its_rows() {
    let mut app = big_library(3456);
    deliver_pending(&mut app);
    scroll_to_row(&mut app, 600);
    deliver_pending(&mut app);
    app.update(Message::Action(Action::DeselectAll));
    let effects = app.update(Message::Search("IMG_020".into()));
    assert_eq!(app.library.shown().len(), 100);
    let end = app.layout().content_height(100) - app.grid_size.height;
    assert_eq!(app.scroll_y, end.max(0.0));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::ScrollTo(y) if *y == app.scroll_y)),
        "the scrollable is told, since it sends nothing when it clamps itself"
    );
    assert!(!app.visible_range().is_empty());
    let (visible, requested) = thumbs_effect(&effects).expect("the new rows are asked for");
    assert_eq!(visible, app.visible_range());
    assert!(!requested.is_empty());
}

#[test]
fn a_wider_grid_past_the_new_end_comes_back_too() {
    let mut app = big_library(300);
    let end = app.layout().content_height(300) - app.grid_size.height;
    app.update(Message::ScrollTo(end));
    assert_eq!(app.scroll_y, end);
    let effects = app.update(Message::WindowResized(Size::new(2400.0, 860.0)));
    let end = (app.layout().content_height(300) - app.grid_size.height).max(0.0);
    assert_eq!(app.scroll_y, end);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::ScrollTo(y) if *y == end))
    );
    assert!(!app.visible_range().is_empty());
}

#[test]
fn a_list_that_fits_keeps_the_scroll_where_it_is() {
    let mut app = big_library(3456);
    scroll_to_row(&mut app, 100);
    let y = app.scroll_y;
    let effects = app.update(Message::Search("IMG_0".into()));
    assert_eq!(app.scroll_y, y);
    assert!(!effects.iter().any(|e| matches!(e, Effect::ScrollTo(_))));
}

#[test]
fn closing_a_folder_forgets_which_thumbnails_were_seen_or_abandoned() {
    let mut app = big_library(3456);
    deliver_pending(&mut app);
    scroll_to_row(&mut app, 600);
    assert!(!app.thumb_seen.is_empty());
    assert!(!app.abandoned_thumbs.is_empty() || !app.thumbs.is_empty());
    let id = app.library.shown()[0];
    app.abandoned_thumbs.insert(id, 1);
    app.update(Message::RemoveFolder(0));
    assert!(app.thumb_seen.is_empty(), "{}", app.thumb_seen.len());
    assert!(app.abandoned_thumbs.is_empty());
}

#[test]
fn thumbnails_scrolled_past_stay_for_the_way_back() {
    let mut app = big_library(3456);
    deliver_pending(&mut app);
    let first = app.library.shown()[0];
    scroll_to_row(&mut app, 400);
    assert!(
        matches!(app.thumbs.get(&first), Some(Thumb::Ready(_))),
        "400 rows away, and nothing has crowded it out"
    );
    scroll_to_row(&mut app, 0);
    assert!(matches!(app.thumbs.get(&first), Some(Thumb::Ready(_))));
}

#[test]
fn a_fast_scroll_forgets_requests_that_never_started() {
    let mut app = big_library(12_000);
    let first = app.library.shown()[0];
    let old = ticket(&app, first);
    for row in (20..2300).step_by(20) {
        scroll_to_row(&mut app, row);
    }
    app.update(Message::Thumb {
        ticket: old,
        id: first,
        result: Ok(picture(0)),
    });
    assert!(
        !app.thumbs.contains_key(&first),
        "a distant tile displaced a recent one"
    );
    assert!(app.abandoned_thumbs.len() <= THUMBS_HELD);
    assert!(app.thumb_seen.len() <= app.thumbs.len() + THUMBS_HELD);
    scroll_to_row(&mut app, 0);
    assert_ne!(ticket(&app, first), old);
    deliver_pending(&mut app);
    assert!(app.visible_thumbs_settled());
}

#[test]
fn failed_thumbnails_do_not_keep_every_assets_edits_in_memory() {
    let mut app = big_library(3456);
    for row in (0..680).step_by(10) {
        scroll_to_row(&mut app, row);
        let pending: Vec<_> = app
            .thumbs
            .iter()
            .filter_map(|(&id, t)| match t {
                Thumb::Pending { ticket, .. } => Some((id, *ticket)),
                _ => None,
            })
            .collect();
        for (id, ticket) in pending {
            app.update(Message::Thumb {
                id,
                ticket,
                result: Err("unreadable".into()),
            });
        }
        assert!(app.visible_thumbs_settled());
        assert!(
            app.thumbs.len() <= THUMBS_HELD,
            "row {row}: {}",
            app.thumbs.len()
        );
    }
}

#[test]
fn the_held_thumbnails_are_bounded_and_the_oldest_go_never_the_visible() {
    let mut app = big_library(3456);
    let rows = app.visible_range().len() / 5;
    let mut row = 0;
    while (row + 1) * 5 < 3456 {
        scroll_to_row(&mut app, row);
        assert!(ready(&app) <= THUMBS_HELD, "{} at row {row}", ready(&app));
        deliver_pending(&mut app);
        assert!(ready(&app) <= THUMBS_HELD, "after delivery at row {row}");
        for index in app.visible_range() {
            let id = app.library.shown()[index];
            assert!(
                matches!(app.thumbs.get(&id), Some(Thumb::Ready(_))),
                "visible {index} at row {row}"
            );
        }
        row += rows;
    }
    let first = app.library.shown()[0];
    assert!(!app.thumbs.contains_key(&first), "the oldest went first");
}

#[test]
fn a_thumbnail_finishing_after_the_grid_moved_on_is_kept() {
    let mut app = big_library(3456);
    let first = app.library.shown()[0];
    let late = ticket(&app, first);
    scroll_to_row(&mut app, 400);
    assert!(!app.thumbs.contains_key(&first), "no longer waited for");
    app.update(Message::Thumb {
        ticket: late,
        id: first,
        result: Ok(picture(0)),
    });
    assert!(matches!(app.thumbs.get(&first), Some(Thumb::Ready(_))));
}

#[test]
fn a_thumbnail_of_edits_since_replaced_is_not_kept() {
    let mut app = big_library(3456);
    let first = app.library.shown()[0];
    let late = ticket(&app, first);
    scroll_to_row(&mut app, 400);
    app.forget_thumbs(&[first]);
    app.update(Message::Thumb {
        ticket: late,
        id: first,
        result: Ok(picture(0)),
    });
    assert!(!app.thumbs.contains_key(&first));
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

mod viewing {
    use super::*;
    use crate::crop::Preset;
    use crate::panel::{HslPart, Knob, Section};
    use crate::viewer::{Placement, Pointer, Quality, Side, Source, Zoom, ZoomTo};
    use crema_core::{CropRect, CurvePoint, WhiteBalance};

    const JPEG: &str = "IMG_4002.JPG";

    fn mean(frame: &Frame) -> f64 {
        let Handle::Rgba { pixels, .. } = &frame.image else {
            panic!("an RGBA frame");
        };
        pixels.iter().map(|&v| f64::from(v)).sum::<f64>() / pixels.len() as f64
    }

    fn on_screen(h: &Harness) -> &Frame {
        h.viewer().frame.as_ref().expect("a frame on screen")
    }

    fn exposure(h: &Harness) -> f32 {
        h.viewer().history().current().tone.params.exposure_ev
    }

    fn written_edits(h: &Harness) -> Vec<(String, EditParams)> {
        h.writes
            .iter()
            .filter_map(|e| match e {
                Effect::Write { id, change, .. } => {
                    change.edits.clone().map(|edits| (name(&h.app, *id), edits))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_picture_that_does_not_decode_draws_its_panel_disabled() {
        let mut h = Harness::fixtures();
        fs::write(h.path("IMG_3324.HEIC"), b"not a HEIC").unwrap();
        h.send(Message::CellOpened(h.id("IMG_3324.HEIC")));
        h.load();
        let Source::Failed(reason) = &h.viewer().source else {
            panic!("{:?}", h.viewer().source);
        };
        assert!(reason.contains("IMG_3324.HEIC"), "the stage says why");
        assert!(
            h.app.edit_block(h.viewer()).is_some(),
            "the panel draws disabled"
        );
        h.send(Message::SetKnob(Knob::Exposure, 1.0));
        h.key("]");
        h.key("c");
        assert_eq!(h.viewer().history().current(), &EditParams::default());
        assert!(h.viewer().crop.is_none());
        assert!(h.writes.is_empty(), "nothing is written for it");
    }

    #[test]
    fn a_render_goes_on_screen_only_once_the_renderer_holds_it() {
        let mut h = Harness::fixtures();
        h.send(Message::ScaleFactor(2.0));
        h.view(JPEG);
        let before = on_screen(&h).generation;
        h.send(Message::Zoom(ZoomTo::Scale(1.0)));
        let job = h.renders.pop().expect("a render for the zoom");
        let frame = job.run();
        assert!(
            !frame.draws_at_once(),
            "a retina render uploads in the background"
        );
        let effects = h.app.update(Message::Rendered {
            session: job.session,
            generation: job.generation,
            result: Ok(frame),
        });
        assert_eq!(
            on_screen(&h).generation,
            before,
            "the last picture stays up while the new one uploads"
        );
        assert!(!h.viewer().settled(), "nothing new is drawn yet");
        let [Effect::Present { frame, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        assert_eq!(frame.generation, job.generation);
        h.perform(effects);
        assert_eq!(on_screen(&h).generation, job.generation);
        assert!(h.viewer().settled());
    }

    #[test]
    fn a_render_the_renderer_draws_at_once_goes_on_screen_at_once() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::Zoom(ZoomTo::Scale(1.0)));
        let job = h.renders.pop().expect("a render for the zoom");
        let frame = job.run();
        assert!(frame.draws_at_once(), "{}x{}", frame.width, frame.height);
        let effects = h.app.update(Message::Rendered {
            session: job.session,
            generation: job.generation,
            result: Ok(frame),
        });
        assert!(
            effects.is_empty(),
            "no allocation queues it behind other uploads: {effects:?}"
        );
        assert_eq!(on_screen(&h).generation, job.generation);
        assert!(h.viewer().settled());
    }

    #[test]
    fn an_older_render_uploaded_late_never_covers_a_newer_one() {
        let mut h = Harness::fixtures();
        h.send(Message::ScaleFactor(2.0));
        h.view(JPEG);
        h.send(Message::Zoom(ZoomTo::Scale(1.0)));
        h.send(Message::Zoom(ZoomTo::Fit));
        let newer = h.renders.pop().unwrap();
        let older = h.renders.pop().unwrap();
        let present = |h: &mut Harness, job: &RenderJob| {
            h.app.update(Message::Rendered {
                session: job.session,
                generation: job.generation,
                result: Ok(job.run()),
            })
        };
        let late = present(&mut h, &older);
        let early = present(&mut h, &newer);
        assert!(
            !late.is_empty() && !early.is_empty(),
            "both wait on an upload"
        );
        h.perform(early);
        h.perform(late);
        assert_eq!(on_screen(&h).generation, newer.generation);
        assert!(h.viewer().settled());
    }

    #[test]
    fn opening_shows_the_thumbnail_at_once_then_the_decoded_render() {
        let mut h = Harness::fixtures();
        let id = h.id(JPEG);
        h.send(Message::Thumb {
            ticket: h.ticket(id),
            id,
            result: Ok(picture(9)),
        });
        h.send(Message::CellOpened(id));
        let frame = on_screen(&h);
        assert_eq!(frame.placement, Placement::Fit, "the thumbnail stands in");
        assert_eq!((frame.generation, frame.width), (0, 1));
        assert!(matches!(h.viewer().source, Source::Loading));
        assert_eq!(h.opens.len(), 1);
        assert_eq!(h.opens[0].1, h.path(JPEG));
        assert!(h.renders.is_empty(), "nothing to render before the decode");

        h.load();
        assert!(matches!(h.viewer().source, Source::Ready(_)));
        assert_eq!(h.renders.len(), 1);
        assert_eq!(h.renders[0].quality, Quality::Full);
        assert_eq!(
            h.renders[0].edits,
            EditParams::default(),
            "the sidecar has no edits"
        );
        h.render_all();
        let frame = on_screen(&h);
        assert_eq!(frame.generation, 1);
        assert_eq!(frame.quality, Quality::Full);
        let (w, h_) = h.app.viewport();
        assert!(
            frame.width as f32 <= w && frame.height as f32 <= h_,
            "fit: {}x{} inside {w}x{h_}",
            frame.width,
            frame.height
        );
        assert!(frame.width as f32 >= w - 1.0 || frame.height as f32 >= h_ - 1.0);
        let histogram = frame.histogram.as_ref().unwrap();
        assert_eq!(
            histogram.channels[0].iter().sum::<u32>(),
            frame.width * frame.height
        );
        assert!(h.viewer().settled());
        let info = h.viewer().info.clone().unwrap().unwrap();
        assert_eq!(info.exif.dimensions, Some((4032, 3024)));
    }

    #[test]
    fn arrows_open_the_neighbor_and_drop_what_the_last_one_asked_for() {
        let mut h = Harness::fixtures();
        h.send(Message::CellOpened(h.id(JPEG)));
        let first = h.viewer().session;
        h.key("Right");
        assert_eq!(h.viewing().as_deref(), Some("IMG_4095.DNG"));
        assert_ne!(h.viewer().session, first);
        let (old, path, lens) = h.opens.remove(0);
        assert_eq!(old, first);
        h.send(Message::Decoded {
            session: old,
            result: opened(&path, disk::HELD_PIXELS, lens),
        });
        assert!(
            matches!(h.viewer().source, Source::Loading),
            "the JPEG's decode does not land on the DNG"
        );
        assert!(h.renders.is_empty());
        h.key("Left");
        assert_eq!(h.viewing().as_deref(), Some(JPEG));
        h.key("Escape");
        assert_eq!(h.viewing(), None);
        assert_eq!(h.focused().as_deref(), Some(JPEG));
    }

    #[test]
    fn a_slider_drag_renders_drafts_one_at_a_time_and_records_one_entry() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        let before = mean(on_screen(&h));
        for ev in [0.2, 0.4, 0.6, 0.8, 1.0] {
            h.send(Message::Slide(Knob::Exposure, ev));
        }
        assert_eq!(h.renders.len(), 5, "every move asks for a draft");
        assert!(h.renders.iter().all(|j| j.quality == Quality::Draft));
        assert_eq!(h.renders[4].edits.tone.params.exposure_ev, 1.0);
        assert!(h.writes.is_empty(), "nothing is saved mid-drag");
        let newest = h.viewer().renders.latest();
        let ran = h.render_all();
        assert_eq!(
            ran,
            [newest],
            "the worker runs only the newest waiting move"
        );
        assert_eq!(on_screen(&h).generation, newest);
        assert_eq!(on_screen(&h).quality, Quality::Draft);

        h.send(Message::SlideReleased);
        assert_eq!(h.renders.len(), 1);
        assert_eq!(h.renders[0].quality, Quality::Full);
        assert_eq!(h.renders[0].edits.tone.params.exposure_ev, 1.0);
        h.render_all();
        assert!(h.viewer().settled());
        assert!(
            mean(on_screen(&h)) > before + 20.0,
            "+1 EV is brighter: {before} -> {}",
            mean(on_screen(&h))
        );
        assert_eq!(h.meta(JPEG).edits.tone.params.exposure_ev, 1.0);
        assert!(h.meta(JPEG).edits.tone.enabled);
        assert_eq!(written_edits(&h).len(), 1);

        h.key("cmd+z");
        assert_eq!(exposure(&h), 0.0, "one undo takes back the whole drag");
        assert!(!h.viewer().history().can_undo());
        assert_eq!(h.meta(JPEG).edits, EditParams::default());
        h.key("shift+cmd+z");
        assert_eq!(exposure(&h), 1.0, "redo");
        assert_eq!(written_edits(&h).len(), 3, "undo and redo are saved too");
    }

    #[test]
    fn a_stale_render_is_dropped() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::Slide(Knob::Exposure, 1.0));
        let old = h.renders.remove(0);
        h.send(Message::Slide(Knob::Exposure, 2.0));
        let newer = h.renders.remove(0);
        assert_eq!(newer.generation, old.generation + 1);
        let old_frame = old.run();
        h.send(Message::Rendered {
            session: newer.session,
            generation: newer.generation,
            result: Ok(newer.run()),
        });
        assert_eq!(on_screen(&h).generation, newer.generation);
        h.send(Message::Rendered {
            session: old.session,
            generation: old.generation,
            result: Ok(old_frame),
        });
        assert_eq!(
            on_screen(&h).generation,
            newer.generation,
            "an older generation never replaces a newer frame"
        );
    }

    #[test]
    fn holding_backslash_shows_the_original() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::SetKnob(Knob::Exposure, 2.0));
        h.render_all();
        let edited = mean(on_screen(&h));
        h.key("\\");
        assert!(h.viewer().before);
        assert_eq!(h.renders[0].edits, EditParams::default());
        h.render_all();
        let original = mean(on_screen(&h));
        assert!(original < edited - 20.0, "{original} vs {edited}");
        h.send(Message::KeyReleased(KeySpec::Char('x')));
        assert!(h.viewer().before, "only the held key's release ends it");
        h.send(Message::KeyReleased(KeySpec::Char('\\')));
        assert!(!h.viewer().before);
        assert_eq!(h.renders[0].edits.tone.params.exposure_ev, 2.0);
        h.render_all();
        assert!((mean(on_screen(&h)) - edited).abs() < 0.5);
        assert_eq!(
            h.meta(JPEG).edits.tone.params.exposure_ev,
            2.0,
            "looking at the original changes no edit"
        );
    }

    #[test]
    fn a_commit_saves_the_edits_and_redoes_the_thumbnail() {
        let mut h = Harness::fixtures();
        let id = h.id(JPEG);
        h.send(Message::Thumb {
            ticket: h.ticket(id),
            id,
            result: Ok(picture(1)),
        });
        h.view(JPEG);
        let thumbs_before = h.thumbs.len();
        h.send(Message::SetKnob(Knob::Exposure, 1.5));

        let Some(Thumb::Pending { ticket, stale }) = h.app.thumbs.get(&id).cloned() else {
            panic!("the edited thumbnail is asked for again");
        };
        assert!(
            stale.is_some(),
            "the old picture shows until the new one comes"
        );
        let Some(Effect::Thumbs { requests, .. }) = h.thumbs[thumbs_before..].last() else {
            panic!("a thumbnail request");
        };
        let request = requests
            .iter()
            .find(|r| r.id == id)
            .expect("for the edited asset");
        assert_eq!(request.ticket, ticket);
        assert_eq!(request.edits.tone.params.exposure_ev, 1.5);

        h.send(Message::Thumb {
            ticket: ticket - 1,
            id,
            result: Ok(picture(2)),
        });
        assert!(
            matches!(h.app.thumbs.get(&id), Some(Thumb::Pending { .. })),
            "a thumbnail of the old edits that finishes late is dropped"
        );
        h.send(Message::Thumb {
            ticket,
            id,
            result: Ok(picture(3)),
        });
        assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Ready(_))));

        h.flush_writes();
        let asset = h.app.library.asset(id).unwrap().clone();
        let saved = xmp::read(&asset).unwrap().edits.unwrap();
        assert_eq!(saved.tone.params.exposure_ev, 1.5);
        assert!(saved.tone.enabled);
    }

    #[test]
    fn paste_applies_to_the_whole_selection_and_keeps_each_crop() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::SetKnob(Knob::Exposure, 0.7));
        h.send(Message::SetKnob(Knob::Hsl(5, HslPart::Saturation), -0.4));
        h.key("shift+cmd+c");
        h.key("Escape");
        let dng = h.id("IMG_4103.DNG");
        let crop = Some(CropRect {
            x: 0.1,
            y: 0.1,
            width: 0.5,
            height: 0.5,
        });
        {
            let meta = h.app.library.meta_mut(dng).unwrap();
            meta.edits.geometry.enabled = true;
            meta.edits.geometry.params.crop = crop;
        }
        h.writes.clear();
        h.key("cmd+a");
        h.key("shift+cmd+v");
        let copied = h.meta(JPEG).edits.clone();
        for name in FIXTURES {
            let edits = &h.meta(name).edits;
            assert_eq!(edits.tone, copied.tone, "{name}");
            assert_eq!(edits.hsl, copied.hsl, "{name}");
        }
        assert_eq!(h.meta("IMG_4103.DNG").edits.geometry.params.crop, crop);
        let written: Vec<String> = written_edits(&h).into_iter().map(|(n, _)| n).collect();
        assert_eq!(written.len(), 6, "all but the source changed: {written:?}");
        assert!(!written.contains(&JPEG.to_string()));
    }

    #[test]
    fn paste_in_the_viewer_is_one_undoable_entry() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::SetKnob(Knob::Contrast, 0.5));
        h.key("shift+cmd+c");
        h.key("Right");
        h.load();
        h.render_all();
        h.key("shift+cmd+v");
        assert_eq!(h.viewer().history().current().enhance.params.contrast, 0.5);
        h.key("cmd+z");
        assert_eq!(h.viewer().history().current(), &EditParams::default());
        assert_eq!(h.meta("IMG_4095.DNG").edits, EditParams::default());
    }

    #[test]
    fn sections_toggle_reset_and_reset_all() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::SetKnob(Knob::Exposure, 1.0));
        h.send(Message::Nudge(Knob::Contrast, 1));
        h.send(Message::Nudge(Knob::Contrast, 1));
        assert!((h.viewer().history().current().enhance.params.contrast - 0.02).abs() < 1e-6);
        h.send(Message::ToggleSection(Section::Tone));
        assert!(!h.viewer().history().current().tone.enabled);
        assert_eq!(
            h.viewer().history().current().tone.params.exposure_ev,
            1.0,
            "unchecking keeps the values"
        );
        assert!(
            !h.viewer().shown_edits().tone.enabled,
            "the picture drops it"
        );
        h.send(Message::ResetSection(Section::Enhance));
        assert_eq!(
            h.viewer().history().current().enhance,
            EditParams::default().enhance
        );
        h.send(Message::ResetAll);
        assert_eq!(h.viewer().history().current(), &EditParams::default());
        assert_eq!(h.meta(JPEG).edits, EditParams::default());
        for _ in 0..5 {
            h.key("cmd+z");
        }
        assert_eq!(h.viewer().history().current().tone.params.exposure_ev, 1.0);
    }

    #[test]
    fn a_curve_drag_is_one_entry_and_a_right_click_removes_a_point() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::CurvePressed([0.5, 0.5]));
        h.send(Message::CurveMoved([0.5, 0.6]));
        h.send(Message::CurveMoved([0.45, 0.7]));
        assert!(h.writes.is_empty());
        h.send(Message::CurveReleased);
        let points = h
            .viewer()
            .history()
            .current()
            .curves
            .params
            .rgb
            .points
            .clone();
        assert_eq!(points.len(), 3);
        assert_eq!(points[1], CurvePoint { x: 0.45, y: 0.7 });
        assert!(h.viewer().history().current().curves.enabled);
        assert_eq!(written_edits(&h).len(), 1);
        h.send(Message::CurvePressed([0.452, 0.69]));
        h.send(Message::CurveMoved([0.3, 0.2]));
        h.send(Message::CurveReleased);
        assert_eq!(
            h.viewer()
                .history()
                .current()
                .curves
                .params
                .rgb
                .points
                .len(),
            3,
            "pressing near a point grabs it instead of adding one"
        );
        h.send(Message::CurveRemove([0.3, 0.2]));
        assert_eq!(
            h.viewer()
                .history()
                .current()
                .curves
                .params
                .rgb
                .points
                .len(),
            2
        );
        h.send(Message::CurveRemove([0.0, 0.0]));
        assert_eq!(
            h.viewer()
                .history()
                .current()
                .curves
                .params
                .rgb
                .points
                .len(),
            2,
            "the end points stay"
        );
        h.key("cmd+z");
        h.key("cmd+z");
        assert_eq!(
            h.viewer().history().current().curves.params.rgb.points[1].x,
            0.45
        );
    }

    #[test]
    fn the_eyedropper_neutralizes_the_clicked_spot_and_auto_the_whole_picture() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::Pick(Picker::WhiteBalance));
        assert_eq!(h.viewer().picker, Some(Picker::WhiteBalance));
        let (w, hh) = h.app.viewport_logical();
        h.send(Message::Pointer(Pointer::Pressed(w / 2.0, hh / 2.0)));
        assert_eq!(h.viewer().picker, None, "one click per pick");
        let wb = h.viewer().history().current().white_balance.clone();
        assert!(wb.enabled);
        assert_ne!(wb.params, WhiteBalance::default());
        h.send(Message::SetKnob(Knob::Temperature, 3000.0));
        h.send(Message::AutoWhiteBalance);
        let auto = h.viewer().history().current().white_balance.params;
        assert_ne!(auto.temperature_k, 3000.0);
        assert_eq!(written_edits(&h).len(), 3);
    }

    #[test]
    fn zooming_renders_only_the_window_on_screen_from_the_full_image() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::Zoom(ZoomTo::Scale(1.0)));
        let job = h.renders.last().unwrap().clone();
        assert_eq!(job.plan.level, 0);
        let (w, hh) = h.app.viewport();
        assert_eq!(
            (job.plan.window.width, job.plan.window.height),
            (w.floor() as u32, hh.floor() as u32)
        );
        h.render_all();
        let start = job.plan.window;
        h.send(Message::Pointer(Pointer::Pressed(100.0, 100.0)));
        h.send(Message::Pointer(Pointer::Moved(60.0, 90.0)));
        let moved = h.renders.last().unwrap().clone();
        assert_eq!(moved.quality, Quality::Draft, "panning renders drafts");
        h.send(Message::Pointer(Pointer::Released));
        h.render_all();
        let Placement::At { x, y, .. } = on_screen(&h).placement else {
            panic!("a placed frame");
        };
        assert_eq!((x, y), (start.x + 40, start.y + 10));
        h.send(Message::Zoom(ZoomTo::Fit));
        assert_eq!(h.viewer().zoom, Zoom::Fit);
        h.send(Message::Pointer(Pointer::Wheel(3.0, 10.0, 10.0)));
        assert!(matches!(h.viewer().zoom, Zoom::Scale { .. }));
    }

    #[test]
    fn a_picture_over_the_hold_zooms_in_from_a_full_resolution_detail() {
        let mut whole = Harness::fixtures();
        whole.view(JPEG);
        whole.send(Message::Zoom(ZoomTo::Scale(1.0)));
        whole.render_all();
        assert!(
            whole.details.is_empty(),
            "a picture held whole asks for none"
        );
        let want = on_screen(&whole).clone();

        let mut h = Harness::fixtures();
        h.hold = 3_100_000;
        h.view(JPEG);
        let pyramid = h.viewer().pyramid().unwrap().clone();
        assert!(pyramid.is_shrunk());
        assert_eq!(pyramid.size(), whole.viewer().pyramid().unwrap().size());
        assert_eq!(h.viewer().full(), whole.viewer().full());
        assert!(h.details.is_empty(), "fit needs no detail");

        h.send(Message::Zoom(ZoomTo::Scale(1.0)));
        assert_eq!(h.details.len(), 1, "1:1 asks for one detail");
        let rect = h.details[0].rect;
        h.render_all();
        assert!(h.viewer().settled());
        let shown = on_screen(&h);
        assert_eq!(shown.placement, want.placement);
        let pixels = |frame: &Frame| match &frame.image {
            Handle::Rgba { pixels, .. } => pixels.clone(),
            _ => panic!("an RGBA frame"),
        };
        assert!(
            pixels(shown) == pixels(&want),
            "1:1 shows the full-resolution pixels, not the shrunk ones"
        );
        let window = h.viewer().view(h.app.viewport()).unwrap().window;
        assert!(rect.width > window.width && rect.height > window.height);
        assert!(
            u64::from(rect.width) * u64::from(rect.height)
                < u64::from(pyramid.size().0) * u64::from(pyramid.size().1) / 2,
            "the detail is a part, not the picture: {rect:?}"
        );

        h.send(Message::Pointer(Pointer::Pressed(100.0, 100.0)));
        h.send(Message::Pointer(Pointer::Moved(60.0, 90.0)));
        h.send(Message::Pointer(Pointer::Released));
        h.render_all();
        assert_eq!(h.details.len(), 1, "a short pan stays inside the detail");
        assert!(h.viewer().settled());

        h.send(Message::Zoom(ZoomTo::Fit));
        h.render_all();
        assert!(h.viewer().detail.is_none(), "fit lets the detail go");
        assert!(h.viewer().settled());
    }

    #[test]
    fn a_preview_landing_after_the_decode_is_ignored() {
        let mut h = Harness::fixtures();
        h.view("DSC00294.ARW");
        let session = h.viewer().session;
        let shown = on_screen(&h).clone();
        let preview = disk::preview(&h.path("DSC00294.ARW")).expect("an ARW has a preview");
        h.send(Message::Previewed { session, preview });
        h.render_all();
        assert_eq!(on_screen(&h).generation, shown.generation);
        assert_eq!(on_screen(&h).placement, shown.placement);
        assert!(h.viewer().settled());
    }

    #[test]
    fn clipping_marks_and_the_info_panel_toggle() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        let pixels = |h: &Harness| {
            let Handle::Rgba { pixels, .. } = &on_screen(h).image else {
                panic!("an RGBA picture");
            };
            pixels.clone()
        };
        let red = |p: &[u8]| p[0] > 180 && p[1] < 100 && p[2] < 100;
        let plain = pixels(&h);
        assert!(!h.viewer().clipping);
        h.key("j");
        assert!(h.viewer().clipping);
        h.render_all();
        let marked = pixels(&h);
        assert_eq!(marked.len(), plain.len());
        let before = marked.chunks(4).filter(|p| red(p)).count();
        h.send(Message::SetKnob(Knob::Exposure, 5.0));
        h.render_all();
        let blown = pixels(&h);
        let count = blown.chunks(4).filter(|p| red(p)).count();
        let frame = on_screen(&h);
        assert!(
            count > before && count > (frame.width * frame.height / 4) as usize,
            "+5 EV paints much of the picture red: {before} -> {count}"
        );
        h.key("j");
        h.render_all();
        let unmarked = pixels(&h);
        assert!(
            unmarked.chunks(4).filter(|p| red(p)).count() < count / 4,
            "the marks go when clipping is off"
        );
        h.key("i");
        assert_eq!(h.viewer().panel, Panel::Info);
        h.key("i");
        assert_eq!(h.viewer().panel, Panel::Edit);
    }

    #[test]
    fn the_panel_tab_and_open_sections_stay_while_moving_through_pictures() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::Panel(Panel::Info));
        h.send(Message::Expand(Section::Hsl));
        let expanded = h.viewer().expanded;
        let first = h.viewing();
        h.key("Right");
        assert_ne!(h.viewing(), first, "moved on");
        assert_eq!(h.viewer().panel, Panel::Info);
        assert_eq!(h.viewer().expanded, expanded);
        h.key("Left");
        assert_eq!(h.viewer().panel, Panel::Info);
        h.send(Message::Action(Action::Close));
        h.view(JPEG);
        assert_eq!(h.viewer().panel, Panel::Info, "and back in from the grid");
    }

    #[test]
    fn a_pair_shows_its_jpeg_unedited_and_read_only() {
        let mut h = Harness::fixtures();
        h.send(Message::CellOpened(h.id("P8050110.ORF")));
        assert_eq!(h.opens.last().unwrap().1, h.path("P8050110.ORF"));
        h.send(Message::SetKnob(Knob::Exposure, 1.0));
        h.send(Message::ToggleSide);
        assert_eq!(h.viewer().side, Side::Jpeg);
        assert_eq!(h.opens.last().unwrap().1, h.path("P8050110.JPG"));
        assert_eq!(h.viewer().shown_edits(), EditParams::default());
        h.send(Message::SetKnob(Knob::Exposure, 3.0));
        h.send(Message::Slide(Knob::Exposure, 3.0));
        assert_eq!(
            h.meta("P8050110.ORF").edits.tone.params.exposure_ev,
            1.0,
            "the JPEG side edits nothing"
        );
        h.send(Message::ToggleSide);
        assert_eq!(h.viewer().side, Side::Raw);
        assert_eq!(h.viewer().history().current().tone.params.exposure_ev, 1.0);
    }

    #[test]
    fn edits_another_app_wrote_reach_the_viewer_unless_mid_drag() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        let asset = h.app.library.asset(h.id(JPEG)).unwrap().clone();
        let mut theirs = EditParams::default();
        theirs.vignette.enabled = true;
        theirs.vignette.params.amount = -0.5;
        xmp::write(
            &asset,
            &SidecarChange {
                edits: Some(theirs.clone()),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        h.send(Message::Slide(Knob::Exposure, 0.5));
        h.send(Message::WindowFocused);
        assert_eq!(exposure(&h), 0.5, "a drag in progress is left alone");
        assert_eq!(h.meta(JPEG).edits, theirs);
        h.send(Message::SlideReleased);
        h.flush_writes();

        theirs.vignette.params.amount = -0.9;
        xmp::write(
            &asset,
            &SidecarChange {
                edits: Some(theirs.clone()),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        // The test writes twice within the file system's mtime resolution.
        let later = SystemTime::now() + Duration::from_secs(5);
        fs::File::options()
            .write(true)
            .open(asset.sidecar_path())
            .unwrap()
            .set_modified(later)
            .unwrap();
        h.send(Message::WindowFocused);
        assert_eq!(h.viewer().history().current(), &theirs);
        assert!(matches!(
            h.app.thumbs.get(&h.id(JPEG)),
            Some(Thumb::Pending { .. })
        ));
        h.key("cmd+z");
        assert_eq!(exposure(&h), 0.5, "their edit is one undoable entry");
    }

    #[test]
    fn edits_aspect_and_rotation_shape_the_frame() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        let full = h.viewer().full().unwrap();
        h.key("c");
        h.send(Message::Crop(CropEdit::Preset(Preset::Ratio(3, 2))));
        h.key("Enter");
        let cropped = h.viewer().full().unwrap();
        assert_eq!(
            cropped,
            (full.1 * 2 / 3, full.1),
            "3:2 on a portrait picture is 2:3: {full:?} -> {cropped:?}"
        );
        h.key("]");
        let turned = h.viewer().full().unwrap();
        assert_eq!(
            turned,
            (cropped.1, cropped.0),
            "a turn keeps the crop and swaps its sides"
        );
        h.send(Message::SetKnob(Knob::Straighten, 5.0));
        let straight = h.viewer().full().unwrap();
        assert!(straight.0 < turned.0 && straight.1 < turned.1);
        let ratio = |s: (u32, u32)| f64::from(s.0) / f64::from(s.1);
        assert!(
            (ratio(straight) - ratio(turned)).abs() < 1e-2,
            "the crop shrinks about its center, keeping its shape"
        );
    }

    #[test]
    fn leaving_mid_drag_records_the_drag() {
        let mut h = Harness::fixtures();
        h.view(JPEG);
        h.send(Message::Slide(Knob::Shadows, 0.3));
        h.key("Escape");
        assert_eq!(h.meta(JPEG).edits.tone.params.shadows, 0.3);
        assert_eq!(written_edits(&h).len(), 1);
    }
}

mod cleaning;
mod comparing;
mod cropping;
mod culling;
#[path = "../../../crema-io/tests/common/dng.rs"]
mod dng;
mod editing;
mod exporting;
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
mod saving;
mod screen;
mod settings;
mod spotting;

#[test]
fn keys_reach_the_sidebar_the_filter_and_a_pairs_jpeg() {
    use crate::viewer::Side;
    let mut h = Harness::fixtures();
    assert!(h.app.sidebar);
    h.key("alt+cmd+s");
    assert!(!h.app.sidebar, "the sidebar hides");
    h.send(Message::Filter(FilterItem::Five));
    h.key("cmd+l");
    assert_eq!(
        FilterItem::of(&h.app.config().last_query),
        Some(FilterItem::UnratedOrBetter)
    );
    h.view("P8050110.ORF");
    h.key("r");
    assert_eq!(h.viewer().side, Side::Jpeg, "r shows the pair's JPEG");
    h.key("r");
    assert_eq!(h.viewer().side, Side::Raw);
}

mod auto;
mod organization;
