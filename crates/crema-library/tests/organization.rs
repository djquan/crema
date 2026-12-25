mod common;
use common::TempDir;
use crema_library::{ActiveSource, AlbumKind, Config, Organization, Root, walk};
use std::collections::BTreeSet;

#[test]
fn albums_survive_a_real_config_save_and_restart() {
    let dir = TempDir::new("organization");
    let photo = dir.path().join("photo.jpg");
    std::fs::write(&photo, b"original bytes").unwrap();
    let mut config = Config::default();
    let id = config
        .organization
        .create(
            "Trip".into(),
            AlbumKind::Manual {
                members: BTreeSet::from([photo.clone()]),
            },
        )
        .unwrap();
    config.organization.last_source = Some(ActiveSource::Album(id));
    let file = dir.path().join("settings/config.toml");
    config.save(&file).unwrap();
    let loaded = Config::load(&file);
    assert_eq!(loaded.notice, None);
    assert_eq!(loaded.config, config);
    assert_eq!(std::fs::read(photo).unwrap(), b"original bytes");
}

#[test]
fn unknown_album_rules_are_preserved_without_allowing_changes() {
    for text in [
        "version = 12\nfuture = 'keep'",
        "version = 1\n[[albums]]\nid = 1\nname = 'Future'\nkind = 'smart'\n[albums.rules]\nfuture = 'keep'",
    ] {
        let raw: toml::Value = toml::from_str(text).unwrap();
        let mut org: Organization = raw.clone().try_into().unwrap();
        assert!(org.protected());
        assert_eq!(
            org.create(
                "New".into(),
                AlbumKind::Manual {
                    members: BTreeSet::new()
                }
            ),
            None
        );
        assert_eq!(toml::Value::try_from(&org).unwrap(), raw);
    }
}

#[test]
fn overlapping_recursive_roots_include_descendants_in_either_order() {
    let dir = TempDir::new("organization");
    let child = dir.path().join("child");
    let grandchild = child.join("grandchild");
    std::fs::create_dir_all(&grandchild).unwrap();
    for roots in [
        vec![
            Root {
                path: dir.path().to_path_buf(),
                subfolders: true,
            },
            Root {
                path: child.clone(),
                subfolders: false,
            },
        ],
        vec![
            Root {
                path: child.clone(),
                subfolders: false,
            },
            Root {
                path: dir.path().to_path_buf(),
                subfolders: true,
            },
        ],
        vec![
            Root {
                path: dir.path().to_path_buf(),
                subfolders: false,
            },
            Root {
                path: dir.path().to_path_buf(),
                subfolders: true,
            },
        ],
    ] {
        let listed: BTreeSet<_> = walk(&roots).map(|r| r.unwrap().dir).collect();
        assert_eq!(listed.len(), 3);
        assert!(listed.contains(&std::fs::canonicalize(&grandchild).unwrap()));
    }
}

#[test]
fn unknown_definition_fields_and_unknown_variants_survive_multiple_real_saves() {
    let dir = TempDir::new("unknown-organization");
    for organization in [
        "version = 99\nfuture = 'keep'",
        "version = 1\n[[albums]]\nid = 1\nname = 'Future'\n[albums.kind]\nkind = 'future'\nrule = 'keep'",
        "version = 1\n[[albums]]\nid = 1\nname = 'Future'\n[albums.kind]\nkind = 'smart'\n[albums.kind.rules]\nfuture_rule = 'keep'",
        "version = 1\n[[albums]]\nid = 1\nname = 'Future'\n[albums.kind]\nkind = 'manual'\nmembers = []\nfuture_semantics = true",
    ] {
        let path = dir.path().join("config.toml");
        let nested = organization
            .replace("[[albums]]", "[[organization.albums]]")
            .replace("[albums.kind", "[organization.albums.kind");
        std::fs::write(&path, format!("[organization]\n{nested}")).unwrap();
        let expected: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for _ in 0..2 {
            let loaded = Config::load(&path);
            assert!(
                loaded.config.organization.protected(),
                "{organization}\n{:?}",
                loaded.config.organization
            );
            loaded.config.save(&path).unwrap();
            let actual: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(actual.get("organization"), expected.get("organization"));
        }
    }
}

#[test]
fn manual_membership_resolves_either_file_of_a_new_raw_jpeg_pair() {
    let dir = TempDir::new("pair-membership");
    let jpeg = dir.copy_fixture("P8050110.JPG", "photo.JPG");
    let mut config = Config::default();
    let id = config
        .organization
        .create(
            "Pair".into(),
            AlbumKind::Manual {
                members: BTreeSet::from([jpeg.clone()]),
            },
        )
        .unwrap();
    dir.copy_fixture("P8050110.ORF", "photo.ORF");
    let mut found = Vec::new();
    let source = ActiveSource::Album(id);
    crema_library::scan(&config.organization.roots(&source, &[]), |batch| {
        found.extend(batch.assets);
        std::ops::ControlFlow::Continue(())
    });
    assert_eq!(found.len(), 1);
    assert!(found[0].asset.files().any(|f| f.path() == jpeg));
    assert!(config.organization.contains(&source, &found[0].asset));
}

#[test]
fn even_the_last_storable_album_id_can_be_reopened_after_a_settings_save() {
    let dir = TempDir::new("last-album");
    let path = dir.path().join("config.toml");
    for (next, albums) in [
        (i64::MAX, String::new()),
        (
            1,
            format!(
                "\n[[organization.albums]]\nid = {}\nname = 'Keep me'\n[organization.albums.kind]\nkind = 'manual'\nmembers = []\n",
                i64::MAX
            ),
        ),
    ] {
        let text = format!("[organization]\nversion = 1\nnext_id = {next}\n{albums}");
        std::fs::write(&path, text).unwrap();
        let loaded = Config::load(&path);
        assert_eq!(loaded.notice, None);
        let mut config = loaded.config;
        let before = config.organization.clone();
        assert!(!before.protected());
        let created = config.organization.create(
            "Out of numbers".into(),
            AlbumKind::Manual {
                members: BTreeSet::new(),
            },
        );
        config.save(&path).unwrap();
        let again = Config::load(&path);
        assert_eq!(again.notice, None);
        assert_eq!(created, None);
        assert_eq!(again.config.organization, before);
    }
}

#[test]
fn a_manual_album_keeps_unknown_fields_and_names_that_are_not_text() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let dir = TempDir::new("mixed-names");
    let path = dir.path().join("config.toml");
    let text = "
[organization]
version = 1
future = 'keep'

[[organization.albums]]
id = 2
name = 'Archive'
color = 'red'
[organization.albums.kind]
kind = 'manual'
members = []
";
    std::fs::write(&path, text).unwrap();
    let mut config = Config::load(&path).config;
    let album = &mut config.organization.albums[0];
    let id = album.id;
    let AlbumKind::Manual { members } = &mut album.kind else {
        panic!("Archive should be a manual album");
    };
    members.insert(
        dir.path()
            .join(OsString::from_vec(b"raw-\xff.arw".to_vec())),
    );
    members.insert(dir.path().join("1234.jpg"));
    members.insert(dir.path().join("café/Ç.jpg"));
    let source = ActiveSource::Album(id);
    config.organization.last_source = Some(source.clone());
    config.save(&path).unwrap();
    let first = std::fs::read_to_string(&path).unwrap();
    assert!(first.contains("future = \"keep\"") && first.contains("color = \"red\""));
    assert!(first.contains("bytes = ") && first.contains("ff2e617277"));
    let loaded = Config::load(&path);
    assert_eq!(loaded.notice, None);
    assert_eq!(loaded.config, config);
    let folders = loaded.config.organization.roots(&source, &[]);
    assert_eq!(folders.len(), 2);
    assert_eq!(folders[0].path, dir.path());
    assert_eq!(folders[1].path, dir.path().join("café"));
    assert!(folders.iter().all(|r| !r.subfolders));
    loaded.config.save(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
}
