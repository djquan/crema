use super::*;
use crate::relocator::{self, Order};
use crema_io::FileStamp;
use crema_library::{ActiveSource, AlbumId, AlbumKind, Repair};

/// The file that records what album photos hold, in a folder of its own, as it is between
/// two runs of Crema.
pub(super) struct Keys {
    dir: TempDir,
    file: relocator::Keys,
}

impl Keys {
    pub(super) fn new() -> Keys {
        let dir = TempDir::new("relocating-keys");
        let file = relocator::Keys::new(dir.path().join("album-keys.log"));
        Keys { dir, file }
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("album-keys.log")
    }

    /// Crema starts again: the file is opened afresh by the next look.
    fn restart(&mut self) {
        self.file = relocator::Keys::new(self.file());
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
        keys.file.carry_out(order, &mut |h| heard.push(h));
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
        keys.restart();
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
        ("newer", Box::new(|b| b[15] = b'3')),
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
            was: None,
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

/// The same with `home/a.jpg` beside its RAW, of which the album holds the RAW.
fn opened_with_a_pair(keys: &mut Keys) -> (Harness, AlbumId) {
    let mut h = world();
    fs::write(h.dir.path().join("home/a.arw"), [7; 5000]).unwrap();
    h.send(Message::Refresh);
    let id = start_with_albums(&mut h, keys);
    assert!(members(&h, id).contains(&h.dir.path().join("home/a.arw")));
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    h.relocate(keys);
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
    sent.iter().map(|photo| photo.id).collect()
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
    assert!(h.app.scan_done());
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
    keys.file.carry_out(early, &mut |w| heard.push(w));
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
    let (mut h, id) = opened_with_a_pair(&mut keys);
    let before = members(&h, id);
    let raw = h.dir.path().join("home/a.arw");
    fs::copy(&raw, h.dir.path().join("trip/backup of a.arw")).unwrap();
    let sent = ask_to_trash(&mut h, "home/a.arw");
    fs::remove_file(&raw).unwrap();
    let half = TrashFailure {
        reason: "the JPEG stayed".into(),
        rescan: true,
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
                rescan: false,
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
        ("trip", "trip-2024", true),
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
        assert!(h.app.recovering().is_empty());
        let words = h.app.notice_words().unwrap_or_default();
        assert!(!words.contains("Recovered"), "nothing was lost: {words}");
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
    let first = fs::read(h.dir.path().join("trip/IMG_1.jpg")).unwrap();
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
    assert_eq!(contents(&followed), [first]);
    for unsure in ["trip/IMG_2.jpg", "trip/IMG_3.jpg"] {
        let unsure = h.dir.path().join(unsure);
        assert!(after.contains(&unsure), "its name was taken: {after:?}");
    }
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
    assert!(h.app.scan_done());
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
        .map(|photo| photo.asset.primary().path().to_path_buf())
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
fn a_change_that_followed_its_photo_does_not_go_to_one_that_takes_the_new_name() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    rename(&h, "trip", "trip-2024");
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("3");
    h.flush_writes();
    come_back(&mut h, &mut keys);
    let photo = h.dir.path().join("trip-2024/IMG_1.jpg");
    image::RgbImage::new(9, 9).save(&photo).unwrap();
    h.flush_writes();
    let asset = crema_library::asset_of(&photo).unwrap().unwrap();
    assert_eq!(xmp::read(&asset).unwrap().rating.stars(), 0);
    assert_eq!(h.app.recovering().rows().len(), 1);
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
        was: None,
    };
    let moves = [
        repair(1, "/a", "/x"),
        repair(2, "/a", "/y"),
        repair(1, "/b", "/z"),
        repair(2, "/b", "/z"),
        repair(3, "/c", "/z"),
    ];
    let [b, c, z] = ["/b", "/c", "/z"].map(Path::new);
    assert_eq!(
        super::super::relocating::origins(&moves),
        [(z, [b, c].into())].into()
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
    let (mut h, _) = opened_with_a_pair(&mut keys);
    let at = |h: &Harness, file: &str| h.dir.path().join(file);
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
fn a_waiting_thumbnail_follows_a_moved_photo_even_if_its_grid_position_stays_the_same() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    let index = shown(&h, "trip/IMG_1.jpg");
    let id = h.app.library.shown()[index];
    let ticket = h.ticket(id);
    rename(&h, "trip", "trip-2024");
    come_back(&mut h, &mut keys);
    assert_eq!(shown(&h, "trip-2024/IMG_1.jpg"), index);
    assert_eq!(h.app.library.shown()[index], id);
    assert_ne!(h.ticket(id), ticket);
    let old = h.dir.path().join("trip/IMG_1.jpg");
    h.send(Message::Thumb {
        ticket,
        id,
        result: Err(fs::read(old).unwrap_err().to_string()),
    });
    assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Pending { .. })));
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
    h.app.dialog = Some(Dialog::ScanWarnings(0));
    come_back(&mut h, &mut keys);
    assert_eq!(h.app.dialog, Some(Dialog::ScanWarnings(0)));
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

/// An album of the one photo `file`, which is open after.
fn album_of(h: &mut Harness, keys: &mut Keys, file: &str, name: &str) -> AlbumId {
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.click(shown(h, file), Mods::NONE);
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: true,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name(name.into())));
    h.send(Message::Action(Action::Confirm));
    h.relocate(keys);
    h.app.config.organization.albums.last().unwrap().id
}

#[test]
fn a_new_album_gets_the_photos_where_they_are_when_it_is_saved() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    h.send(Message::WindowFocused);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: true,
    });
    h.relocate(&mut keys);
    h.send(Message::AlbumEdit(AlbumEdit::Name("Best".into())));
    h.send(Message::Action(Action::Confirm));
    let best = h.app.config.organization.albums.last().unwrap().id;
    let now = h.dir.path().join("archive/IMG_1.jpg");
    assert_eq!(members(&h, best), [now].into());
}

#[test]
fn a_photo_that_is_found_again_while_it_is_dragged_lands_where_it_is_now() {
    use crate::widget::AlbumPointer;
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    let other = album_named(&mut h, "Other");
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    h.relocate(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    h.send(Message::WindowFocused);
    let cell = h.app.library.shown()[shown(&h, "trip/IMG_1.jpg")];
    let at = |x| Some(Point::new(x, x));
    h.app.album_pointer_event(AlbumPointer::Press(at(10.0)));
    h.app.press_album_cell(cell);
    h.app
        .album_pointer_event(AlbumPointer::Move(at(60.0), None));
    assert!(h.app.album_drag.is_some());
    h.relocate(&mut keys);
    let release = AlbumPointer::Release(at(80.0), Some(other));
    let effects = h.app.album_pointer_event(release);
    h.perform(effects);
    let now = h.dir.path().join("archive/IMG_1.jpg");
    assert_eq!(members(&h, other), [now].into());
}

#[test]
fn a_photo_that_moved_unnoticed_is_followed_by_every_album_it_is_added_to() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    let other = album_named(&mut h, "Other");
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    h.relocate(&mut keys);
    let before = contents(&members(&h, id));
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.send(Message::AddToAlbum(id));
    h.send(Message::AddToAlbum(other));
    h.relocate(&mut keys);
    assert_eq!(contents(&members(&h, id)), before);
    let now = h.dir.path().join("archive/IMG_1.jpg");
    assert_eq!(members(&h, other), [now].into());
}

#[test]
fn a_photo_that_moved_after_it_was_removed_comes_back_with_the_undo() {
    let mut keys = Keys::new();
    let (mut h, id) = opened(&mut keys);
    let before = contents(&members(&h, id));
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.send(Message::RemoveFromAlbum);
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    come_back(&mut h, &mut keys);
    h.send(Message::UndoAlbumChange);
    h.relocate(&mut keys);
    assert_eq!(contents(&members(&h, id)), before);
}

#[test]
fn a_pair_stays_selected_open_and_rated_when_it_moves() {
    for raw_first in [true, false] {
        let mut keys = Keys::new();
        let (mut h, _) = opened_with_a_pair(&mut keys);
        let photo = h.app.library.shown()[shown(&h, "home/a.arw")];
        h.send(Message::CellOpened(photo));
        if !raw_first {
            h.key("r");
        }
        let half = if raw_first { "arw" } else { "jpg" };
        let open = |h: &Harness| h.app.viewer().map(|viewer| viewer.path.clone());
        assert_eq!(
            open(&h),
            Some(h.dir.path().join("home/a").with_extension(half))
        );
        // The names it gets put it elsewhere in the grid, so no other photo stands in for it.
        rename(&h, "home/a.arw", "z/zz.arw");
        rename(&h, "home/a.jpg", "z/zz.jpg");
        h.key("4");
        h.flush_writes();
        assert_eq!(h.app.saves.len(), 1, "there is nothing to save it beside");
        come_back(&mut h, &mut keys);
        h.flush_writes();
        let now = h.dir.path().join("z/zz.arw");
        assert_eq!(open(&h), Some(now.with_extension(half)));
        assert_eq!(h.app.viewer().unwrap().asset, photo);
        assert_eq!(selected_files(&h), [now]);
        assert_eq!(h.app.saves.len(), 0);
        h.send(Message::Refresh);
        h.relocate(&mut keys);
        assert_eq!(rating_of(&h, "z/zz.arw"), 4);
    }
}

#[test]
fn a_pair_of_which_an_album_holds_the_jpeg_too_is_one_photo_only_while_both_came_along() {
    for jpeg_came in [true, false] {
        let mut keys = Keys::new();
        let (mut h, _) = opened_with_a_pair(&mut keys);
        let jpeg = h.dir.path().join("home/a.jpg");
        let other = album_named(&mut h, "JPEGs");
        let albums = &mut h.app.config.organization.albums;
        let album = albums.iter_mut().find(|album| album.id == other).unwrap();
        album.kind = AlbumKind::Manual {
            members: [jpeg].into(),
        };
        h.send(Message::SelectSource(ActiveSource::AllPhotos));
        h.relocate(&mut keys);
        let photo = h.app.library.shown()[shown(&h, "home/a.arw")];
        rename(&h, "home/a.arw", "archive/a.arw");
        if jpeg_came {
            rename(&h, "home/a.jpg", "archive/a.jpg");
        } else {
            new_picture(&h, "archive/a.jpg");
        }
        come_back(&mut h, &mut keys);
        h.send(Message::Refresh);
        h.relocate(&mut keys);
        let now = h.app.library.shown()[shown(&h, "archive/a.arw")];
        assert_eq!(now == photo, jpeg_came);
    }
}

#[test]
fn a_rating_of_a_pair_goes_with_the_raw_when_that_moved_alone() {
    let mut keys = Keys::new();
    let (mut h, _) = opened_with_a_pair(&mut keys);
    h.click(shown(&h, "home/a.arw"), Mods::NONE);
    rename(&h, "home/a.arw", "archive/a.arw");
    h.key("4");
    h.flush_writes();
    come_back(&mut h, &mut keys);
    h.flush_writes();
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    assert_eq!((rating_of(&h, "archive/a.arw"), h.app.saves.len()), (4, 0));
}

#[test]
fn a_photo_moved_over_one_on_screen_does_not_keep_the_thumbnail_of_that_one() {
    let mut keys = Keys::new();
    let mut h = world();
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    album_of(&mut h, &mut keys, "home/a.jpg", "Two");
    let [photo] = *h.app.library.shown() else {
        panic!()
    };
    let ticket = h.ticket(photo);
    h.send(Message::Thumb {
        ticket,
        id: photo,
        result: Ok(picture(0)),
    });
    assert!(matches!(h.app.thumbs.get(&photo), Some(Thumb::Ready(_))));
    rename(&h, "trip/IMG_1.jpg", "home/a.jpg");
    come_back(&mut h, &mut keys);
    let [there] = *h.app.library.shown() else {
        panic!()
    };
    assert!(
        !matches!(h.app.thumbs.get(&there), Some(Thumb::Ready(_))),
        "the picture of the photo that is gone"
    );
}

#[test]
fn a_name_that_was_taken_is_told_again_when_the_look_that_found_it_was_not_heard() {
    let mut keys = Keys::new();
    let mut h = world();
    let first = album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "Two");
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    new_picture(&h, "trip/IMG_1.jpg");
    h.send(Message::WindowFocused);
    let unheard = h.relocations.pop().unwrap();
    keys.file.carry_out(unheard, &mut |_| {});
    let warning = format!(
        "Another file took the name of {}, which is now {}. Check your albums.",
        h.dir.path().join("trip/IMG_1.jpg").display(),
        h.dir.path().join("archive/IMG_1.jpg").display(),
    );
    for told in [Some(warning.as_str()), None, None] {
        keys.restart();
        h.send(Message::DismissNotice);
        come_back(&mut h, &mut keys);
        assert_eq!(h.app.notice_words(), told);
    }
    assert!(members(&h, first).contains(&h.dir.path().join("trip/IMG_1.jpg")));
}

#[test]
fn a_photo_that_took_a_name_and_could_not_go_to_the_trash_is_not_exchanged_for_the_first() {
    let mut keys = Keys::new();
    let mut h = world();
    let id = album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    rename(&h, "trip/IMG_1.jpg", "archive/first.jpg");
    new_picture(&h, "trip/IMG_1.jpg");
    come_back(&mut h, &mut keys);
    let sent = ask_to_trash(&mut h, "trip/IMG_1.jpg");
    let stayed = TrashFailure {
        reason: "there is no Trash".into(),
        rescan: false,
    };
    h.send(Message::Trashed(vec![(sent[0], Err(stayed))]));
    h.relocate(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "trip/second.jpg");
    come_back(&mut h, &mut keys);
    let as_it_was = h.dir.path().join("trip/IMG_1.jpg");
    assert_eq!(members(&h, id), [as_it_was].into());
}

#[test]
fn of_two_copies_that_became_one_file_each_brings_the_rating_it_waited_with() {
    // The one that is rated, and the one that is open.
    for (rated, open) in [
        ("trip/IMG_1.jpg", None),
        ("home/copy.jpg", None),
        ("trip/IMG_1.jpg", Some("home/copy.jpg")),
        ("home/copy.jpg", Some("trip/IMG_1.jpg")),
        ("home/copy.jpg", Some("home/copy.jpg")),
    ] {
        let mut keys = Keys::new();
        let mut h = world();
        let at = |file: &str| h.dir.path().join(file);
        let (one, copy) = (at("trip/IMG_1.jpg"), at("home/copy.jpg"));
        fs::copy(&one, &copy).unwrap();
        h.send(Message::Refresh);
        album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "A");
        album_of(&mut h, &mut keys, "home/copy.jpg", "B");
        h.send(Message::SelectSource(ActiveSource::AllPhotos));
        h.relocate(&mut keys);
        rename(&h, "trip/IMG_1.jpg", "archive/one.jpg");
        fs::remove_file(copy).unwrap();
        h.click(shown(&h, rated), Mods::NONE);
        h.key("5");
        h.flush_writes();
        assert_eq!(h.app.saves.len(), 1);
        let open = open.map(|file| h.app.library.shown()[shown(&h, file)]);
        if let Some(photo) = open {
            h.send(Message::CellOpened(photo));
        }
        come_back(&mut h, &mut keys);
        h.flush_writes();
        assert_eq!(h.app.saves.len(), 0, "{rated} rated, {open:?} open");
        assert_eq!(h.app.viewer().map(|viewer| viewer.asset), open);
        h.send(Message::Refresh);
        h.relocate(&mut keys);
        assert_eq!(rating_of(&h, "archive/one.jpg"), 5);
        assert_eq!(h.app.library.shown().len(), 5, "it is shown once");
    }
}

#[test]
fn what_two_copies_waited_with_is_one_change_in_the_journal_too() {
    let mut keys = Keys::new();
    let mut h = world();
    let at = |file: &str| h.dir.path().join(file);
    let copy = at("home/copy.jpg");
    fs::copy(at("trip/IMG_1.jpg"), &copy).unwrap();
    h.send(Message::Refresh);
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "A");
    album_of(&mut h, &mut keys, "home/copy.jpg", "B");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/one.jpg");
    fs::remove_file(copy).unwrap();
    for (file, key) in [("trip/IMG_1.jpg", "5"), ("home/copy.jpg", "p")] {
        h.click(shown(&h, file), Mods::NONE);
        h.key(key);
        h.flush_writes();
    }
    assert_eq!(h.app.saves.len(), 2);
    come_back(&mut h, &mut keys);
    assert_eq!(h.app.saves.len(), 1);
    h.flush_writes();
    let photo = crema_library::asset_of(&h.dir.path().join("archive/one.jpg"));
    let sidecar = xmp::read(&photo.unwrap().unwrap()).unwrap();
    assert_eq!((sidecar.rating.stars(), sidecar.flag), (5, Flag::Picked));
    let Harness { data, journal, .. } = h;
    drop(journal);
    assert_eq!(Journal::open(data.path()).unwrap().found, []);
}

#[test]
fn a_photo_that_is_compared_with_its_copy_may_go() {
    let mut keys = Keys::new();
    let (mut h, _) = opened(&mut keys);
    let at = |file: &str| h.dir.path().join(file);
    let (photo, copy) = (at("trip/IMG_1.jpg"), at("trip/copy.jpg"));
    fs::copy(&photo, &copy).unwrap();
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.click(shown(&h, "trip/copy.jpg"), Mods::COMMAND);
    h.key("k");
    assert!(h.app.compare().is_some());
    fs::remove_file(photo).unwrap();
    come_back(&mut h, &mut keys);
    let open: Vec<_> = h.app.sessions().collect();
    assert!(open.iter().any(|viewer| viewer.path == copy));
    for viewer in open {
        assert!(h.app.library.asset(viewer.asset).is_some());
    }
}

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn pick(&mut self, sides: usize) -> usize {
        self.0 = (self.0)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % sides
    }
}

/// Moves up to three of the photos in `places`, or swaps the names of two, each with its
/// sidecar.
fn shuffle(places: &[PathBuf], dice: &mut Dice) {
    let sidecar = |photo: &Path| photo.with_extension("jpg.xmp");
    let rename = |from: &Path, to: &Path| {
        fs::rename(from, to).unwrap();
        if sidecar(from).exists() {
            fs::rename(sidecar(from), sidecar(to)).unwrap();
        }
    };
    for _ in 0..=dice.pick(3) {
        let from = &places[dice.pick(places.len())];
        let to = &places[dice.pick(places.len())];
        match (from.exists(), to.exists()) {
            (true, false) => rename(from, to),
            (true, true) if from != to => {
                let aside = from.with_file_name("aside.jpg");
                rename(from, &aside);
                rename(to, from);
                rename(&aside, to);
            }
            _ => {}
        }
    }
}

#[test]
fn however_photos_move_no_album_loses_one_or_gets_a_wrong_one_and_ratings_stay_theirs() {
    for seed in 0..8 {
        let mut dice = Dice(seed * 7919 + 13);
        let mut keys = Keys::new();
        let mut h = world();
        let mut stars = HashMap::new();
        for (n, (folder, name)) in (1_u8..).zip(
            FOLDERS
                .iter()
                .flat_map(|(folder, names)| names.iter().map(move |name| (folder, name))),
        ) {
            let file = format!("{folder}/{name}");
            h.click(shown(&h, &file), Mods::NONE);
            h.key(&n.to_string());
            stars.insert(fs::read(h.dir.path().join(file)).unwrap(), n);
        }
        h.flush_writes();
        let albums = [
            start_with_albums(&mut h, &mut keys),
            album_of(&mut h, &mut keys, "trip/IMG_2.jpg", "One"),
        ];
        let meant = albums.map(|id| contents(&members(&h, id)));
        fs::create_dir_all(h.dir.path().join("archive")).unwrap();
        let places: Vec<PathBuf> = ["trip", "home", "archive"]
            .iter()
            .flat_map(|folder| {
                ["IMG_1.jpg", "IMG_2.jpg", "IMG_3.jpg", "a.jpg", "b.jpg"]
                    .map(|name| h.dir.path().join(folder).join(name))
            })
            .collect();
        for step in 0..40 {
            let now = format!("seed {seed}, step {step}");
            shuffle(&places, &mut dice);
            let was = albums.map(|id| members(&h, id));
            h.send(match dice.pick(4) {
                0 => Message::Refresh,
                1 => Message::SelectSource(ActiveSource::Album(albums[dice.pick(2)])),
                2 => Message::SelectSource(ActiveSource::AllPhotos),
                _ => Message::WindowFocused,
            });
            h.relocate(&mut keys);
            for ((id, was), meant) in albums.iter().zip(was).zip(&meant) {
                let is = members(&h, *id);
                assert_eq!(is.len(), was.len(), "{now}");
                for path in is.difference(&was) {
                    let content = fs::read(path).unwrap();
                    assert!(meant.contains(&content), "{now}: {}", path.display());
                }
            }
            h.send(Message::Refresh);
            h.relocate(&mut keys);
            let mut seen = BTreeSet::new();
            for asset in h.app.library.assets() {
                let path = asset.primary().path();
                assert!(seen.insert(path), "{now}: {} twice", path.display());
                let meta = h.app.library.meta(asset.id()).unwrap();
                let stars = stars[&fs::read(path).unwrap()];
                assert_eq!(meta.rating.stars(), stars, "{now}: {}", path.display());
            }
        }
    }
}

#[test]
fn a_rating_that_waits_for_a_deleted_photo_does_not_go_to_an_album_photo_that_took_its_name() {
    let mut keys = Keys::new();
    let mut h = world();
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: true,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name("One".into())));
    h.send(Message::Action(Action::Confirm));
    h.relocate(&mut keys);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("5");
    h.flush_writes();
    fs::remove_file(h.dir.path().join("trip/IMG_2.jpg")).unwrap();
    h.click(shown(&h, "trip/IMG_2.jpg"), Mods::NONE);
    h.key("1");
    h.flush_writes();
    assert_eq!(h.app.saves.failed().count(), 1);
    rename(&h, "trip/IMG_1.jpg", "trip/IMG_2.jpg");
    rename(&h, "trip/IMG_1.jpg.xmp", "trip/IMG_2.jpg.xmp");
    come_back(&mut h, &mut keys);
    h.flush_writes();
    assert_eq!(rating_of(&h, "trip/IMG_2.jpg"), 5);
}

#[test]
fn a_rating_that_waits_for_a_deleted_photo_does_not_go_to_a_new_one_of_its_name() {
    let mut h = world();
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    fs::remove_file(h.dir.path().join("trip/IMG_1.jpg")).unwrap();
    h.key("1");
    h.flush_writes();
    assert_eq!(h.app.saves.failed().count(), 1);
    new_picture(&h, "trip/IMG_1.jpg");
    h.send(Message::WindowFocused);
    h.send(Message::Refresh);
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
    assert!(!h.dir.path().join("trip/IMG_1.jpg.xmp").exists());
}

/// The photo of an album has left, and Crema has found it elsewhere. Before it hears so, a new
/// photo that took the name is in the window and is rated. Returns what it is about to hear.
fn followed_by_another(keys: &mut Keys) -> (Harness, Vec<relocator::Heard>) {
    let mut h = world();
    album_of(&mut h, keys, "trip/IMG_1.jpg", "One");
    album_of(&mut h, keys, "home/a.jpg", "Two");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(keys);
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    let effects = h.app.update(Message::WindowFocused);
    let (looks, rest): (Vec<_>, Vec<_>) = effects
        .into_iter()
        .partition(|effect| matches!(effect, Effect::Relocate(_)));
    let mut heard = Vec::new();
    for look in looks {
        let Effect::Relocate(order) = look else {
            unreachable!()
        };
        keys.file.carry_out(order, &mut |word| heard.push(word));
    }
    new_picture(&h, "trip/IMG_1.jpg");
    h.perform(rest);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("4");
    (h, heard)
}

#[test]
fn a_photo_that_took_the_name_of_one_that_left_keeps_its_place_and_its_rating() {
    for saved in [false, true] {
        let mut keys = Keys::new();
        let (mut h, heard) = followed_by_another(&mut keys);
        if saved {
            h.flush_writes();
        }
        let id = h.app.selection.focus();
        for word in heard {
            h.send(Message::Relocated(word));
        }
        assert_eq!(h.app.selection.focus(), id);
        assert_eq!(rating_of(&h, "trip/IMG_1.jpg"), 4, "saved: {saved}");
        h.relocate(&mut keys);
        h.flush_writes();
        assert!(h.dir.path().join("trip/IMG_1.jpg.xmp").is_file());
        assert!(!h.dir.path().join("archive/IMG_1.jpg.xmp").exists());
    }
}

#[test]
fn an_unsaved_rating_of_a_photo_out_of_sight_does_not_follow_the_one_that_had_its_name() {
    let mut keys = Keys::new();
    let (mut h, heard) = followed_by_another(&mut keys);
    let two = h.app.config.organization.albums.last().unwrap().id;
    h.send(Message::SelectSource(ActiveSource::Album(two)));
    for word in heard {
        h.send(Message::Relocated(word));
    }
    h.relocate(&mut keys);
    h.flush_writes();
    assert!(h.dir.path().join("trip/IMG_1.jpg.xmp").is_file());
    assert!(!h.dir.path().join("archive/IMG_1.jpg.xmp").exists());
}

#[test]
fn an_unsaved_rating_of_a_photo_out_of_sight_that_is_gone_does_not_follow_the_one_before() {
    let mut keys = Keys::new();
    let (mut h, _) = followed_by_another(&mut keys);
    fs::remove_file(h.dir.path().join("trip/IMG_1.jpg")).unwrap();
    let two = h.app.config.organization.albums.last().unwrap().id;
    h.send(Message::SelectSource(ActiveSource::Album(two)));
    h.relocate(&mut keys);
    let one = h.app.config.organization.albums[0].id;
    let now = h.dir.path().join("archive/IMG_1.jpg");
    assert_eq!(members(&h, one), [now].into());
    h.flush_writes();
    assert!(!h.dir.path().join("archive/IMG_1.jpg.xmp").exists());
}

#[test]
fn a_photo_that_was_touched_before_it_moved_keeps_its_unsaved_rating() {
    let mut keys = Keys::new();
    let mut h = world();
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    let photo = h.dir.path().join("trip/IMG_1.jpg");
    fs::write(&photo, fs::read(&photo).unwrap()).unwrap();
    // The window reads it again. It moves before the look for albums gets to it.
    h.send(Message::WindowFocused);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("4");
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    h.relocate(&mut keys);
    assert_eq!(rating_of(&h, "archive/IMG_1.jpg"), 4);
    h.flush_writes();
    assert!(h.dir.path().join("archive/IMG_1.jpg.xmp").is_file());
}

#[test]
fn a_change_left_behind_by_a_move_is_dropped_once_its_own_photo_is_rated_again() {
    let mut keys = Keys::new();
    let mut h = world();
    let at = |file: &str| h.dir.path().join(file);
    let (photo, side) = (at("trip/IMG_1.jpg"), at("trip/IMG_1.jpg.xmp"));
    let away = h.dir.path().with_extension("away");
    fs::create_dir(&side).unwrap();
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("5");
    h.flush_writes();
    fs::remove_dir(&side).unwrap();
    // Another photo takes the name, joins an album and moves on.
    fs::rename(&photo, &away).unwrap();
    new_picture(&h, "trip/IMG_1.jpg");
    h.send(Message::WindowFocused);
    h.key("Escape");
    assert_eq!(h.app.recovering().rows().len(), 1);
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    rename(&h, "trip/IMG_1.jpg", "archive/IMG_1.jpg");
    come_back(&mut h, &mut keys);
    // The first photo is back and is rated before Crema looked at what waits for it.
    fs::rename(&away, &photo).unwrap();
    h.looks = Some(Vec::new());
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("2");
    h.flush_writes();
    h.look();
    assert_eq!(h.app.dialog, None);
    assert!(h.app.recovering().rows().is_empty());
    assert_eq!(rating_of(&h, "trip/IMG_1.jpg"), 2);
}

/// IMG_1 (5 stars, exposure 0.25) and then IMG_2 (1 star, exposure 1.0) are saved. IMG_2 is
/// deleted and IMG_1 renamed to its name with its sidecar, all in one session.
fn renamed_over_a_deleted_one() -> Harness {
    let mut keys = Keys::new();
    let mut h = world();
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    for (file, key, ev) in [("trip/IMG_1.jpg", "5", 0.25), ("trip/IMG_2.jpg", "1", 1.0)] {
        h.click(shown(&h, file), Mods::NONE);
        h.key(key);
        let id = h.app.library.shown()[shown(&h, file)];
        h.send(Message::CellOpened(id));
        h.load();
        h.send(Message::SetKnob(Knob::Exposure, ev));
        h.send(Message::SlideReleased);
        h.key("Escape");
        h.flush_writes();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(h.app.saves.is_empty());
    let at = |file: &str| h.dir.path().join(file);
    fs::remove_file(at("trip/IMG_2.jpg")).unwrap();
    fs::remove_file(at("trip/IMG_2.jpg.xmp")).unwrap();
    rename(&h, "trip/IMG_1.jpg", "trip/IMG_2.jpg");
    rename(&h, "trip/IMG_1.jpg.xmp", "trip/IMG_2.jpg.xmp");
    come_back(&mut h, &mut keys);
    h
}

#[test]
fn a_photo_renamed_over_a_deleted_one_shows_its_own_rating() {
    let h = renamed_over_a_deleted_one();
    assert_eq!(rating_of(&h, "trip/IMG_2.jpg"), 5);
}

#[test]
fn an_edit_after_a_rename_over_a_deleted_photo_does_not_save_the_edits_of_that_one() {
    let mut h = renamed_over_a_deleted_one();
    let id = h.app.library.shown()[shown(&h, "trip/IMG_2.jpg")];
    h.send(Message::CellOpened(id));
    h.load();
    h.send(Message::SetKnob(Knob::Contrast, 0.3));
    h.send(Message::SlideReleased);
    h.flush_writes();
    let asset = crema_library::asset_of(&h.dir.path().join("trip/IMG_2.jpg"));
    let side = xmp::read(&asset.unwrap().unwrap()).unwrap();
    let edits = side.edits.unwrap();
    assert_eq!(edits.tone.params.exposure_ev, 0.25);
}

#[test]
fn a_waiting_rating_of_a_deleted_photo_stays_off_the_album_photo_while_the_journal_fails() {
    let mut keys = Keys::new();
    let mut h = world();
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("5");
    h.flush_writes();
    h.answers = false;
    let failing = journaler::Heard::Recording(Err("another Crema is open".into()));
    h.send(Message::Journal(failing));
    fs::remove_file(h.dir.path().join("trip/IMG_2.jpg")).unwrap();
    h.click(shown(&h, "trip/IMG_2.jpg"), Mods::NONE);
    h.key("1");
    h.flush_writes();
    assert_eq!(h.app.saves.failed().count(), 1);
    rename(&h, "trip/IMG_1.jpg", "trip/IMG_2.jpg");
    rename(&h, "trip/IMG_1.jpg.xmp", "trip/IMG_2.jpg.xmp");
    come_back(&mut h, &mut keys);
    h.flush_writes();
    let asset = crema_library::asset_of(&h.dir.path().join("trip/IMG_2.jpg"));
    let side = xmp::read(&asset.unwrap().unwrap()).unwrap();
    assert_eq!(side.rating.stars(), 5);
}

#[test]
fn a_change_that_was_set_apart_does_not_follow_a_photo_that_was_rewritten_since() {
    let mut keys = Keys::new();
    let mut h = world();
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    let photo = h.dir.path().join("trip/IMG_1.jpg");
    let side = h.dir.path().join("trip/IMG_1.jpg.xmp");
    fs::create_dir(&side).unwrap();
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("4");
    h.flush_writes();
    assert_eq!(h.app.saves.failed().count(), 1);
    fs::remove_dir(&side).unwrap();
    // Something touches the file: same content, new time.
    let bytes = fs::read(&photo).unwrap();
    fs::write(&photo, bytes).unwrap();
    come_back(&mut h, &mut keys);
    // No look and no answer of the journal comes in between.
    h.looks = Some(Vec::new());
    h.answers = false;
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
    assert!(h.app.saves.is_empty());
    rename(&h, "trip/IMG_1.jpg", "archive/one.jpg");
    come_back(&mut h, &mut keys);
    h.look();
    let rows = h.app.recovering().rows();
    let at: Vec<&Path> = rows.iter().map(|row| row.photo.as_path()).collect();
    let old = h.dir.path().join("trip/IMG_1.jpg");
    assert_eq!(at, [old], "it may have been another photo: {rows:?}");
}

#[test]
fn what_waits_for_a_photo_does_not_follow_another_one() {
    let mut keys = Keys::new();
    let mut h = world();
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    // IMG_2 is rated while it is away.
    let away = TempDir::new("other-away");
    let (home, away) = (
        h.dir.path().join("trip/IMG_2.jpg"),
        away.path().join("2.jpg"),
    );
    fs::rename(&home, &away).unwrap();
    h.click(shown(&h, "trip/IMG_2.jpg"), Mods::NONE);
    h.key("5");
    h.flush_writes();
    // IMG_1 has its name for a while, and is followed there and away again.
    rename(&h, "trip/IMG_1.jpg", "trip/IMG_2.jpg");
    come_back(&mut h, &mut keys);
    h.flush_writes();
    rename(&h, "trip/IMG_2.jpg", "trip/IMG_9.jpg");
    come_back(&mut h, &mut keys);
    fs::rename(&away, &home).unwrap();
    come_back(&mut h, &mut keys);
    h.key("Escape");
    h.send(Message::Refresh);
    h.relocate(&mut keys);
    let album = h.app.config.organization.albums[0].id;
    assert_eq!(
        members(&h, album),
        [h.dir.path().join("trip/IMG_9.jpg")].into()
    );
    assert_eq!(rating_of(&h, "trip/IMG_9.jpg"), 0);
    assert_eq!(rating_of(&h, "trip/IMG_2.jpg"), 5);
    assert!(h.app.recovering().rows().is_empty());
}

/// Rated at the place it had left, then rated anew and saved where it is, then moved again.
#[test]
fn an_older_rating_does_not_follow_a_photo_over_a_newer_one() {
    let mut keys = Keys::new();
    let mut h = world();
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/one.jpg");
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    h.key("3");
    h.flush_writes();
    assert_eq!(h.app.saves.len(), 1, "it is not there any more");
    // The window shows the photo where it is, before the album was looked after.
    h.send(Message::Refresh);
    h.click(shown(&h, "archive/one.jpg"), Mods::NONE);
    h.key("1");
    h.flush_writes();
    let on_disk = |h: &Harness, file: &str| {
        let photo = crema_library::asset_of(&h.dir.path().join(file))
            .unwrap()
            .unwrap();
        xmp::read(&photo).unwrap().rating.stars()
    };
    assert_eq!(on_disk(&h, "archive/one.jpg"), 1);
    h.relocate(&mut keys);
    come_back(&mut h, &mut keys);
    h.flush_writes();
    let rows = h.app.recovering().rows();
    assert_eq!(
        on_disk(&h, "archive/one.jpg"),
        1,
        "the 1 was decided last; {rows:?}"
    );
}

/// Rates the photo at `trip/IMG_1.jpg`, which has left for `archive/one.jpg`, does `then` with
/// it there, and has the album find the move.
fn decided_at_both(first: impl Fn(&mut Harness), then: impl Fn(&mut Harness)) -> Harness {
    let mut keys = Keys::new();
    let mut h = world();
    album_of(&mut h, &mut keys, "trip/IMG_1.jpg", "One");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    rename(&h, "trip/IMG_1.jpg", "archive/one.jpg");
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    first(&mut h);
    h.flush_writes();
    h.send(Message::Refresh);
    h.click(shown(&h, "archive/one.jpg"), Mods::NONE);
    then(&mut h);
    h.flush_writes();
    h.relocate(&mut keys);
    come_back(&mut h, &mut keys);
    h.flush_writes();
    h
}

#[test]
fn a_change_that_nothing_saved_since_contradicts_follows_a_photo() {
    let h = decided_at_both(
        |h| {
            h.key("p");
        },
        |h| h.key("1"),
    );
    let photo = crema_library::asset_of(&h.dir.path().join("archive/one.jpg"));
    let side = xmp::read(&photo.unwrap().unwrap()).unwrap();
    assert_eq!((side.rating.stars(), side.flag), (1, Flag::Picked));
}

#[test]
fn edits_older_than_those_saved_since_are_asked_about_when_a_photo_is_followed() {
    let edit = |h: &mut Harness, value: f32| {
        let id = h.app.selection.focus().unwrap();
        h.send(Message::CellOpened(id));
        h.send(Message::SetKnob(Knob::Exposure, value));
        h.key("Escape");
    };
    let h = decided_at_both(|h| edit(h, 0.5), |h| edit(h, 1.5));
    let photo = crema_library::asset_of(&h.dir.path().join("archive/one.jpg"));
    let side = xmp::read(&photo.unwrap().unwrap()).unwrap();
    assert_eq!(side.edits.unwrap().tone.params.exposure_ev, 1.5);
    let rows = h.app.recovering().rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].usable);
    let now = h.dir.path().join("archive/one.jpg");
    assert_eq!(rows[0].photo, now);
    let rows = h.crash().app.recovering().rows();
    assert!(rows.len() == 1 && rows[0].usable, "{rows:?}");
    assert_eq!(rows[0].photo, now, "the journal knows where it is");
}

#[test]
fn a_rating_that_a_newer_unsaved_one_replaces_is_not_asked_about_when_a_photo_is_followed() {
    let mut h = decided_at_both(
        |h| {
            h.key("3");
        },
        |h| {
            h.key("1");
            h.flush_writes();
            h.key("5");
            h.writes.clear();
        },
    );
    h.flush_writes();
    let photo = crema_library::asset_of(&h.dir.path().join("archive/one.jpg"));
    let side = xmp::read(&photo.unwrap().unwrap()).unwrap();
    assert_eq!(side.rating.stars(), 5);
    let rows = h.app.recovering().rows();
    assert!(rows.is_empty() && h.app.recovering().is_empty(), "{rows:?}");
}

#[test]
fn a_rating_that_waited_does_not_go_over_the_one_a_photo_comes_back_with() {
    let mut keys = Keys::new();
    let mut h = world();
    h.click(shown(&h, "trip/IMG_1.jpg"), Mods::NONE);
    rename(&h, "trip/IMG_1.jpg", "archive/one.jpg");
    h.key("4");
    h.flush_writes();
    h.send(Message::Refresh);
    h.click(shown(&h, "archive/one.jpg"), Mods::NONE);
    h.key("2");
    h.flush_writes();
    rename(&h, "archive/one.jpg", "trip/IMG_1.jpg");
    rename(&h, "archive/one.jpg.xmp", "trip/IMG_1.jpg.xmp");
    come_back(&mut h, &mut keys);
    let &(round, _) = h.retries.last().unwrap();
    h.send(Message::RetryWrites(round));
    h.flush_writes();
    assert!(h.app.dialog.is_some(), "it asks");
    h.key("Escape");
    h.send(Message::Refresh);
    assert_eq!(rating_of(&h, "trip/IMG_1.jpg"), 2);
    let rows = h.app.recovering().rows();
    assert!(rows.len() == 1 && rows[0].usable, "{rows:?}");
}

/// Photos move, are rated wherever the window shows them and are written into by another
/// program, and writes fail and come late. Returns how many photos have their last rating and
/// for how many it is kept to be asked about.
fn moving_story(seed: u64) -> (usize, usize) {
    let mut dice = Dice(seed.wrapping_mul(7919) + 13);
    let mut keys = Keys::new();
    let mut h = {
        let dir = TempDir::new("moving");
        let mut n = 0_u8;
        for (folder, names) in FOLDERS {
            fs::create_dir_all(dir.path().join(folder)).unwrap();
            for name in names {
                n += 1;
                let path = dir.path().join(folder).join(name);
                image::RgbImage::from_pixel(8, 8, image::Rgb([n * 40, 255 - n * 30, n * 7]))
                    .save(&path)
                    .unwrap();
                let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + u64::from(n));
                fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(time)
                    .unwrap();
            }
        }
        Harness::open(dir)
    };
    let albums = [
        start_with_albums(&mut h, &mut keys),
        album_of(&mut h, &mut keys, "trip/IMG_2.jpg", "One"),
    ];
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.relocate(&mut keys);
    fs::create_dir_all(h.dir.path().join("archive")).unwrap();
    let places: Vec<PathBuf> = ["trip", "home", "archive"]
        .iter()
        .flat_map(|folder| {
            ["IMG_1.jpg", "IMG_2.jpg", "IMG_3.jpg", "a.jpg", "b.jpg"]
                .map(|name| h.dir.path().join(folder).join(name))
        })
        .collect();
    let stamp = |p: &Path| FileStamp::read(p).unwrap();
    let mut whose: Vec<(FileStamp, Vec<u8>)> = Vec::new();
    let mut told: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
    for place in places.iter().filter(|p| p.exists()) {
        let bytes = fs::read(place).unwrap();
        whose.push((stamp(place), bytes.clone()));
        told.insert(bytes, vec![0]);
    }
    let check = |told: &HashMap<Vec<u8>, Vec<u8>>, now: &str| {
        for place in places.iter().filter(|p| p.exists()) {
            let asset = crema_library::asset_of(place).unwrap().unwrap();
            let stars = xmp::read(&asset).unwrap().rating.stars();
            let all = &told[&fs::read(place).unwrap()];
            assert!(
                all.contains(&stars),
                "{now}: {} has {stars} of {all:?}",
                place.display()
            );
        }
    };
    for step in 0..40 {
        let now = format!("seed {seed}, step {step}");
        let event = dice.pick(12);
        match event {
            0 | 1 => shuffle(&places, &mut dice),
            2 => {
                while h.app.dialog.is_some() {
                    h.key("Escape");
                }
                h.send(Message::Refresh);
                h.relocate(&mut keys);
            }
            3 => {
                while h.app.dialog.is_some() {
                    h.key("Escape");
                }
                h.send(Message::SelectSource(ActiveSource::Album(
                    albums[dice.pick(2)],
                )));
                h.relocate(&mut keys);
            }
            4 => {
                while h.app.dialog.is_some() {
                    h.key("Escape");
                }
                h.send(Message::SelectSource(ActiveSource::AllPhotos));
                h.relocate(&mut keys);
            }
            5 | 6 => {
                h.send(Message::WindowFocused);
                h.relocate(&mut keys);
            }
            7 | 8 => {
                while h.app.dialog.is_some() {
                    h.key("Escape");
                }
                let shown = h.app.library.shown().to_vec();
                if shown.is_empty() {
                    continue;
                }
                let id = shown[dice.pick(shown.len())];
                let file = h.app.library.file(id).unwrap();
                let bytes = whose
                    .iter()
                    .find(|(f, _)| f.same_file(file))
                    .unwrap()
                    .1
                    .clone();
                let stars = 1 + dice.pick(5) as u8;
                told.get_mut(&bytes).unwrap().push(stars);
                h.send(Message::CellPressed(id));
                h.key(&stars.to_string());
            }
            9 => h.flush_writes(),
            10 => {
                if let Some(&(round, _)) = h.retries.last() {
                    h.send(Message::RetryWrites(round));
                }
            }
            _ => {
                let there: Vec<&PathBuf> = places.iter().filter(|p| p.exists()).collect();
                let place = there[dice.pick(there.len())];
                let bytes = fs::read(place).unwrap();
                std::thread::sleep(Duration::from_millis(2));
                fs::write(place, &bytes).unwrap();
                whose.push((stamp(place), bytes));
            }
        }
        check(&told, &now);
    }
    for _ in 0..4 {
        while h.app.dialog.is_some() {
            h.key("Escape");
        }
        h.send(Message::SelectSource(ActiveSource::AllPhotos));
        h.relocate(&mut keys);
        h.send(Message::WindowFocused);
        h.relocate(&mut keys);
        if let Some(&(round, _)) = h.retries.last() {
            h.send(Message::RetryWrites(round));
        }
        h.flush_writes();
    }
    check(&told, &format!("seed {seed}, the end"));
    let unsaved = h.app.saves.len();
    let Harness { data, journal, .. } = h;
    drop(journal);
    let found = open_journal(data.path()).found;
    let (mut saved, mut kept) = (0, 0);
    for place in places.iter().filter(|p| p.exists()) {
        let asset = crema_library::asset_of(place).unwrap().unwrap();
        let stars = xmp::read(&asset).unwrap().rating.stars();
        let bytes = fs::read(place).unwrap();
        let last = *told[&bytes].last().unwrap();
        if stars == last {
            saved += 1;
            continue;
        }
        let key = crema_library::PhotoKey::of(place).unwrap();
        let its = |k: &&Kept| {
            whose
                .iter()
                .any(|(f, b)| *b == bytes && k.matches_photo(*f, Some(key)))
        };
        let is_kept = found
            .iter()
            .filter(its)
            .any(|k| k.change.rating.is_some_and(|r| r.stars() == last));
        assert!(
            is_kept,
            "seed {seed}: {} has {stars}, decided {:?}, {unsaved} unsaved, {found:#?}",
            place.display(),
            told[&bytes]
        );
        kept += 1;
    }
    (saved, kept)
}

#[test]
fn a_rating_given_while_photos_move_stays_with_its_photo_and_no_older_one_replaces_it() {
    let (mut saved, mut kept) = (0, 0);
    for seed in 0..150_u64 {
        let (now, open) = moving_story(seed);
        saved += now;
        kept += open;
    }
    assert!(saved > 400 && kept > 20, "{saved} saved, {kept} kept");
}
