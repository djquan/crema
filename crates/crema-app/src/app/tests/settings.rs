//! What the config brings back at launch and what closing the window saves.

use crema_core::{Direction, SortKey};
use crema_library::WindowPlacement;

use super::*;
use crate::testing::TempDir;
use crate::viewer::Side;

fn two_roots() -> (TempDir, TempDir, Config) {
    let a = TempDir::new("settings-a");
    a.copy("IMG_4002.JPG");
    let b = TempDir::new("settings-b");
    b.copy("P8020007.ORF");
    b.copy("IMG_4095.DNG");
    let config = Config {
        roots: [&a, &b]
            .iter()
            .map(|d| Root {
                path: d.path().to_path_buf(),
                subfolders: true,
            })
            .collect(),
        ..Config::default()
    };
    (a, b, config)
}

fn scanned_root(effects: &[Effect]) -> Option<PathBuf> {
    effects.iter().find_map(|e| match e {
        Effect::Scan { roots, .. } => roots.first().map(|root| root.path.clone()),
        _ => None,
    })
}

#[test]
fn the_folder_shown_last_opens_at_launch() {
    let (a, b, config) = two_roots();
    let (_, effects) = App::new(config.clone(), Vec::new(), WINDOW);
    assert_eq!(
        scanned_root(&effects).as_deref(),
        Some(a.path()),
        "first root by default"
    );

    let mut h = Harness::open(TempDir::new("settings-unused"));
    let (app, effects) = App::new(config, Vec::new(), WINDOW);
    h.app = app;
    h.saved.clear();
    h.perform(effects);
    h.send(Message::SelectFolder(1));
    let saved = h.saved.last().expect("switching folders saves").clone();
    assert_eq!(saved.last_folder.as_deref(), Some(b.path()));

    let (app, effects) = App::new(saved, Vec::new(), WINDOW);
    assert_eq!(scanned_root(&effects).as_deref(), Some(b.path()));
    assert_eq!(app.folder_index(), Some(1));
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::SaveConfig(_))),
        "reopening saves nothing"
    );
}

#[test]
fn a_last_folder_that_is_no_longer_a_root_falls_back_to_the_first() {
    let (a, _b, mut config) = two_roots();
    config.last_folder = Some(PathBuf::from("/gone"));
    let (_, effects) = App::new(config, Vec::new(), WINDOW);
    assert_eq!(scanned_root(&effects).as_deref(), Some(a.path()));
}

#[test]
fn a_command_line_folder_becomes_the_last_folder() {
    let (_a, b, config) = two_roots();
    let (app, effects) = App::new(config, vec![b.path().to_path_buf()], WINDOW);
    assert_eq!(app.folder_index(), Some(1));
    let saved = effects.iter().find_map(|e| match e {
        Effect::SaveConfig(c) => Some((**c).clone()),
        _ => None,
    });
    assert_eq!(saved.unwrap().last_folder.as_deref(), Some(b.path()));
}

#[test]
fn an_explicit_startup_folder_survives_an_unchanged_window_close_and_restart() {
    for already_configured in [true, false] {
        let dir = TempDir::new("startup-source");
        let folder = dir.path().join("photos");
        fs::create_dir(&folder).unwrap();
        let mut config = Config::default();
        let album = config
            .organization
            .create(
                "Previous album".into(),
                AlbumKind::Manual {
                    members: BTreeSet::new(),
                },
            )
            .unwrap();
        config.organization.last_source = Some(ActiveSource::Album(album));
        if already_configured {
            config.roots.push(Root {
                path: folder.clone(),
                subfolders: true,
            });
            config.last_folder = Some(folder.clone());
        }
        config.window = Some(WindowPlacement {
            width: WINDOW.width,
            height: WINDOW.height,
            x: None,
            y: None,
        });
        let path = dir.path().join("settings/config.toml");
        config.save(&path).unwrap();
        let (mut app, effects) = App::new(config, vec![folder.clone()], WINDOW);
        assert_eq!(app.source, Some(ActiveSource::Folder(folder.clone())));
        assert_eq!(app.config.organization.last_source, app.source);
        let mut snapshots = Vec::new();
        for effect in effects {
            if let Effect::SaveConfig(snapshot) = effect {
                snapshot.save(&path).unwrap();
                snapshots.push(snapshot);
            }
        }
        assert_eq!(snapshots.len(), 1, "the startup source is saved once");
        assert_eq!(*snapshots[0], app.config, "the final config is saved");
        let closing = app.update(Message::Closing);
        assert!(
            !closing.iter().any(|e| matches!(e, Effect::SaveConfig(_))),
            "unchanged geometry cannot supply a missing startup save"
        );
        let loaded = Config::load(&path);
        assert_eq!(loaded.notice, None);
        let (reopened, _) = App::new(loaded.config, Vec::new(), WINDOW);
        assert_eq!(
            reopened.source,
            Some(ActiveSource::Folder(folder)),
            "the explicit folder survives restart, already_configured={already_configured}"
        );
    }
}

#[test]
fn reopening_the_same_startup_folder_does_not_save_config() {
    let dir = TempDir::new("unchanged-startup-source");
    let folder = dir.path().to_path_buf();
    let mut config = Config {
        roots: vec![Root {
            path: folder.clone(),
            subfolders: true,
        }],
        last_folder: Some(folder.clone()),
        ..Config::default()
    };
    config.organization.last_source = Some(ActiveSource::Folder(folder.clone()));
    for open in [Vec::new(), vec![folder.clone()]] {
        let (app, effects) = App::new(config.clone(), open, WINDOW);
        assert_eq!(app.config, config);
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::SaveConfig(_))),
            "an unchanged startup source is not saved again"
        );
    }
}

#[test]
fn an_explicit_startup_folder_preserves_newer_album_settings() {
    let dir = TempDir::new("protected-startup-source");
    let path = dir.path().join("settings/config.toml");
    Config::default().save(&path).unwrap();
    fs::write(
        &path,
        fs::read_to_string(&path).unwrap().replace(
            "version = 1",
            "version = 2\nfuture_album_field = 'preserve me'",
        ),
    )
    .unwrap();
    let loaded = Config::load(&path);
    assert_eq!(loaded.notice, None);
    let organization = loaded.config.organization.clone();
    assert!(organization.protected());
    let folder = dir.path().join("photos");
    fs::create_dir(&folder).unwrap();
    let (app, effects) = App::new(loaded.config, vec![folder.clone()], WINDOW);
    assert_eq!(app.source, Some(ActiveSource::Folder(folder.clone())));
    assert_eq!(app.config.organization, organization);
    let snapshots: Vec<_> = effects
        .into_iter()
        .filter_map(|effect| match effect {
            Effect::SaveConfig(snapshot) => Some(snapshot),
            _ => None,
        })
        .collect();
    assert_eq!(snapshots.len(), 1);
    snapshots[0].save(&path).unwrap();
    let reloaded = Config::load(&path);
    assert_eq!(reloaded.notice, None);
    assert_eq!(reloaded.config.organization, organization);
    assert_eq!(reloaded.config.last_folder, Some(folder));
}

#[test]
fn removing_the_shown_folder_records_the_next_one() {
    let (a, b, mut config) = two_roots();
    config.last_folder = Some(b.path().to_path_buf());
    let mut h = Harness::open(TempDir::new("settings-unused"));
    let (app, effects) = App::new(config, Vec::new(), WINDOW);
    h.app = app;
    h.perform(effects);
    h.send(Message::RemoveFolder(1));
    assert_eq!(
        h.saved.last().unwrap().last_folder.as_deref(),
        Some(a.path())
    );
    h.send(Message::RemoveFolder(0));
    assert_eq!(h.saved.last().unwrap().last_folder, None);
}

#[test]
fn the_last_query_filters_and_sorts_at_launch() {
    let (_a, _b, mut config) = two_roots();
    config.last_folder = Some(config.roots[1].path.clone());
    config.last_query.sort = SortKey::Name;
    config.last_query.dir = Direction::Descending;
    config.last_query.name_contains = "P8".into();
    let mut h = Harness::open(TempDir::new("settings-unused"));
    let (app, effects) = App::new(config.clone(), Vec::new(), WINDOW);
    h.app = app;
    h.perform(effects);
    assert_eq!(h.names(), ["P8020007.ORF"]);
    h.send(Message::Search(String::new()));
    assert_eq!(
        h.names(),
        ["P8020007.ORF", "IMG_4095.DNG"],
        "descending by name"
    );
}

#[test]
fn closing_saves_the_window_size_and_position_once() {
    let mut h = Harness::fixtures();
    h.send(Message::WindowResized(Size::new(1400.0, 900.0)));
    h.send(Message::WindowMoved(Point::new(80.0, 60.0)));
    h.saved.clear();
    h.send(Message::Closing);
    assert_eq!(
        h.saved.last().and_then(|c| c.window),
        Some(WindowPlacement {
            width: 1400.0,
            height: 900.0,
            x: Some(80.0),
            y: Some(60.0),
        })
    );
    h.send(Message::Closing);
    assert_eq!(h.saved.len(), 1, "an unchanged window is not saved again");
}

#[test]
fn a_window_with_no_position_saves_its_size() {
    let mut h = Harness::fixtures();
    h.send(Message::Closing);
    let window = h.saved.last().and_then(|c| c.window).unwrap();
    assert_eq!((window.width, window.height), (WINDOW.width, WINDOW.height));
    assert_eq!((window.x, window.y), (None, None));
}

#[test]
fn the_title_names_the_file_on_screen() {
    let mut h = Harness::fixtures();
    assert_eq!(
        h.app.title(),
        h.dir.path().file_name().unwrap().to_string_lossy()
    );
    h.send(Message::CellOpened(h.id("P8050110.ORF")));
    assert_eq!(h.app.title(), "P8050110.ORF");
    h.send(Message::ToggleSide);
    assert_eq!(h.viewer().side, Side::Jpeg);
    assert_eq!(h.app.title(), "P8050110.JPG");
    h.send(Message::ToggleSide);
    assert_eq!(h.app.title(), "P8050110.ORF");
}

#[test]
fn an_app_with_no_folders_says_how_to_add_one() {
    let (app, _) = App::new(Config::default(), Vec::new(), WINDOW);
    assert_eq!(app.empty_grid(), Some(EmptyGrid::FirstRun));
}

#[test]
fn a_folder_with_no_pictures_says_so_once_the_scan_is_done() {
    let dir = TempDir::new("empty-folder");
    let (mut app, _) = App::new(Config::default(), vec![dir.path().to_path_buf()], WINDOW);
    assert_eq!(app.empty_grid(), None, "still scanning");
    let generation = app.scan.generation;
    app.update(Message::ScanFinished {
        generation,
        at: SystemTime::now(),
    });
    assert_eq!(app.empty_grid(), Some(EmptyGrid::EmptyFolder));
}

#[test]
fn a_filter_that_matches_nothing_says_so_and_clearing_it_brings_the_pictures_back() {
    let mut h = Harness::fixtures();
    assert_eq!(h.app.empty_grid(), None);
    h.send(Message::Search("nothing-here".into()));
    assert_eq!(h.app.empty_grid(), Some(EmptyGrid::Filtered));
    h.send(Message::ClearFilter);
    assert_eq!(
        h.app.empty_grid(),
        None,
        "Clear Filter clears the search too"
    );
    assert_eq!(h.app.config.last_query.name_contains, "");
    assert!(!h.app.library.shown().is_empty());
    h.send(Message::FilterRating(RuleRating::AtLeast(Rating::MAX)));
    assert_eq!(h.app.empty_grid(), Some(EmptyGrid::Filtered));
}

#[test]
fn a_typed_path_that_is_no_folder_is_refused_and_stays_in_the_field() {
    let mut h = Harness::fixtures();
    let roots = h.app.config.roots.clone();
    let open = h.app.folder_index();
    h.saved.clear();
    for path in [
        "/no/such/folder".to_owned(),
        h.path("IMG_4002.JPG").display().to_string(),
    ] {
        h.send(Message::FolderInput(path.clone()));
        h.send(Message::AddFolder);
        assert_eq!(h.app.config.roots, roots, "no dead root in the sidebar");
        assert_eq!(h.app.folder_index(), open);
        assert!(h.saved.is_empty(), "nothing is saved");
        assert_eq!(h.app.folder_input, path, "there to correct");
        assert!(
            h.app
                .notice_words()
                .is_some_and(|words| words.contains(&path)),
            "the failure names the folder path"
        );
    }
}
