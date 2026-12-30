//! The export sheet: a form over the export defaults, then a batch's progress.

use std::fmt;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use crema_core::{Asset, AssetId, AssetMeta};
use crema_io::{Copyright, CopyrightError, Dpi, FileStamp, JpegQuality, KeptMetadata};
use crema_library::{
    AfterExport, Border, BorderWidth, ExportDefaults, ExportItem, ExportKind, ExportSettings,
    MetadataPolicy, NameFields, NamePattern, PatternError, Preset, Srgb8, UnknownSettings,
    default_export_folder, extension,
};

use crate::app::with_preset;
use crate::library::Library;

/// A change to one field of the form.
#[derive(Clone, Debug, PartialEq)]
pub enum FormEdit {
    Kind(ExportKind),
    Quality(u8),
    Resize(bool),
    LongEdge(String),
    Bordered(bool),
    BorderWidth(BorderWidth),
    BorderColor(BorderColor),
    BorderHex(String),
    Dpi(Dpi),
    Metadata(MetadataPolicy),
    Copyright(String),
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
    pub bordered: bool,
    pub border_width: BorderWidth,
    pub border_color: BorderColor,
    /// The custom color as typed, `#rrggbb`.
    pub border_hex: String,
    pub dpi: Dpi,
    pub metadata: MetadataPolicy,
    pub copyright: String,
    pub folder: String,
    pub pattern: String,
    pub after: AfterExport,
    /// Settings of a newer Crema the form knows nothing about, handed back as they came.
    pub unknown: UnknownSettings,
}

/// The name of a preset in the sheet's list, or none.
#[derive(Clone, Debug, PartialEq)]
pub struct PresetChoice(pub Option<String>);

impl fmt::Display for PresetChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_deref().unwrap_or("None"))
    }
}

/// Why the form cannot start an export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormError {
    NoFolder,
    RelativeFolder,
    LongEdge,
    BorderColor,
    Copyright(CopyrightError),
    Pattern(PatternError),
}

/// The border colors the sheet names, and one typed as hex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderColor {
    Black,
    White,
    Gray,
    Custom,
}

impl BorderColor {
    fn of(color: Srgb8) -> BorderColor {
        match color {
            Srgb8::BLACK => BorderColor::Black,
            Srgb8::WHITE => BorderColor::White,
            Srgb8::GRAY => BorderColor::Gray,
            _ => BorderColor::Custom,
        }
    }
}

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormError::NoFolder => f.write_str("Choose a destination folder"),
            FormError::RelativeFolder => {
                f.write_str("The destination must be a full path, like ~/Pictures/Exports")
            }
            FormError::LongEdge => f.write_str("The long edge is a whole number of pixels"),
            FormError::BorderColor => f.write_str("The border color is a hex color, like #1a2b3c"),
            FormError::Copyright(e) => write!(f, "Copyright: {e}"),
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
            .and_then(|p| p.into_os_string().into_string().ok())
            .unwrap_or_default();
        ExportForm {
            kind: defaults.format,
            quality: defaults.jpeg_quality.get(),
            resize: defaults.long_edge.is_some(),
            long_edge: defaults.long_edge.map_or(2048, NonZeroU32::get).to_string(),
            bordered: defaults.bordered,
            border_width: defaults.border.width,
            border_color: BorderColor::of(defaults.border.color),
            border_hex: defaults.border.color.to_string(),
            dpi: defaults.dpi,
            metadata: defaults.metadata,
            copyright: defaults
                .copyright
                .as_ref()
                .map(|c| c.as_str().to_owned())
                .unwrap_or_default(),
            folder,
            pattern: defaults.name_pattern.to_string(),
            after: defaults.after,
            unknown: defaults.unknown.clone(),
        }
    }

    pub fn edit(&mut self, edit: FormEdit) {
        match edit {
            FormEdit::Kind(kind) => self.kind = kind,
            FormEdit::Quality(quality) => self.quality = quality.clamp(1, 100),
            FormEdit::Resize(on) => self.resize = on,
            FormEdit::LongEdge(text) => self.long_edge = text,
            FormEdit::Bordered(on) => self.bordered = on,
            FormEdit::BorderWidth(width) => self.border_width = width,
            FormEdit::BorderColor(color) => self.border_color = color,
            FormEdit::BorderHex(text) => self.border_hex = text,
            FormEdit::Dpi(dpi) => self.dpi = dpi,
            FormEdit::Metadata(policy) => self.metadata = policy,
            FormEdit::Copyright(text) => self.copyright = text,
            FormEdit::Folder(text) => self.folder = text,
            FormEdit::Pattern(text) => self.pattern = text,
            FormEdit::After(after) => self.after = after,
        }
    }

    /// The defaults this form describes, or the first thing wrong with it.
    pub fn validate(&self) -> Result<ExportDefaults, FormError> {
        // A space at the end of a chosen directory name belongs to the path.
        if self.folder.trim().is_empty() {
            return Err(FormError::NoFolder);
        }
        let folder = match crate::app::folder_path(&self.folder) {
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
        let color = match self.border_color {
            BorderColor::Black => Some(Srgb8::BLACK),
            BorderColor::White => Some(Srgb8::WHITE),
            BorderColor::Gray => Some(Srgb8::GRAY),
            BorderColor::Custom => Srgb8::parse(&self.border_hex),
        };
        let color = match color {
            Some(color) => color,
            None if self.bordered => return Err(FormError::BorderColor),
            None => Border::default().color,
        };
        let copyright = match Copyright::new(&self.copyright) {
            Ok(copyright) => Some(copyright),
            Err(CopyrightError::Blank) => None,
            Err(e) => return Err(FormError::Copyright(e)),
        };
        Ok(ExportDefaults {
            format: self.kind,
            jpeg_quality: JpegQuality::new(self.quality).expect("edit clamps the quality"),
            long_edge,
            bordered: self.bordered,
            border: Border {
                width: self.border_width,
                color,
            },
            dpi: self.dpi,
            metadata: self.metadata,
            copyright,
            folder: Some(folder),
            name_pattern: NamePattern::parse(&self.pattern).map_err(FormError::Pattern)?,
            after: self.after,
            unknown: self.unknown.clone(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportAction {
    Page(usize),
    Reveal,
    ReviewFailed,
}

/// How far a batch has got.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub batch: u64,
    pub total: usize,
    pub written: Vec<PathBuf>,
    pub failed: Vec<ExportFailure>,
    pub failure_page: usize,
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
pub enum Destination {
    Ready,
    Picking(u64),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExportSheet {
    pub destination: Destination,
    /// What the sheet exports: the selection when it opened, in grid order.
    pub targets: Vec<ExportTarget>,
    /// Keep the width of {n} even if just one file needs another try.
    pub original_count: usize,
    pub form: ExportForm,
    /// The name of the preset put over each picture's edits in the files written, and only
    /// there. Every sheet starts without one, so that none is applied by surprise.
    pub preset: Option<String>,
    pub phase: Phase,
}

impl ExportSheet {
    pub fn new(targets: Vec<ExportTarget>, defaults: &ExportDefaults) -> ExportSheet {
        ExportSheet {
            destination: Destination::Ready,
            original_count: targets.len(),
            targets,
            form: ExportForm::new(defaults),
            preset: None,
            phase: Phase::Editing,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportFailure {
    pub id: AssetId,
    pub reason: String,
}

impl ExportFailure {
    pub fn from_item(item: &ExportItem, folder: &Path, reason: &str) -> Self {
        Self {
            id: item.asset.id(),
            reason: failure_text(item.source(), folder, reason),
        }
    }
}

/// A new file can inherit an old photo's path and id while the report is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportTarget {
    pub id: AssetId,
    pub number: usize,
    name: Box<str>,
    expected: FileStamp,
    companion: Option<FileStamp>,
}

impl ExportTarget {
    pub fn selected(library: &Library, id: AssetId, number: usize) -> Option<Self> {
        Some(Self {
            id,
            number,
            name: library
                .asset(id)?
                .primary()
                .name()
                .to_string_lossy()
                .into_owned()
                .into_boxed_str(),
            expected: library.file(id)?,
            companion: library.companion(id),
        })
    }

    pub fn photo<'a>(&self, library: &'a Library) -> Option<(&'a Asset, &'a AssetMeta)> {
        if library.file(self.id) != Some(self.expected)
            || library.companion(self.id) != self.companion
        {
            return None;
        }
        Some((library.asset(self.id)?, library.meta(self.id)?))
    }

    pub fn failure(&self, reason: &str) -> ExportFailure {
        ExportFailure {
            id: self.id,
            reason: format!("{}: {reason}", self.name),
        }
    }

    pub fn item(
        &self,
        library: &Library,
        count: usize,
        defaults: &ExportDefaults,
        preset: Option<&Preset>,
    ) -> Result<ExportItem, ExportFailure> {
        let (asset, meta) = self.photo(library).ok_or_else(|| {
            self.failure("the photo changed or disappeared since it was selected")
        })?;
        Ok(ExportItem {
            companion: self.companion,
            asset: asset.clone(),
            expected: self.expected,
            edits: match preset {
                Some(preset) => with_preset(preset, &meta.edits, asset.primary().format().is_raw()),
                None => meta.edits.clone(),
            },
            stem: stem(asset, meta, self.number, count, defaults),
            metadata: (defaults.metadata != MetadataPolicy::Strip).then(|| KeptMetadata {
                camera: meta.camera.clone(),
                exposure: meta.exposure.clone(),
                captured: meta.captured,
                gps: None,
                rating: meta.rating,
                keywords: meta.keywords.clone(),
                descriptive: Default::default(),
            }),
        })
    }
}

/// The folder, format, size, border, resolution, and copyright every item is written with.
pub fn settings(defaults: &ExportDefaults) -> ExportSettings {
    ExportSettings {
        metadata: defaults.metadata,
        format: defaults.format(),
        long_edge: defaults.long_edge,
        border: defaults.chosen_border(),
        dpi: defaults.dpi,
        copyright: defaults.copyright.clone(),
        folder: defaults
            .folder
            .clone()
            .expect("validated defaults name a folder"),
    }
}

/// The name, without extension, of item `index` (from 1) of `count`.
fn stem(
    asset: &Asset,
    meta: &AssetMeta,
    index: usize,
    count: usize,
    defaults: &ExportDefaults,
) -> String {
    let path = asset.primary().path();
    let folder = path.parent().and_then(Path::file_name);
    defaults.name_pattern.expand(&NameFields {
        folder: &folder.unwrap_or_else(|| "root".as_ref()).to_string_lossy(),
        stem: &path.file_stem().unwrap_or_default().to_string_lossy(),
        index,
        count,
        captured: meta.captured,
        rating: meta.rating,
    })
}

/// A retry can start partway through the original sequence.
pub fn preview_name(
    first: &Asset,
    meta: &AssetMeta,
    number: usize,
    count: usize,
    defaults: &ExportDefaults,
) -> String {
    let stem = stem(first, meta, number, count, defaults);
    format!("{stem}.{}", extension(defaults.format()))
}

/// What the sheet lists for a file that failed: its name and the reason in plain words.
/// The batch reports failures as text, starting with the file's or the folder's path.
pub fn failure_text(source: &Path, folder: &Path, reason: &str) -> String {
    let name = source.file_name().unwrap_or(source.as_os_str());
    let name = name.to_string_lossy();
    let reason = [source, folder]
        .iter()
        .find_map(|path| reason.strip_prefix(&format!("{}: ", path.display())))
        .unwrap_or(reason);
    format!("{name}: {}", plain_words(reason))
}

fn plain_words(reason: &str) -> &str {
    if reason.contains("No decoder found") {
        return "Crema cannot read this file; it may be damaged";
    }
    let Some((words, code)) = reason.rsplit_once(" (os error ") else {
        return reason;
    };
    match code.trim_end_matches(')') {
        "2" => "the file or folder is gone",
        "13" => "permission denied",
        "28" => "the disk is full",
        "30" => "the volume is read-only",
        _ => words,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::asset_at;

    #[test]
    fn an_export_failure_names_the_file_in_plain_words() {
        let source = Path::new("/pics/DSC00294.ARW");
        let folder = Path::new("/exports");
        for (reason, plain) in [
            (
                "/exports: No space left on device (os error 28)",
                "DSC00294.ARW: the disk is full",
            ),
            (
                "/exports: Read-only file system (os error 30)",
                "DSC00294.ARW: the volume is read-only",
            ),
            (
                "/exports: Permission denied (os error 13)",
                "DSC00294.ARW: permission denied",
            ),
            (
                "/pics/DSC00294.ARW: No such file or directory (os error 2)",
                "DSC00294.ARW: the file or folder is gone",
            ),
            (
                "/pics/DSC00294.ARW: Error: No decoder found, model '', make: '', mode: ''",
                "DSC00294.ARW: Crema cannot read this file; it may be damaged",
            ),
            (
                "/pics/DSC00294.ARW: the export crashed",
                "DSC00294.ARW: the export crashed",
            ),
            (
                "/exports: Input/output error (os error 5)",
                "DSC00294.ARW: Input/output error",
            ),
            (
                "something else: entirely",
                "DSC00294.ARW: something else: entirely",
            ),
        ] {
            assert_eq!(failure_text(source, folder, reason), plain, "{reason}");
        }
    }

    #[test]
    fn the_previewed_name_numbers_the_first_file_as_the_batch_will() {
        let dir = crate::testing::TempDir::new("preview-name");
        let source = dir.path().join("IMG_4002.JPG");
        image::RgbImage::new(12, 8).save(&source).unwrap();
        let asset = asset_at(&source);
        let meta = AssetMeta {
            rating: crema_core::Rating::UNRATED,
            flag: crema_core::Flag::None,
            keywords: Default::default(),
            edits: Default::default(),
            captured: None,
            modified: std::time::SystemTime::UNIX_EPOCH,
            size: 0,
            camera: None,
            exposure: None,
        };
        let defaults = ExportDefaults {
            name_pattern: NamePattern::parse("{name}-{n}").unwrap(),
            folder: Some(PathBuf::from("/exports")),
            ..ExportDefaults::default()
        };
        let first = preview_name(&asset, &meta, 1, 12, &defaults);
        assert_eq!(first, "IMG_4002-01.jpg");
        assert_eq!(
            preview_name(&asset, &meta, 7, 12, &defaults),
            "IMG_4002-07.jpg"
        );
        assert_eq!(
            preview_name(&asset, &meta, 1, 1, &defaults),
            "IMG_4002-1.jpg"
        );

        let long = ExportDefaults {
            name_pattern: NamePattern::parse(&("é".repeat(125) + "秋{name}")).unwrap(),
            ..defaults
        };
        let output = crema_library::write_new(
            dir.path(),
            &stem(&asset, &meta, 1, 1, &long),
            "jpg",
            &std::fs::read(&source).unwrap(),
        )
        .unwrap();
        assert_eq!(
            preview_name(&asset, &meta, 1, 1, &long),
            output.file_name().unwrap().to_str().unwrap()
        );
    }

    #[test]
    fn a_form_made_from_defaults_validates_back_to_them() {
        let defaults = ExportDefaults {
            format: ExportKind::Png,
            jpeg_quality: JpegQuality::new(64).unwrap(),
            long_edge: NonZeroU32::new(3000),
            bordered: true,
            border: Border {
                width: BorderWidth::new(45).unwrap(),
                color: Srgb8([0x12, 0xab, 0xef]),
            },
            dpi: Dpi::new(150).unwrap(),
            metadata: MetadataPolicy::Strip,
            copyright: Some(Copyright::new("© Dan").unwrap()),
            folder: Some(PathBuf::from("/exports/print")),
            name_pattern: NamePattern::parse("{date}_{n}").unwrap(),
            after: AfterExport::Reveal,
            unknown: UnknownSettings::default(),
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

    fn valid_form() -> ExportForm {
        ExportForm::new(&ExportDefaults {
            folder: Some(PathBuf::from("/exports")),
            ..ExportDefaults::default()
        })
    }

    #[test]
    fn named_colors_open_as_their_names_and_others_as_custom_hex() {
        for (color, choice) in [
            (Srgb8::BLACK, BorderColor::Black),
            (Srgb8::WHITE, BorderColor::White),
            (Srgb8::GRAY, BorderColor::Gray),
            (Srgb8([0x80, 0x80, 0x81]), BorderColor::Custom),
        ] {
            let form = ExportForm::new(&ExportDefaults {
                border: Border {
                    color,
                    ..Border::default()
                },
                ..ExportDefaults::default()
            });
            assert_eq!(form.border_color, choice, "{color}");
            assert_eq!(form.border_hex, color.to_string());
        }
    }

    #[test]
    fn a_named_color_wins_over_the_hex_field() {
        let mut form = valid_form();
        form.edit(FormEdit::Bordered(true));
        form.edit(FormEdit::BorderHex("#123456".into()));
        for (choice, color) in [
            (BorderColor::Black, Srgb8::BLACK),
            (BorderColor::White, Srgb8::WHITE),
            (BorderColor::Gray, Srgb8::GRAY),
            (BorderColor::Custom, Srgb8([0x12, 0x34, 0x56])),
        ] {
            form.edit(FormEdit::BorderColor(choice));
            let defaults = form.validate().unwrap();
            assert_eq!(defaults.chosen_border().map(|b| b.color), Some(color));
        }
    }

    #[test]
    fn a_bad_custom_color_blocks_only_a_bordered_export() {
        let mut form = valid_form();
        form.edit(FormEdit::BorderColor(BorderColor::Custom));
        form.edit(FormEdit::BorderHex("#12345".into()));
        let off = form.validate().expect("the hidden color does not block");
        assert_eq!(off.chosen_border(), None);
        form.edit(FormEdit::Bordered(true));
        assert_eq!(form.validate(), Err(FormError::BorderColor));
        form.edit(FormEdit::BorderHex(" 12AB9f ".into()));
        assert_eq!(
            form.validate().unwrap().chosen_border(),
            Some(Border {
                width: Border::default().width,
                color: Srgb8([0x12, 0xab, 0x9f]),
            })
        );
    }

    #[test]
    fn a_blank_copyright_is_none_and_a_multiline_one_is_refused() {
        let mut form = valid_form();
        for blank in ["", "   "] {
            form.edit(FormEdit::Copyright(blank.into()));
            assert_eq!(form.validate().unwrap().copyright, None, "{blank:?}");
        }
        form.edit(FormEdit::Copyright("  © 2026 Dan  ".into()));
        assert_eq!(
            form.validate().unwrap().copyright,
            Some(Copyright::new("© 2026 Dan").unwrap())
        );
        form.edit(FormEdit::Copyright("a\nb".into()));
        assert_eq!(
            form.validate(),
            Err(FormError::Copyright(CopyrightError::Control))
        );
        assert!(
            FormError::Copyright(CopyrightError::Control)
                .to_string()
                .starts_with("Copyright: ")
        );
    }

    #[test]
    fn settings_carry_the_border_only_when_it_is_on() {
        let mut form = valid_form();
        form.edit(FormEdit::Dpi(Dpi::new(72).unwrap()));
        form.edit(FormEdit::BorderWidth(BorderWidth::new(100).unwrap()));
        form.edit(FormEdit::BorderColor(BorderColor::Black));
        form.edit(FormEdit::Copyright("Dan".into()));
        let off = settings(&form.validate().unwrap());
        assert_eq!(off.border, None);
        assert_eq!(off.dpi, Dpi::new(72).unwrap());
        assert_eq!(off.copyright, Some(Copyright::new("Dan").unwrap()));
        form.edit(FormEdit::Bordered(true));
        let on = settings(&form.validate().unwrap());
        assert_eq!(
            on.border,
            Some(Border {
                width: BorderWidth::MAX,
                color: Srgb8::BLACK,
            })
        );
    }
}
