use super::*;
use crate::relocator::{self, Order};
use crema_library::{ActiveSource, AlbumId, AlbumKind, KeyBook, Repair};

/// The file that records what album photos hold, in a folder of its own, as it is between
/// two runs of Crema.
pub(super) struct Keys {
    dir: TempDir,
    book: Option<KeyBook>,
}

impl Keys {
    pub(super) fn new() -> Keys {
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
    pub(super) fn relocate(&mut self, keys: &mut Keys) {
        for _ in 0..6 {
            let orders = std::mem::take(&mut self.relocations);
            if orders.is_empty() {
                return;
            }
            for order in orders {
                self.carry_out(keys, order);
            }
        }
        panic!("the app keeps asking for looks");
    }

    fn carry_out(&mut self, keys: &mut Keys, order: Order) {
        let mut heard = Vec::new();
        relocator::carry_out(&keys.file(), &mut keys.book, order, &mut |h| heard.push(h));
        for word in heard {
            self.send(Message::Relocated(word));
        }
    }

    /// Crema is closed before the looks it asked for ran. Only what is never left out is
    /// still done, and the next start opens the key file anew.
    fn close(&mut self, keys: &mut Keys) {
        for order in std::mem::take(&mut self.relocations) {
            if matches!(order, Order::Mark(_)) {
                self.carry_out(keys, order);
            }
        }
        keys.book = None;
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

pub(super) fn album_of_everything(h: &mut Harness, name: &str) -> AlbumId {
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
            .any(|e| matches!(e, Effect::Relocate(Order::Look { .. }))),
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
        Some(
            "1 photo in your albums is missing with more than one possible match, so Crema changed nothing."
        )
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
    let sent = ask_to_trash(&mut h, "home/b.jpg");
    fs::remove_file(&photo).unwrap();
    let done = sent.into_iter().map(|id| (id, Ok(()))).collect();
    h.send(Message::Trashed(done));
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
    h.close(&mut keys);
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
        repairs: vec![Repair {
            album: id,
            from: photo("trip"),
            to: photo("trip-2024"),
        }],
        ..Default::default()
    };
    h.send(Message::Relocated(relocator::Heard::Looked {
        turn: 1,
        report: Box::new(report),
        arrivals: Vec::new(),
        notes: Vec::new(),
    }));
    assert_eq!(members(&h, id), before);
}

/// The album of everything, open.
fn opened(keys: &mut Keys) -> (Harness, AlbumId) {
    let mut h = world();
    let id = start_with_albums(&mut h, keys);
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    h.relocate(keys);
    assert_eq!(h.app.library.shown().len(), 5);
    (h, id)
}

fn shown(h: &Harness, end: &str) -> usize {
    let path = |id: AssetId| h.app.library.asset(id).unwrap().primary().path();
    let mut shown = h.app.library.shown().iter();
    shown.position(|&id| path(id).ends_with(end)).unwrap()
}

/// Asks for the photo at `end` to go to the Trash and saves what has to be saved first.
/// Returns what the disk is asked to move.
fn ask_to_trash(h: &mut Harness, end: &str) -> Vec<AssetId> {
    h.click(shown(h, end), Mods::NONE);
    h.send(Message::Action(Action::Trash));
    h.send(Message::Action(Action::Confirm));
    h.flush_writes();
    let sent = h.trash.pop().expect("the Trash was asked");
    sent.into_iter().map(|(id, _)| id).collect()
}

#[test]
fn a_repair_leaves_what_is_going_on_in_the_open_album_alone() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    rename(&h, "home/a.jpg", "archive/a.jpg");
    let out = TempDir::new("relocating-export");
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.click(shown(&h, "trip/IMG_2.jpg"), Mods::COMMAND);
    h.key("cmd+e");
    let folder = out.path().display().to_string();
    h.send(Message::ExportForm(FormEdit::Folder(folder)));
    h.send(Message::Action(Action::Confirm));
    assert_eq!(h.exports.len(), 1, "an export runs");
    h.send(Message::EditAlbum(id));
    h.send(Message::AlbumEdit(AlbumEdit::Name("half a na".into())));
    let dialog = h.app.dialog.clone();
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    assert!(h.app.album_undo().is_some(), "it was repaired meanwhile");
    assert_eq!(h.app.dialog, dialog);
    assert_eq!(h.app.selection.len(), 2);
    assert!(h.cancels.is_empty(), "the export goes on");
    let found = shown(&h, "archive/a.jpg");
    assert_eq!(h.app.library.shown().len(), 5, "and it is shown at {found}");
    assert!(h.app.scan_warnings.is_empty());
    assert!(!h.app.scanning);
}

#[test]
fn a_photo_that_is_open_stays_open_when_it_or_another_one_moves() {
    for moved in ["home/a.jpg", "trip/IMG_1.jpg"] {
        let mut keys = Keys::new();
        let (mut h, id) = opened(&mut keys);
        let open = h.app.library.shown()[shown(&h, "trip/IMG_1.jpg")];
        h.send(Message::CellOpened(open));
        rename(&h, moved, "archive/new.jpg");
        h.send(Message::WindowFocused);
        h.relocate(&mut keys);
        assert!(members(&h, id).contains(&h.dir.path().join("archive/new.jpg")));
        assert_eq!(h.app.viewer().map(|v| v.asset), Some(open), "{moved}");
        h.key("Escape");
        assert!(h.app.viewer().is_none());
        assert_eq!(h.app.library.shown().len(), 5, "{moved}: each photo once");
        shown(&h, "archive/new.jpg");
    }
}

#[test]
fn a_repair_during_a_quit_that_asks_leaves_the_question_there() {
    use std::os::unix::fs::PermissionsExt;
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    rename(&h, "home/a.jpg", "archive/a.jpg");
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    let trip = h.dir.path().join("trip");
    fs::set_permissions(&trip, fs::Permissions::from_mode(0o500)).unwrap();
    h.key("3");
    h.send(Message::WindowFocused);
    h.send(Message::Closing);
    h.flush_writes();
    let asked = |h: &Harness| (h.app.quit(), h.app.dialog.clone());
    assert_eq!(asked(&h), (Some(Quit::Asking), Some(Dialog::Unsaved)));
    h.relocate(&mut keys);
    fs::set_permissions(&trip, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(asked(&h), (Some(Quit::Asking), Some(Dialog::Unsaved)));
}

#[test]
fn renaming_an_album_does_not_take_back_a_repair_made_behind_the_dialog() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    rename(&h, "trip", "trip-2024");
    h.send(Message::WindowFocused);
    h.send(Message::EditAlbum(id));
    h.relocate(&mut keys);
    h.send(Message::AlbumEdit(AlbumEdit::Name("New name".into())));
    h.send(Message::Action(Action::Confirm));
    let album = h.app.config.organization.album(id).unwrap();
    assert_eq!(album.name, "New name");
    assert!(members(&h, id).iter().all(|p| p.is_file()));
}

#[test]
fn an_undone_repair_shows_the_open_album_as_it_was() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    let before = members(&h, id);
    rename(&h, "trip", "trip-2024");
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    assert_eq!(h.app.library.shown().len(), 5);
    h.send(Message::UndoAlbumChange);
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before);
    assert_eq!(h.app.library.shown().len(), 2, "three are not there");
    let words: Vec<_> = h.app.scan_warnings.iter().map(|w| &w.text).collect();
    let undid = words.iter().filter(|w| w.contains("undid its repair"));
    assert_eq!(undid.count(), 3, "{words:?}");
}

#[test]
fn an_undo_leaves_alone_what_the_person_changed_since() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    rename(&h, "trip", "trip-2024");
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    let AlbumKind::Manual { members: held } = &mut h.app.config.organization.albums[0].kind else {
        panic!()
    };
    assert!(held.remove(&h.dir.path().join("trip-2024/IMG_1.jpg")));
    h.send(Message::UndoAlbumChange);
    let after = members(&h, id);
    assert_eq!(after.len(), 4, "the one taken out stays out: {after:?}");
    let words = h.app.notice_words().unwrap();
    assert!(words.starts_with("Put 2 photos back"), "{words}");
}

#[test]
fn deleting_the_album_takes_the_undo_of_its_repair_with_it() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    rename(&h, "trip", "trip-2024");
    h.send(Message::WindowFocused);
    h.relocate(&mut keys);
    assert!(h.app.album_undo().is_some());
    h.send(Message::DeleteAlbum(id));
    h.send(Message::Action(Action::Confirm));
    assert!(h.app.config.organization.albums.is_empty());
    assert!(h.app.album_undo().is_none());
}

#[test]
fn a_look_during_a_trash_does_not_give_the_place_of_a_photo_to_a_copy() {
    for closed in [false, true] {
        let (mut keys, settings) = (Keys::new(), TempDir::new("relocating-settings"));
        let (mut h, id) = opened(&mut keys);
        let before = members(&h, id);
        let photo = h.dir.path().join("home/b.jpg");
        fs::copy(&photo, h.dir.path().join("trip/backup of b.jpg")).unwrap();
        let sent = ask_to_trash(&mut h, "home/b.jpg");
        fs::remove_file(&photo).unwrap();
        if closed {
            h.close(&mut keys);
            h.restart_on(&settings);
        } else {
            h.send(Message::WindowFocused);
            h.relocate(&mut keys);
            assert_eq!(members(&h, id), before, "while it is on its way");
            let done = sent.into_iter().map(|id| (id, Ok(()))).collect();
            h.send(Message::Trashed(done));
        }
        h.relocate(&mut keys);
        assert_eq!(members(&h, id), before, "closed: {closed}");
    }
}

#[test]
fn a_look_from_before_the_trash_does_not_end_the_decline() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    let before = members(&h, id);
    let photo = h.dir.path().join("home/b.jpg");
    fs::copy(&photo, h.dir.path().join("trip/backup of b.jpg")).unwrap();
    let sent = ask_to_trash(&mut h, "home/b.jpg");
    h.send(Message::WindowFocused);
    let early = h.relocations.pop().unwrap();
    let mut heard = Vec::new();
    relocator::carry_out(&keys.file(), &mut keys.book, early, &mut |w| heard.push(w));
    fs::remove_file(&photo).unwrap();
    h.send(Message::Trashed(
        sent.into_iter().map(|id| (id, Ok(()))).collect(),
    ));
    for word in heard {
        h.send(Message::Relocated(word));
    }
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before);
}

#[test]
fn the_half_of_a_pair_that_was_trashed_is_not_replaced_by_a_copy() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    let before = members(&h, id);
    let photo = h.dir.path().join("home/b.jpg");
    fs::copy(&photo, h.dir.path().join("trip/backup of b.jpg")).unwrap();
    let sent = ask_to_trash(&mut h, "home/b.jpg");
    fs::remove_file(&photo).unwrap();
    let half = TrashFailure {
        reason: "the other file stayed".into(),
        partial: true,
    };
    h.send(Message::Trashed(vec![(sent[0], Err(half))]));
    h.relocate(&mut keys);
    assert_eq!(members(&h, id), before);
}

#[test]
fn a_photo_put_back_from_the_trash_or_never_moved_there_is_followed_again() {
    for put_back in [true, false] {
        for recorded in [true, false] {
            let mut keys = Keys::new();
            let mut h = world();
            let id = album_of_everything(&mut h, "Everything");
            if recorded {
                h.relocate(&mut keys);
            }
            let photo = h.dir.path().join("home/b.jpg");
            let bytes = fs::read(&photo).unwrap();
            let sent = ask_to_trash(&mut h, "home/b.jpg");
            let stayed = TrashFailure {
                reason: "there is no Trash".into(),
                partial: false,
            };
            let result = if put_back { Ok(()) } else { Err(stayed) };
            if put_back {
                fs::remove_file(&photo).unwrap();
            }
            h.send(Message::Trashed(vec![(sent[0], result)]));
            h.relocate(&mut keys);
            fs::write(&photo, &bytes).unwrap();
            h.send(Message::WindowFocused);
            h.relocate(&mut keys);
            rename(&h, "home/b.jpg", "home/renamed.jpg");
            h.send(Message::WindowFocused);
            h.relocate(&mut keys);
            assert!(
                members(&h, id).contains(&h.dir.path().join("home/renamed.jpg")),
                "put back: {put_back}, recorded: {recorded}"
            );
        }
    }
}

#[test]
fn what_is_not_repaired_is_told_once_and_as_it_is() {
    let told = |spoil: &dyn Fn(&Harness)| {
        let mut keys = Keys::new();
        let (mut h, id) = opened(&mut keys);
        let before = members(&h, id);
        spoil(&h);
        h.send(Message::WindowFocused);
        h.relocate(&mut keys);
        assert_eq!(members(&h, id), before);
        let words = h.app.notice_words().unwrap_or_default().to_owned();
        h.send(Message::DismissNotice);
        h.send(Message::WindowFocused);
        h.relocate(&mut keys);
        assert_eq!(h.app.notice_words(), None, "not at every focus: {words}");
        words
    };
    let remove = |h: &Harness, file: &str| fs::remove_file(h.dir.path().join(file)).unwrap();
    assert_eq!(
        told(&|h| remove(h, "home/b.jpg")),
        "1 photo in your albums is missing, and no file in your folders has the content."
    );
    let words = told(&|h| {
        rename(h, "home/b.jpg", "archive/b.jpg");
        let new = image::RgbImage::from_pixel(8, 8, image::Rgb([9, 9, 9]));
        new.save(h.dir.path().join("home/b.jpg")).unwrap();
    });
    assert!(
        words.starts_with("Another file took the name of"),
        "{words}"
    );
    assert!(words.contains("archive/b.jpg"), "{words}");
}

#[test]
fn two_missing_photos_with_one_file_between_them_are_told_of_that_file() {
    let mut keys = Keys::new();
    let mut h = world();
    let at = |h: &Harness, file: &str| h.dir.path().join(file);
    fs::copy(at(&h, "home/a.jpg"), at(&h, "trip/a too.jpg")).unwrap();
    h.send(Message::Refresh);
    let id = album_of_everything(&mut h, "Everything");
    h.relocate(&mut keys);
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    rename(&h, "home/a.jpg", "archive/a.jpg");
    fs::remove_file(at(&h, "trip/a too.jpg")).unwrap();
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    let note = h.app.scan_warnings.iter();
    let note = note
        .clone()
        .find(|w| w.path == at(&h, "home/a.jpg"))
        .unwrap();
    let only = at(&h, "archive/a.jpg").display().to_string();
    assert!(
        note.text.contains(&format!("{only} has its content")),
        "{}",
        note.text
    );
}

fn album_named(h: &mut Harness, name: &str) -> AlbumId {
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: false,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name(name.into())));
    h.send(Message::Action(Action::Confirm));
    h.app.config.organization.albums.last().unwrap().id
}

fn selected_files(h: &Harness) -> Vec<PathBuf> {
    let selected = h.app.selection.in_order(h.app.library.shown());
    let path = |id| h.app.library.asset(id).unwrap().primary().path();
    selected
        .into_iter()
        .map(|id| path(id).to_path_buf())
        .collect()
}

/// The person comes back to the window, and the look that follows is made.
fn come_back(h: &mut Harness, keys: &mut Keys) {
    h.send(Message::WindowFocused);
    h.relocate(keys);
}

fn rating_of(h: &Harness, end: &str) -> u8 {
    let id = h.app.library.shown()[shown(h, end)];
    h.app.library.meta(id).unwrap().rating.stars()
}

fn new_picture(h: &Harness, file: &str) -> Vec<u8> {
    let path = h.dir.path().join(file);
    image::RgbImage::from_pixel(9, 9, image::Rgb([200, 3, 9]))
        .save(&path)
        .unwrap();
    fs::read(path).unwrap()
}

/// An album whose photo moved away, and a second album with a new photo of the same name.
fn reused(h: &mut Harness, keys: &mut Keys) -> (AlbumId, Vec<u8>) {
    let first = start_with_albums(h, keys);
    rename(h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    come_back(h, keys);
    assert!(members(h, first).contains(&h.dir.path().join("archive/IMG_1.jpg")));
    let second = album_named(h, "Second");
    h.relocate(keys);
    let bytes = new_picture(h, "trip/IMG_1.jpg");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(keys);
    h.send(Message::DismissNotice);
    h.click(shown(h, "trip/IMG_1.jpg"), Mods::NONE);
    h.send(Message::AddToAlbum(second));
    (second, bytes)
}

#[test]
fn a_chosen_photo_stays_chosen_when_its_album_follows_it() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    let other = album_named(&mut h, "Other");
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    h.relocate(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    h.send(Message::WindowFocused);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.send(Message::ChooseAlbum);
    h.relocate(&mut keys);
    let new = h.dir.path().join("archive/IMG_1.jpg");
    assert_eq!(selected_files(&h), std::slice::from_ref(&new));
    assert!(matches!(h.app.dialog, Some(Dialog::AddToAlbum { .. })));
    h.send(Message::AddToAlbum(other));
    assert_eq!(members(&h, other), BTreeSet::from([new.clone()]));
    h.key("5");
    h.flush_writes();
    assert_eq!(rating_of(&h, "archive/IMG_1.jpg"), 5);
    assert!(new.with_extension("jpg.xmp").is_file());
    h.send(Message::RemoveFromAlbum);
    let left = members(&h, id);
    assert_eq!(left.len(), 4);
    assert!(!left.contains(&new), "the chosen one was taken out");
}

#[test]
fn a_selection_a_menu_and_a_scroll_position_survive_a_repair() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    rename(&h, "trip", "trip-2024");
    h.send(Message::WindowFocused);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.click(shown(&h, "trip/IMG_2.jpg"), Mods::COMMAND);
    h.click(shown(&h, "home/a.jpg"), Mods::COMMAND);
    let ids = |h: &Harness| h.app.selection.in_order(h.app.library.shown()).len();
    let menu = Some(Dialog::PhotoContext { at: Point::ORIGIN });
    h.app.dialog = menu.clone();
    h.relocate(&mut keys);
    assert_eq!((ids(&h), &h.app.dialog), (3, &menu));
    let moved = |path: &PathBuf| path.to_string_lossy().contains("trip-2024");
    assert_eq!(selected_files(&h).iter().filter(|p| moved(p)).count(), 2);
}

#[test]
fn a_photo_that_moved_away_and_back_while_it_was_open_is_still_in_the_grid() {
    for undo in [false, true] {
        let mut keys = Keys::new();
        let (mut h, id) = opened(&mut keys);
        let open = h.app.library.shown()[shown(&h, "trip/IMG_1.jpg")];
        h.send(Message::CellOpened(open));
        rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
        come_back(&mut h, &mut keys);
        assert_eq!(h.app.viewer().map(|v| v.asset), Some(open));
        rename(&h, "archive/IMG_1.jpg", "trip/IMG_1.jpg");
        if undo {
            h.send(Message::UndoAlbumChange);
            h.relocate(&mut keys);
        } else {
            come_back(&mut h, &mut keys);
        }
        assert!(members(&h, id).iter().all(|path| path.is_file()));
        h.key("Escape");
        h.key("Escape");
        h.relocate(&mut keys);
        assert_eq!(h.app.library.shown().len(), 5, "undone: {undo}");
        shown(&h, "trip/IMG_1.jpg");
        assert!(h.app.scan_warnings.is_empty());
    }
}

#[test]
fn a_rating_given_to_an_open_photo_that_moved_is_saved_beside_it() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    let open = h.app.library.shown()[shown(&h, "trip/IMG_1.jpg")];
    h.send(Message::CellOpened(open));
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    come_back(&mut h, &mut keys);
    h.key("4");
    h.flush_writes();
    h.key("Escape");
    assert_eq!(h.app.saves.len(), 0);
    let at = |file: &str| h.dir.path().join(file).is_file();
    assert!(at("archive/IMG_1.jpg.xmp"));
    assert!(!at("trip/IMG_1.jpg.xmp"));
    assert_eq!(rating_of(&h, "archive/IMG_1.jpg"), 4);
}

#[test]
fn a_rating_given_after_a_move_and_before_it_is_noticed_follows_the_photo() {
    for (from, to, has_sidecar) in [
        ("trip", "trip-2024", false),
        ("trip/IMG_1.jpg", "trip-2024/IMG_1.jpg", false),
        ("trip/IMG_1.jpg", "trip-2024/IMG_1.jpg", true),
    ] {
        let mut keys = Keys::new();
        let (mut h, _) = opened(&mut keys);
        h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
        if has_sidecar {
            h.key("2");
            h.flush_writes();
        }
        rename(&h, from, to);
        h.send(Message::WindowFocused);
        h.key("4");
        h.flush_writes();
        assert_eq!(h.app.saves.failed().count(), 1, "it waits for the photo");
        h.relocate(&mut keys);
        h.flush_writes();
        assert_eq!(h.app.saves.len(), 0, "{to}, sidecar: {has_sidecar}");
        assert_eq!(rating_of(&h, "trip-2024/IMG_1.jpg"), 4);
        let sidecar = h.dir.path().join("trip-2024/IMG_1.jpg.xmp");
        let read = xmp::parse(&fs::read_to_string(sidecar).unwrap()).unwrap();
        assert_eq!(read.rating.stars(), 4);
    }
}

#[test]
fn a_change_that_waits_for_a_photo_is_saved_where_an_album_follows_it_from_any_folder() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("4");
    h.flush_writes();
    h.send(Message::Refresh);
    assert_eq!(h.app.saves.failed().count(), 1);
    h.relocate(&mut keys);
    h.flush_writes();
    assert_eq!(h.app.saves.len(), 0);
    assert!(h.dir.path().join("archive/IMG_1.jpg.xmp").is_file());
    assert_eq!(h.app.library.shown().len(), 5, "each photo once");
    assert_eq!(rating_of(&h, "archive/IMG_1.jpg"), 4);
}

#[test]
fn a_photo_that_was_copied_before_the_original_went_is_shown_once() {
    for open in [false, true] {
        let mut keys = Keys::new();
        let (mut h, id) = opened(&mut keys);
        let at = |file: &str| h.dir.path().join(file);
        fs::copy(at("trip/IMG_1.jpg"), at("trip/copy.jpg")).unwrap();
        h.send(Message::SelectSource(ActiveSource::AllPhotos));
        h.relocate(&mut keys);
        assert_eq!(h.app.library.shown().len(), 6);
        let copy = h.app.library.shown()[shown(&h, "trip/copy.jpg")];
        if open {
            h.send(Message::CellOpened(copy));
        }
        fs::remove_file(h.dir.path().join("trip/IMG_1.jpg")).unwrap();
        come_back(&mut h, &mut keys);
        assert!(members(&h, id).contains(&h.dir.path().join("trip/copy.jpg")));
        if open {
            assert_eq!(h.app.viewer().map(|v| v.asset), Some(copy));
            h.key("Escape");
        }
        assert_eq!(h.app.library.shown().len(), 5, "open: {open}");
        shown(&h, "trip/copy.jpg");
    }
}

#[test]
fn a_new_photo_under_the_name_of_one_that_was_trashed_is_not_followed() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    let photo = h.dir.path().join("home/b.jpg");
    let sent = ask_to_trash(&mut h, "home/b.jpg");
    fs::remove_file(&photo).unwrap();
    let done = sent.into_iter().map(|id| (id, Ok(()))).collect();
    h.send(Message::Trashed(done));
    h.relocate(&mut keys);
    new_picture(&h, "home/b.jpg");
    come_back(&mut h, &mut keys);
    rename(&h, "home/b.jpg", "home/new.jpg");
    come_back(&mut h, &mut keys);
    assert!(!members(&h, id).contains(&h.dir.path().join("home/new.jpg")));
}

#[test]
fn a_new_photo_put_in_an_album_under_a_name_used_before_is_the_one_that_is_followed() {
    for restarted in [false, true] {
        let (mut keys, settings) = (Keys::new(), TempDir::new("relocating-settings"));
        let mut h = world();
        let (second, bytes) = reused(&mut h, &mut keys);
        if restarted {
            // Closed before anything of the new photo was recorded.
            h.close(&mut keys);
            rename(&h, "trip/IMG_1.jpg", "archive/IMG_1b.jpg");
            h.restart_on(&settings);
            h.relocate(&mut keys);
            let held = members(&h, second);
            assert_eq!(held, BTreeSet::from([h.dir.path().join("trip/IMG_1.jpg")]));
        } else {
            h.relocate(&mut keys);
            rename(&h, "trip/IMG_1.jpg", "archive/IMG_1b.jpg");
            come_back(&mut h, &mut keys);
            assert_eq!(contents(&members(&h, second)), [bytes]);
        }
    }
}

#[test]
fn photos_that_were_renumbered_are_never_mistaken_for_one_another() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    let before = members(&h, id);
    let of_folder = |n: u8| fs::read(h.dir.path().join(format!("trip/IMG_{n}.jpg"))).unwrap();
    let (first, third) = (of_folder(1), of_folder(3));
    rename(&h, "trip/IMG_3.jpg", "trip/IMG_4.jpg");
    rename(&h, "trip/IMG_2.jpg", "trip/IMG_3.jpg");
    rename(&h, "trip/IMG_1.jpg", "trip/IMG_2.jpg");
    come_back(&mut h, &mut keys);
    let words = h.app.notice_words().unwrap_or_default().to_owned();
    assert!(words.contains("took the name of"), "{words}");
    assert!(words.contains("Check your albums."), "{words}");
    assert_eq!(h.app.notice.as_ref().unwrap().severity, Severity::Warning);
    assert_eq!(members(&h, id), before, "nothing was guessed");
    rename(&h, "trip", "trip-2024");
    come_back(&mut h, &mut keys);
    let trip = |path: &&PathBuf| path.to_string_lossy().contains("trip-2024");
    let after = members(&h, id);
    let followed: BTreeSet<PathBuf> = after.iter().filter(trip).cloned().collect();
    let mut sure = [first, third];
    sure.sort();
    assert_eq!(contents(&followed), sure);
    let unsure = h.dir.path().join("trip/IMG_2.jpg");
    assert!(after.contains(&unsure), "its name was taken: {after:?}");
}

#[test]
fn a_scan_from_before_a_repair_leaves_no_warning_of_the_folder_that_was_renamed() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    rename(&h, "trip", "trip-2024");
    let effects = h.app.update(Message::SelectSource(ActiveSource::Album(id)));
    let is_scan = |effect: &Effect| matches!(effect, Effect::Scan { .. });
    let (scan, rest): (Vec<_>, Vec<_>) = effects.into_iter().partition(is_scan);
    h.perform(rest);
    h.relocate(&mut keys);
    h.perform(scan);
    h.relocate(&mut keys);
    assert!(!h.app.scanning);
    assert_eq!(h.app.library.shown().len(), 5);
    assert!(h.app.scan_warnings.is_empty(), "{:?}", h.app.scan_warnings);
}

#[test]
fn two_photos_that_are_compared_stay_side_by_side_when_they_move() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.click(shown(&h, "trip/IMG_2.jpg"), Mods::COMMAND);
    h.key("k");
    rename(&h, "trip", "trip-2024");
    come_back(&mut h, &mut keys);
    let compare = h.app.compare().expect("still comparing");
    for viewer in [&compare.left, &compare.right] {
        assert!(viewer.path.is_file(), "{:?}", viewer.path);
    }
}

#[test]
fn a_burst_of_chosen_photos_is_still_one_after_they_moved() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.click(shown(&h, "trip/IMG_2.jpg"), Mods::COMMAND);
    h.click(shown(&h, "trip/IMG_3.jpg"), Mods::COMMAND);
    h.key("g");
    let turn = h.culls.iter().rev().find_map(|order| match order {
        culler::Order::Measure { turn, .. } => Some(*turn),
        culler::Order::Stop => None,
    });
    let burst = culling::burst(&[0, 1, 2], crema_core::cull::Verdict::Suggest(1));
    h.send(Message::Culled(culler::Heard::Bursts {
        turn: turn.unwrap(),
        bursts: vec![burst],
    }));
    assert_eq!(h.app.culling.groups.len(), 1);
    rename(&h, "trip", "trip-2024");
    come_back(&mut h, &mut keys);
    assert_eq!(h.app.culling.groups.len(), 1);
    assert!(h.app.bursts_page());
}

#[test]
fn photos_that_moved_while_the_trash_was_being_asked_about_are_the_ones_sent() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    h.send(Message::WindowFocused);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.click(shown(&h, "trip/IMG_2.jpg"), Mods::COMMAND);
    h.send(Message::Action(Action::Trash));
    h.relocate(&mut keys);
    h.send(Message::Action(Action::Confirm));
    h.flush_writes();
    let sent = h.trash.pop().unwrap();
    let mut files: Vec<_> = sent
        .iter()
        .map(|(_, asset)| asset.primary().path().to_path_buf())
        .collect();
    files.sort();
    let at = |file: &str| h.dir.path().join(file);
    assert_eq!(files, [at("archive/IMG_1.jpg"), at("trip/IMG_2.jpg")]);
}

/// A rating that waits, after a crash, for a photo whose folder was renamed since.
fn waiting(keys: &mut Keys) -> (Harness, AlbumId) {
    let (mut h, id) = opened(keys);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("3");
    let organization = h.app.config.organization.clone();
    rename(&h, "trip", "trip-2024");
    let mut h = h.crash_and_hold();
    h.app.config.organization = organization;
    (h, id)
}

#[test]
fn a_recovered_change_follows_the_photo_it_waits_for() {
    for looked in [false, true] {
        let mut keys = Keys::new();
        let (mut h, id) = waiting(&mut keys);
        if looked {
            h.look();
        }
        h.send(Message::SelectSource(ActiveSource::Album(id)));
        h.relocate(&mut keys);
        h.look();
        h.flush_writes();
        assert!(members(&h, id).iter().all(|path| path.is_file()));
        assert_eq!(rating_of(&h, "trip-2024/IMG_1.jpg"), 3, "looked: {looked}");
        assert!(h.dir.path().join("trip-2024/IMG_1.jpg.xmp").is_file());
        assert!(h.app.recovering().is_empty());
    }
}

#[test]
fn a_crash_after_a_repair_recovers_what_waited_at_the_new_place() {
    let mut keys = Keys::new();
    let (mut h, id) = waiting(&mut keys);
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    h.relocate(&mut keys);
    let mut h = h.crash();
    h.flush_writes();
    assert!(h.dir.path().join("trip-2024/IMG_1.jpg.xmp").is_file());
    assert!(h.app.recovering().is_empty());
}

#[test]
fn a_change_saved_where_the_photo_went_waits_nowhere_after_a_crash() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    rename(&h, "trip", "trip-2024");
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("3");
    h.flush_writes();
    come_back(&mut h, &mut keys);
    h.flush_writes();
    assert_eq!(rating_of(&h, "trip-2024/IMG_1.jpg"), 3);
    let h = h.crash();
    assert!(h.app.recovering().is_empty());
}

#[test]
fn a_change_to_a_photo_that_moved_with_a_new_date_is_recovered_unasked() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    let at = |h: &Harness, file: &str| h.dir.path().join(file);
    fs::create_dir(at(&h, "archive")).unwrap();
    let new = at(&h, "archive/IMG_1.jpg");
    fs::copy(at(&h, "trip/IMG_1.jpg"), &new).unwrap();
    let later = SystemTime::now() + Duration::from_secs(600);
    let file = fs::File::options().write(true).open(&new).unwrap();
    file.set_modified(later).unwrap();
    fs::remove_file(at(&h, "trip/IMG_1.jpg")).unwrap();
    come_back(&mut h, &mut keys);
    h.click(shown(&h, "archive/IMG_1.jpg"), Mods::NONE);
    h.key("3");
    let mut h = h.crash();
    h.flush_writes();
    assert!(new.with_extension("jpg.xmp").is_file());
    assert_eq!(h.app.dialog, None);
}

#[test]
fn a_sidecar_that_was_left_behind_is_not_shown_as_if_it_had_come_along() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("4");
    h.flush_writes();
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    come_back(&mut h, &mut keys);
    assert_eq!(rating_of(&h, "archive/IMG_1.jpg"), 0);
}

#[test]
fn of_a_photo_and_its_copy_rated_apart_the_newer_rating_stays_on_the_one_left() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    let at = |h: &Harness, file: &str| h.dir.path().join(file);
    fs::copy(at(&h, "trip/IMG_1.jpg"), at(&h, "trip/copy.jpg")).unwrap();
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    fs::remove_file(at(&h, "trip/IMG_1.jpg")).unwrap();
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("4");
    h.flush_writes();
    h.click(shown(&h, "trip/copy.jpg"), Mods::NONE);
    h.key("2");
    come_back(&mut h, &mut keys);
    h.flush_writes();
    assert_eq!(rating_of(&h, "trip/copy.jpg"), 2);
    assert_eq!(h.app.saves.len(), 0);
}

#[test]
fn a_rating_that_is_not_saved_yet_shows_after_a_refresh_of_a_photo_that_moved() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    come_back(&mut h, &mut keys);
    h.click(shown(&h, "archive/IMG_1.jpg"), Mods::NONE);
    h.key("4");
    h.send(Message::Refresh);
    assert_eq!(rating_of(&h, "archive/IMG_1.jpg"), 4);
}

#[test]
fn a_name_that_two_albums_meant_two_photos_by_leads_to_neither() {
    let repair = |album, from: &str, to: &str| Repair {
        album: AlbumId(album),
        from: from.into(),
        to: to.into(),
    };
    let moves = [
        repair(1, "/a", "/x"),
        repair(2, "/a", "/y"),
        repair(1, "/b", "/z"),
        repair(2, "/b", "/z"),
    ];
    let (from, to) = (Path::new("/b"), Path::new("/z"));
    assert_eq!(
        super::super::relocating::origins(&moves),
        [(to, from)].into()
    );
}

#[test]
fn a_photo_put_in_the_same_album_under_the_name_of_an_earlier_one_is_followed() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.send(Message::RemoveFromAlbum);
    rename(&h, "trip/IMG_1.jpg", "archive/old.jpg");
    let bytes = new_picture(&h, "trip/IMG_1.jpg");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.send(Message::AddToAlbum(id));
    h.relocate(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/new.jpg");
    come_back(&mut h, &mut keys);
    let new = h.dir.path().join("archive/new.jpg");
    assert!(members(&h, id).contains(&new));
    assert_eq!(fs::read(new).unwrap(), bytes);
}

#[test]
fn an_album_made_after_the_settings_were_lost_does_not_mean_the_photos_of_an_earlier_one() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/old.jpg");
    new_picture(&h, "trip/IMG_1.jpg");
    h.app.config.organization = Default::default();
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    h.key("cmd+a");
    assert_eq!(album_of_everything(&mut h, "Anew"), id, "the number again");
    h.relocate(&mut keys);
    assert_eq!(h.app.notice_words(), None);
    rename(&h, "trip/IMG_1.jpg", "archive/new.jpg");
    come_back(&mut h, &mut keys);
    assert!(members(&h, id).contains(&h.dir.path().join("archive/new.jpg")));
}

#[test]
fn a_photo_of_another_album_that_moved_does_not_come_into_the_open_one() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    h.click(shown(&h, "home/a.jpg"), Mods::NONE);
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: true,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name("One".into())));
    h.send(Message::Action(Action::Confirm));
    h.relocate(&mut keys);
    assert_eq!(h.app.library.shown().len(), 1);
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    come_back(&mut h, &mut keys);
    assert_eq!(h.app.library.shown().len(), 1);
    let new = h.dir.path().join("archive/IMG_1.jpg");
    let mut read = h.app.library.assets().iter();
    assert!(read.all(|asset| asset.primary().path() != new));
}

#[test]
fn the_jpeg_of_a_pair_stays_when_its_raw_alone_moved() {
    let mut keys = Keys::new();
    let mut h = world();
    let at = |h: &Harness, file: &str| h.dir.path().join(file);
    fs::write(at(&h, "home/a.arw"), [7; 5000]).unwrap();
    h.send(Message::Refresh);
    let id = album_of_everything(&mut h, "Pairs");
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    h.relocate(&mut keys);
    assert_eq!(h.app.library.shown().len(), 5);
    rename(&h, "home/a.arw", "archive/a.arw");
    come_back(&mut h, &mut keys);
    let files = |h: &Harness| -> BTreeSet<PathBuf> {
        let assets = h.app.library.assets().iter();
        assets
            .flat_map(|asset| asset.files())
            .map(|file| file.path().to_path_buf())
            .collect()
    };
    for _ in 0..2 {
        let files = files(&h);
        assert!(files.contains(&at(&h, "home/a.jpg")), "{files:?}");
        assert!(files.contains(&at(&h, "archive/a.arw")), "{files:?}");
        h.send(Message::Refresh);
        h.relocate(&mut keys);
    }
}

#[test]
fn what_was_said_of_a_photo_is_said_once_of_where_it_is_now() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    let at = |h: &Harness, file: &str| h.dir.path().join(file);
    fs::write(at(&h, "trip/IMG_1.jpg.xmp"), "<not xmp").unwrap();
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    let said = |h: &Harness| -> Vec<String> {
        let warnings = h.app.scan_warnings.iter();
        warnings
            .map(|note| note.path.to_string_lossy().into_owned())
            .collect()
    };
    assert_eq!(said(&h).len(), 1, "{:?}", said(&h));
    rename(&h, "trip", "trip-2024");
    come_back(&mut h, &mut keys);
    let now = said(&h);
    assert_eq!(now.len(), 1, "{now:?}");
    assert!(now[0].contains("trip-2024"), "{now:?}");

    // A copy that is on screen too, with its own damaged sidecar, takes the place.
    fs::copy(at(&h, "trip-2024/IMG_2.jpg"), at(&h, "trip-2024/IMG_9.jpg")).unwrap();
    fs::write(at(&h, "trip-2024/IMG_9.jpg.xmp"), "<not xmp").unwrap();
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    assert_eq!(said(&h).len(), 2);
    fs::remove_file(at(&h, "trip-2024/IMG_2.jpg")).unwrap();
    come_back(&mut h, &mut keys);
    assert_eq!(said(&h).len(), 2, "{:?}", said(&h));
}

#[test]
fn a_folder_the_album_still_uses_or_uses_again_is_named_when_it_is_gone() {
    for undone in [false, true] {
        let mut keys = Keys::new();
        let (mut h, _) = opened(&mut keys);
        if undone {
            rename(&h, "trip", "trip-2024");
            come_back(&mut h, &mut keys);
            h.send(Message::UndoAlbumChange);
        } else {
            rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
            let effects = h
                .app
                .update(Message::SelectSource(h.app.source.clone().unwrap()));
            let is_scan = |effect: &Effect| matches!(effect, Effect::Scan { .. });
            let (scan, rest): (Vec<_>, Vec<_>) = effects.into_iter().partition(is_scan);
            h.perform(rest);
            h.relocate(&mut keys);
            fs::remove_dir_all(h.dir.path().join("trip")).unwrap();
            h.perform(scan);
        }
        if undone {
            h.send(Message::Refresh);
        }
        let trip = h.dir.path().join("trip");
        let named = h.app.scan_warnings.iter().any(|note| note.path == trip);
        assert!(named, "undone: {undone}, {:?}", h.app.scan_warnings);
    }
}

#[test]
fn a_photo_whose_thumbnail_failed_as_it_was_gone_gets_one_at_its_new_place() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    let id = h.app.library.shown()[shown(&h, "trip/IMG_1.jpg")];
    rename(&h, "trip", "trip-2024");
    h.send(Message::Thumb {
        ticket: h.ticket(id),
        id,
        result: Err("No such file".into()),
    });
    assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Failed { .. })));
    come_back(&mut h, &mut keys);
    assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Pending { .. })));
}

#[test]
fn an_undone_repair_is_saved() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    rename(&h, "trip", "trip-2024");
    come_back(&mut h, &mut keys);
    let effects = h.app.update(Message::UndoAlbumChange);
    let saves = |effect: &Effect| matches!(effect, Effect::SaveConfig(_));
    assert!(effects.iter().any(saves));
}

#[test]
fn the_list_of_warnings_closes_when_the_last_one_is_settled() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    let photo = h.dir.path().join("trip/IMG_1.jpg");
    let bytes = fs::read(&photo).unwrap();
    fs::remove_file(&photo).unwrap();
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    assert_eq!(h.app.scan_warnings.len(), 1);
    h.app.dialog = Some(Dialog::ScanWarnings);
    come_back(&mut h, &mut keys);
    assert_eq!(h.app.dialog, Some(Dialog::ScanWarnings));
    fs::write(&photo, bytes).unwrap();
    come_back(&mut h, &mut keys);
    assert_eq!(h.app.dialog, None);
    assert_eq!(h.app.library.shown().len(), 5);
}

#[test]
fn that_photos_cannot_be_followed_is_told_once() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    let cannot = |h: &mut Harness, turn: u64| {
        let report = crema_library::Report {
            recording: Some("the disk is full".into()),
            ..Default::default()
        };
        h.send(Message::Relocated(relocator::Heard::Looked {
            turn,
            report: Box::new(report),
            arrivals: Vec::new(),
            notes: Vec::new(),
        }));
    };
    for first in [true, false] {
        h.send(Message::WindowFocused);
        let turn = match h.relocations.pop() {
            Some(Order::Look { turn, .. }) => turn,
            other => panic!("{other:?}"),
        };
        cannot(&mut h, turn);
        let told = h.app.notice_words().is_some_and(|w| w.contains("full"));
        assert_eq!(told, first);
        h.send(Message::DismissNotice);
    }
}

#[test]
fn a_look_asked_for_while_photos_go_to_the_trash_waits_until_they_are_there() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    let photo = h.dir.path().join("home/b.jpg");
    fs::copy(&photo, h.dir.path().join("trip/backup of b.jpg")).unwrap();
    rename(&h, "home/a.jpg", "archive/a.jpg");
    let sent = ask_to_trash(&mut h, "home/b.jpg");
    // The photo is still there, which must not be taken for a return.
    come_back(&mut h, &mut keys);
    let moved = h.dir.path().join("archive/a.jpg");
    assert!(!members(&h, id).contains(&moved));
    fs::remove_file(&photo).unwrap();
    let done = sent.into_iter().map(|id| (id, Ok(()))).collect();
    h.send(Message::Trashed(done));
    h.relocate(&mut keys);
    assert!(members(&h, id).contains(&moved));
    assert!(members(&h, id).contains(&photo), "no copy takes its place");
}

#[test]
fn a_trash_that_is_called_off_is_followed_by_the_look_it_held_up() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    h.click(shown(&h, "home/b.jpg"), Mods::NONE);
    h.key("3");
    h.send(Message::Action(Action::Trash));
    h.send(Message::Action(Action::Confirm));
    assert!(h.app.can_cancel_trash());
    rename(&h, "home/a.jpg", "archive/a.jpg");
    come_back(&mut h, &mut keys);
    h.key("Escape");
    assert!(h.app.trashing.is_none());
    h.relocate(&mut keys);
    let moved = h.dir.path().join("archive/a.jpg");
    assert!(members(&h, id).contains(&moved));
}
