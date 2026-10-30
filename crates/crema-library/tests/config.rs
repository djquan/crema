mod common;

use std::fs;
use std::num::NonZeroU32;
use std::path::PathBuf;

use common::TempDir;
use crema_core::{Direction, Flag, KeywordPath, Query, Rating, RatingFilter, SortKey};
use crema_io::{Copyright, Dpi, ExportFormat, JpegQuality};
use crema_library::{
    AfterExport, Border, BorderWidth, Config, ConfigError, Dirs, ExportDefaults, ExportKind,
    MetadataPolicy, NamePattern, Root, Srgb8, WindowPlacement, default_export_folder,
};

fn dirs(base: &TempDir) -> Dirs {
    Dirs {
        config: base.path().join("config/crema"),
        cache: base.path().join("cache/crema"),
    }
}

fn customized() -> Config {
    Config {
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
            name_prefix: "P9".into(),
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
        },
    }
}

#[test]
fn a_missing_file_loads_the_defaults_and_writes_nothing() {
    let base = TempDir::new("config-missing");
    let dirs = dirs(&base);
    assert_eq!(
        Config::load(&dirs.config_file()).unwrap(),
        Config::default()
    );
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
    let folder = default_export_folder().expect("a home directory");
    assert!(
        folder.ends_with("Pictures/Crema Exports"),
        "{}",
        folder.display()
    );
}

#[test]
fn save_then_load_round_trips_and_creates_the_directory() {
    let base = TempDir::new("config-round-trip");
    let dirs = dirs(&base);
    let config = customized();
    config.save(&dirs.config_file()).unwrap();
    assert_eq!(Config::load(&dirs.config_file()).unwrap(), config);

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
    let config = Config::load(&dirs.config_file()).unwrap();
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

#[test]
fn invalid_values_are_parse_errors_naming_the_file() {
    let base = TempDir::new("config-invalid");
    let dirs = dirs(&base);
    fs::create_dir_all(&dirs.config).unwrap();
    for text in [
        "[export]\njpeg_quality = 0\n",
        "[export]\nlong_edge = 0\n",
        "[export]\nname_pattern = \"{size}\"\n",
        "[export]\nmetadata = \"some\"\n",
        "[export]\ndpi = 0\n",
        "[export]\ncopyright = \"  \"\n",
        "[export.border]\nwidth = 101\n",
        "[export.border]\ncolor = \"red\"\n",
        "[window]\nwidth = 800.0\n",
        "[last_query]\nrating = { at_least = 9 }\n",
        "thumbnail_size = \"big\"\n",
        "[[roots]\n",
    ] {
        fs::write(dirs.config_file(), text).unwrap();
        match Config::load(&dirs.config_file()) {
            Err(e @ ConfigError::Parse { .. }) => {
                assert!(
                    e.to_string()
                        .starts_with(&dirs.config_file().display().to_string()),
                    "{e}"
                );
            }
            other => panic!("{text:?}: expected a parse error, got {other:?}"),
        }
    }
}

#[test]
fn unknown_keys_are_ignored() {
    let base = TempDir::new("config-unknown");
    let dirs = dirs(&base);
    fs::create_dir_all(&dirs.config).unwrap();
    fs::write(
        dirs.config_file(),
        "future_setting = 1\nthumbnail_size = 300\n",
    )
    .unwrap();
    assert_eq!(
        Config::load(&dirs.config_file()).unwrap().thumbnail_size,
        300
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

    let system = Dirs::system().expect("a home directory");
    assert!(system.config.ends_with("crema"));
    assert!(system.cache.ends_with("crema"));
    assert_ne!(system.config, system.cache);
}
