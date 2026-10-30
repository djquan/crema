use std::fs;
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use crema_core::Query;
use crema_io::{Copyright, Dpi, ExportFormat, JpegQuality, write_atomically};
use serde::{Deserialize, Serialize};

use crate::border::Border;
use crate::export::NamePattern;
use crate::scan::Root;

/// Where Crema keeps its own files: `<config>/config.toml` and `<cache>/thumbs/`. Production
/// uses the platform directories; tests pass their own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirs {
    pub config: PathBuf,
    pub cache: PathBuf,
}

impl Dirs {
    /// `crema/` under the user's config and cache directories (`$XDG_CONFIG_HOME` and
    /// `$XDG_CACHE_HOME` on Linux). `None` when the platform reports no home directory.
    pub fn system() -> Option<Dirs> {
        let base = directories::BaseDirs::new()?;
        Some(Dirs {
            config: base.config_dir().join("crema"),
            cache: base.cache_dir().join("crema"),
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }

    pub fn thumbs(&self) -> PathBuf {
        self.cache.join("thumbs")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: {source}", path.display())]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("could not encode the config: {0}")]
    Encode(#[from] toml::ser::Error),
}

/// `config.toml`. Every field has a default, so a missing file or a partial one loads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub roots: Vec<Root>,
    /// The root shown when the app last ran, shown again at launch.
    pub last_folder: Option<PathBuf>,
    pub last_query: Query,
    /// Edge of a grid cell, in logical pixels.
    pub thumbnail_size: u32,
    /// Where the window was when the app last closed.
    pub window: Option<WindowPlacement>,
    pub export: ExportDefaults,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            roots: Vec::new(),
            last_folder: None,
            last_query: Query::default(),
            thumbnail_size: 192,
            window: None,
            export: ExportDefaults::default(),
        }
    }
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    pub folder: Option<PathBuf>,
    pub name_pattern: NamePattern,
    pub after: AfterExport,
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

/// Whether an export keeps its source's camera, exposure, date, and rating.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetadataPolicy {
    #[default]
    Keep,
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
    /// The config at `path`, or the default when the file does not exist.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(source) => {
                return Err(ConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Writes atomically, creating the directory if needed.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string(self)?;
        let io_error = |source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(io_error)?;
        }
        write_atomically(path, text.as_bytes()).map_err(io_error)
    }
}
