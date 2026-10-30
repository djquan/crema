//! The export sheet: a form over the export defaults, then a batch's progress.

use std::fmt;
use std::num::NonZeroU32;
use std::path::PathBuf;

use crema_core::{Asset, AssetId, AssetMeta};
use crema_io::{JpegQuality, KeptMetadata};
use crema_library::{
    AfterExport, ExportDefaults, ExportItem, ExportKind, ExportSettings, MetadataPolicy,
    NameFields, NamePattern, PatternError, default_export_folder, extension,
};

/// A change to one field of the form.
#[derive(Clone, Debug, PartialEq)]
pub enum FormEdit {
    Kind(ExportKind),
    Quality(u8),
    Resize(bool),
    LongEdge(String),
    Metadata(MetadataPolicy),
    Folder(String),
    Pattern(String),
    After(AfterExport),
}

/// The sheet's fields as the person typed them. Text fields stay text until `validate`.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportForm {
    pub kind: ExportKind,
    pub quality: u8,
    pub resize: bool,
    pub long_edge: String,
    pub metadata: MetadataPolicy,
    pub folder: String,
    pub pattern: String,
    pub after: AfterExport,
}

/// Why the form cannot start an export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormError {
    NoFolder,
    RelativeFolder,
    LongEdge,
    Pattern(PatternError),
}

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormError::NoFolder => f.write_str("Choose a destination folder"),
            FormError::RelativeFolder => {
                f.write_str("The destination must be a full path, like ~/Pictures/Exports")
            }
            FormError::LongEdge => f.write_str("The long edge is a whole number of pixels"),
            FormError::Pattern(e) => write!(f, "File name: {e}"),
        }
    }
}

impl ExportForm {
    pub fn new(defaults: &ExportDefaults) -> ExportForm {
        let folder = defaults
            .folder
            .clone()
            .or_else(default_export_folder)
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        ExportForm {
            kind: defaults.format,
            quality: defaults.jpeg_quality.get(),
            resize: defaults.long_edge.is_some(),
            long_edge: defaults.long_edge.map_or(2048, NonZeroU32::get).to_string(),
            metadata: defaults.metadata,
            folder,
            pattern: defaults.name_pattern.to_string(),
            after: defaults.after,
        }
    }

    pub fn edit(&mut self, edit: FormEdit) {
        match edit {
            FormEdit::Kind(kind) => self.kind = kind,
            FormEdit::Quality(quality) => self.quality = quality.clamp(1, 100),
            FormEdit::Resize(on) => self.resize = on,
            FormEdit::LongEdge(text) => self.long_edge = text,
            FormEdit::Metadata(policy) => self.metadata = policy,
            FormEdit::Folder(text) => self.folder = text,
            FormEdit::Pattern(text) => self.pattern = text,
            FormEdit::After(after) => self.after = after,
        }
    }

    /// The defaults this form describes, or the first thing wrong with it.
    pub fn validate(&self) -> Result<ExportDefaults, FormError> {
        let folder = match crate::app::folder_path(self.folder.trim()) {
            None => return Err(FormError::NoFolder),
            Some(path) if path.is_relative() => return Err(FormError::RelativeFolder),
            Some(path) => path,
        };
        let long_edge = if self.resize {
            Some(
                self.long_edge
                    .trim()
                    .parse::<NonZeroU32>()
                    .map_err(|_| FormError::LongEdge)?,
            )
        } else {
            None
        };
        Ok(ExportDefaults {
            format: self.kind,
            jpeg_quality: JpegQuality::new(self.quality).expect("edit clamps the quality"),
            long_edge,
            metadata: self.metadata,
            folder: Some(folder),
            name_pattern: NamePattern::parse(&self.pattern).map_err(FormError::Pattern)?,
            after: self.after,
        })
    }
}

/// How far a batch has got.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub batch: u64,
    pub total: usize,
    pub written: Vec<PathBuf>,
    pub failed: Vec<String>,
}

impl Progress {
    pub fn done(&self) -> usize {
        self.written.len() + self.failed.len()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Editing,
    Running {
        progress: Progress,
        cancelling: bool,
    },
    Finished {
        progress: Progress,
        cancelled: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportSheet {
    /// What the sheet exports: the selection when it opened, in grid order.
    pub ids: Vec<AssetId>,
    pub form: ExportForm,
    pub phase: Phase,
}

impl ExportSheet {
    pub fn new(ids: Vec<AssetId>, defaults: &ExportDefaults) -> ExportSheet {
        ExportSheet {
            ids,
            form: ExportForm::new(defaults),
            phase: Phase::Editing,
        }
    }
}

/// Each asset as the batch writes it: its primary file (the RAW of a pair) rendered with
/// its edits, named by the pattern.
pub fn items<'a>(
    assets: impl ExactSizeIterator<Item = (&'a Asset, &'a AssetMeta)>,
    defaults: &ExportDefaults,
) -> Vec<ExportItem> {
    let count = assets.len();
    assets
        .enumerate()
        .map(|(i, (asset, meta))| {
            let file = asset.primary().path();
            let stem = file.file_stem().unwrap_or_default().to_string_lossy();
            let fields = NameFields {
                stem: &stem,
                index: i + 1,
                count,
                captured: meta.captured,
                rating: meta.rating,
            };
            ExportItem {
                source: file.to_path_buf(),
                edits: meta.edits.clone(),
                stem: defaults.name_pattern.expand(&fields),
                metadata: (defaults.metadata == MetadataPolicy::Keep).then(|| KeptMetadata {
                    camera: meta.camera.clone(),
                    exposure: meta.exposure.clone(),
                    captured: meta.captured,
                    rating: meta.rating,
                }),
            }
        })
        .collect()
}

/// The folder, format, and size every item is written with.
pub fn settings(defaults: &ExportDefaults) -> ExportSettings {
    ExportSettings {
        format: defaults.format(),
        long_edge: defaults.long_edge,
        folder: defaults
            .folder
            .clone()
            .expect("validated defaults name a folder"),
    }
}

/// The file name the first item would get, for the sheet to preview.
pub fn preview_name(first: Option<&ExportItem>, defaults: &ExportDefaults) -> Option<String> {
    first.map(|item| format!("{}.{}", item.stem, extension(defaults.format())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_made_from_defaults_validates_back_to_them() {
        let defaults = ExportDefaults {
            format: ExportKind::Png,
            jpeg_quality: JpegQuality::new(64).unwrap(),
            long_edge: NonZeroU32::new(3000),
            metadata: MetadataPolicy::Strip,
            folder: Some(PathBuf::from("/exports/print")),
            name_pattern: NamePattern::parse("{date}_{n}").unwrap(),
            after: AfterExport::Reveal,
        };
        assert_eq!(ExportForm::new(&defaults).validate(), Ok(defaults.clone()));
        let full = ExportDefaults {
            long_edge: None,
            ..defaults
        };
        let form = ExportForm::new(&full);
        assert_eq!(
            (form.resize, form.long_edge.as_str()),
            (false, "2048"),
            "a full-size export offers 2048 once resizing is ticked"
        );
        assert_eq!(form.validate(), Ok(full));
    }
}
