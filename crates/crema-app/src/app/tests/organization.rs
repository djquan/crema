use super::*;
use crema_core::{KeywordPath, PhotoType};
use crema_library::{ActiveSource, AlbumId, AlbumKind, SmartRules};

fn photos() -> Harness {
    Harness::generated(&["a/one.jpg", "b/two.jpg"])
}

fn create(h: &mut Harness, name: &str, smart: bool, selection: bool) -> AlbumId {
    h.send(Message::NewAlbum {
        smart,
        from_selection: selection,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name(name.into())));
    h.send(Message::Action(Action::Confirm));
    h.app.config.organization.albums.last().unwrap().id
}

fn restart(h: &mut Harness) {
    let path = h.dir.path().join("settings/config.toml");
    h.app.config.save(&path).unwrap();
    let loaded = Config::load(&path);
    assert_eq!(loaded.notice, None);
    let (app, effects) = App::new(loaded.config, Vec::new(), WINDOW);
    h.app = app;
    h.perform(effects);
}

#[test]
fn a_manual_album_keeps_cross_folder_members_on_restart_without_writing_photos() {
    let mut h = photos();
    let one = h.dir.path().join("a/one.jpg");
    let two = h.dir.path().join("b/two.jpg");
    let original = [fs::read(&one).unwrap(), fs::read(&two).unwrap()];
    let id = create(&mut h, "Travel", false, false);
    assert!(h.app.library.shown().is_empty());
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.key("cmd+a");
    h.send(Message::AddToAlbum(id));
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    assert_eq!(h.app.library.shown().len(), 2);
    restart(&mut h);
    assert_eq!(h.app.source, Some(ActiveSource::Album(id)));
    assert_eq!(h.app.library.shown().len(), 2);
    h.send(Message::RemoveFolder(0));
    assert_eq!(
        h.app.library.shown().len(),
        2,
        "manual membership outlives configured roots"
    );
    h.click(0, Mods::NONE);
    h.send(Message::RemoveFromAlbum);
    assert_eq!(h.app.library.shown().len(), 1);
    restart(&mut h);
    assert_eq!(h.app.library.shown().len(), 1);
    assert_eq!([fs::read(&one).unwrap(), fs::read(&two).unwrap()], original);
    assert!(!one.with_extension("xmp").exists());
    assert!(!two.with_extension("xmp").exists());
}

#[test]
fn create_from_selection_rename_and_delete_only_change_album_definitions() {
    let mut h = photos();
    h.click(0, Mods::NONE);
    let id = create(&mut h, "First", false, true);
    assert_eq!(h.app.library.shown().len(), 1);
    h.send(Message::EditAlbum(id));
    h.send(Message::AlbumEdit(AlbumEdit::Name("Renamed".into())));
    h.send(Message::Action(Action::Confirm));
    restart(&mut h);
    assert_eq!(h.app.config.organization.album(id).unwrap().name, "Renamed");
    h.send(Message::DeleteAlbum(id));
    h.send(Message::Action(Action::Cancel));
    assert!(h.app.config.organization.album(id).is_some());
    h.send(Message::DeleteAlbum(id));
    h.send(Message::Action(Action::Confirm));
    assert!(h.app.config.organization.album(id).is_none());
    assert_eq!(h.app.source, Some(ActiveSource::AllPhotos));
    assert_eq!(h.app.library.shown().len(), 2);
    assert!(h.dir.path().join("a/one.jpg").is_file());
    assert!(h.dir.path().join("b/two.jpg").is_file());
}

#[test]
fn missing_manual_members_are_named_and_retained_until_they_return() {
    let mut h = photos();
    h.key("cmd+a");
    let id = create(&mut h, "Offline", false, true);
    let photo = h.dir.path().join("a/one.jpg");
    let away = h.dir.path().join("one-away");
    fs::rename(&photo, &away).unwrap();
    h.send(Message::Refresh);
    assert_eq!(h.app.library.shown().len(), 1);
    assert!(h.app.scan_warnings.iter().any(|w| w.path == photo));
    let AlbumKind::Manual { members } = &h.app.config.organization.album(id).unwrap().kind else {
        panic!()
    };
    assert_eq!(members.len(), 2);
    fs::rename(&away, &photo).unwrap();
    h.send(Message::Refresh);
    assert_eq!(h.app.library.shown().len(), 2);
    assert!(h.app.scan_warnings.is_empty());
}

#[test]
fn finding_a_paired_jpeg_keeps_its_raw_and_does_not_match_standalone_jpegs() {
    let mut h = Harness::fixtures();
    h.send(Message::Search(".jpg".into()));
    h.send(Message::FileType(TypeChoice(Some(PhotoType::RawJpeg))));
    assert_eq!(h.names(), ["P8050110.ORF"]);
    h.send(Message::FileType(TypeChoice(Some(PhotoType::Jpeg))));
    assert_eq!(h.names(), ["IMG_4002.JPG"]);
    h.send(Message::FileType(TypeChoice(Some(PhotoType::Raw))));
    assert!(h.names().is_empty());
    h.send(Message::Search(String::new()));
    assert_eq!(
        h.names(),
        [
            "DSC00294.ARW",
            "IMG_4095.DNG",
            "IMG_4103.DNG",
            "P8020007.ORF"
        ]
    );
    h.send(Message::ClearFilter);
    assert_eq!(h.names().len(), 7);
    assert!(h.writes.is_empty());
}

#[test]
fn file_type_filters_survive_restart_and_are_independent_of_saved_album_rules() {
    let mut h = Harness::generated(&["one.jpg", "two.png", "three.png"]);
    h.send(Message::FileType(TypeChoice(Some(PhotoType::Png))));
    let id = create(&mut h, "PNGs", true, false);
    h.send(Message::ClearFilter);
    assert_eq!(h.names(), ["three.png", "two.png"]);
    h.send(Message::FileType(TypeChoice(Some(PhotoType::Jpeg))));
    restart(&mut h);
    assert!(h.names().is_empty());
    h.send(Message::ClearFilter);
    assert_eq!(h.names(), ["three.png", "two.png"]);
    h.send(Message::EditAlbum(id));
    h.send(Message::AlbumEdit(AlbumEdit::FileType(TypeChoice(Some(
        PhotoType::Jpeg,
    )))));
    h.send(Message::Action(Action::Confirm));
    assert_eq!(h.names(), ["one.jpg"]);
    assert!(h.writes.is_empty());
}

#[test]
fn smart_rules_match_all_fields_and_grid_filters_do_not_rewrite_them() {
    let mut h = photos();
    h.click(0, Mods::NONE);
    h.key("4");
    h.key("p");
    h.send(Message::Keyword(KeywordEdit::Add(
        KeywordPath::parse("Place > New York USA").unwrap(),
    )));
    h.flush_writes();
    h.send(Message::NewAlbum {
        smart: true,
        from_selection: false,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name("Good".into())));
    h.send(Message::AlbumEdit(AlbumEdit::Rating(RuleRating::AtLeast(
        Rating::new(4).unwrap(),
    ))));
    h.send(Message::AlbumEdit(AlbumEdit::Flag(RuleFlag::Picked)));
    h.send(Message::AlbumEdit(AlbumEdit::Prefix("one".into())));
    h.send(Message::AlbumEdit(AlbumEdit::AddKeyword));
    h.send(Message::AlbumEdit(AlbumEdit::Keywords(
        0,
        "Place > New York USA".into(),
    )));
    h.send(Message::Action(Action::Confirm));
    let id = h.app.config.organization.albums.last().unwrap().id;
    assert_eq!(h.app.library.shown().len(), 1);
    h.send(Message::Search("two".into()));
    assert!(h.app.library.shown().is_empty());
    h.send(Message::Search(String::new()));
    assert_eq!(h.app.library.shown().len(), 1);
    h.send(Message::EditAlbum(id));
    h.send(Message::Action(Action::Confirm));
    let AlbumKind::Smart { rules } = &h.app.config.organization.album(id).unwrap().kind else {
        panic!()
    };
    assert_eq!(
        rules.keywords,
        BTreeSet::from([KeywordPath::parse("Place > New York USA").unwrap()])
    );
    h.click(0, Mods::NONE);
    h.key("3");
    assert!(
        h.app.library.shown().is_empty(),
        "an in-memory rating immediately leaves the saved rule"
    );
    h.send(Message::Refresh);
    assert!(
        h.app.library.shown().is_empty(),
        "a pending edit survives refresh"
    );
    h.flush_writes();
    restart(&mut h);
    assert!(h.app.library.shown().is_empty());
}

#[test]
fn unreadable_sidecars_cannot_falsely_match_an_unrated_smart_album() {
    let mut h = photos();
    fs::write(h.dir.path().join("a/one.jpg.xmp"), b"broken xml <").unwrap();
    let id = h
        .app
        .config
        .organization
        .create(
            "Unrated".into(),
            AlbumKind::Smart {
                rules: SmartRules {
                    rating: RatingFilter::Unrated,
                    ..SmartRules::default()
                },
            },
        )
        .unwrap();
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    assert_eq!(h.app.library.shown().len(), 1);
    assert!(
        h.app
            .scan_warnings
            .iter()
            .any(|w| w.path.ends_with("one.jpg.xmp"))
    );
}

#[test]
fn a_late_scan_cannot_undo_a_pending_or_just_saved_change() {
    let mut h = photos();
    let mut arrivals = Vec::new();
    crema_library::scan(&h.app.config.roots, |batch| {
        arrivals.extend(disk::arrivals(batch).0);
        ControlFlow::Continue(())
    });
    h.click(0, Mods::NONE);
    let id = h.app.selection.focus().unwrap();
    h.key("5");
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.send(Message::Scanned {
        generation: h.app.scan.generation,
        arrivals: arrivals.clone(),
        warnings: Vec::new(),
    });
    assert_eq!(h.app.library.meta(id).unwrap().rating.stars(), 5);
    h.flush_writes();
    h.send(Message::Scanned {
        generation: h.app.scan.generation,
        arrivals,
        warnings: Vec::new(),
    });
    assert_eq!(h.app.library.meta(id).unwrap().rating.stars(), 5);
}

#[test]
fn an_offline_folder_does_not_hold_back_changes_in_another_folder() {
    let mut h = photos();
    let missing = h.dir.path().join("a");
    let away = h.dir.path().join("away");
    fs::rename(&missing, &away).unwrap();
    h.send(Message::RootsChecked {
        generation: h.app.scan.generation,
        folders: Ok(vec![(missing.clone(), false)]),
        by: RootCheck::Focus,
    });
    let one = h.id("one.jpg");
    let two = h.id("two.jpg");
    h.send(Message::CellPressed(one));
    h.key("3");
    h.send(Message::CellPressed(two));
    h.key("4");
    assert!(
        !h.writes
            .iter()
            .any(|e| matches!(e, Effect::Write { id, .. } if *id == one))
    );
    assert!(
        h.writes
            .iter()
            .any(|e| matches!(e, Effect::Write { id, .. } if *id == two))
    );
    h.flush_writes();
    assert_eq!(h.app.library.meta(two).unwrap().rating.stars(), 4);
    assert!(h.app.saves.missing_folders.contains(&missing));
    fs::rename(&away, &missing).unwrap();
    h.send(Message::RootsChecked {
        generation: h.app.scan.generation,
        folders: Ok(vec![(missing, true)]),
        by: RootCheck::Focus,
    });
    h.flush_writes();
    assert_eq!(
        xmp::read(h.app.library.asset(one).unwrap())
            .unwrap()
            .rating
            .stars(),
        3
    );
    assert_eq!(
        xmp::read(h.app.library.asset(two).unwrap())
            .unwrap()
            .rating
            .stars(),
        4
    );
}

#[test]
fn picker_cancellation_and_stale_scan_failures_leave_the_current_source_unchanged() {
    let mut h = photos();
    let source = h.app.source.clone();
    assert!(
        h.app
            .update(Message::PickFolder)
            .iter()
            .any(|e| matches!(e, Effect::PickFolder))
    );
    assert!(h.app.update(Message::PickFolder).is_empty());
    assert!(h.app.update(Message::FolderPicked(Ok(None))).is_empty());
    assert_eq!(h.app.source, source);
    h.send(Message::ScanFailed {
        generation: h.app.scan.generation - 1,
        reason: "old error".into(),
    });
    assert!(h.app.notice.as_ref().is_none_or(|n| n.words != "old error"));
}

#[test]
fn newer_edit_schemas_do_not_hide_readable_smart_album_metadata() {
    let mut h = photos();
    fs::write(h.dir.path().join("a/one.jpg.xmp"), saving::NEWER_EDITS).unwrap();
    for rules in [
        SmartRules {
            name_prefix: "one".into(),
            ..SmartRules::default()
        },
        SmartRules {
            rating: RatingFilter::AtLeast(Rating::new(1).unwrap()),
            ..SmartRules::default()
        },
    ] {
        let id = h
            .app
            .config
            .organization
            .create("Readable".into(), AlbumKind::Smart { rules })
            .unwrap();
        h.send(Message::SelectSource(ActiveSource::Album(id)));
        assert_eq!(h.app.library.shown().len(), 1);
        assert!(
            h.app
                .scan_warnings
                .iter()
                .any(|w| w.path.ends_with("one.jpg.xmp"))
        );
    }
}

#[test]
fn filename_only_smart_rules_do_not_depend_on_a_readable_sidecar() {
    let mut h = photos();
    fs::write(h.dir.path().join("a/one.jpg.xmp"), b"broken xml <").unwrap();
    let id = h
        .app
        .config
        .organization
        .create(
            "Filename".into(),
            AlbumKind::Smart {
                rules: SmartRules {
                    name_prefix: "one".into(),
                    ..SmartRules::default()
                },
            },
        )
        .unwrap();
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    assert_eq!(h.app.library.shown().len(), 1);
    assert!(
        h.app
            .scan_warnings
            .iter()
            .any(|w| w.path.ends_with("one.jpg.xmp"))
    );
}

#[test]
fn scan_arrivals_keep_the_sidecar_timestamp_captured_with_the_read() {
    let h = photos();
    let asset = h.app.library.asset(h.id("one.jpg")).unwrap();
    let mut batches = Vec::new();
    crema_library::scan(&h.app.config.roots, |batch| {
        batches.push(batch);
        ControlFlow::Continue(())
    });
    xmp::write(
        asset,
        &SidecarChange {
            rating: Some(Rating::MAX),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert!(disk::sidecar_mtime(asset).is_some());
    let arrivals: Vec<_> = batches
        .into_iter()
        .flat_map(|batch| disk::arrivals(batch).0)
        .collect();
    let arrival = arrivals
        .iter()
        .find(|a| a.asset.id() == asset.id())
        .unwrap();
    assert_eq!(
        arrival.sidecar, None,
        "a later write must not lend its timestamp to old scan contents"
    );
    assert_eq!(arrival.meta.rating, Rating::UNRATED);
}

#[test]
fn refreshing_after_an_external_sidecar_deletion_adopts_the_deletion() {
    let mut h = photos();
    h.click(0, Mods::NONE);
    let id = h.app.selection.focus().unwrap();
    h.key("5");
    h.flush_writes();
    fs::remove_file(h.app.library.asset(id).unwrap().sidecar_path()).unwrap();
    h.send(Message::Refresh);
    assert_eq!(h.app.library.meta(id).unwrap().rating, Rating::UNRATED);
}

#[test]
fn smart_membership_updates_when_flags_and_keywords_are_changed_or_reread() {
    let mut h = photos();
    let wanted = KeywordPath::parse("Travel > Beach").unwrap();
    let id = h
        .app
        .config
        .organization
        .create(
            "Picked Beaches".into(),
            AlbumKind::Smart {
                rules: SmartRules {
                    flag: Some(Flag::Picked),
                    keywords: BTreeSet::from([wanted.clone()]),
                    ..SmartRules::default()
                },
            },
        )
        .unwrap();
    h.click(0, Mods::NONE);
    let photo = h
        .app
        .library
        .asset(h.app.selection.focus().unwrap())
        .unwrap()
        .clone();
    h.key("p");
    h.send(Message::Keyword(KeywordEdit::Add(wanted.clone())));
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    assert_eq!(h.app.library.shown().len(), 1);
    h.flush_writes();
    h.click(0, Mods::NONE);
    h.send(Message::Keyword(KeywordEdit::Remove(wanted.clone())));
    assert!(h.app.library.shown().is_empty());
    h.flush_writes();
    next_mtime();
    xmp::write(
        &photo,
        &SidecarChange {
            keywords: xmp::KeywordChange {
                add: BTreeSet::from([wanted]),
                remove: BTreeSet::new(),
            },
            ..SidecarChange::default()
        },
    )
    .unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.app.library.shown().len(), 1);
    h.click(0, Mods::NONE);
    h.key("u");
    assert!(h.app.library.shown().is_empty());
}

#[cfg(unix)]
#[test]
fn adding_a_folder_alias_selects_the_existing_canonical_root() {
    let mut h = photos();
    let alias_dir = TempDir::new("folder-alias");
    let alias = alias_dir.path().join("photos");
    std::os::unix::fs::symlink(h.dir.path(), &alias).unwrap();
    h.send(Message::FolderInput(alias.display().to_string()));
    h.send(Message::AddFolder);
    assert_eq!(h.app.config.roots.len(), 1);
    assert_eq!(h.app.config.roots[0].path, h.dir.path());
    assert_eq!(h.app.library.shown().len(), 2);
}

#[test]
fn a_settings_failure_can_be_retried_without_losing_the_album() {
    let mut h = photos();
    let id = create(&mut h, "Unsaved Album", false, false);
    h.send(Message::SettingsSaved(Err("read-only settings".into())));
    assert!(h.app.settings_error.is_some());
    h.saved.clear();
    h.send(Message::RetrySettings);
    assert!(h.saved.last().unwrap().organization.album(id).is_some());
    h.send(Message::SettingsSaved(Ok(())));
    assert!(h.app.settings_error.is_none());
    assert_eq!(
        h.app.notice.as_ref().unwrap().words,
        "Albums and settings saved"
    );
}

#[test]
fn an_external_unreadable_sidecar_leaves_smart_results_until_it_is_repaired() {
    let mut h = photos();
    h.click(0, Mods::NONE);
    let photo = h
        .app
        .library
        .asset(h.app.selection.focus().unwrap())
        .unwrap()
        .clone();
    h.key("5");
    h.flush_writes();
    let id = h
        .app
        .config
        .organization
        .create(
            "Rated".into(),
            AlbumKind::Smart {
                rules: SmartRules {
                    rating: RatingFilter::AtLeast(Rating::new(4).unwrap()),
                    ..SmartRules::default()
                },
            },
        )
        .unwrap();
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    assert_eq!(h.app.library.shown().len(), 1);
    fs::write(photo.sidecar_path(), b"broken xml <").unwrap();
    h.send(Message::WindowFocused);
    assert!(
        h.app.library.shown().is_empty(),
        "unknown ratings cannot satisfy saved rating rules"
    );
    assert_eq!(
        h.app.library.meta(photo.id()).unwrap().rating,
        Rating::MAX,
        "the last readable metadata is retained"
    );
    assert!(
        h.app
            .scan_warnings
            .iter()
            .any(|w| w.path == photo.sidecar_path())
    );
    fs::remove_file(photo.sidecar_path()).unwrap();
    xmp::write(
        &photo,
        &SidecarChange {
            rating: Some(Rating::MAX),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.app.library.shown().len(), 1);
    assert!(!h.app.unknown_metadata.contains(&photo.id()));
    assert!(
        !h.app
            .scan_warnings
            .iter()
            .any(|w| w.path == photo.sidecar_path())
    );
}

fn press_photo(h: &mut Harness, index: usize) {
    let id = h.app.library.shown()[index];
    h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Press(
        Some(Point::new(600.0, 200.0)),
    )));
    h.send(Message::CellPressed(id));
}

fn drop_photos(h: &mut Harness, target: Option<AlbumId>) {
    h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Release(
        Some(Point::new(100.0, 300.0)),
        target,
    )));
}

fn members(h: &Harness, id: AlbumId) -> BTreeSet<PathBuf> {
    match &h.app.config.organization.album(id).unwrap().kind {
        AlbumKind::Manual { members } => members.clone(),
        _ => panic!("expected manual album"),
    }
}

#[test]
fn dragging_a_selected_group_copies_membership_and_persists_without_changing_files() {
    let mut h = photos();
    let id = create(&mut h, "Trip", false, false);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    let one = h.dir.path().join("a/one.jpg");
    let two = h.dir.path().join("b/two.jpg");
    let sidecar = one.with_extension("xmp");
    fs::write(&sidecar, b"preserve an existing sidecar byte for byte").unwrap();
    let before = [
        fs::read(&one).unwrap(),
        fs::read(&two).unwrap(),
        fs::read(&sidecar).unwrap(),
    ];
    h.key("cmd+a");
    {
        use iced::advanced::{Layout, Shell, clipboard, layout, widget::Tree};
        use iced::{Element, Event, Rectangle, Size, Theme, mouse};

        let source = iced::widget::mouse_area(iced::widget::Space::new().width(100).height(40))
            .on_press(Message::CellPressed(h.app.library.shown()[0]));
        let target = crate::widget::album_target(
            iced::widget::Space::new().width(100).height(40),
            Message::AlbumTargetCandidate(id),
        );
        let renderer = crate::testing::renderer();
        let mut root: Element<'_, Message, Theme> = crate::widget::album_pointer(
            iced::widget::row![target, source],
            Message::AlbumPointer,
            |message| match message {
                Message::AlbumTargetCandidate(id) => Some(*id),
                _ => None,
            },
            false,
            false,
        )
        .into();
        let mut tree = Tree::new(&root);
        let size = Size::new(200.0, 40.0);
        let node = root.as_widget_mut().layout(
            &mut tree,
            &renderer,
            &layout::Limits::new(Size::ZERO, size),
        );
        let destination = Point::new(50.0, 20.0);
        let mut messages = Vec::new();
        for event in [
            mouse::Event::CursorMoved {
                position: Point::new(150.0, 20.0),
            },
            mouse::Event::ButtonPressed(mouse::Button::Left),
            mouse::Event::CursorMoved {
                position: destination,
            },
            mouse::Event::ButtonReleased(mouse::Button::Left),
        ] {
            root.as_widget_mut().update(
                &mut tree,
                &Event::Mouse(event),
                Layout::new(&node),
                mouse::Cursor::Available(destination),
                &renderer,
                &mut clipboard::Null,
                &mut Shell::new(&mut messages),
                &Rectangle::with_size(size),
            );
        }
        for message in messages {
            h.send(message);
        }
    }
    assert_eq!(
        h.app.selection.len(),
        2,
        "pressing a selected tile preserves the group"
    );
    assert_eq!(members(&h, id), BTreeSet::from([one.clone(), two.clone()]));
    assert_eq!(h.app.selection.len(), 2);
    assert_eq!(h.app.notice_words(), Some("Added 2 photos to Trip"));
    press_photo(&mut h, 0);
    drop_photos(&mut h, Some(id));
    assert_eq!(members(&h, id).len(), 2);
    assert_eq!(h.app.notice_words(), Some("Added 0 photos to Trip"));
    assert!(h.writes.is_empty());
    assert!(h.trash.is_empty());
    assert_eq!(
        [
            fs::read(one).unwrap(),
            fs::read(two).unwrap(),
            fs::read(sidecar).unwrap()
        ],
        before
    );
    restart(&mut h);
    assert_eq!(members(&h, id).len(), 2);
}

#[test]
fn an_ordinary_click_collapses_the_group_only_on_release_below_the_drag_threshold() {
    let mut h = photos();
    h.key("cmd+a");
    let chosen = h.app.library.shown()[0];
    press_photo(&mut h, 0);
    assert_eq!(h.app.selection.len(), 2);
    h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Release(
        Some(Point::new(605.0, 200.0)),
        None,
    )));
    assert_eq!(h.app.selection.len(), 1);
    assert!(h.app.selection.contains(chosen));
    assert!(h.app.album_drag.is_none());
}

#[test]
fn dragging_an_unselected_photo_copies_only_it_and_snapshots_the_payload_at_press() {
    let mut h = photos();
    let id = create(&mut h, "One", false, false);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.click(0, Mods::NONE);
    let chosen = h.app.library.shown()[1];
    let path = h
        .app
        .library
        .asset(chosen)
        .unwrap()
        .primary()
        .path()
        .to_path_buf();
    press_photo(&mut h, 1);
    assert_eq!(h.app.selection.len(), 1);
    assert!(h.app.selection.contains(chosen));
    h.app.selection.select_only(h.app.library.shown()[0]);
    h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Move(
        Some(Point::new(100.0, 300.0)),
        Some(id),
    )));
    assert_eq!(
        h.app.album_drag_words().as_deref(),
        Some("+ Add 1 photo to One")
    );
    drop_photos(&mut h, Some(id));
    assert_eq!(h.app.notice_words(), Some("Added 1 photo to One"));
    assert_eq!(members(&h, id), BTreeSet::from([path]));
}

#[test]
fn a_release_six_pixels_from_press_is_a_drag_even_without_a_move_event() {
    let mut h = photos();
    let id = create(&mut h, "Threshold", false, false);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    press_photo(&mut h, 0);
    h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Release(
        Some(Point::new(606.0, 200.0)),
        Some(id),
    )));
    assert_eq!(members(&h, id).len(), 1);
}

#[test]
fn smart_missing_and_protected_albums_refuse_dropped_membership() {
    let mut h = photos();
    let manual = create(&mut h, "Manual", false, false);
    let smart = create(&mut h, "Rules", true, false);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    let before = h.app.config.organization.clone();
    for target in [Some(smart), Some(AlbumId(u64::MAX)), None] {
        press_photo(&mut h, 0);
        drop_photos(&mut h, target);
        assert_eq!(h.app.config.organization, before);
        assert!(h.app.album_drag.is_none());
    }
    let config = h.dir.path().join("protected.toml");
    h.app.config.save(&config).unwrap();
    let text = fs::read_to_string(&config)
        .unwrap()
        .replace("version = 1", "version = 2");
    fs::write(&config, text).unwrap();
    h.app.config.organization = Config::load(&config).config.organization;
    assert!(h.app.config.organization.protected());
    let before = h.app.config.organization.clone();
    press_photo(&mut h, 0);
    drop_photos(&mut h, Some(manual));
    assert_eq!(h.app.config.organization, before);
}

#[test]
fn escape_focus_loss_cursor_loss_dialogs_and_source_changes_cancel_pending_drops() {
    for cancel in [
        Message::Action(Action::Cancel),
        Message::WindowUnfocused,
        Message::AlbumPointer(crate::widget::AlbumPointer::Cancel),
        Message::AlbumPointer(crate::widget::AlbumPointer::Move(None, None)),
        Message::ChooseAlbum,
        Message::Refresh,
        Message::SelectSource(ActiveSource::AllPhotos),
        Message::ToggleSidebar,
    ] {
        let mut h = photos();
        let id = create(&mut h, "Cancelled", false, false);
        h.send(Message::SelectSource(ActiveSource::AllPhotos));
        h.key("cmd+a");
        press_photo(&mut h, 0);
        h.send(cancel.clone());
        assert!(h.app.album_drag.is_none(), "{cancel:?}");
        drop_photos(&mut h, Some(id));
        assert!(members(&h, id).is_empty(), "{cancel:?}");
    }
}

#[test]
fn modified_clicks_keep_selection_semantics_and_double_click_opens_the_photo() {
    let mut h = photos();
    h.click(0, Mods::NONE);
    h.send(Message::Modifiers(Mods {
        command: true,
        ..Mods::NONE
    }));
    press_photo(&mut h, 1);
    assert_eq!(h.app.selection.len(), 2);
    assert!(h.app.album_drag.is_none());
    h.send(Message::Modifiers(Mods::NONE));
    press_photo(&mut h, 0);
    let chosen = h.app.library.shown()[0];
    h.send(Message::CellOpened(chosen));
    assert!(matches!(h.app.route, Route::Viewer(_)));
    assert!(h.app.album_drag.is_none());
    assert!(h.app.album_pointer.is_none());
}

#[test]
fn renaming_a_background_album_preserves_the_current_source_and_selected_group() {
    let mut h = photos();
    let id = create(&mut h, "Background", false, false);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.key("cmd+a");
    let selected = h.app.selection.in_order(h.app.library.shown());
    let generation = h.app.scan.generation;
    h.send(Message::EditAlbum(id));
    h.send(Message::AlbumEdit(AlbumEdit::Name("Daily picks".into())));
    h.send(Message::Action(Action::Confirm));
    assert_eq!(h.app.source, Some(ActiveSource::AllPhotos));
    assert_eq!(h.app.selection.in_order(h.app.library.shown()), selected);
    assert_eq!(h.app.scan.generation, generation);
    assert!(matches!(h.app.route, Route::Grid));
    restart(&mut h);
    assert_eq!(
        h.app.config.organization.album(id).unwrap().name,
        "Daily picks"
    );
    assert_eq!(h.app.source, Some(ActiveSource::AllPhotos));
}

#[test]
fn renaming_the_active_manual_album_keeps_its_selection_without_rescanning() {
    let mut h = photos();
    h.key("cmd+a");
    let id = create(&mut h, "Selected", false, true);
    h.key("cmd+a");
    let selected = h.app.selection.in_order(h.app.library.shown());
    let generation = h.app.scan.generation;
    h.send(Message::EditAlbum(id));
    h.send(Message::AlbumEdit(AlbumEdit::Name(
        "Renamed selected".into(),
    )));
    let effects = h.app.update(Message::Action(Action::Confirm));
    assert!(matches!(effects.as_slice(), [Effect::SaveConfig(_)]));
    h.perform(effects);
    assert_eq!(h.app.scan.generation, generation);
    assert_eq!(h.app.source, Some(ActiveSource::Album(id)));
    assert_eq!(h.app.selection.in_order(h.app.library.shown()), selected);
    assert_eq!(h.app.library.shown().len(), 2);
}

#[test]
fn changing_active_smart_rules_updates_visible_photos_without_a_new_scan() {
    let mut h = photos();
    let id = create(&mut h, "Smart", true, false);
    assert_eq!(h.app.library.shown().len(), 2);
    let generation = h.app.scan.generation;
    h.send(Message::EditAlbum(id));
    h.send(Message::AlbumEdit(AlbumEdit::Prefix("one".into())));
    let effects = h.app.update(Message::Action(Action::Confirm));
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Scan { .. }))
    );
    h.perform(effects);
    assert_eq!(h.app.scan.generation, generation);
    assert_eq!(h.app.source, Some(ActiveSource::Album(id)));
    assert_eq!(h.app.library.shown().len(), 1);
    assert_eq!(
        h.app
            .library
            .asset(h.app.library.shown()[0])
            .unwrap()
            .primary()
            .name(),
        "one.jpg"
    );
    restart(&mut h);
    assert_eq!(h.app.library.shown().len(), 1);
}

#[test]
fn editing_background_smart_rules_preserves_the_open_viewer_without_requerying() {
    let mut h = photos();
    let id = create(&mut h, "Background rules", true, false);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    let photo = h.app.library.shown()[0];
    h.send(Message::CellOpened(photo));
    let session = h.app.viewer().unwrap().session;
    let generation = h.app.scan.generation;
    let shown = h.app.library.shown().to_vec();
    h.send(Message::EditAlbum(id));
    h.send(Message::AlbumEdit(AlbumEdit::Prefix("two".into())));
    let effects = h.app.update(Message::Action(Action::Confirm));
    assert!(matches!(effects.as_slice(), [Effect::SaveConfig(_)]));
    h.perform(effects);
    assert_eq!(h.app.source, Some(ActiveSource::AllPhotos));
    assert_eq!(h.app.library.shown(), shown);
    assert_eq!(h.app.scan.generation, generation);
    assert_eq!(h.app.viewer().unwrap().session, session);
    assert_eq!(h.app.viewer().unwrap().asset, photo);
    assert!(h.app.selection.contains(photo));
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    assert_eq!(h.app.library.shown().len(), 1);
    assert_eq!(
        h.app
            .library
            .asset(h.app.library.shown()[0])
            .unwrap()
            .primary()
            .name(),
        "two.jpg"
    );
}

#[test]
fn the_escape_key_cancels_armed_and_active_album_drags_without_clearing_selection() {
    for active in [false, true] {
        for text_focus in [false, true] {
            let mut h = photos();
            let id = create(&mut h, "Escape", false, false);
            h.send(Message::SelectSource(ActiveSource::AllPhotos));
            h.key("cmd+a");
            let selected = h.app.selection.in_order(h.app.library.shown());
            press_photo(&mut h, 0);
            if active {
                h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Move(
                    Some(Point::new(100.0, 300.0)),
                    Some(id),
                )));
                assert!(h.app.dragging_to_album());
            }
            h.send(Message::TextFocus(text_focus));
            h.key("Escape");
            assert!(
                h.app.album_drag.is_none(),
                "active={active}, text_focus={text_focus}"
            );
            assert!(h.app.album_pointer.is_none());
            assert_eq!(h.app.selection.in_order(h.app.library.shown()), selected);
            drop_photos(&mut h, Some(id));
            assert!(members(&h, id).is_empty());
        }
    }
}

#[test]
fn undoing_album_removal_restores_real_files_and_persists_through_the_settings_writer() {
    let mut h = photos();
    h.key("cmd+a");
    let id = create(&mut h, "Recover", false, true);
    let paths = members(&h, id);
    let originals: Vec<_> = paths
        .iter()
        .map(|p| (p.clone(), fs::read(p).unwrap()))
        .collect();
    let sidecar = h.dir.path().join("a/one.xmp");
    fs::write(&sidecar, b"existing sidecar remains unchanged").unwrap();
    h.key("cmd+a");
    let generation = h.app.scan.generation;
    h.send(Message::RemoveFromAlbum);
    assert!(members(&h, id).is_empty());
    assert!(h.app.library.shown().is_empty());
    assert_eq!(h.app.removed_album_members.as_ref().unwrap().paths, paths);
    h.send(Message::UndoAlbumChange);
    assert_eq!(members(&h, id), paths);
    assert_eq!(h.app.library.shown().len(), 2);
    assert_eq!(
        h.app.scan.generation, generation,
        "loaded assets only need requery"
    );
    assert!(h.app.removed_album_members.is_none());
    assert!(h.writes.is_empty());
    assert!(h.trash.is_empty());
    for (path, bytes) in originals {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    assert_eq!(
        fs::read(&sidecar).unwrap(),
        b"existing sidecar remains unchanged"
    );
    assert!(!h.dir.path().join("b/two.xmp").exists());
    let config = h.dir.path().join("writer/config.toml");
    let writer = crate::latest_writer::LatestWriter::settings(
        crema_library::ConfigLease::acquire(&config).unwrap(),
        |_| {},
    );
    for snapshot in &h.saved {
        writer.submit(Box::new(snapshot.clone()));
    }
    iced::futures::executor::block_on(writer.flush())
        .unwrap()
        .unwrap();
    assert_eq!(
        Config::load(&config).config.organization,
        h.app.config.organization
    );
    restart(&mut h);
    assert_eq!(members(&h, id), paths);
    assert!(h.app.removed_album_members.is_none());
}

#[test]
fn background_undo_merges_later_members_and_keeps_the_current_name_and_browsing_context() {
    let mut h = photos();
    h.click(0, Mods::NONE);
    let id = create(&mut h, "Before", false, true);
    h.click(0, Mods::NONE);
    h.send(Message::RemoveFromAlbum);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.click(1, Mods::NONE);
    h.send(Message::AddToAlbum(id));
    h.send(Message::EditAlbum(id));
    h.send(Message::AlbumEdit(AlbumEdit::Name("After".into())));
    h.send(Message::Action(Action::Confirm));
    let selected = h.app.selection.in_order(h.app.library.shown());
    let generation = h.app.scan.generation;
    let effects = h.app.update(Message::UndoAlbumChange);
    assert!(effects.iter().all(|e| matches!(
        e,
        Effect::SaveConfig(_) | Effect::ExpireNotice { .. } | Effect::Relocate(_)
    )));
    h.perform(effects);
    assert_eq!(members(&h, id).len(), 2);
    assert_eq!(h.app.config.organization.album(id).unwrap().name, "After");
    assert_eq!(h.app.source, Some(ActiveSource::AllPhotos));
    assert_eq!(h.app.selection.in_order(h.app.library.shown()), selected);
    assert_eq!(h.app.scan.generation, generation);
    assert_eq!(h.app.notice_words(), Some("Restored photos to After"));
}

#[test]
fn only_the_last_real_removal_is_recovered_and_a_noop_preserves_it() {
    let mut h = photos();
    h.key("cmd+a");
    let id = create(&mut h, "Last", false, true);
    h.click(0, Mods::NONE);
    h.send(Message::RemoveFromAlbum);
    let first = h.app.removed_album_members.clone();
    h.app.selection.clear();
    assert!(h.app.update(Message::RemoveFromAlbum).is_empty());
    assert_eq!(h.app.removed_album_members, first);
    h.click(0, Mods::NONE);
    let last = h
        .app
        .library
        .asset(h.app.library.shown()[0])
        .unwrap()
        .primary()
        .path()
        .to_path_buf();
    h.send(Message::RemoveFromAlbum);
    assert_eq!(
        h.app.removed_album_members.as_ref().unwrap().paths,
        BTreeSet::from([last.clone()])
    );
    h.send(Message::UndoAlbumChange);
    assert_eq!(members(&h, id), BTreeSet::from([last]));
    assert!(h.app.update(Message::UndoAlbumChange).is_empty());
}

#[test]
fn undo_after_refresh_loads_restored_members_from_previously_unscanned_directories() {
    for remove_all in [false, true] {
        let mut h = photos();
        h.key("cmd+a");
        let id = create(&mut h, "Coverage", false, true);
        if remove_all {
            h.key("cmd+a");
        } else {
            h.click(0, Mods::NONE);
        }
        h.send(Message::RemoveFromAlbum);
        h.send(Message::Refresh);
        assert_eq!(h.app.library.shown().len(), if remove_all { 0 } else { 1 });
        let generation = h.app.scan.generation;
        let effects = h.app.update(Message::UndoAlbumChange);
        assert!(effects.iter().any(|e| matches!(e, Effect::Scan { .. })));
        h.perform(effects);
        assert_eq!(h.app.source, Some(ActiveSource::Album(id)));
        assert!(h.app.scan.generation > generation);
        assert_eq!(h.app.library.shown().len(), 2);
        assert_eq!(members(&h, id).len(), 2);
        assert!(h.app.scan_done());
    }
}

#[test]
fn restoring_an_unavailable_directory_keeps_its_membership_until_the_photos_return() {
    let mut h = photos();
    h.key("cmd+a");
    let id = create(&mut h, "Offline recovery", false, true);
    h.click(0, Mods::NONE);
    let missing = h.dir.path().join("a/one.jpg");
    h.send(Message::RemoveFromAlbum);
    let away = TempDir::new("removed-album-away");
    fs::rename(h.dir.path().join("a"), away.path().join("a")).unwrap();
    h.send(Message::Refresh);
    h.send(Message::UndoAlbumChange);
    assert_eq!(members(&h, id).len(), 2);
    assert!(members(&h, id).contains(&missing));
    assert_eq!(h.app.library.shown().len(), 1);
    assert!(
        h.app
            .scan_warnings
            .iter()
            .any(|warning| warning.path == missing)
    );
    fs::rename(away.path().join("a"), h.dir.path().join("a")).unwrap();
    h.send(Message::Refresh);
    assert_eq!(h.app.library.shown().len(), 2);
}

#[test]
fn pair_recovery_restores_exactly_the_members_that_were_removed() {
    for both_members in [false, true] {
        let dir = TempDir::new("album-pair-recovery");
        fs::write(
            dir.path().join("pair.dng"),
            dng::with_preview(dng::Photometric::Linear, 1),
        )
        .unwrap();
        image::RgbImage::new(8, 8)
            .save(dir.path().join("pair.jpg"))
            .unwrap();
        let mut h = Harness::open(dir);
        assert_eq!(h.app.library.shown().len(), 1);
        h.click(0, Mods::NONE);
        let id = create(&mut h, "Pair", false, true);
        if both_members {
            let AlbumKind::Manual { members } = &mut h.app.config.organization.albums[0].kind
            else {
                panic!()
            };
            members.insert(h.dir.path().join("pair.jpg"));
        }
        let before = members(&h, id);
        h.click(0, Mods::NONE);
        h.send(Message::RemoveFromAlbum);
        assert_eq!(h.app.removed_album_members.as_ref().unwrap().paths, before);
        assert!(members(&h, id).is_empty());
        h.send(Message::UndoAlbumChange);
        assert_eq!(members(&h, id), before);
        assert_eq!(members(&h, id).len(), if both_members { 2 } else { 1 });
    }
}

#[test]
fn recovery_never_resurrects_deleted_or_smart_albums_and_cancelled_deletion_keeps_it() {
    let mut h = photos();
    h.key("cmd+a");
    let id = create(&mut h, "Same name", false, true);
    h.click(0, Mods::NONE);
    h.send(Message::RemoveFromAlbum);
    let removed = h.app.removed_album_members.clone();
    h.send(Message::DeleteAlbum(id));
    h.send(Message::Action(Action::Cancel));
    assert_eq!(h.app.removed_album_members, removed);
    h.send(Message::DeleteAlbum(id));
    h.send(Message::Action(Action::Confirm));
    assert!(h.app.removed_album_members.is_none());
    let replacement = create(&mut h, "Same name", false, false);
    assert_ne!(id, replacement);
    assert!(h.app.update(Message::UndoAlbumChange).is_empty());
    assert!(members(&h, replacement).is_empty());
    for target in [id, replacement] {
        h.app.removed_album_members = removed.clone().map(|mut r| {
            r.album = target;
            r
        });
        if target == replacement {
            h.app
                .config
                .organization
                .albums
                .iter_mut()
                .find(|a| a.id == target)
                .unwrap()
                .kind = AlbumKind::Smart {
                rules: SmartRules::default(),
            };
        }
        let before = h.app.config.clone();
        let effects = h.app.update(Message::UndoAlbumChange);
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::SaveConfig(_) | Effect::Scan { .. }))
        );
        assert_eq!(h.app.config, before);
        assert!(h.app.removed_album_members.is_none());
    }
}

#[test]
fn protected_settings_and_covered_controls_preserve_recovery_without_mutating_membership() {
    let mut h = photos();
    h.key("cmd+a");
    let id = create(&mut h, "Guarded", false, true);
    h.click(0, Mods::NONE);
    h.send(Message::RemoveFromAlbum);
    let removed = h.app.removed_album_members.clone();
    h.send(Message::ChooseAlbum);
    let before = h.app.config.clone();
    assert!(h.app.update(Message::UndoAlbumChange).is_empty());
    assert_eq!(h.app.config, before);
    h.send(Message::Action(Action::Cancel));
    press_photo(&mut h, 0);
    assert!(h.app.update(Message::UndoAlbumChange).is_empty());
    assert!(h.app.update(Message::RemoveFromAlbum).is_empty());
    assert_eq!(h.app.removed_album_members, removed);
    h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Cancel));
    let config = h.dir.path().join("protected-undo.toml");
    h.app.config.save(&config).unwrap();
    fs::write(
        &config,
        fs::read_to_string(&config)
            .unwrap()
            .replace("version = 1", "version = 2"),
    )
    .unwrap();
    h.app.config.organization = Config::load(&config).config.organization;
    let before = h.app.config.clone();
    h.send(Message::UndoAlbumChange);
    assert_eq!(h.app.config, before);
    assert_eq!(h.app.removed_album_members, removed);
    assert!(h.app.config.organization.album(id).is_none());
}

#[test]
fn already_readded_members_are_deduplicated_and_consume_recovery_without_another_save() {
    let mut h = photos();
    h.click(0, Mods::NONE);
    let id = create(&mut h, "Already restored", false, true);
    h.click(0, Mods::NONE);
    h.send(Message::RemoveFromAlbum);
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.click(0, Mods::NONE);
    h.send(Message::AddToAlbum(id));
    let before = h.app.config.clone();
    let effects = h.app.update(Message::UndoAlbumChange);
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::SaveConfig(_) | Effect::Scan { .. }))
    );
    assert_eq!(h.app.config, before);
    assert!(h.app.removed_album_members.is_none());
    assert_eq!(members(&h, id).len(), 1);
}

#[test]
fn retry_after_a_failed_removal_save_writes_the_current_restored_membership() {
    let mut h = photos();
    h.key("cmd+a");
    let id = create(&mut h, "Save retry", false, true);
    let before = members(&h, id);
    h.click(0, Mods::NONE);
    h.send(Message::RemoveFromAlbum);
    let parent = h.dir.path().join("blocked-settings");
    let path = parent.join("config.toml");
    let lease = crema_library::ConfigLease::acquire(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let writer = crate::latest_writer::LatestWriter::settings(lease, move |result| {
        tx.send(result).unwrap();
    });
    writer.submit(Box::new(h.app.config.clone()));
    let failure = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(failure.is_err());
    h.send(Message::SettingsSaved(failure));
    assert!(h.app.removed_album_members.is_some());
    h.send(Message::UndoAlbumChange);
    assert_eq!(members(&h, id), before);
    assert!(h.app.removed_album_members.is_none());
    assert!(h.app.settings_error.is_some());
    fs::remove_dir(&path).unwrap();
    let effects = h.app.update(Message::RetrySettings);
    for effect in effects {
        match effect {
            Effect::SaveConfig(snapshot) => {
                assert_eq!(snapshot.organization, h.app.config.organization);
                writer.submit(snapshot);
            }
            _ => panic!("retry only saves current settings"),
        }
    }
    h.send(Message::SettingsSaved(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
    ));
    iced::futures::executor::block_on(writer.flush())
        .unwrap()
        .unwrap();
    assert!(h.app.settings_error.is_none());
    assert_eq!(
        Config::load(&path).config.organization,
        h.app.config.organization
    );
}

fn empty_manual(h: &mut Harness, name: &str) -> AlbumId {
    h.app
        .config
        .organization
        .create(
            name.into(),
            AlbumKind::Manual {
                members: BTreeSet::new(),
            },
        )
        .unwrap()
}

#[test]
fn album_picker_search_is_local_and_matches_manual_names_in_order() {
    let mut h = photos();
    let first = empty_manual(&mut h, "Weekend trips");
    h.app
        .config
        .organization
        .create(
            "Weekend rules".into(),
            AlbumKind::Smart {
                rules: SmartRules::default(),
            },
        )
        .unwrap();
    let second = empty_manual(&mut h, "A weekend at home");
    let unicode = empty_manual(&mut h, "Åre winter");
    h.key("cmd+a");
    let config = h.app.config.clone();
    let selected = h.app.selection.in_order(h.app.library.shown());
    let generation = h.app.scan.generation;
    let source = h.app.source.clone();
    let effects = h.app.update(Message::ChooseAlbum);
    assert!(matches!(
        effects.as_slice(),
        [Effect::Focus(crate::view::ALBUM_SEARCH)]
    ));
    h.perform(effects);
    assert_eq!(
        h.app.dialog,
        Some(Dialog::AddToAlbum {
            query: String::new()
        })
    );
    for (query, expected) in [
        ("  eEkEnD ", vec![first, second]),
        ("  ", vec![first, second, unicode]),
        ("ÅRE", vec![unicode]),
        ("none", vec![]),
    ] {
        assert!(h.app.update(Message::AlbumSearch(query.into())).is_empty());
        assert_eq!(
            h.app
                .matching_manual_albums(query)
                .into_iter()
                .map(|a| a.id)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(h.app.config, config);
        assert_eq!(h.app.selection.in_order(h.app.library.shown()), selected);
        assert_eq!(h.app.scan.generation, generation);
        assert_eq!(h.app.source, source);
    }
    for message in [
        Message::Search("leak".into()),
        Message::SelectSource(ActiveSource::AllPhotos),
        Message::CellPressed(h.app.library.shown()[0]),
    ] {
        assert!(h.app.update(message).is_empty());
    }
    assert_eq!(h.app.config, config);
    assert_eq!(h.app.selection.in_order(h.app.library.shown()), selected);
}

#[test]
fn ambiguous_and_empty_picker_results_keep_the_query_and_duplicate_album_ids_are_distinct() {
    for choose_second in [false, true] {
        let mut h = photos();
        let first = empty_manual(&mut h, "Duplicate");
        let second = empty_manual(&mut h, "Duplicate");
        h.app
            .config
            .organization
            .create(
                "Duplicate".into(),
                AlbumKind::Smart {
                    rules: SmartRules::default(),
                },
            )
            .unwrap();
        h.key("cmd+a");
        h.send(Message::ChooseAlbum);
        for query in ["missing", "Duplicate"] {
            h.send(Message::AlbumSearch(query.into()));
            let before = h.app.config.clone();
            assert!(h.app.update(Message::Action(Action::Confirm)).is_empty());
            assert_eq!(
                h.app.dialog,
                Some(Dialog::AddToAlbum {
                    query: query.into()
                })
            );
            h.key("Enter");
            assert_eq!(
                h.app.dialog,
                Some(Dialog::AddToAlbum {
                    query: query.into()
                })
            );
            assert_eq!(h.app.config, before);
        }
        assert_eq!(
            h.app
                .matching_manual_albums("Duplicate")
                .iter()
                .map(|a| a.id)
                .collect::<Vec<_>>(),
            vec![first, second]
        );
        let chosen = if choose_second { second } else { first };
        let other = if choose_second { first } else { second };
        h.send(Message::AddToAlbum(chosen));
        assert!(h.app.dialog.is_none());
        assert_eq!(members(&h, chosen).len(), 2);
        assert!(members(&h, other).is_empty());
    }
}

#[test]
fn unique_picker_submission_adds_the_selection_and_keeps_photo_bytes_unchanged() {
    for query in ["", "Trip"] {
        let mut h = photos();
        let id = empty_manual(&mut h, "Trip");
        h.app
            .config
            .organization
            .create(
                "Trip rules".into(),
                AlbumKind::Smart {
                    rules: SmartRules::default(),
                },
            )
            .unwrap();
        h.key("cmd+a");
        let paths = BTreeSet::from([
            h.dir.path().join("a/one.jpg"),
            h.dir.path().join("b/two.jpg"),
        ]);
        let bytes: Vec<_> = paths
            .iter()
            .map(|p| (p.clone(), fs::read(p).unwrap()))
            .collect();
        h.send(Message::ChooseAlbum);
        h.send(Message::AlbumSearch(query.into()));
        h.send(Message::TextFocus(true));
        h.send(Message::Action(Action::Confirm));
        assert!(h.app.dialog.is_none());
        assert_eq!(members(&h, id), paths);
        for (path, before) in bytes {
            assert_eq!(fs::read(&path).unwrap(), before);
            assert!(!path.with_extension("xmp").exists());
        }
        assert!(h.writes.is_empty());
        restart(&mut h);
        assert_eq!(members(&h, id), paths);
    }
}

#[test]
fn refused_picker_submission_keeps_the_exact_search_query() {
    let mut h = photos();
    let id = empty_manual(&mut h, "Target");
    h.click(0, Mods::NONE);
    h.send(Message::ChooseAlbum);
    h.app.selection.clear();
    h.send(Message::AlbumSearch("  Target  ".into()));
    assert!(h.app.update(Message::Action(Action::Confirm)).is_empty());
    assert_eq!(
        h.app.dialog,
        Some(Dialog::AddToAlbum {
            query: "  Target  ".into()
        })
    );
    assert!(members(&h, id).is_empty());
    let config = h.dir.path().join("protected-picker.toml");
    h.app.config.save(&config).unwrap();
    fs::write(
        &config,
        fs::read_to_string(&config)
            .unwrap()
            .replace("version = 1", "version = 2"),
    )
    .unwrap();
    h.app.config.organization = Config::load(&config).config.organization;
    let before = h.app.config.clone();
    h.send(Message::Action(Action::Confirm));
    assert_eq!(
        h.app.dialog,
        Some(Dialog::AddToAlbum {
            query: "  Target  ".into()
        })
    );
    assert_eq!(h.app.config, before);
}

#[test]
fn cancelling_and_reopening_the_picker_resets_and_refocuses_its_search() {
    let mut h = photos();
    empty_manual(&mut h, "One");
    h.click(0, Mods::NONE);
    h.send(Message::ChooseAlbum);
    h.send(Message::AlbumSearch("old query".into()));
    h.send(Message::TextFocus(true));
    h.key("Escape");
    assert!(h.app.dialog.is_none());
    assert!(
        h.app
            .update(Message::AlbumSearch("stale input".into()))
            .is_empty()
    );
    assert!(h.app.dialog.is_none());
    let effects = h.app.update(Message::ChooseAlbum);
    assert!(matches!(
        effects.as_slice(),
        [Effect::Focus(crate::view::ALBUM_SEARCH)]
    ));
    assert_eq!(
        h.app.dialog,
        Some(Dialog::AddToAlbum {
            query: String::new()
        })
    );
}

#[test]
fn a_picker_with_no_matches_can_create_an_empty_named_sheet_from_the_selection() {
    let mut h = photos();
    h.key("cmd+a");
    let selected = BTreeSet::from([
        h.dir.path().join("a/one.jpg"),
        h.dir.path().join("b/two.jpg"),
    ]);
    h.send(Message::ChooseAlbum);
    h.send(Message::AlbumSearch("no match".into()));
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: true,
    });
    let Some(Dialog::Album(sheet)) = &h.app.dialog else {
        panic!("new album sheet")
    };
    assert_eq!(sheet.name, "");
    assert_eq!(
        sheet.kind,
        AlbumKind::Manual {
            members: selected.clone()
        }
    );
    h.send(Message::AlbumEdit(AlbumEdit::Name("Created".into())));
    h.send(Message::Action(Action::Confirm));
    let id = h.app.config.organization.albums.last().unwrap().id;
    assert_eq!(members(&h, id), selected);
    assert_eq!(h.app.source, Some(ActiveSource::Album(id)));
}

#[test]
fn right_clicking_a_selected_photo_keeps_the_group_and_an_unselected_photo_replaces_it() {
    let mut h = photos();
    h.key("cmd+a");
    let selected = h.app.selection.in_order(h.app.library.shown());
    let clicked = h.app.library.shown()[0];
    let at = Point::new(600.0, 400.0);
    let config = h.app.config.clone();
    h.send(Message::Modifiers(Mods::SHIFT_COMMAND));
    let effects = h.app.update(Message::PhotoContext { asset: clicked, at });
    assert!(matches!(effects.as_slice(), [Effect::Unfocus]));
    h.perform(effects);
    assert_eq!(h.app.dialog, Some(Dialog::PhotoContext { at }));
    assert_eq!(h.app.selection.in_order(h.app.library.shown()), selected);
    assert_eq!(h.app.config, config);
    h.key("Escape");
    assert!(h.app.dialog.is_none());
    assert_eq!(h.app.selection.in_order(h.app.library.shown()), selected);
    h.click(0, Mods::NONE);
    let clicked = h.app.library.shown()[1];
    h.send(Message::Modifiers(Mods::COMMAND));
    h.send(Message::PhotoContext { asset: clicked, at });
    assert_eq!(h.app.selection.len(), 1);
    assert!(h.app.selection.contains(clicked));
    assert_eq!(h.app.config, config);
}

#[test]
fn photo_context_and_the_grid_shortcut_open_the_same_focused_picker() {
    let mut h = photos();
    let id = empty_manual(&mut h, "Target");
    h.key("cmd+a");
    let selected = h.app.selection.in_order(h.app.library.shown());
    let clicked = h.app.library.shown()[0];
    h.send(Message::PhotoContext {
        asset: clicked,
        at: Point::new(600.0, 400.0),
    });
    h.key("alt+cmd+a");
    assert_eq!(
        h.app.dialog,
        Some(Dialog::AddToAlbum {
            query: String::new()
        })
    );
    assert_eq!(h.focuses.last(), Some(&crate::view::ALBUM_SEARCH));
    assert_eq!(h.app.selection.in_order(h.app.library.shown()), selected);
    h.send(Message::AlbumSearch("Target".into()));
    h.send(Message::Action(Action::Confirm));
    assert_eq!(members(&h, id).len(), 2);
    h.key("alt+cmd+a");
    assert_eq!(
        h.app.dialog,
        Some(Dialog::AddToAlbum {
            query: String::new()
        })
    );
    h.key("Escape");
    h.send(Message::TextFocus(true));
    h.key("alt+cmd+a");
    assert!(
        h.app.dialog.is_none(),
        "typing in a field suppresses the shortcut"
    );
}

#[test]
fn the_photo_menu_takes_the_grid_shortcuts_it_shows() {
    let mut h = photos();
    let clicked = h.app.library.shown()[0];
    let menu = Message::PhotoContext {
        asset: clicked,
        at: Point::new(600.0, 400.0),
    };
    h.send(menu.clone());
    h.key("cmd+e");
    assert!(matches!(h.app.dialog, Some(Dialog::Export(_))));
    h.key("Escape");
    h.send(menu.clone());
    h.key("Delete");
    assert_eq!(h.app.dialog, Some(Dialog::Trash(vec![clicked])));
    h.key("Escape");
    h.send(menu);
    h.key("Enter");
    assert!(h.app.dialog.is_none());
    assert_eq!(h.app.viewer().map(|v| v.asset), Some(clicked));
}

#[test]
fn picker_entry_refuses_empty_selection_other_surfaces_and_in_flight_operations() {
    let mut h = photos();
    assert!(h.app.update(Message::ChooseAlbum).is_empty());
    assert!(h.app.dialog.is_none());
    h.click(0, Mods::NONE);
    h.send(Message::ChooseAlbum);
    h.send(Message::AlbumSearch("keep me".into()));
    let dialog = h.app.dialog.clone();
    assert!(
        h.app
            .update(Message::Action(Action::ChooseAlbum))
            .is_empty()
    );
    assert_eq!(h.app.dialog, dialog);
    h.send(Message::Action(Action::Cancel));
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: false,
    });
    let dialog = h.app.dialog.clone();
    assert!(
        h.app
            .update(Message::Action(Action::ChooseAlbum))
            .is_empty()
    );
    assert_eq!(h.app.dialog, dialog);
    h.send(Message::Action(Action::Cancel));
    h.app.picking_folder = true;
    assert!(h.app.update(Message::ChooseAlbum).is_empty());
    h.app.picking_folder = false;
    press_photo(&mut h, 0);
    h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Move(
        Some(Point::new(100.0, 300.0)),
        None,
    )));
    assert!(h.app.dragging_to_album());
    assert!(h.app.update(Message::ChooseAlbum).is_empty());
    h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Cancel));
    let clicked = h.app.library.shown()[0];
    h.send(Message::CellOpened(clicked));
    assert!(h.app.update(Message::ChooseAlbum).is_empty());
    assert!(h.app.dialog.is_none());
}

#[test]
fn photo_context_rejects_hidden_stale_modal_and_dragging_assets_but_cancels_an_armed_press() {
    let mut h = photos();
    let clicked = h.app.library.shown()[0];
    let at = Point::new(500.0, 300.0);
    h.send(Message::Search("two".into()));
    assert!(
        h.app
            .update(Message::PhotoContext { asset: clicked, at })
            .is_empty()
    );
    assert!(h.app.dialog.is_none());
    h.send(Message::Search(String::new()));
    press_photo(&mut h, 0);
    h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Move(
        Some(Point::new(100.0, 300.0)),
        None,
    )));
    assert!(
        h.app
            .update(Message::PhotoContext { asset: clicked, at })
            .is_empty()
    );
    assert!(h.app.dragging_to_album());
    h.send(Message::AlbumPointer(crate::widget::AlbumPointer::Cancel));
    press_photo(&mut h, 0);
    h.send(Message::PhotoContext { asset: clicked, at });
    assert!(h.app.album_drag.is_none());
    assert_eq!(h.app.dialog, Some(Dialog::PhotoContext { at }));
    h.key("Escape");
    h.send(Message::NewAlbum {
        smart: false,
        from_selection: false,
    });
    let before = h.app.dialog.clone();
    assert!(
        h.app
            .update(Message::PhotoContext { asset: clicked, at })
            .is_empty()
    );
    assert_eq!(h.app.dialog, before);
    h.send(Message::Action(Action::Cancel));
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.app.library = Library::default();
    assert!(
        h.app
            .update(Message::PhotoContext { asset: clicked, at })
            .is_empty()
    );
    assert!(h.app.dialog.is_none());
}

#[test]
fn transient_photo_context_dismisses_on_lifecycle_changes_without_closing_real_sheets() {
    for message in [
        Message::WindowUnfocused,
        Message::WindowResized(WINDOW),
        Message::Refresh,
        Message::SelectSource(ActiveSource::AllPhotos),
    ] {
        let mut h = photos();
        let clicked = h.app.library.shown()[0];
        h.send(Message::PhotoContext {
            asset: clicked,
            at: Point::new(500.0, 300.0),
        });
        h.send(message.clone());
        assert!(h.app.dialog.is_none(), "{message:?}");
        h.send(Message::NewAlbum {
            smart: false,
            from_selection: false,
        });
        let before = h.app.dialog.clone();
        h.send(message);
        assert_eq!(h.app.dialog, before);
    }
}

#[test]
fn protected_album_settings_keep_the_photo_context_action_inert() {
    let mut h = photos();
    let config = h.dir.path().join("protected-context.toml");
    h.app.config.save(&config).unwrap();
    fs::write(
        &config,
        fs::read_to_string(&config)
            .unwrap()
            .replace("version = 1", "version = 2"),
    )
    .unwrap();
    h.app.config.organization = Config::load(&config).config.organization;
    assert!(h.app.config.organization.protected());
    let clicked = h.app.library.shown()[0];
    h.send(Message::PhotoContext {
        asset: clicked,
        at: Point::new(500.0, 300.0),
    });
    let before = h.app.dialog.clone();
    let config = h.app.config.clone();
    assert!(
        h.app
            .update(Message::Action(Action::ChooseAlbum))
            .is_empty()
    );
    assert_eq!(h.app.dialog, before);
    assert_eq!(h.app.config, config);
}

#[test]
fn folder_settings_cancel_and_unchanged_save_do_not_change_roots_or_scan() {
    let mut h = photos();
    let root = h.app.config.roots[0].clone();
    let generation = h.app.scan.generation;
    let saved = h.saved.len();
    h.send(Message::OpenFolderSettings(root.path.clone()));
    h.send(Message::FolderSettingsSubfolders(!root.subfolders));
    assert_eq!(h.app.config.roots[0], root);
    h.send(Message::Action(Action::Cancel));
    assert!(h.app.dialog.is_none());
    assert_eq!(h.app.config.roots[0], root);
    h.send(Message::OpenFolderSettings(root.path.clone()));
    assert!(h.app.update(Message::Action(Action::Confirm)).is_empty());
    assert!(h.app.dialog.is_none());
    assert_eq!(h.app.scan.generation, generation);
    assert_eq!(h.saved.len(), saved);
}

#[test]
fn folder_settings_save_resolves_the_path_after_roots_are_reordered() {
    let mut h = photos();
    let root = h.app.config.roots[0].clone();
    h.app.config.roots.push(Root {
        path: h.dir.path().join("a"),
        subfolders: true,
    });
    h.send(Message::OpenFolderSettings(root.path.clone()));
    h.send(Message::FolderSettingsSubfolders(!root.subfolders));
    h.app.config.roots.swap(0, 1);
    let saved = h.saved.len();
    let generation = h.app.scan.generation;
    h.send(Message::Action(Action::Confirm));
    assert!(h.app.dialog.is_none());
    assert!(h.app.config.roots[0].subfolders);
    assert_eq!(h.app.config.roots[1].subfolders, !root.subfolders);
    assert!(h.app.scan.generation > generation);
    assert_eq!(h.saved.len(), saved + 1);
    restart(&mut h);
    assert_eq!(h.app.config.roots[1].subfolders, !root.subfolders);
}

#[test]
fn missing_folder_settings_targets_cannot_mutate_a_neighbor() {
    for remove in [false, true] {
        let mut h = photos();
        let root = h.app.config.roots[0].clone();
        h.send(Message::OpenFolderSettings(root.path));
        h.send(Message::FolderSettingsSubfolders(false));
        h.app.config.roots[0].path = h.dir.path().join("a");
        let neighbor = h.app.config.roots[0].clone();
        let effects = h.app.update(if remove {
            Message::RemoveFolderSetting
        } else {
            Message::Action(Action::Confirm)
        });
        assert!(effects.is_empty());
        assert!(h.app.dialog.is_none());
        assert_eq!(h.app.config.roots, vec![neighbor]);
    }
}

#[test]
fn removing_a_folder_discards_its_draft_and_keeps_manual_members_and_photo_bytes() {
    let mut h = photos();
    let root = h.app.config.roots[0].clone();
    let paths = [
        h.dir.path().join("a/one.jpg"),
        h.dir.path().join("b/two.jpg"),
    ];
    let before = paths.map(|path| fs::read(path).unwrap());
    h.key("cmd+a");
    let id = create(&mut h, "Keep photos", false, true);
    let members = h.app.config.organization.album(id).unwrap().kind.clone();
    h.send(Message::OpenFolderSettings(root.path));
    h.send(Message::FolderSettingsSubfolders(!root.subfolders));
    let saved = h.saved.len();
    h.send(Message::RemoveFolderSetting);
    assert!(h.app.dialog.is_none());
    assert!(h.app.config.roots.is_empty());
    assert_eq!(h.saved.len(), saved + 1);
    assert_eq!(h.app.config.organization.album(id).unwrap().kind, members);
    assert_eq!(h.app.library.shown().len(), 2);
    for (index, path) in [
        h.dir.path().join("a/one.jpg"),
        h.dir.path().join("b/two.jpg"),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(fs::read(path).unwrap(), before[index]);
        assert!(!path.with_extension("xmp").exists());
    }
}

#[test]
fn folder_settings_refuses_interrupted_interactions_and_unrelated_messages_keep_the_dialog() {
    let mut h = photos();
    let root = h.app.config.roots[0].path.clone();
    h.app.picking_folder = true;
    h.send(Message::OpenFolderSettings(root.clone()));
    assert!(h.app.dialog.is_none());
    h.app.picking_folder = false;
    h.app.quit = Some(Quit::Saving);
    h.send(Message::OpenFolderSettings(root.clone()));
    assert!(h.app.dialog.is_none());
    h.app.quit = None;
    h.app.dialog = Some(Dialog::Help);
    h.send(Message::OpenFolderSettings(root.clone()));
    h.send(Message::RemoveFolderSetting);
    assert_eq!(h.app.dialog, Some(Dialog::Help));
    h.app.dialog = None;
    h.click(0, Mods::NONE);
    let id = h.app.library.shown()[0];
    h.app
        .update(Message::AlbumPointer(crate::widget::AlbumPointer::Press(
            Some(Point::new(400.0, 200.0)),
        )));
    h.app.update(Message::CellPressed(id));
    assert!(h.app.album_drag.is_some());
    h.send(Message::OpenFolderSettings(root));
    assert!(h.app.dialog.is_none());
}

#[test]
fn album_creation_editing_and_creation_from_picker_focus_the_name_field() {
    let mut h = photos();
    for smart in [false, true] {
        let effects = h.app.update(Message::NewAlbum {
            smart,
            from_selection: false,
        });
        assert!(matches!(
            effects.as_slice(),
            [Effect::Focus(crate::view::ALBUM_NAME)]
        ));
        h.send(Message::Action(Action::Cancel));
    }
    let id = create(&mut h, "Focus", false, false);
    assert!(matches!(
        h.app.update(Message::EditAlbum(id)).as_slice(),
        [Effect::Focus(crate::view::ALBUM_NAME)]
    ));
    h.send(Message::Action(Action::Cancel));
    h.send(Message::SelectSource(ActiveSource::AllPhotos));
    h.click(0, Mods::NONE);
    h.send(Message::ChooseAlbum);
    let effects = h.app.update(Message::NewAlbum {
        smart: false,
        from_selection: true,
    });
    assert!(matches!(
        effects.as_slice(),
        [Effect::Focus(crate::view::ALBUM_NAME)]
    ));
    h.send(Message::AlbumEdit(AlbumEdit::Name("  ".into())));
    h.send(Message::Action(Action::Confirm));
    let Some(Dialog::Album(sheet)) = &h.app.dialog else {
        panic!()
    };
    assert_eq!(sheet.name, "  ");
    assert!(sheet.error.is_some());
    let AlbumKind::Manual { members } = &sheet.kind else {
        panic!()
    };
    assert_eq!(members.len(), 1);
}

#[test]
fn missing_ratings_and_flags_are_different_from_unreadable_ones() {
    let mut h = photos();
    let path = h.dir.path().join("a/one.jpg.xmp");
    fs::write(&path, b"broken xml <").unwrap();
    h.send(Message::Refresh);
    for filter in [
        Message::FilterRating(RuleRating::Unrated),
        Message::FilterFlag(RuleFlag::Unflagged),
    ] {
        h.send(Message::ClearFilter);
        h.send(filter);
        assert_eq!(h.names(), ["two.jpg"]);
        assert_eq!(h.app.library.total(), 2);
    }
    h.send(Message::ClearFilter);
    h.send(Message::FileType(TypeChoice(Some(PhotoType::Jpeg))));
    h.send(Message::Search("one".into()));
    assert_eq!(h.names(), ["one.jpg"]);
    assert!(h.app.scan_warnings.iter().any(|note| note.path == path));
    assert_eq!(fs::read(path).unwrap(), b"broken xml <");
}

#[test]
fn a_failed_refresh_hides_stale_metadata_matches_until_the_sidecar_is_readable() {
    let mut h = photos();
    h.click(0, Mods::NONE);
    let id = h.app.selection.focus().unwrap();
    let path = h.app.library.asset(id).unwrap().sidecar_path();
    h.key("5");
    h.key("p");
    let keyword = KeywordPath::parse("Animals > Cat").unwrap();
    h.send(Message::Keyword(KeywordEdit::Add(keyword.clone())));
    h.flush_writes();
    let saved = fs::read(&path).unwrap();
    h.send(Message::FilterRating(RuleRating::AtLeast(Rating::MAX)));
    assert_eq!(h.names(), ["one.jpg"]);
    fs::write(&path, b"broken xml <").unwrap();
    h.send(Message::WindowFocused);
    assert!(h.names().is_empty());
    assert_eq!(h.app.empty_grid(), Some(EmptyGrid::Filtered));
    h.send(Message::ClearFilter);
    h.send(Message::FilterFlag(RuleFlag::Picked));
    assert!(h.names().is_empty());
    h.send(Message::ClearFilter);
    h.send(Message::Keyword(KeywordEdit::Filter(keyword)));
    assert!(h.names().is_empty());
    fs::write(&path, &saved).unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.names(), ["one.jpg"]);
    assert_eq!(fs::read(path).unwrap(), saved);
    assert!(h.writes.is_empty());
}

#[test]
fn an_exact_rating_and_flag_narrow_the_grid_and_form_a_saved_smart_album() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg", "d.jpg"]);
    for (index, stars, flag) in [(0, "4", "p"), (1, "5", "p"), (2, "4", "x"), (3, "4", "p")] {
        h.click(index, Mods::NONE);
        h.key(stars);
        h.key(flag);
    }
    h.flush_writes();
    let four = Rating::new(4).unwrap();
    h.send(Message::FilterFlag(RuleFlag::Picked));
    assert_eq!(h.names(), ["a.jpg", "b.jpg", "d.jpg"]);
    h.send(Message::FilterRating(RuleRating::Exactly(four)));
    assert_eq!(h.names(), ["a.jpg", "d.jpg"]);
    h.send(Message::FilterFlag(RuleFlag::Rejected));
    assert_eq!(h.names(), ["c.jpg"]);
    h.send(Message::FilterFlag(RuleFlag::Picked));
    restart(&mut h);
    assert_eq!(h.names(), ["a.jpg", "d.jpg"]);
    let id = create(&mut h, "Four star picks", true, false);
    h.send(Message::ClearFilter);
    h.send(Message::SelectSource(ActiveSource::Album(id)));
    assert_eq!(h.names(), ["a.jpg", "d.jpg"]);
    h.click(0, Mods::NONE);
    h.key("5");
    h.flush_writes();
    assert_eq!(h.names(), ["d.jpg"]);
    restart(&mut h);
    assert_eq!(h.names(), ["d.jpg"]);
    h.send(Message::Action(Action::Undo));
    assert_eq!(h.names(), ["d.jpg"]);
    assert!(h.writes.is_empty());
}

#[test]
fn an_unedited_view_keeps_the_open_photo_until_navigation_then_updates_the_grid() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.send(Message::FilterEdits(EditChoice(Some(false))));
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 0.5));
    h.flush_writes();
    h.key("3");
    h.flush_writes();
    h.send(Message::Sort(SortChoice(SortKey::Rating)));
    assert_eq!(h.viewing().as_deref(), Some("a.jpg"));
    assert_eq!(h.names(), ["b.jpg", "c.jpg", "a.jpg"]);
    h.key("Left");
    assert_eq!(h.viewing().as_deref(), Some("c.jpg"));
    assert_eq!(h.names(), ["b.jpg", "c.jpg"]);
    h.key("Escape");
    assert_eq!(h.selected(), ["c.jpg"]);
    h.send(Message::FilterEdits(EditChoice(Some(true))));
    assert_eq!(h.names(), ["a.jpg"]);
    h.view("a.jpg");
    h.send(Message::ResetAll);
    h.flush_writes();
    assert_eq!(h.viewing().as_deref(), Some("a.jpg"));
    h.key("Escape");
    assert!(h.names().is_empty());
    h.send(Message::ClearFilter);
    assert_eq!(h.meta("a.jpg").rating.stars(), 3);
    assert!(!h.meta("a.jpg").edits.any_enabled());
}

#[test]
fn a_smart_album_inherits_edit_status_and_keeps_it_independently_after_restart() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.view("b.jpg");
    h.send(Message::SetKnob(Knob::Exposure, 0.75));
    h.key("Escape");
    h.flush_writes();
    h.send(Message::FilterEdits(EditChoice(Some(true))));
    let id = create(&mut h, "Developed", true, false);
    h.send(Message::ClearFilter);
    assert_eq!(h.names(), ["b.jpg"]);
    h.send(Message::FilterEdits(EditChoice(Some(false))));
    restart(&mut h);
    assert!(h.names().is_empty());
    assert_eq!(h.app.library.total(), 1);
    h.send(Message::ClearFilter);
    assert_eq!(h.names(), ["b.jpg"]);
    h.send(Message::EditAlbum(id));
    h.send(Message::AlbumEdit(AlbumEdit::Edits(EditChoice(Some(
        false,
    )))));
    h.send(Message::Action(Action::Confirm));
    assert_eq!(h.names(), ["a.jpg"]);
    h.view("a.jpg");
    h.send(Message::SetKnob(Knob::Exposure, -0.5));
    h.flush_writes();
    assert_eq!(h.viewing().as_deref(), Some("a.jpg"));
    h.key("Escape");
    assert!(h.names().is_empty());
    assert_eq!(h.app.library.total(), 0);
    restart(&mut h);
    assert!(h.names().is_empty());
}

#[test]
fn edit_filters_leave_out_unreadable_and_protected_edits_until_repaired() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    fs::write(h.path("a.jpg.xmp"), saving::NEWER_EDITS).unwrap();
    fs::write(h.path("b.jpg.xmp"), b"<x").unwrap();
    h.rescan();
    h.send(Message::FilterEdits(EditChoice(Some(true))));
    assert!(h.names().is_empty());
    h.send(Message::FilterEdits(EditChoice(Some(false))));
    assert_eq!(h.names(), ["c.jpg"]);
    h.send(Message::ClearFilter);
    h.send(Message::FilterRating(RuleRating::AtLeast(
        Rating::new(1).unwrap(),
    )));
    assert_eq!(h.names(), ["a.jpg"]);
    create(&mut h, "Rated", true, false);
    h.send(Message::ClearFilter);
    h.send(Message::FilterEdits(EditChoice(Some(false))));
    assert_eq!(h.app.library.total(), 1);
    assert!(h.names().is_empty());
    assert_eq!(
        fs::read_to_string(h.path("a.jpg.xmp")).unwrap(),
        saving::NEWER_EDITS
    );
    let compatible = saving::NEWER_EDITS
        .replace(r#"crema:Version="4""#, r#"crema:Version="3""#)
        .replace(r#"crema:Edits="{}""#, r#"crema:Edits="""#);
    fs::write(h.path("a.jpg.xmp"), compatible).unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.names(), ["a.jpg"]);
    fs::write(h.path("a.jpg.xmp"), saving::NEWER_EDITS).unwrap();
    h.send(Message::WindowFocused);
    assert!(h.names().is_empty());
    assert!(h.writes.is_empty());
}

#[test]
fn externally_applied_edits_refresh_the_results_without_a_rating_change() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.send(Message::FilterEdits(EditChoice(Some(true))));
    assert!(h.names().is_empty());
    let a = h.app.library.asset(h.id("a.jpg")).unwrap().clone();
    let mut edits = EditParams::default();
    edits.black_white.enabled = true;
    xmp::write(
        &a,
        &SidecarChange {
            edits: Some(edits),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.names(), ["a.jpg"]);
    xmp::write(
        &a,
        &SidecarChange {
            edits: Some(EditParams::default()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    h.send(Message::WindowFocused);
    assert!(h.names().is_empty());
    assert!(h.writes.is_empty());
}
