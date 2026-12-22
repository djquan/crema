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
