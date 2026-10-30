use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crema_core::{AssetMeta, Flag, Rating, group_into_assets};
use crema_io::xmp;
use crema_library::{Config, JobPanicked, Root, Scanned};
use iced::keyboard::key::Named;

use super::*;
use crate::disk;
use crate::shell::{ThumbJob, thumb_message};
use crate::keymap::{KeySpec, Mods};
use crate::testing::TempDir;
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
    trash: Vec<Vec<(AssetId, Asset)>>,
    saved: Vec<Config>,
    scrolls: Vec<f32>,
}

impl Harness {
    fn fixtures() -> Harness {
        let dir = TempDir::new("app");
        dir.copy_all();
        Harness::open(dir)
    }

    fn open(dir: TempDir) -> Harness {
        let (app, effects) = App::new(Config::default(), vec![dir.path().to_path_buf()], WINDOW);
        let mut harness = Harness {
            app,
            dir,
            writes: Vec::new(),
            thumbs: Vec::new(),
            trash: Vec::new(),
            saved: Vec::new(),
            scrolls: Vec::new(),
        };
        harness.perform(effects);
        harness
    }

    fn send(&mut self, message: Message) {
        let effects = self.app.update(message);
        self.perform(effects);
    }

    fn key(&mut self, key: &str) {
        let (mods, key) = match key.split_once('+') {
            Some(("shift", key)) => (Mods::SHIFT, key),
            Some(("cmd", key)) => (Mods::COMMAND, key),
            _ => (Mods::NONE, key),
        };
        self.send(Message::Key(KeySpec::parse(key).expect("known key"), mods));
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
                Effect::Scan { generation, root } => {
                    let mut messages = Vec::new();
                    crema_library::scan(&[root], |batch| {
                        let (arrivals, warnings) = disk::arrivals(batch);
                        messages.push(Message::Scanned {
                            generation,
                            arrivals,
                            warnings,
                        });
                    });
                    messages.push(Message::ScanFinished { generation });
                    for message in messages {
                        self.send(message);
                    }
                }
                Effect::Recheck {
                    generation,
                    entries,
                } => self.send(Message::Reread {
                    generation,
                    rereads: disk::recheck(entries),
                }),
                Effect::Write { .. } => self.writes.push(effect),
                Effect::Thumbs { .. } => self.thumbs.push(effect),
                Effect::Trash(assets) => self.trash.push(assets),
                Effect::SaveConfig(config) => self.saved.push(config),
                Effect::ScrollTo(y) => self.scrolls.push(y),
                Effect::CancelThumbs => {}
            }
        }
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
                seq,
            } = effect
            {
                writer.submit(id, asset, *change, seq);
            }
        }
        writer.finish();
        for written in rx {
            self.send(Message::Written(written));
        }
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

    fn meta(&self, name: &str) -> &AssetMeta {
        self.app.library.meta(self.id(name)).unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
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
    assert_eq!(app.folder, None);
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
fn file_name_search_matches_the_start_of_either_file() {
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
fn enter_opens_the_viewer_and_arrows_walk_it() {
    let mut h = Harness::fixtures();
    h.key("Enter");
    assert_eq!(h.app.route, Route::Grid, "nothing focused, nothing to open");
    h.click(2, Mods::NONE);
    h.key("Enter");
    assert_eq!(h.app.route, Route::Viewer(h.id("IMG_4002.JPG")));
    assert_eq!(h.app.scope(), Scope::Viewer);
    h.key("Right");
    assert_eq!(h.app.route, Route::Viewer(h.id("IMG_4095.DNG")));
    h.key("Down");
    assert_eq!(
        h.app.route,
        Route::Viewer(h.id("IMG_4095.DNG")),
        "no rows in the viewer"
    );
    h.key("5");
    assert_eq!(
        h.meta("IMG_4095.DNG").rating,
        Rating::MAX,
        "culling works in the viewer"
    );
    h.key("Escape");
    assert_eq!(h.app.route, Route::Grid);
    assert_eq!(h.focused().as_deref(), Some("IMG_4095.DNG"));

    h.send(Message::CellOpened(h.id("P8020007.ORF")));
    assert_eq!(h.app.route, Route::Viewer(h.id("P8020007.ORF")));
    let Some(Effect::Thumbs { visible, .. }) = h.thumbs.last() else {
        panic!("the viewer asks for its thumbnail");
    };
    assert_eq!(*visible, 5..6);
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
        batch.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        [single, pair]
    );
    let (_, pair_asset) = &batch[1];
    let mut paths = disk::trash_paths(pair_asset);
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
        (pair, Err("permission denied".into())),
    ]));
    assert_eq!(h.names().len(), 6);
    assert!(!h.names().contains(&"P8020007.ORF".to_string()));
    assert_eq!(h.app.notice.as_deref(), Some("permission denied"));
    assert_eq!(h.focused().as_deref(), Some("P8050110.ORF"));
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

#[test]
fn stale_scan_batches_and_thumbnails_are_ignored() {
    let mut h = Harness::fixtures();
    let id = h.id("IMG_4002.JPG");
    let current = h.app.scan_generation;
    let image = ThumbImage {
        handle: Handle::from_rgba(1, 1, vec![0, 0, 0, 255]),
        width: 1,
        height: 1,
    };
    h.send(Message::Thumb {
        generation: current - 1,
        id,
        result: Ok(image.clone()),
    });
    assert!(
        !matches!(h.app.thumbs.get(&id), Some(Thumb::Ready(_))),
        "old generation"
    );

    let stranger = group_into_assets([PathBuf::from("/elsewhere/X.jpg")])[0].id();
    h.send(Message::Thumb {
        generation: current,
        id: stranger,
        result: Ok(image.clone()),
    });
    assert!(!h.app.thumbs.contains_key(&stranger), "not in the library");

    h.send(Message::Thumb {
        generation: current,
        id,
        result: Ok(image),
    });
    assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Ready(_))));

    h.send(Message::Thumb {
        generation: current,
        id: h.id("IMG_3324.HEIC"),
        result: Err("Heic thumbnails are not supported yet".into()),
    });
    assert!(matches!(
        h.app.thumbs.get(&h.id("IMG_3324.HEIC")),
        Some(Thumb::Failed(reason)) if reason.contains("Heic")
    ));

    let warnings = h.app.scan_warnings;
    h.send(Message::Scanned {
        generation: current - 1,
        arrivals: Vec::new(),
        warnings: vec!["old".into()],
    });
    assert_eq!(h.app.scan_warnings, warnings);
}

#[test]
fn a_panicked_thumbnail_job_fails_only_the_request_it_was() {
    let mut h = Harness::fixtures();
    let id = h.id("IMG_4002.JPG");
    let asset = h.app.library.asset(id).unwrap().clone();
    let panicked = |generation| {
        thumb_message(
            id,
            Err(JobPanicked {
                job: ThumbJob {
                    generation,
                    asset: asset.clone(),
                    edits: EditParams::default(),
                },
                message: "boom".into(),
            }),
        )
    };
    h.send(panicked(h.app.scan_generation - 1));
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Pending)),
        "a job from the last folder does not touch this one"
    );
    h.send(panicked(h.app.scan_generation));
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Failed(r)) if r == "the job panicked: boom")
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
    assert_eq!(h.app.folder, Some(1));
    assert_eq!(h.app.folder_input, "");
    h.send(Message::SelectFolder(0));
    assert_eq!(h.names().len(), 7);
    h.send(Message::RemoveFolder(0));
    assert_eq!(h.app.folder, Some(0));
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

/// A large folder built from real `Asset`s with default metadata; no files are needed
/// because nothing here reads them.
fn big_library(count: usize) -> App {
    let paths = (0..count).map(|i| PathBuf::from(format!("/big/IMG_{i:05}.jpg")));
    let arrivals = group_into_assets(paths)
        .into_iter()
        .map(|asset| Arrival {
            scanned: Scanned {
                asset,
                meta: AssetMeta {
                    rating: Rating::UNRATED,
                    flag: Flag::None,
                    edits: EditParams::default(),
                    captured: None,
                    modified: SystemTime::UNIX_EPOCH,
                    camera: None,
                    exposure: None,
                },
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
    app.update(Message::ScanFinished { generation });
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

#[test]
fn far_away_thumbnails_are_evicted() {
    let mut app = big_library(3456);
    let viewport = app.grid_size;
    let generation = app.scan_generation;
    let first = app.library.shown()[0];
    app.update(Message::Thumb {
        generation,
        id: first,
        result: Ok(ThumbImage {
            handle: Handle::from_rgba(1, 1, vec![0; 4]),
            width: 1,
            height: 1,
        }),
    });
    assert!(matches!(app.thumbs.get(&first), Some(Thumb::Ready(_))));
    let far = app.layout().row_top(400);
    app.update(Message::Scrolled {
        offset_y: far,
        viewport,
    });
    assert!(!app.thumbs.contains_key(&first), "400 rows away");
    assert!(
        app.thumbs.len() <= 3 * 15 * 5,
        "only visible ± a screen is pending: {}",
        app.thumbs.len()
    );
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

fn strip_crema_and_rating(doc: &str) -> String {
    let mut out = doc.to_string();
    for prop in ["xmlns:crema", "crema:Version", "crema:Flag", "xmp:Rating"] {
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
        ("IMG_4002.xmp", &embedded),
    ] {
        let after = fs::read_to_string(h.path(sidecar)).unwrap();
        assert_ne!(&after, before, "{sidecar} changed");
        assert_eq!(
            strip_crema_and_rating(&after),
            strip_crema_and_rating(before),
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
    let jpeg = xmp::parse(&fs::read_to_string(h.path("IMG_4002.xmp")).unwrap()).unwrap();
    assert_eq!(jpeg.flag, Flag::Rejected);
}
