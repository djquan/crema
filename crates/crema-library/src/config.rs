use std::fs;
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crema_core::Query;
use crema_io::{Copyright, Dpi, ExportFormat, JpegQuality};
use serde::{Deserialize, Serialize};

use crate::Organization;
use crate::border::Border;
use crate::export::NamePattern;
use crate::presets::Presets;
use crate::scan::Root;
use crate::{ModelFile, Recognition, SUBJECT, private_dir, stored_path};

/// Where Crema keeps its own files: `<config>/config.toml` and `<cache>/thumbs/`. Production
/// uses the platform directories; tests pass their own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirs {
    pub config: PathBuf,
    pub cache: PathBuf,
    /// For what is neither a setting nor quickly made again: models, sightings, and names.
    pub data: PathBuf,
}

impl Dirs {
    /// `crema/` under the user's config, cache, and data directories (`$XDG_CONFIG_HOME`,
    /// `$XDG_CACHE_HOME`, and `$XDG_DATA_HOME` on Linux). `None` when the platform reports no home directory.
    pub fn system() -> Option<Dirs> {
        let base = directories::BaseDirs::new()?;
        Some(Dirs {
            config: base.config_dir().join("crema"),
            cache: base.cache_dir().join("crema"),
            data: base.data_dir().join("crema"),
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }

    pub fn thumbs(&self) -> PathBuf {
        self.cache.join("thumbs")
    }

    pub fn models(&self) -> PathBuf {
        self.data.join("models")
    }

    pub fn sightings(&self) -> PathBuf {
        self.data.join("sightings")
    }

    /// What was measured of each photo for culling, which is made again from the photos.
    pub fn cull(&self) -> PathBuf {
        self.cache.join("cull")
    }

    pub fn people_file(&self) -> PathBuf {
        self.data.join("people.toml")
    }

    /// What each album photo held when it was last seen, which cannot be found again once
    /// the photo has moved.
    pub fn album_keys(&self) -> PathBuf {
        self.data.join("album-keys.log")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: another Crema is using this configuration; close it before opening another window", path.display())]
    InUse { path: PathBuf },
    #[error("could not encode the config: {0}")]
    Encode(#[from] toml::ser::Error),
}

/// Exclusive ownership of the configuration until the last writer stops.
#[derive(Debug)]
pub struct ConfigLease {
    path: PathBuf,
    lock: fs::File,
}

impl ConfigLease {
    /// Acquires ownership before loading. The lock file stays in place because replacing
    /// or removing its inode would let a second process acquire a different lock.
    pub fn acquire(path: &Path) -> Result<Self, ConfigError> {
        let io_error = |source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        };
        let path = match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_symlink() => {
                let target = fs::canonicalize(path).map_err(io_error)?;
                let text = private_dir::read_text(&target).map_err(io_error)?;
                toml::from_str::<Config>(&text).map_err(|error| io_error(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("the configuration symlink does not point to a valid Crema config; its target was left unchanged: {error}"),
                )))?;
                target
            }
            Ok(_) => path.to_path_buf(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
            Err(error) => return Err(io_error(error)),
        };
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        private_dir::create(dir).map_err(io_error)?;
        let lock = crema_io::open_private(&dir.join(".crema-config.lock")).map_err(io_error)?;
        match lock.try_lock() {
            Ok(()) => Ok(Self {
                path: path.clone(),
                lock,
            }),
            Err(fs::TryLockError::WouldBlock) => Err(ConfigError::InUse { path }),
            Err(fs::TryLockError::Error(source)) => Err(io_error(source)),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ConfigLease {
    /// Closing the file is not enough: a process being started at that moment holds a copy of
    /// it, and the lock with it, until its own program runs.
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

/// `config.toml`. Every field has a default, so a missing file or a partial one loads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub roots: Vec<Root>,
    pub organization: Organization,
    /// The root shown when the app last ran, shown again at launch.
    #[serde(with = "stored_path::option")]
    pub last_folder: Option<PathBuf>,
    pub last_query: Query,
    /// Edge of a grid cell, in logical pixels.
    pub thumbnail_size: u32,
    /// Where the window was when the app last closed.
    pub window: Option<WindowPlacement>,
    pub export: ExportDefaults,
    pub recognition: Recognition,
    /// Whether masks offer the subject, which needs a model.
    pub select_subject: bool,
    #[serde(skip_serializing_if = "Presets::is_empty")]
    pub presets: Presets,
    #[serde(flatten)]
    pub unknown: UnknownSettings,
}

/// Keys of a section this version does not know, kept so a newer Crema's settings survive
/// a save by this one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnknownSettings(toml::Table);

impl UnknownSettings {
    pub(crate) fn merged(&self, other: &Self) -> Option<Self> {
        let mut values = self.0.clone();
        for (key, value) in &other.0 {
            if values.get(key).is_some_and(|kept| kept != value) {
                return None;
            }
            values.insert(key.clone(), value.clone());
        }
        Some(Self(values))
    }
}

impl Default for Config {
    fn default() -> Config {
        Config {
            roots: Vec::new(),
            organization: Organization::default(),
            last_folder: None,
            last_query: Query::default(),
            thumbnail_size: 192,
            window: None,
            export: ExportDefaults::default(),
            recognition: Recognition::default(),
            select_subject: false,
            presets: Presets::default(),
            unknown: UnknownSettings::default(),
        }
    }
}

impl Config {
    /// The files of every model that is turned on.
    pub fn models(&self) -> Vec<ModelFile> {
        let mut files = self.recognition.files();
        files.extend(self.select_subject.then_some(SUBJECT));
        files
    }
}

/// A config as loaded, with the notice to show when the file could not be read whole.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub config: Config,
    pub notice: Option<String>,
}

/// A window's inner size and outer position, in logical pixels. The position is missing
/// where the platform does not report one (Wayland).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowPlacement {
    pub width: f32,
    pub height: f32,
    pub x: Option<f32>,
    pub y: Option<f32>,
}

/// The export sheet's settings, as last used.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportDefaults {
    pub format: ExportKind,
    /// Kept while another format is chosen, so switching back restores it.
    pub jpeg_quality: JpegQuality,
    /// `None` exports at full size.
    pub long_edge: Option<NonZeroU32>,
    pub bordered: bool,
    /// Kept while borders are off, so turning them on restores it.
    pub border: Border,
    pub dpi: Dpi,
    pub metadata: MetadataPolicy,
    /// Written whatever `metadata` says: an explicit copyright is always wanted.
    pub copyright: Option<Copyright>,
    /// `None` until an export picks one; `default_export_folder` stands in.
    #[serde(with = "stored_path::option")]
    pub folder: Option<PathBuf>,
    pub name_pattern: NamePattern,
    pub after: AfterExport,
    #[serde(flatten)]
    pub unknown: UnknownSettings,
}

impl Default for ExportDefaults {
    fn default() -> ExportDefaults {
        ExportDefaults {
            format: ExportKind::Jpeg,
            jpeg_quality: JpegQuality::new(90).expect("90 is a valid quality"),
            long_edge: None,
            bordered: false,
            border: Border::default(),
            dpi: Dpi::default(),
            metadata: MetadataPolicy::default(),
            copyright: None,
            folder: None,
            name_pattern: NamePattern::default(),
            after: AfterExport::default(),
            unknown: UnknownSettings::default(),
        }
    }
}

/// `Pictures/Crema Exports` in the home directory.
pub fn default_export_folder() -> Option<PathBuf> {
    let dirs = directories::UserDirs::new()?;
    let pictures = dirs
        .picture_dir()
        .map_or_else(|| dirs.home_dir().join("Pictures"), Path::to_path_buf);
    Some(pictures.join("Crema Exports"))
}

/// Which fields of the source go into exported copies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetadataPolicy {
    #[default]
    Keep,
    /// Exclude GPS tags. Descriptions and keywords can still contain place names.
    WithoutGps,
    Strip,
}

/// What happens once a batch finishes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AfterExport {
    #[default]
    Nothing,
    /// Shows the exported files in the file manager.
    Reveal,
}

impl ExportDefaults {
    pub fn format(&self) -> ExportFormat {
        match self.format {
            ExportKind::Jpeg => ExportFormat::Jpeg(self.jpeg_quality),
            ExportKind::Png => ExportFormat::Png,
            ExportKind::Tiff16 => ExportFormat::Tiff16,
        }
    }

    /// The border exports get, if any.
    pub fn chosen_border(&self) -> Option<Border> {
        self.bordered.then_some(self.border)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportKind {
    #[default]
    Jpeg,
    Png,
    Tiff16,
}

impl Config {
    /// The config at `path`, or the default when the file does not exist. A file that cannot
    /// be read or does not parse never stops a launch: it is moved aside as
    /// `config.toml.bad-<time>`, the sections that do parse are kept, the rest take defaults,
    /// and the notice says so.
    pub fn load(path: &Path) -> Loaded {
        let (config, reset, why) = match private_dir::read_text(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Loaded {
                    config: Config::default(),
                    notice: None,
                };
            }
            Err(e) => (
                Config::default(),
                vec!["all settings".to_string()],
                e.to_string(),
            ),
            Ok(text) => match toml::from_str(&text) {
                Ok(config) => {
                    return Loaded {
                        config,
                        notice: None,
                    };
                }
                Err(e) => {
                    let (config, reset) = Config::salvage(&text);
                    (config, reset, e.message().to_string())
                }
            },
        };
        let kept = Config::keep_aside(path);
        let mut notice = format!("{} could not be read ({why}); ", path.display());
        match &kept {
            Ok(aside) => notice.push_str(&format!("it was kept as {} and ", aside.display())),
            Err(e) => notice.push_str(&format!("it could not be moved aside ({e}) and ")),
        }
        notice.push_str(&if reset.is_empty() {
            "defaults are used".to_string()
        } else {
            format!("{} took defaults", reset.join(", "))
        });
        Loaded {
            config,
            notice: Some(notice),
        }
    }

    /// What loads of a file that does not parse whole: every top-level section that parses
    /// on its own, and the names of those that did not. A file that is not TOML at all
    /// gives the defaults.
    fn salvage(text: &str) -> (Config, Vec<String>) {
        let Ok(table) = toml::from_str::<toml::Table>(text) else {
            return (Config::default(), vec!["all settings".to_string()]);
        };
        let mut kept = toml::Table::new();
        let mut reset = Vec::new();
        for (key, value) in table {
            let alone = toml::Table::from_iter([(key.clone(), value.clone())]);
            if alone.try_into::<Config>().is_ok() {
                kept.insert(key, value);
            } else {
                reset.push(key);
            }
        }
        let config = kept.try_into().unwrap_or_default();
        (config, reset)
    }

    /// Reserve a fresh backup name even when two recoveries share a timestamp.
    fn keep_aside(path: &Path) -> io::Result<PathBuf> {
        let kind = fs::symlink_metadata(path)?.file_type();
        if !(kind.is_file() || (kind.is_dir() && fs::read_dir(path)?.next().is_none())) {
            return Err(io::Error::other(
                "expected a settings file or an empty folder",
            ));
        }
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut base = path.file_name().unwrap_or_default().to_os_string();
        base.push(format!(".bad-{seconds}"));
        let mut n = 0;
        loop {
            let mut name = base.clone();
            if n != 0 {
                name.push(format!("-{n}"));
            }
            let aside = path.with_file_name(name);
            let reserve = if kind.is_dir() {
                fs::create_dir(&aside)
            } else {
                fs::File::create_new(&aside).map(drop)
            };
            match reserve {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    n += 1;
                    continue;
                }
                Err(e) => return Err(e),
            }
            if let Err(error) = fs::rename(path, &aside) {
                if kind.is_dir() {
                    let _ = fs::remove_dir(&aside);
                } else {
                    let _ = fs::remove_file(&aside);
                }
                return Err(error);
            }
            return Ok(aside);
        }
    }

    /// Writes atomically, creating the directory if needed.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string(self)?;
        let io_error = |source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        };
        private_dir::write_text(path, &text).map_err(io_error)
    }
}
