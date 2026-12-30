mod common;

use std::ffi::OsString;
use std::fs;
use std::num::NonZeroU32;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use common::TempDir;
use crema_core::{Direction, Flag, KeywordPath, PhotoType, Query, Rating, RatingFilter, SortKey};
use crema_io::{Copyright, Dpi, ExportFormat, JpegQuality};
use crema_library::{
    ActiveSource, AfterExport, AlbumKind, Border, BorderWidth, Config, ConfigLease, Dirs,
    ExportDefaults, ExportKind, MetadataPolicy, NamePattern, PeopleModel, Recognition, Root, Srgb8,
    UnknownSettings, WindowPlacement, default_export_folder,
};

fn dirs(base: &TempDir) -> Dirs {
    Dirs {
        config: base.path().join("config/crema"),
        cache: base.path().join("cache/crema"),
        data: base.path().join("data/crema"),
    }
}

fn customized() -> Config {
    Config {
        select_subject: true,
        organization: Default::default(),
        presets: Default::default(),
        roots: vec![
            Root {
                path: PathBuf::from("/photos/2026"),
                subfolders: true,
            },
            Root {
                path: PathBuf::from("/photos/scans"),
                subfolders: false,
            },
        ],
        last_folder: Some(PathBuf::from("/photos/scans")),
        last_query: Query {
            rating: RatingFilter::AtLeast(Rating::new(2).unwrap()),
            flag: Some(Flag::Rejected),
            file_type: Some(PhotoType::Raw),
            edited: Some(false),
            name_contains: "P9".into(),
            name_prefix: String::new(),
            keywords: [KeywordPath::parse("Animals > Dog").unwrap()].into(),
            sort: SortKey::Captured,
            dir: Direction::Descending,
        },
        thumbnail_size: 256,
        window: Some(WindowPlacement {
            width: 1440.0,
            height: 900.0,
            x: Some(120.0),
            y: Some(-40.0),
        }),
        export: ExportDefaults {
            format: ExportKind::Tiff16,
            jpeg_quality: JpegQuality::new(77).unwrap(),
            long_edge: NonZeroU32::new(2048),
            bordered: true,
            border: Border {
                width: BorderWidth::new(35).unwrap(),
                color: Srgb8([0x33, 0x66, 0x99]),
            },
            dpi: Dpi::new(240).unwrap(),
            metadata: MetadataPolicy::Strip,
            copyright: Some(Copyright::new("© 2026 Dan Quan").unwrap()),
            folder: Some(PathBuf::from("/exports/web")),
            name_pattern: NamePattern::parse("{date}-{name}").unwrap(),
            after: AfterExport::Reveal,
            unknown: UnknownSettings::default(),
        },
        recognition: Recognition {
            people: Some(PeopleModel::Large),
            pets: true,
            unknown: UnknownSettings::default(),
        },
        unknown: UnknownSettings::default(),
    }
}

/// `Config::load` for a file that is expected to read whole.
fn load(path: &Path) -> Config {
    let loaded = Config::load(path);
    assert_eq!(loaded.notice, None, "{:?}", loaded.notice);
    loaded.config
}

fn bad_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".bad-"))
        .collect();
    names.sort();
    names
}

#[test]
fn a_missing_file_loads_the_defaults_and_writes_nothing() {
    let base = TempDir::new("config-missing");
    let dirs = dirs(&base);
    assert_eq!(load(&dirs.config_file()), Config::default());
    assert!(!dirs.config.exists());
}

#[test]
fn defaults_are_what_the_app_starts_with() {
    let config = Config::default();
    assert!(config.roots.is_empty());
    assert_eq!(config.last_query, Query::default());
    assert_eq!(config.thumbnail_size, 192);
    assert_eq!(
        config.export.format(),
        ExportFormat::Jpeg(JpegQuality::new(90).unwrap())
    );
    assert_eq!(config.export.long_edge, None);
    assert_eq!(config.export.metadata, MetadataPolicy::Keep);
    assert_eq!(config.export.chosen_border(), None);
    assert_eq!(
        config.export.border,
        Border {
            width: BorderWidth::new(20).unwrap(),
            color: Srgb8::WHITE,
        },
        "a 2% white border once borders are turned on"
    );
    assert_eq!(config.export.dpi, Dpi::new(300).unwrap());
    assert_eq!(config.export.copyright, None);
    assert_eq!(config.export.folder, None);
    assert_eq!(config.export.name_pattern.to_string(), "{name}");
    assert_eq!(config.export.after, AfterExport::Nothing);
    assert_eq!(config.last_folder, None);
    assert_eq!(config.window, None);
    assert!(config.models().is_empty(), "every model is asked for first");
    let folder = default_export_folder().expect("a home directory");
    assert!(
        folder.ends_with("Pictures/Crema Exports"),
        "{}",
        folder.display()
    );
}

/// The settings list the folders someone keeps photos in.
#[test]
fn the_settings_folder_is_private_whichever_way_it_is_created() {
    let base = TempDir::new("config-private");
    let saved = base.path().join("saved/crema");
    Config::default().save(&saved.join("config.toml")).unwrap();
    let file = fs::metadata(saved.join("config.toml")).unwrap();
    assert_eq!(file.permissions().mode() & 0o077, 0);
    let leased = base.path().join("leased/crema");
    let _lease = ConfigLease::acquire(&leased.join("config.toml")).unwrap();
    for dir in [saved, leased] {
        let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{}", dir.display());
    }
}

#[test]
fn save_then_load_round_trips_and_creates_the_directory() {
    let base = TempDir::new("config-round-trip");
    let dirs = dirs(&base);
    let config = customized();
    config.save(&dirs.config_file()).unwrap();
    assert_eq!(load(&dirs.config_file()), config);

    let names: Vec<String> = fs::read_dir(&dirs.config)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["config.toml"], "no temp files left behind");
}

#[test]
fn the_file_is_plain_toml_a_person_can_edit() {
    let base = TempDir::new("config-text");
    let dirs = dirs(&base);
    customized().save(&dirs.config_file()).unwrap();
    let text = fs::read_to_string(dirs.config_file()).unwrap();
    for expected in [
        "thumbnail_size = 256",
        "[[roots]]",
        "path = \"/photos/scans\"",
        "subfolders = false",
        "[last_query]",
        "sort = \"captured\"",
        "flag = \"rejected\"",
        "[export]",
        "format = \"tiff16\"",
        "jpeg_quality = 77",
        "long_edge = 2048",
        "last_folder = \"/photos/scans\"",
        "[window]",
        "width = 1440.0",
        "y = -40.0",
        "metadata = \"strip\"",
        "folder = \"/exports/web\"",
        "name_pattern = \"{date}-{name}\"",
        "after = \"reveal\"",
        "bordered = true",
        "dpi = 240",
        "copyright = \"© 2026 Dan Quan\"",
        "[export.border]",
        "width = 35",
        "color = \"#336699\"",
        "[recognition]",
        "people = \"large\"",
        "pets = true",
    ] {
        assert!(text.contains(expected), "{expected:?} missing from\n{text}");
    }
}

#[test]
fn a_partial_file_fills_in_defaults() {
    let base = TempDir::new("config-partial");
    let dirs = dirs(&base);
    fs::create_dir_all(&dirs.config).unwrap();
    fs::write(
        dirs.config_file(),
        "[[roots]]\npath = \"/photos\"\n\n[export]\nformat = \"png\"\n",
    )
    .unwrap();
    let config = load(&dirs.config_file());
    assert_eq!(
        config.roots,
        vec![Root {
            path: PathBuf::from("/photos"),
            subfolders: true,
        }],
        "subfolders defaults to on"
    );
    assert_eq!(config.export.format(), ExportFormat::Png);
    assert_eq!(config.export.jpeg_quality, JpegQuality::new(90).unwrap());
    assert_eq!(config.thumbnail_size, 192);
    assert_eq!(config.last_query, Query::default());
}

/// A value this version rejects, or a newer one it does not know, never stops a launch:
/// the file is kept aside under a new name, the sections that parse are kept, the rest take
/// defaults, and the notice names the file, the reason, and what was reset.
#[test]
fn an_unreadable_file_is_kept_aside_and_the_rest_loads() {
    let base = TempDir::new("config-invalid");
    let dirs = dirs(&base);
    fs::create_dir_all(&dirs.config).unwrap();
    let roots = "thumbnail_size = 300\n\n[[roots]]\npath = \"/photos\"\n\n";
    for (bad, reset) in [
        ("[export]\njpeg_quality = 0\n", "export"),
        ("[export]\nlong_edge = 0\n", "export"),
        ("[export]\nname_pattern = \"{size}\"\n", "export"),
        ("[export]\nmetadata = \"some\"\n", "export"),
        ("[export]\nformat = \"avif\"\n", "export"),
        ("[export]\ndpi = 0\n", "export"),
        ("[export]\ncopyright = \"  \"\n", "export"),
        ("[export.border]\nwidth = 101\n", "export"),
        ("[export.border]\ncolor = \"red\"\n", "export"),
        ("[window]\nwidth = 800.0\n", "window"),
        ("[last_query]\nrating = { at_least = 9 }\n", "last_query"),
    ] {
        let text = format!("{roots}{bad}");
        fs::write(dirs.config_file(), &text).unwrap();
        let loaded = Config::load(&dirs.config_file());
        let notice = loaded
            .notice
            .clone()
            .unwrap_or_else(|| panic!("{bad:?}: no notice"));
        assert!(
            notice.starts_with(&format!(
                "{} could not be read (",
                dirs.config_file().display()
            )),
            "{notice}"
        );
        assert!(
            notice.contains(&format!("{reset} took defaults")),
            "{bad:?}: {notice}"
        );
        assert_eq!(
            loaded.config.roots,
            vec![Root {
                path: PathBuf::from("/photos"),
                subfolders: true,
            }],
            "{bad:?}: the sections that parse are kept"
        );
        assert_eq!(loaded.config.thumbnail_size, 300, "{bad:?}");
        assert_eq!(loaded.config.export, ExportDefaults::default(), "{bad:?}");
        assert!(
            !dirs.config_file().exists(),
            "{bad:?}: kept aside, not left to be overwritten"
        );
        let kept = bad_files(&dirs.config);
        assert_eq!(kept.len(), 1, "{bad:?}: {kept:?}");
        assert!(kept[0].starts_with("config.toml.bad-"), "{kept:?}");
        assert!(
            notice.contains(&format!(
                "it was kept as {}",
                dirs.config.join(&kept[0]).display()
            )),
            "{notice}"
        );
        assert_eq!(
            fs::read_to_string(dirs.config.join(&kept[0])).unwrap(),
            text,
            "byte for byte"
        );
        fs::remove_file(dirs.config.join(&kept[0])).unwrap();

        Config::default().save(&dirs.config_file()).unwrap();
        assert_eq!(
            load(&dirs.config_file()),
            Config::default(),
            "a launch can save over it"
        );
    }

    for text in [
        "thumbnail_size = \"big\"\n",
        "[[roots]\n",
        "roots = [ { path = \"/tmp\"\n",
    ] {
        fs::write(dirs.config_file(), text).unwrap();
        let loaded = Config::load(&dirs.config_file());
        assert_eq!(loaded.config, Config::default(), "{text:?}");
        let notice = loaded.notice.unwrap();
        assert!(
            notice.contains("thumbnail_size took defaults")
                || notice.contains("all settings took defaults"),
            "{text:?}: {notice}"
        );
        for kept in bad_files(&dirs.config) {
            fs::remove_file(dirs.config.join(kept)).unwrap();
        }
    }
}

#[test]
fn recovering_settings_keeps_every_earlier_backup() {
    use std::time::{SystemTime, UNIX_EPOCH};
    let dir = TempDir::new("config-backups");
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut previous = Vec::new();
    for stamp in seconds..seconds + 10 {
        previous.push(dir.write(&format!("config.toml.bad-{stamp}"), b"previous"));
    }
    let file = dir.write("config.toml", b"invalid = [");
    let notice = Config::load(&file).notice.unwrap();
    for backup in previous {
        assert_eq!(fs::read_to_string(backup).unwrap(), "previous");
    }
    assert!(!file.exists());
    assert!(bad_files(dir.path()).iter().any(|name| {
        let path = dir.path().join(name);
        notice.contains(path.to_str().unwrap()) && fs::read(path).unwrap() == b"invalid = ["
    }));
}

#[test]
fn oversized_settings_are_kept_without_parsing_them() {
    let dir = TempDir::new("config-size");
    let path = dir.path().join("config.toml");
    fs::File::create_new(&path)
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    let loaded = Config::load(&path);
    assert!(loaded.notice.unwrap().contains("larger than"));
    let backups = bad_files(dir.path());
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::metadata(dir.path().join(&backups[0])).unwrap().len(),
        1 << 30
    );
}

#[test]
fn settings_recovery_does_not_move_a_nonempty_directory() {
    let dir = TempDir::new("config-folder");
    let other = dir.write("config.toml/other", b"keep this here");
    let loaded = Config::load(&dir.path().join("config.toml"));
    assert!(loaded.notice.is_some());
    assert!(other.is_file());
    assert_eq!(fs::read(other).unwrap(), b"keep this here");
}

#[test]
fn a_file_that_cannot_be_read_is_kept_aside_and_defaults_load() {
    let base = TempDir::new("config-unreadable");
    let dirs = dirs(&base);
    fs::create_dir_all(&dirs.config).unwrap();
    let bytes = b"thumbnail_size = 300\n\xFF\xFE\x80 not text";
    fs::write(dirs.config_file(), bytes).unwrap();
    let loaded = Config::load(&dirs.config_file());
    assert_eq!(loaded.config, Config::default());
    let notice = loaded.notice.unwrap();
    let kept = bad_files(&dirs.config);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(
        notice.contains(&format!(
            "it was kept as {}",
            dirs.config.join(&kept[0]).display()
        )),
        "{notice}"
    );
    assert!(notice.contains("all settings took defaults"), "{notice}");
    assert_eq!(fs::read(dirs.config.join(&kept[0])).unwrap(), bytes);
    assert!(!dirs.config_file().exists());
    Config::default().save(&dirs.config_file()).unwrap();
    assert_eq!(load(&dirs.config_file()), Config::default());
    fs::remove_file(dirs.config.join(&kept[0])).unwrap();
    fs::remove_file(dirs.config_file()).unwrap();

    fs::create_dir_all(dirs.config_file()).unwrap();
    let loaded = Config::load(&dirs.config_file());
    assert_eq!(loaded.config, Config::default());
    let notice = loaded.notice.unwrap();
    assert!(
        notice.starts_with(&format!(
            "{} could not be read (",
            dirs.config_file().display()
        )),
        "{notice}"
    );
    assert!(
        !dirs.config_file().exists(),
        "a directory in the way moves too"
    );
    Config::default().save(&dirs.config_file()).unwrap();
}

/// Settings a newer Crema wrote are not this version's to drop: they load, survive a save,
/// and come back byte for byte in meaning.
#[test]
fn unknown_keys_survive_a_save() {
    let base = TempDir::new("config-unknown");
    let dirs = dirs(&base);
    fs::create_dir_all(&dirs.config).unwrap();
    fs::write(
        dirs.config_file(),
        "future_setting = 1\nthumbnail_size = 300\n\n[export]\nformat = \"png\"\nwatermark = \"© me\"\n\n[plugins.denoise]\nenabled = true\nstrength = 0.5\n",
    )
    .unwrap();
    let config = load(&dirs.config_file());
    assert_eq!(config.thumbnail_size, 300);
    assert_eq!(config.export.format, ExportKind::Png);
    assert_ne!(config.unknown, UnknownSettings::default());
    assert_ne!(config.export.unknown, UnknownSettings::default());

    let mut changed = config.clone();
    changed.thumbnail_size = 160;
    changed.export.jpeg_quality = JpegQuality::new(70).unwrap();
    changed.save(&dirs.config_file()).unwrap();
    let text = fs::read_to_string(dirs.config_file()).unwrap();
    for expected in [
        "future_setting = 1",
        "thumbnail_size = 160",
        "watermark = \"© me\"",
        "jpeg_quality = 70",
        "[plugins.denoise]",
        "enabled = true",
        "strength = 0.5",
    ] {
        assert!(text.contains(expected), "{expected:?} missing from\n{text}");
    }
    assert_eq!(load(&dirs.config_file()), changed);
    let plain = toml::from_str::<toml::Table>(&text).unwrap();
    assert_eq!(plain["future_setting"], toml::Value::Integer(1));
    assert_eq!(
        plain["export"]["watermark"],
        toml::Value::String("© me".into())
    );
    assert_eq!(
        plain["plugins"]["denoise"]["strength"],
        toml::Value::Float(0.5)
    );
}

#[test]
fn dirs_name_the_config_file_and_thumbnail_folder() {
    let base = TempDir::new("config-dirs");
    let dirs = dirs(&base);
    assert_eq!(
        dirs.config_file(),
        base.path().join("config/crema/config.toml")
    );
    assert_eq!(dirs.thumbs(), base.path().join("cache/crema/thumbs"));
    let data = base.path().join("data/crema");
    assert_eq!(dirs.models(), data.join("models"));
    assert_eq!(dirs.sightings(), data.join("sightings"));
    assert_eq!(dirs.people_file(), data.join("people.toml"));

    let system = Dirs::system().expect("a home directory");
    assert!(system.config.ends_with("crema"));
    assert!(system.cache.ends_with("crema"));
    assert!(system.data.ends_with("crema"));
    assert_ne!(system.data, system.cache, "a cleared cache keeps the names");
    assert_ne!(system.config, system.cache);
}

/// Linux file names are bytes. One that is not text must not stop every later save, wherever
/// in the settings it is.
#[test]
fn paths_that_are_not_utf8_survive_a_save_in_every_setting() {
    let base = TempDir::new("config-latin1");
    let dirs = dirs(&base);
    let latin1 = |name: &[u8]| PathBuf::from(OsString::from_vec([b"/photos/", name].concat()));
    let folder = latin1(b"Jos\xe9");
    let photo = latin1(b"Jos\xe9/caf\xe9.jpg");
    let plain = PathBuf::from("/photos/Jos\u{e9}/caf\u{e9}.jpg");
    let mut config = customized();
    config.roots.push(Root {
        path: folder.clone(),
        subfolders: false,
    });
    config.last_folder = Some(folder.clone());
    config.export.folder = Some(folder.clone());
    config
        .organization
        .create(
            "Trip".into(),
            AlbumKind::Manual {
                members: [photo, plain].into(),
            },
        )
        .unwrap();
    config.organization.last_source = Some(ActiveSource::Folder(folder));

    config.save(&dirs.config_file()).unwrap();
    assert_eq!(load(&dirs.config_file()), config);
    let text = fs::read_to_string(dirs.config_file()).unwrap();
    assert!(
        text.contains("/photos/Jos\u{e9}/caf\u{e9}.jpg"),
        "text stays text: {text}"
    );
}

/// The settings file is what an older Crema reads too, so a path that is text is written as
/// the plain string it has always been.
#[test]
fn text_paths_are_written_as_plain_strings() {
    let mut config = Config {
        roots: vec![Root {
            path: "/photos/caf\u{e9}".into(),
            subfolders: true,
        }],
        last_folder: Some("/photos/caf\u{e9}".into()),
        ..Config::default()
    };
    config.export.folder = Some("bytes:2f".into());
    config
        .organization
        .create(
            "Trip".into(),
            AlbumKind::Manual {
                members: ["/photos/b.jpg".into(), "/photos/a.jpg".into()].into(),
            },
        )
        .unwrap();
    config.organization.last_source = Some(ActiveSource::Folder("/photos/caf\u{e9}".into()));
    let base = TempDir::new("config-golden");
    let file = dirs(&base).config_file();
    config.save(&file).unwrap();
    let text = fs::read_to_string(&file).unwrap();
    for line in [
        "path = \"/photos/caf\u{e9}\"",
        "last_folder = \"/photos/caf\u{e9}\"",
        "folder = \"/photos/caf\u{e9}\"",
        "folder = \"bytes:2f\"",
        "members = [\"/photos/a.jpg\", \"/photos/b.jpg\"]",
    ] {
        assert_eq!(
            text.lines().filter(|l| *l == line).count(),
            1,
            "{line} in\n{text}"
        );
    }
    assert_eq!(load(&file), config);
}

#[test]
fn a_path_whose_bytes_are_not_hex_is_refused_with_a_reason() {
    let base = TempDir::new("config-bad-bytes");
    let dirs = dirs(&base);
    fs::create_dir_all(&dirs.config).unwrap();
    for bytes in ["2", "zz", "2f\u{e9}", "+1"] {
        fs::write(
            dirs.config_file(),
            format!("last_folder = {{ bytes = \"{bytes}\" }}\n"),
        )
        .unwrap();
        let loaded = Config::load(&dirs.config_file());
        assert_eq!(loaded.config, Config::default(), "{bytes}");
        let notice = loaded.notice.unwrap();
        assert!(notice.contains("are not hex"), "{bytes}: {notice}");
        assert!(
            notice.contains("last_folder took defaults"),
            "{bytes}: {notice}"
        );
        for kept in bad_files(&dirs.config) {
            fs::remove_file(dirs.config.join(kept)).unwrap();
        }
    }
}
