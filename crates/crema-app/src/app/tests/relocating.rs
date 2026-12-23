use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::*;
use crate::relocator;
use crema_library::{ActiveSource, AlbumId, AlbumKind, KeyBook};

/// The file that records what album photos hold, in a folder of its own, as it is between
/// two runs of Crema.
struct Keys {
    dir: TempDir,
    book: Option<KeyBook>,
}

impl Keys {
    fn new() -> Keys {
        Keys {
            dir: TempDir::new("relocating-keys"),
            book: None,
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("album-keys.log")
    }

    /// Crema starts again: the file is opened afresh by the next look.
    fn restart(&mut self) {
        self.book = None;
    }
}

impl Harness {
    /// Carries out the looks the app asked for, with the real search and the real files,
    /// until it asks for no more.
    fn relocate(&mut self, keys: &mut Keys) {
        let cancel = Arc::new(AtomicBool::new(false));
        for _ in 0..6 {
            let orders = std::mem::take(&mut self.relocations);
            if orders.is_empty() {
                return;
            }
            for order in orders {
                let relocator::Order::Look { turn, request } = order;
                let mut heard = Vec::new();
                relocator::pass_once(
                    &keys.file(),
                    &mut keys.book,
                    turn,
                    &request,
                    &cancel,
                    &mut |h| heard.push(h),
                );
                for word in heard {
                    self.send(Message::Relocated(word));
                }
            }
        }
        panic!("the app keeps asking for looks");
    }

    /// Crema is closed and started again on the settings it saved.
    fn restart_on(&mut self, settings: &TempDir) {
        let file = settings.path().join("config.toml");
        self.app.config.save(&file).unwrap();
        let loaded = Config::load(&file);
        assert_eq!(loaded.notice, None);
        let (app, effects) = App::new(loaded.config, Vec::new(), WINDOW);
        self.app = app;
        self.perform(effects);
    }
}

const FOLDERS: [(&str, &[&str]); 2] = [
    ("trip", &["IMG_1.jpg", "IMG_2.jpg", "IMG_3.jpg"]),
    ("home", &["a.jpg", "b.jpg"]),
];

/// Five small pictures, each of its own colour, in two folders.
fn world() -> Harness {
    let dir = TempDir::new("relocating");
    let mut n = 0_u8;
    for (folder, names) in FOLDERS {
        fs::create_dir_all(dir.path().join(folder)).unwrap();
        for name in names {
            n += 1;
            image::RgbImage::from_pixel(8, 8, image::Rgb([n * 40, 255 - n * 30, n * 7]))
                .save(dir.path().join(folder).join(name))
                .unwrap();
        }
    }
    Harness::open(dir)
}

fn album_of_everything(h: &mut Harness, name: &str) -> AlbumId {
    h.key("cmd+a");
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: true,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name(name.into())));
    h.send(Message::Action(Action::Confirm));
    h.app.config.organization.albums.last().unwrap().id
}

fn members(h: &Harness, id: AlbumId) -> BTreeSet<PathBuf> {
    match &h.app.config.organization.album(id).unwrap().kind {
        AlbumKind::Manual { members } => members.clone(),
        _ => panic!("expected a manual album"),
    }
}

/// What the photos of an album are, by content: where they are does not matter.
fn contents(paths: &BTreeSet<PathBuf>) -> Vec<Vec<u8>> {
    let mut all: Vec<_> = paths
        .iter()
        .map(|p| fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
        .collect();
    all.sort();
    all
}

fn rename(h: &Harness, from: &str, to: &str) {
    let dir = h.dir.path();
    if let Some(parent) = dir.join(to).parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::rename(dir.join(from), dir.join(to)).unwrap();
}

/// A folder is renamed and a photo of another folder is moved into a new one.
fn move_things(h: &Harness) {
    rename(h, "trip", "trip-2024");
    rename(h, "home/a.jpg", "archive/2023/a.jpg");
}

fn start_with_albums(h: &mut Harness, keys: &mut Keys) -> AlbumId {
    let id = album_of_everything(h, "Everything");
    assert_eq!(members(h, id).len(), 5);
    h.relocate(keys);
    assert!(h.app.relocation.settled());
    id
}

#[test]
fn albums_hold_the_same_photos_after_a_folder_is_renamed_and_photos_are_moved_with_crema_closed() {
    let (mut keys, settings) = (Keys::new(), TempDir::new("relocating-settings"));
    let mut h = world();
    let id = start_with_albums(&mut h, &mut keys);
    let before = contents(&members(&h, id));
    h.app
        .config
        .save(&settings.path().join("config.toml"))
        .unwrap();
    move_things(&h);
    keys.restart();
    h.restart_on(&settings);
    h.relocate(&mut keys);
    let after = members(&h, id);
    assert_eq!(contents(&after), before, "the same five photos");
    assert!(after.iter().all(|p| p.is_file()));
    assert_eq!(h.app.source, Some(ActiveSource::Album(id)));
    assert_eq!(h.app.library.shown().len(), 5, "the album opens whole");
    assert!(h.app.scan_warnings.is_empty());
    assert_eq!(
        h.app.notice_words(),
        Some("4 moved photos found again in 1 album.")
    );
    assert_eq!(
        h.saved.last().unwrap().organization.album(id),
        h.app.config.organization.album(id),
        "the repair is handed to the settings writer as any change is"
    );
}

fn open_case(trigger: impl FnOnce(&mut Harness, AlbumId)) {
    let mut keys = Keys::new();
    let mut h = world();
    let id = start_with_albums(&mut h, &mut keys);
    let before = contents(&members(&h, id));
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    move_things(&h);
    trigger(&mut h, id);
    h.relocate(&mut keys);
    assert_eq!(contents(&members(&h, id)), before);
    assert!(members(&h, id).iter().all(|p| p.is_file()));
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    assert_eq!(h.app.library.shown().len(), 5);
}

#[test]
fn albums_hold_the_same_photos_after_a_move_noticed_at_refresh() {
    open_case(|h, _| h.send(Message::Refresh));
}

#[test]
fn albums_hold_the_same_photos_after_a_move_noticed_at_window_focus() {
    open_case(|h, _| h.send(Message::WindowFocused));
}

#[test]
fn albums_hold_the_same_photos_after_a_move_noticed_when_the_album_is_opened() {
    open_case(|h, id| h.send(Message::SelectSource(ActiveSource::Album(id))));
}

#[test]
fn nothing_is_looked_for_while_no_manual_album_has_a_member() {
    let mut h = world();
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: false,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name("Empty".into())));
    h.send(Message::Action(Action::Confirm));
    h.send(Message::Refresh);
    h.send(Message::WindowFocused);
    assert!(h.relocations.is_empty());
}

#[test]
fn photos_joining_an_album_are_recorded_by_the_look_that_follows_and_nothing_waits_for_it() {
    let mut keys = Keys::new();
    let mut h = world();
    h.click(0, Mods::NONE);
    let selected = h
        .app
        .library
        .asset(h.app.library.shown()[0])
        .unwrap()
        .primary()
        .path()
        .to_path_buf();
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: false,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name("One".into())));
    h.send(Message::Action(Action::Confirm));
    let id = h.app.config.organization.albums.last().unwrap().id;
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.click(0, Mods::NONE);
    assert!(h.relocations.is_empty());
    let effects = h.app.update(Message::AddToAlbum(id));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Relocate(relocator::Order::Look { .. }))),
        "the recording is a background order"
    );
    h.perform(effects);
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), BTreeSet::from([selected.clone()]));
    let moved = selected.with_file_name("moved right after.jpg");
    fs::rename(&selected, &moved).unwrap();
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), BTreeSet::from([moved]));
}

#[test]
fn a_repair_reaches_every_album_that_holds_the_old_path_and_no_other() {
    let mut keys = Keys::new();
    let mut h = world();
    let first = album_of_everything(&mut h, "First");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.click(0, Mods::NONE);
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: true,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name("Second".into())));
    h.send(Message::Action(Action::Confirm));
    let second = h.app.config.organization.albums.last().unwrap().id;
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.send(Message::NewAlbum {
        smart: true,
        from_selection: false,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name("Smart".into())));
    h.send(Message::Action(Action::Confirm));
    h.relocate(&mut keys);
    assert_eq!(members(&h, second).len(), 1);
    rename(&h, "trip", "trip-2024");
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    for id in [first, second] {
        assert!(members(&h, id).iter().all(|p| p.is_file()), "{id:?}");
    }
    assert_eq!(members(&h, first).len(), 5);
    let shared = members(&h, second)
        .iter()
        .any(|p| p.starts_with(h.dir.path().join("trip-2024")));
    let want = if shared {
        "3 moved photos found again in 2 albums."
    } else {
        "3 moved photos found again in 1 album."
    };
    assert!(
        h.app.notice_words().unwrap().starts_with(want),
        "{:?}",
        h.app.notice_words()
    );
}

#[test]
fn a_copy_beside_the_original_causes_no_repair() {
    let mut keys = Keys::new();
    let mut h = world();
    let id = start_with_albums(&mut h, &mut keys);
    let before = members(&h, id);
    fs::copy(
        h.dir.path().join("trip/IMG_1.jpg"),
        h.dir.path().join("trip/IMG_1 copy.jpg"),
    )
    .unwrap();
    fs::copy(
        h.dir.path().join("home/a.jpg"),
        h.dir.path().join("a copy elsewhere.jpg"),
    )
    .unwrap();
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before);
    assert_eq!(h.app.relocation.undo, None);
    assert!(
        !h.app
            .notice_words()
            .unwrap_or_default()
            .contains("new place"),
        "{:?}",
        h.app.notice_words()
    );
}

#[test]
fn two_copies_with_the_original_gone_cause_no_repair_and_say_so() {
    let mut keys = Keys::new();
    let mut h = world();
    let id = start_with_albums(&mut h, &mut keys);
    let before = members(&h, id);
    let original = h.dir.path().join("trip/IMG_1.jpg");
    fs::copy(&original, h.dir.path().join("home/IMG_1 a.jpg")).unwrap();
    fs::rename(&original, h.dir.path().join("IMG_1 b.jpg")).unwrap();
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before, "nothing was changed");
    assert_eq!(
        h.app.notice_words(),
        Some("1 photo in your albums have more than one possible match, so Crema changed nothing.")
    );
    let note = h
        .app
        .scan_warnings
        .iter()
        .find(|w| w.path == original)
        .unwrap();
    assert!(
        note.text.contains("2 files have its content"),
        "{}",
        note.text
    );
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before);
    assert_eq!(h.app.library.shown().len(), 4, "the other four, as before");
}

#[test]
fn an_unmounted_root_changes_nothing_in_any_album_also_when_it_comes_back() {
    let mut keys = Keys::new();
    let mut h = world();
    let backup = TempDir::new("relocating-backup");
    for folder in ["trip", "home"] {
        let target = backup.path().join(folder);
        fs::create_dir_all(&target).unwrap();
        for entry in fs::read_dir(h.dir.path().join(folder)).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
        }
    }
    h.app.config.roots.push(Root {
        path: backup.path().to_path_buf(),
        subfolders: true,
    });
    let id = start_with_albums(&mut h, &mut keys);
    let before = members(&h, id);
    let away = TempDir::new("relocating-away");
    let drive = away.path().join("drive");
    fs::rename(h.dir.path(), &drive).unwrap();
    for trigger in [Message::Refresh, Message::WindowFocused] {
        h.send(trigger);
        h.relocate(&mut keys);
        assert_eq!(
            members(&h, id),
            before,
            "copies in another folder are not the photos"
        );
        assert_eq!(h.app.relocation.undo, None);
    }
    fs::rename(&drive, h.dir.path()).unwrap();
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before);
    assert_eq!(h.app.relocation.undo, None);
    assert!(h.app.scan_warnings.is_empty(), "everything is where it was");
    assert_eq!(h.app.library.shown().len(), 5);
}

#[test]
fn a_repair_is_undone_by_the_one_album_undo_and_is_not_made_again_after_a_restart_either() {
    let (mut keys, settings) = (Keys::new(), TempDir::new("relocating-settings"));
    let mut h = world();
    let id = start_with_albums(&mut h, &mut keys);
    let before = members(&h, id);
    rename(&h, "trip", "trip-2024");
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    let repaired = members(&h, id);
    assert_ne!(repaired, before);
    assert!(matches!(h.app.album_undo(), Some(AlbumUndo::Repaired(_))));
    h.send(Message::UndoAlbumChange);
    assert_eq!(
        members(&h, id),
        before,
        "the albums have their old paths again"
    );
    assert!(h.app.album_undo().is_none());
    for trigger in [Message::Refresh, Message::WindowFocused] {
        h.send(trigger);
        h.relocate(&mut keys);
        assert_eq!(members(&h, id), before, "it is not repaired again");
    }
    let gone = h.dir.path().join("trip/IMG_1.jpg");
    let note = h.app.scan_warnings.iter().find(|w| w.path == gone);
    assert!(
        note.is_some_and(|n| n.text.contains("undid its repair")),
        "{note:?}"
    );
    keys.restart();
    h.restart_on(&settings);
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before, "a new start keeps to it");

    rename(&h, "trip-2024", "trip");
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    rename(&h, "trip", "trip-2024");
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    assert_eq!(
        members(&h, id),
        repaired,
        "the photos were back, so a new move is followed"
    );
}

#[test]
fn a_photo_moved_to_the_trash_does_not_give_its_place_in_an_album_to_a_copy() {
    let mut keys = Keys::new();
    let mut h = world();
    let id = start_with_albums(&mut h, &mut keys);
    let before = members(&h, id);
    let photo = h.dir.path().join("home/b.jpg");
    fs::copy(&photo, h.dir.path().join("trip/copy of b.jpg")).unwrap();
    let shown = h.app.library.shown();
    let asset = |&id: &AssetId| h.app.library.asset(id).unwrap().primary().path() == photo;
    let gone = shown.iter().copied().find(asset).unwrap();
    fs::remove_file(&photo).unwrap();
    h.send(Message::Trashed(vec![(gone, Ok(()))]));
    for trigger in [Message::Refresh, Message::WindowFocused] {
        h.relocate(&mut keys);
        assert_eq!(members(&h, id), before);
        h.send(trigger);
    }
}

#[test]
fn the_album_undo_takes_back_the_newest_change_first_a_repair_or_a_removal() {
    let mut keys = Keys::new();
    let mut h = world();
    let id = start_with_albums(&mut h, &mut keys);
    let before = members(&h, id);
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    let at = h
        .app
        .library
        .shown()
        .iter()
        .position(|&a| {
            h.app
                .library
                .asset(a)
                .unwrap()
                .primary()
                .path()
                .ends_with("home/b.jpg")
        })
        .unwrap();
    h.click(at, Mods::NONE);
    h.send(Message::RemoveFromAlbum);
    assert_eq!(members(&h, id).len(), 4);
    rename(&h, "trip", "trip-2024");
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    assert!(matches!(h.app.album_undo(), Some(AlbumUndo::Repaired(_))));
    h.send(Message::UndoAlbumChange);
    assert!(matches!(h.app.album_undo(), Some(AlbumUndo::Removed(_))));
    assert_eq!(members(&h, id).len(), 4);
    h.send(Message::UndoAlbumChange);
    assert_eq!(members(&h, id), before);
    assert!(h.app.album_undo().is_none());
}

#[test]
fn a_member_taken_out_of_an_album_before_the_repair_arrives_is_not_put_back_by_it() {
    let mut keys = Keys::new();
    let mut h = world();
    let id = start_with_albums(&mut h, &mut keys);
    rename(&h, "trip", "trip-2024");
    h.send(Message::Refresh);
    let asked = std::mem::take(&mut h.relocations);
    let taken = h.dir.path().join("trip/IMG_2.jpg");
    let AlbumKind::Manual { members: held } = &mut h.app.config.organization.albums[0].kind else {
        panic!()
    };
    assert!(
        held.remove(&taken),
        "the person removed it while the look ran"
    );
    h.relocations = asked;
    h.relocate(&mut keys);
    let after = members(&h, id);
    assert!(after.contains(&h.dir.path().join("trip-2024/IMG_1.jpg")));
    assert!(!after.contains(&h.dir.path().join("trip-2024/IMG_2.jpg")));
    assert_eq!(after.len(), 4);
}

#[test]
fn a_member_recorded_nowhere_is_not_repaired_and_its_warning_names_a_file_of_its_name() {
    let mut keys = Keys::new();
    let mut h = world();
    let id = album_of_everything(&mut h, "Unrecorded");
    let before = members(&h, id);
    let orders = std::mem::take(&mut h.relocations);
    drop(orders);
    rename(&h, "trip/IMG_2.jpg", "elsewhere/IMG_2.jpg");
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before);
    let gone = h.dir.path().join("trip/IMG_2.jpg");
    let note = h.app.scan_warnings.iter().find(|w| w.path == gone).unwrap();
    assert!(note.text.contains("had not recorded"), "{}", note.text);
    assert!(note.text.contains("elsewhere/IMG_2.jpg"), "{}", note.text);
    assert!(
        note.text.contains("Add it to the album again"),
        "{}",
        note.text
    );
}

#[test]
fn a_photo_edited_in_place_stays_in_its_album_and_is_followed_by_what_it_holds_now() {
    let mut keys = Keys::new();
    let mut h = world();
    let id = start_with_albums(&mut h, &mut keys);
    let edited = h.dir.path().join("trip/IMG_1.jpg");
    image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3]))
        .save(&edited)
        .unwrap();
    let later = SystemTime::now() + Duration::from_secs(120);
    fs::File::options()
        .write(true)
        .open(&edited)
        .unwrap()
        .set_modified(later)
        .unwrap();
    let before = members(&h, id);
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before, "the same path is the same photo");
    assert!(h.app.relocation.undo.is_none());
    rename(&h, "trip", "trip-2024");
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    assert!(members(&h, id).contains(&h.dir.path().join("trip-2024/IMG_1.jpg")));
    assert_eq!(members(&h, id).len(), 5);
}

#[test]
fn a_damaged_truncated_or_newer_key_file_does_not_stop_the_start_and_is_not_destroyed() {
    type Spoil = Box<dyn Fn(&mut Vec<u8>)>;
    let cases: [(&str, Spoil); 3] = [
        (
            "damaged",
            Box::new(|b| {
                let at = b.len() - 3;
                b[at] ^= 0xff;
            }),
        ),
        ("truncated", Box::new(|b| b.truncate(b.len() - 20))),
        ("newer", Box::new(|b| b[15] = b'2')),
    ];
    for (what, spoil) in cases {
        let mut keys = Keys::new();
        let mut h = world();
        let id = start_with_albums(&mut h, &mut keys);
        let before = members(&h, id);
        keys.restart();
        let mut bytes = fs::read(keys.file()).unwrap();
        spoil(&mut bytes);
        fs::write(keys.file(), &bytes).unwrap();
        let settings = TempDir::new("relocating-settings");
        h.restart_on(&settings);
        h.relocate(&mut keys);
        assert!(h.app.relocation.settled(), "{what}: it started");
        assert_eq!(members(&h, id), before, "{what}");
        assert_eq!(h.app.library.shown().len(), 5, "{what}");
        let aside: Vec<_> = fs::read_dir(keys.dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains("unread"))
            .collect();
        assert_eq!(aside.len(), 1, "{what}");
        assert_eq!(
            fs::read(&aside[0]).unwrap(),
            bytes,
            "{what}: kept as it was"
        );
        let words = h.app.notice_words().unwrap_or_default();
        assert!(words.contains("could not be read whole"), "{what}: {words}");
        // And it works again: a new move is followed.
        rename(&h, "trip", "trip-2024");
        h.send(Message::Refresh);
        h.relocate(&mut keys);
        assert!(
            members(&h, id).iter().all(|p| p.is_file()),
            "{what}: the photos were recorded again while they were where the album said"
        );
    }
}

/// The album of everything after its folder was renamed, the repair made, and undone.
fn undone(keys: &mut Keys) -> (Harness, AlbumId, BTreeSet<PathBuf>) {
    let mut h = world();
    let id = start_with_albums(&mut h, keys);
    let before = members(&h, id);
    rename(&h, "trip", "trip-2024");
    h.send(Message::Refresh);
    h.relocate(keys);
    assert_ne!(members(&h, id), before);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(keys);
    h.send(Message::UndoAlbumChange);
    (h, id, before)
}

#[test]
fn an_undone_repair_is_kept_to_when_crema_closes_right_after_it() {
    let (mut keys, settings) = (Keys::new(), TempDir::new("relocating-settings"));
    let (mut h, id, before) = undone(&mut keys);
    h.relocate(&mut keys);
    keys.restart();
    h.restart_on(&settings);
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before);
}

#[test]
fn a_photo_that_came_back_after_an_undone_repair_is_followed_again_in_the_same_session() {
    let mut keys = Keys::new();
    let (mut h, id, before) = undone(&mut keys);
    h.relocate(&mut keys);
    rename(&h, "trip-2024", "trip");
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    rename(&h, "trip", "trip-2025");
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    assert_ne!(members(&h, id), before);
    assert!(members(&h, id).contains(&h.dir.path().join("trip-2025/IMG_1.jpg")));
}

#[test]
fn a_report_that_was_on_its_way_does_not_make_an_undone_repair_again() {
    let mut keys = Keys::new();
    let (mut h, id, before) = undone(&mut keys);
    let photo = |folder: &str| h.dir.path().join(folder).join("IMG_1.jpg");
    let report = crema_library::Report {
        repairs: vec![crema_library::Repair {
            from: photo("trip"),
            to: photo("trip-2024"),
        }],
        ..Default::default()
    };
    h.send(Message::Relocated(relocator::Heard::Looked {
        turn: 1,
        report: Box::new(report),
    }));
    assert_eq!(members(&h, id), before);
}
