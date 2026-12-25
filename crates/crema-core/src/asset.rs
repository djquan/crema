use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

/// Identifies an asset for the lifetime of a library. A blake3 hash of the asset's primary
/// file path (the RAW of a pair), so it is stable across processes and unique even when
/// several assets share a stem. Only [`Asset::known_as`] gives an asset another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetId(u64);

impl AssetId {
    pub fn of_path(path: &Path) -> AssetId {
        let hash = blake3::hash(path.as_os_str().as_encoded_bytes());
        let mut first = [0u8; 8];
        first.copy_from_slice(&hash.as_bytes()[..8]);
        AssetId(u64::from_le_bytes(first))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RawKind {
    ThreeFr,
    Ari,
    Arw,
    Cr2,
    Cr3,
    Crm,
    Crw,
    Dcr,
    Dcs,
    Dng,
    Erf,
    Fff,
    Iiq,
    Kdc,
    Mef,
    Mos,
    Mrw,
    Nef,
    Nrw,
    Orf,
    Ori,
    Pef,
    Qtk,
    Raf,
    Raw,
    Rw2,
    Rwl,
    Srw,
    X3f,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Raw(RawKind),
    Jpeg,
    Png,
    Tiff,
    Heic,
}

/// The RAW half matches `rawler::decoders::supported_extensions()`; a crema-io test holds it there.
const EXTENSIONS: &[(&str, Format)] = &[
    ("3fr", Format::Raw(RawKind::ThreeFr)),
    ("ari", Format::Raw(RawKind::Ari)),
    ("arw", Format::Raw(RawKind::Arw)),
    ("cr2", Format::Raw(RawKind::Cr2)),
    ("cr3", Format::Raw(RawKind::Cr3)),
    ("crm", Format::Raw(RawKind::Crm)),
    ("crw", Format::Raw(RawKind::Crw)),
    ("dcr", Format::Raw(RawKind::Dcr)),
    ("dcs", Format::Raw(RawKind::Dcs)),
    ("dng", Format::Raw(RawKind::Dng)),
    ("erf", Format::Raw(RawKind::Erf)),
    ("fff", Format::Raw(RawKind::Fff)),
    ("iiq", Format::Raw(RawKind::Iiq)),
    ("kdc", Format::Raw(RawKind::Kdc)),
    ("mef", Format::Raw(RawKind::Mef)),
    ("mos", Format::Raw(RawKind::Mos)),
    ("mrw", Format::Raw(RawKind::Mrw)),
    ("nef", Format::Raw(RawKind::Nef)),
    ("nrw", Format::Raw(RawKind::Nrw)),
    ("orf", Format::Raw(RawKind::Orf)),
    ("ori", Format::Raw(RawKind::Ori)),
    ("pef", Format::Raw(RawKind::Pef)),
    ("qtk", Format::Raw(RawKind::Qtk)),
    ("raf", Format::Raw(RawKind::Raf)),
    ("raw", Format::Raw(RawKind::Raw)),
    ("rw2", Format::Raw(RawKind::Rw2)),
    ("rwl", Format::Raw(RawKind::Rwl)),
    ("srw", Format::Raw(RawKind::Srw)),
    ("x3f", Format::Raw(RawKind::X3f)),
    ("jpg", Format::Jpeg),
    ("jpeg", Format::Jpeg),
    ("png", Format::Png),
    ("tif", Format::Tiff),
    ("tiff", Format::Tiff),
    ("heic", Format::Heic),
    ("heif", Format::Heic),
    ("hif", Format::Heic),
];

impl Format {
    pub fn from_extension(ext: &OsStr) -> Option<Format> {
        let ext = ext.to_str()?;
        EXTENSIONS
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(ext))
            .map(|&(_, format)| format)
    }

    pub fn is_raw(self) -> bool {
        matches!(self, Format::Raw(_))
    }

    /// Every extension classified as RAW, lowercase.
    pub fn raw_extensions() -> impl Iterator<Item = &'static str> {
        EXTENSIONS
            .iter()
            .filter(|(_, format)| format.is_raw())
            .map(|&(ext, _)| ext)
    }
}

/// An image file whose format was classified from its extension.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct File {
    path: PathBuf,
    format: Format,
    sidecars: Spellings,
    id: AssetId,
}

/// How the sidecars beside a file are spelled on disk, where that is not `STEM.xmp` or
/// `NAME.EXT.xmp` to the letter. A card or a Mac may have left `IMG_1.XMP`, and a
/// case-sensitive filesystem finds it under no other name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Spellings {
    stem: Option<OsString>,
    full: Option<OsString>,
}

impl File {
    /// `None` for anything that is not an image Crema lists: sidecars, videos, `.acr`, no extension.
    pub fn new(path: PathBuf) -> Option<File> {
        path.file_stem()?;
        let format = Format::from_extension(path.extension()?)?;
        Some(File {
            id: AssetId::of_path(&path),
            path,
            format,
            sidecars: Spellings::default(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn format(&self) -> Format {
        self.format
    }

    pub fn name(&self) -> &OsStr {
        self.path.file_name().unwrap_or_default()
    }

    fn stem_sidecar(&self) -> PathBuf {
        match &self.sidecars.stem {
            Some(name) => self.path.with_file_name(name),
            None => self.path.with_extension("xmp"),
        }
    }

    fn full_sidecar(&self) -> PathBuf {
        match &self.sidecars.full {
            Some(name) => self.path.with_file_name(name),
            None => self.path.with_file_name(full_sidecar_name(self.name())),
        }
    }
}

fn full_sidecar_name(name: &OsStr) -> OsString {
    let mut name = name.to_os_string();
    name.push(".xmp");
    name
}

/// How a sidecar is named beside its asset's files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SidecarName {
    /// `STEM.xmp`, the name Lightroom reads: a RAW file, or a RAW+JPEG pair.
    Stem,
    /// `NAME.EXT.xmp`, darktable's convention: every file that is not RAW, so a JPEG's
    /// sidecar stays where it is when a PNG or HEIC of the same stem appears beside it. Also
    /// a RAW that cannot have `STEM.xmp`, because another RAW shares the stem or another
    /// file's full name is the stem.
    FileName,
    /// `NAME.EXT.xmp` once written; until then `STEM.xmp` beside the file is read, because
    /// an earlier Crema named a lone non-RAW file's sidecar that way. Only for a file whose
    /// stem no other asset in the directory shares, so that old sidecar can be no one else's.
    /// The first write seeds `NAME.EXT.xmp` from it and leaves it in place. Also retains an
    /// existing file-specific RAW sidecar when this asset owns the stem.
    FileNameAfterStem,
    /// `NAME.EXT.xmp`, with an unassigned `STEM.xmp` that must never be guessed as this
    /// asset's metadata. The stem is shared by several possible owners.
    FileNameWithAmbiguousStem,
    /// `NAME.EXT.xmp`, of which the directory holds several that differ only by case or
    /// Unicode normalization. None may be read or written until one is left.
    FileNameSpelledTwice,
}

/// One grid cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asset {
    Single {
        file: File,
        sidecar: SidecarName,
    },
    /// Shares the RAW's sidecar. An existing file-specific sidecar remains authoritative.
    Pair {
        raw: File,
        jpeg: File,
        sidecar: SidecarName,
    },
}

impl Asset {
    pub fn id(&self) -> AssetId {
        self.primary().id
    }

    /// The same asset with the id it had before its files moved.
    pub fn known_as(mut self, id: AssetId) -> Asset {
        match &mut self {
            Asset::Single { file, .. } => file.id = id,
            Asset::Pair { raw, .. } => raw.id = id,
        }
        self
    }

    /// The file that names the asset and that edits develop: the RAW of a pair.
    pub fn primary(&self) -> &File {
        match self {
            Asset::Single { file, .. } => file,
            Asset::Pair { raw, .. } => raw,
        }
    }

    pub fn files(&self) -> impl Iterator<Item = &File> {
        let (first, second) = match self {
            Asset::Single { file, .. } => (file, None),
            Asset::Pair { raw, jpeg, .. } => (raw, Some(jpeg)),
        };
        std::iter::once(first).chain(second)
    }

    pub fn sidecar_name(&self) -> SidecarName {
        match self {
            Asset::Single { sidecar, .. } | Asset::Pair { sidecar, .. } => *sidecar,
        }
    }

    /// The asset's one sidecar, beside its primary file: where writes go.
    pub fn sidecar_path(&self) -> PathBuf {
        match self.sidecar_name() {
            SidecarName::Stem => self.primary().stem_sidecar(),
            SidecarName::FileName
            | SidecarName::FileNameAfterStem
            | SidecarName::FileNameWithAmbiguousStem
            | SidecarName::FileNameSpelledTwice => self.primary().full_sidecar(),
        }
    }

    /// A sidecar an earlier Crema wrote for this asset under another name, read while
    /// [`sidecar_path`](Self::sidecar_path) does not exist yet.
    pub fn old_sidecar_path(&self) -> Option<PathBuf> {
        match self.sidecar_name() {
            SidecarName::FileNameAfterStem => Some(self.primary().stem_sidecar()),
            SidecarName::Stem
            | SidecarName::FileName
            | SidecarName::FileNameWithAmbiguousStem
            | SidecarName::FileNameSpelledTwice => None,
        }
    }

    /// A shared legacy sidecar whose owner cannot be inferred when the canonical sidecar
    /// is absent. It is a conflict to report, never a fallback to import. When it is
    /// [`sidecar_path`](Self::sidecar_path) itself, another spelling of that name exists and
    /// neither may be used.
    pub fn ambiguous_sidecar_path(&self) -> Option<PathBuf> {
        match self.sidecar_name() {
            SidecarName::FileNameWithAmbiguousStem => Some(self.primary().stem_sidecar()),
            SidecarName::FileNameSpelledTwice => Some(self.sidecar_path()),
            SidecarName::Stem | SidecarName::FileName | SidecarName::FileNameAfterStem => None,
        }
    }

    /// Where Camera Raw keeps this asset's own settings and enhanced data, `STEM.acr`. A file
    /// that shares its stem with another asset has no claim on it.
    pub fn camera_raw_path(&self) -> Option<PathBuf> {
        match self.sidecar_name() {
            SidecarName::Stem | SidecarName::FileNameAfterStem => {
                Some(self.primary().path().with_extension("acr"))
            }
            SidecarName::FileName
            | SidecarName::FileNameWithAmbiguousStem
            | SidecarName::FileNameSpelledTwice => None,
        }
    }
}

/// The names in a listing, by directory and folded name.
struct Names(HashMap<(PathBuf, Vec<u8>), BTreeSet<OsString>>);

/// A sidecar as a listing spells it.
struct Listed {
    name: OsString,
    /// Whether it is the only spelling, and no other photo could claim it.
    certain: bool,
}

impl Names {
    fn of(paths: &[PathBuf]) -> Names {
        let mut names: HashMap<_, BTreeSet<OsString>> = HashMap::new();
        for path in paths {
            let name = path.file_name().unwrap_or_default();
            names
                .entry((dir_of(path), fold_name(name)))
                .or_default()
                .insert(name.to_os_string());
        }
        Names(names)
    }

    /// The names in `dir` that fold to `folded`, in order.
    fn spelled(&self, dir: &Path, folded: Vec<u8>) -> Vec<&OsStr> {
        self.0
            .get(&(dir.to_path_buf(), folded))
            .into_iter()
            .flatten()
            .map(OsString::as_os_str)
            .collect()
    }

    /// The `STEM.xmp` beside `file`.
    fn stem_sidecar(&self, file: &File) -> Option<Listed> {
        let name = file.path.with_extension("xmp");
        let found = self.spelled(&dir_of(&file.path), fold_name(name.file_name()?));
        found.first().map(|&name| Listed {
            name: name.to_os_string(),
            certain: found.len() == 1,
        })
    }

    /// The `NAME.EXT.xmp` beside `file`. On a case-sensitive filesystem `A.jpg` and `a.jpg`
    /// are two photos, each owning the sidecar that spells its name exactly.
    fn full_sidecar(&self, file: &File) -> Option<Listed> {
        let dir = dir_of(&file.path);
        let photos = self.spelled(&dir, fold_name(file.name()));
        let spells = |sidecar: &OsStr, photo: &OsStr| {
            sidecar
                .as_encoded_bytes()
                .strip_prefix(photo.as_encoded_bytes())
                .is_some_and(|rest| rest.eq_ignore_ascii_case(b".xmp"))
        };
        let mut found = self.spelled(&dir, fold_name(&full_sidecar_name(file.name())));
        found.retain(|sidecar| {
            !photos
                .iter()
                .any(|&photo| photo != file.name() && spells(sidecar, photo))
        });
        found.first().map(|&name| Listed {
            name: name.to_os_string(),
            certain: found.len() == 1 && (photos.len() == 1 || spells(name, file.name())),
        })
    }

    /// Gives `file` its sidecars as they are spelled, and `sidecar` unless the spellings
    /// leave open which file that is.
    fn settle(&self, file: &mut File, sidecar: SidecarName) -> SidecarName {
        let (stem, full) = (self.stem_sidecar(file), self.full_sidecar(file));
        let unclear = |listed: &Option<Listed>| listed.as_ref().is_some_and(|l| !l.certain);
        let settled = match sidecar {
            _ if unclear(&full) => SidecarName::FileNameSpelledTwice,
            SidecarName::Stem | SidecarName::FileNameAfterStem if unclear(&stem) => {
                SidecarName::FileNameWithAmbiguousStem
            }
            sidecar => sidecar,
        };
        let differs = |listed: Option<Listed>, usual: PathBuf| {
            listed
                .map(|l| l.name)
                .filter(|name| Some(name.as_os_str()) != usual.file_name())
        };
        file.sidecars = Spellings {
            stem: differs(stem, file.stem_sidecar()),
            full: differs(full, file.full_sidecar()),
        };
        settled
    }
}

fn dir_of(path: &Path) -> PathBuf {
    path.parent().unwrap_or(Path::new("")).to_path_buf()
}

/// Classifies `paths` and groups them by directory and stem, ignoring case and Unicode
/// normalization, the way APFS and NTFS compare names. A group with exactly one RAW and
/// exactly one JPEG becomes a pair unless the JPEG has a file-specific sidecar. Every other
/// file stands alone. Supply the complete directory listing so existing sidecars keep their
/// owners. Unclassified paths are never displayed. The result is ordered by directory,
/// then folded stem, then path.
///
/// An existing file-specific sidecar remains authoritative. Otherwise a pair and a group's
/// only RAW are named `STEM.xmp`. Every other asset is named
/// `NAME.EXT.xmp`, with `STEM.xmp` read as an older spelling when the asset is alone under
/// its stem (see [`SidecarName::FileNameAfterStem`]). An asset whose stem is the full name
/// of another file in the directory (`X.tif.jpg` beside `X.tif`) never touches `STEM.xmp`,
/// since that is the other file's `NAME.EXT.xmp`. No two assets in a directory ever share a
/// sidecar, even on a case-insensitive filesystem. An unassigned shared stem is a conflict,
/// never an implicit source for a new sidecar.
///
/// A listed sidecar is used under the spelling it has, so a write never puts `IMG_1.xmp`
/// beside `IMG_1.XMP`. Two spellings of the name an asset would use are a conflict too.
pub fn group_into_assets(paths: impl IntoIterator<Item = PathBuf>) -> Vec<Asset> {
    let paths: Vec<PathBuf> = paths.into_iter().collect();
    let listed = Names::of(&paths);
    let files: Vec<File> = paths.into_iter().filter_map(File::new).collect();
    let has_full_sidecar = |file: &File| listed.full_sidecar(file).is_some();
    let names: HashSet<(PathBuf, Vec<u8>)> = files
        .iter()
        .map(|file| (dir_of(&file.path), fold_name(file.name())))
        .collect();
    let mut groups: BTreeMap<(PathBuf, Vec<u8>), Vec<File>> = BTreeMap::new();
    for file in files {
        let stem = fold_name(file.path.file_stem().unwrap_or_default());
        groups
            .entry((dir_of(&file.path), stem))
            .or_default()
            .push(file);
    }

    let mut assets = Vec::new();
    for (key, mut files) in groups {
        let stem_is_free = !names.contains(&key);
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let raws = files.iter().filter(|f| f.format.is_raw()).count();
        let jpegs = files.iter().filter(|f| f.format == Format::Jpeg).count();
        let jpeg_has_sidecar = files
            .iter()
            .any(|file| file.format == Format::Jpeg && has_full_sidecar(file));
        let paired = raws == 1 && jpegs == 1 && !jpeg_has_sidecar;
        let alone = files.len() == 1;
        let ambiguous_stem =
            stem_is_free && (raws > 1 || (raws == 1 && jpeg_has_sidecar) || (raws == 0 && !alone));
        if paired {
            let (two, rest): (Vec<File>, Vec<File>) = files
                .into_iter()
                .partition(|f| f.format.is_raw() || f.format == Format::Jpeg);
            let [a, b]: [File; 2] = two.try_into().expect("one RAW and one JPEG");
            let (mut raw, jpeg) = if a.format.is_raw() { (a, b) } else { (b, a) };
            let sidecar = if !stem_is_free {
                SidecarName::FileName
            } else if has_full_sidecar(&raw) {
                SidecarName::FileNameAfterStem
            } else {
                SidecarName::Stem
            };
            let sidecar = listed.settle(&mut raw, sidecar);
            assets.push(Asset::Pair { raw, jpeg, sidecar });
            files = rest;
        }
        assets.extend(files.into_iter().map(|mut file| {
            let sidecar = match (file.format.is_raw(), stem_is_free) {
                _ if ambiguous_stem => SidecarName::FileNameWithAmbiguousStem,
                (true, true) if raws == 1 && !has_full_sidecar(&file) => SidecarName::Stem,
                (true, true) if raws == 1 => SidecarName::FileNameAfterStem,
                (false, true) if alone => SidecarName::FileNameAfterStem,
                _ => SidecarName::FileName,
            };
            let sidecar = listed.settle(&mut file, sidecar);
            Asset::Single { file, sidecar }
        }));
    }
    assets
}

/// A name as a case-insensitive filesystem compares it. Lowercasing approximates APFS's case
/// folding, and NFC makes `Café` typed on macOS (NFD) and `Café` from Windows or a zip (NFC)
/// one name, as APFS and HFS+ do. Names that are not UTF-8 fold only their ASCII letters.
pub fn fold_name(name: &OsStr) -> Vec<u8> {
    if name.is_ascii() {
        return name.as_encoded_bytes().to_ascii_lowercase();
    }
    match name.to_str() {
        Some(name) => name.nfc().collect::<String>().to_lowercase().into_bytes(),
        None => name.as_encoded_bytes().to_ascii_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    fn file(path: &str) -> File {
        File::new(PathBuf::from(path)).expect("classified")
    }

    /// A lone RAW.
    fn single(path: &str) -> Asset {
        Asset::Single {
            file: file(path),
            sidecar: SidecarName::Stem,
        }
    }

    fn by_name(path: &str) -> Asset {
        Asset::Single {
            file: file(path),
            sidecar: SidecarName::FileName,
        }
    }

    fn shared_stem(path: &str) -> Asset {
        Asset::Single {
            file: file(path),
            sidecar: SidecarName::FileNameWithAmbiguousStem,
        }
    }

    /// A lone non-RAW file.
    fn migrating(path: &str) -> Asset {
        Asset::Single {
            file: file(path),
            sidecar: SidecarName::FileNameAfterStem,
        }
    }

    fn sidecars(assets: &[Asset]) -> Vec<PathBuf> {
        assets.iter().map(Asset::sidecar_path).collect()
    }

    #[test]
    fn classifies_extensions_case_insensitively() {
        for (ext, format) in [
            ("ORF", Format::Raw(RawKind::Orf)),
            ("orf", Format::Raw(RawKind::Orf)),
            ("Orf", Format::Raw(RawKind::Orf)),
            ("ARW", Format::Raw(RawKind::Arw)),
            ("DNG", Format::Raw(RawKind::Dng)),
            ("3FR", Format::Raw(RawKind::ThreeFr)),
            ("JPG", Format::Jpeg),
            ("jpeg", Format::Jpeg),
            ("JpEg", Format::Jpeg),
            ("PNG", Format::Png),
            ("TIF", Format::Tiff),
            ("tiff", Format::Tiff),
            ("HEIC", Format::Heic),
            ("heif", Format::Heic),
            ("hif", Format::Heic),
        ] {
            assert_eq!(
                Format::from_extension(OsStr::new(ext)),
                Some(format),
                "{ext}"
            );
        }
    }

    #[test]
    fn non_images_are_not_files() {
        for path in [
            "P1.xmp", "P1.XMP", "P1.acr", "P1.MP4", "P1.mov", "README", ".ORF", "dir/",
        ] {
            assert_eq!(File::new(PathBuf::from(path)), None, "{path}");
        }
    }

    #[test]
    fn pairs_raw_and_jpeg_with_the_same_stem() {
        let assets = group_into_assets(paths(&["/p/X.ORF", "/p/X.jpg"]));
        assert_eq!(
            assets,
            vec![Asset::Pair {
                raw: file("/p/X.ORF"),
                jpeg: file("/p/X.jpg"),
                sidecar: SidecarName::Stem,
            }]
        );
    }

    #[test]
    fn pairs_regardless_of_input_order_or_extension_case() {
        let assets = group_into_assets(paths(&["/p/X.JPG", "/p/X.orf"]));
        assert_eq!(
            assets,
            vec![Asset::Pair {
                raw: file("/p/X.orf"),
                jpeg: file("/p/X.JPG"),
                sidecar: SidecarName::Stem,
            }]
        );
        let assets = group_into_assets(paths(&["/p/Y.jpeg", "/p/Y.DNG"]));
        assert_eq!(
            assets,
            vec![Asset::Pair {
                raw: file("/p/Y.DNG"),
                jpeg: file("/p/Y.jpeg"),
                sidecar: SidecarName::Stem,
            }]
        );
    }

    #[test]
    fn does_not_pair_different_stems() {
        let assets = group_into_assets(paths(&["/p/X.ORF", "/p/Y.jpg"]));
        assert_eq!(assets, vec![single("/p/X.ORF"), migrating("/p/Y.jpg")]);
    }

    #[test]
    fn does_not_pair_across_directories() {
        let assets = group_into_assets(paths(&["/a/X.ORF", "/b/X.jpg"]));
        assert_eq!(assets, vec![single("/a/X.ORF"), migrating("/b/X.jpg")]);
    }

    #[test]
    fn stems_match_regardless_of_case() {
        let assets = group_into_assets(paths(&["/p/X.ORF", "/p/x.jpg"]));
        assert_eq!(
            assets,
            vec![Asset::Pair {
                raw: file("/p/X.ORF"),
                jpeg: file("/p/x.jpg"),
                sidecar: SidecarName::Stem,
            }]
        );
        assert_eq!(sidecars(&assets), paths(&["/p/X.xmp"]));
    }

    /// `Café` composed (NFC) and decomposed (NFD) are one name on APFS and HFS+, so files
    /// spelled both ways share a stem.
    #[test]
    fn stems_match_regardless_of_unicode_normalization() {
        let nfc = "/p/Caf\u{e9}.ORF";
        let nfd = "/p/Cafe\u{301}.jpg";
        assert_eq!(
            group_into_assets(paths(&[nfc, nfd])),
            vec![Asset::Pair {
                raw: file(nfc),
                jpeg: file(nfd),
                sidecar: SidecarName::Stem,
            }]
        );
        let nfd_png = "/p/Cafe\u{301}.png";
        let nfc_jpg = "/p/Caf\u{e9}.JPG";
        let assets = group_into_assets(paths(&[nfc_jpg, nfd_png]));
        assert_eq!(assets.len(), 2);
        assert!(
            assets
                .iter()
                .all(|a| a.sidecar_name() == SidecarName::FileNameWithAmbiguousStem),
            "{assets:?}"
        );
        assert_eq!(
            fold_name(OsStr::new("Cafe\u{301}.JPG")),
            fold_name(OsStr::new("CAF\u{c9}.jpg"))
        );
    }

    #[test]
    fn stems_differing_only_by_case_get_full_name_sidecars() {
        let assets = group_into_assets(paths(&["/p/X.jpg", "/p/x.png"]));
        assert_eq!(
            assets,
            vec![shared_stem("/p/X.jpg"), shared_stem("/p/x.png")]
        );
        let assets = group_into_assets(paths(&["/p/X.ORF", "/p/x.tif"]));
        assert_eq!(sidecars(&assets), paths(&["/p/X.xmp", "/p/x.tif.xmp"]));
    }

    #[test]
    fn a_stem_that_is_another_files_name_gets_full_name_sidecars() {
        let assets = group_into_assets(paths(&["/p/X.ORF", "/p/X.tif", "/p/X.tif.jpg"]));
        assert_eq!(
            sidecars(&assets),
            paths(&["/p/X.xmp", "/p/X.tif.xmp", "/p/X.tif.jpg.xmp"])
        );
        let iphone = group_into_assets(paths(&[
            "/p/IMG_1.HEIC",
            "/p/IMG_1.jpg",
            "/p/IMG_1.JPG.png",
        ]));
        assert_eq!(
            sidecars(&iphone),
            paths(&[
                "/p/IMG_1.HEIC.xmp",
                "/p/IMG_1.jpg.xmp",
                "/p/IMG_1.JPG.png.xmp"
            ])
        );
        let pair = group_into_assets(paths(&[
            "/p/X.jpg.ORF",
            "/p/X.jpg.JPG",
            "/p/X.jpg",
            "/p/X.HEIC",
        ]));
        assert_eq!(
            pair,
            vec![
                shared_stem("/p/X.HEIC"),
                shared_stem("/p/X.jpg"),
                Asset::Pair {
                    raw: file("/p/X.jpg.ORF"),
                    jpeg: file("/p/X.jpg.JPG"),
                    sidecar: SidecarName::FileName,
                },
            ]
        );
        assert_eq!(
            sidecars(&pair),
            paths(&["/p/X.HEIC.xmp", "/p/X.jpg.xmp", "/p/X.jpg.ORF.xmp"])
        );
    }

    #[test]
    fn a_stem_named_like_a_file_elsewhere_may_read_stem_xmp() {
        let assets = group_into_assets(paths(&["/p/X.tif.jpg", "/q/X.tif"]));
        assert_eq!(
            assets,
            vec![migrating("/p/X.tif.jpg"), migrating("/q/X.tif")]
        );
        assert_eq!(
            sidecars(&assets),
            paths(&["/p/X.tif.jpg.xmp", "/q/X.tif.xmp"])
        );
    }

    /// A file that is not RAW always writes `NAME.EXT.xmp`, so a PNG or HEIC appearing
    /// beside a JPEG later never moves the JPEG's sidecar.
    #[test]
    fn non_raw_files_write_full_name_sidecars_whatever_appears_beside_them() {
        let jpeg = "/p/A.JPG";
        let alone = group_into_assets(paths(&[jpeg]));
        assert_eq!(alone[0].sidecar_path(), PathBuf::from("/p/A.JPG.xmp"));
        for other in ["/p/A.png", "/p/A.tif", "/p/A.HEIC", "/p/A.jpeg", "/p/a.PNG"] {
            let assets = group_into_assets(paths(&[jpeg, other]));
            let a = assets
                .iter()
                .find(|a| a.primary().path() == Path::new(jpeg))
                .unwrap();
            assert_eq!(a.sidecar_path(), PathBuf::from("/p/A.JPG.xmp"), "{other}");
            assert_eq!(
                a.old_sidecar_path(),
                None,
                "{other}: A.xmp could be either's"
            );
        }
    }

    /// A lone non-RAW file reads an older `STEM.xmp` until `NAME.EXT.xmp` exists; nothing
    /// else can own that name. A RAW or a pair owns `STEM.xmp` outright.
    #[test]
    fn only_a_lone_non_raw_file_reads_its_old_stem_sidecar() {
        let lone = group_into_assets(paths(&["/p/A.JPG"]));
        assert_eq!(lone[0].sidecar_name(), SidecarName::FileNameAfterStem);
        assert_eq!(lone[0].old_sidecar_path(), Some(PathBuf::from("/p/A.xmp")));
        assert_eq!(lone[0].sidecar_path(), PathBuf::from("/p/A.JPG.xmp"));
        for (names, stem_owner) in [
            (vec!["/p/A.ORF"], Some("/p/A.xmp")),
            (vec!["/p/A.ORF", "/p/A.JPG"], Some("/p/A.xmp")),
            (vec!["/p/A.ORF", "/p/A.png"], Some("/p/A.xmp")),
            (vec!["/p/A.ORF", "/p/A.DNG"], None),
            (vec!["/p/A.jpg", "/p/A.png"], None),
        ] {
            let assets = group_into_assets(paths(&names));
            assert!(
                assets.iter().all(|a| a.old_sidecar_path().is_none()),
                "{names:?}: {assets:?}"
            );
            let stem: Vec<PathBuf> = assets
                .iter()
                .filter(|a| a.sidecar_name() == SidecarName::Stem)
                .map(Asset::sidecar_path)
                .collect();
            assert_eq!(
                stem,
                stem_owner
                    .map(PathBuf::from)
                    .into_iter()
                    .collect::<Vec<_>>(),
                "{names:?}"
            );
        }
        let other_dir = group_into_assets(paths(&["/p/A.JPG", "/q/A.ORF"]));
        assert_eq!(
            other_dir[0].old_sidecar_path(),
            Some(PathBuf::from("/p/A.xmp"))
        );
        let raw_named_after_it = group_into_assets(paths(&["/p/A.jpg.ORF", "/p/A.jpg"]));
        assert_eq!(
            raw_named_after_it,
            vec![migrating("/p/A.jpg"), by_name("/p/A.jpg.ORF")],
            "A.jpg.ORF's STEM.xmp would be A.jpg.xmp, so A.xmp is still only A.jpg's"
        );
    }

    /// Every subset of names that collide by stem, by case, or by a stem that is another
    /// file's full name: no two assets ever share a sidecar path, and when the names could
    /// coexist on a case-insensitive filesystem, no two sidecar paths differ only by case.
    #[test]
    fn no_two_assets_in_a_directory_ever_share_a_sidecar() {
        let names = [
            "X.ORF",
            "x.jpg",
            "X.JPG",
            "X.HEIC",
            "x.tif",
            "X.tif.jpg",
            "X.jpg.png",
            "x.JPG.ORF",
            "X.jpg.jpg",
            "X.DNG",
            "X.png.tif",
            "x.png",
        ];
        let fold = |p: &Path| p.to_string_lossy().to_lowercase();
        for mask in 1u32..(1 << names.len()) {
            let chosen: Vec<PathBuf> = names
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, name)| Path::new("/p").join(name))
                .collect();
            let assets = group_into_assets(chosen.clone());
            assert_eq!(
                assets.iter().map(|a| a.files().count()).sum::<usize>(),
                chosen.len(),
                "{chosen:?}"
            );
            let mut exact = sidecars(&assets);
            assert!(exact.iter().all(|s| s.parent() == Some(Path::new("/p"))));
            exact.sort();
            exact.dedup();
            assert_eq!(exact.len(), assets.len(), "{chosen:?}");

            let mut folded_names: Vec<String> = chosen.iter().map(|p| fold(p)).collect();
            folded_names.sort();
            folded_names.dedup();
            if folded_names.len() == chosen.len() {
                let mut folded: Vec<String> = exact.iter().map(|p| fold(p)).collect();
                folded.sort();
                folded.dedup();
                assert_eq!(folded.len(), assets.len(), "{chosen:?} {assets:?}");
            }
        }
    }

    #[test]
    fn raw_with_non_jpeg_does_not_pair() {
        for other in ["/p/X.tif", "/p/X.png", "/p/X.HEIC"] {
            let mut assets = group_into_assets(paths(&["/p/X.ORF", other]));
            assets.sort_by_key(|a| a.primary().format().is_raw());
            assert_eq!(assets, vec![by_name(other), single("/p/X.ORF")], "{other}");
        }
    }

    #[test]
    fn ambiguous_groups_stay_single() {
        let two_raws = group_into_assets(paths(&["/p/X.ORF", "/p/X.DNG", "/p/X.jpg"]));
        assert_eq!(
            two_raws,
            vec![
                shared_stem("/p/X.DNG"),
                shared_stem("/p/X.ORF"),
                shared_stem("/p/X.jpg"),
            ]
        );
        let two_jpegs = group_into_assets(paths(&["/p/X.ORF", "/p/X.jpg", "/p/X.jpeg"]));
        assert_eq!(two_jpegs.len(), 3);
        assert!(two_jpegs.iter().all(|a| matches!(a, Asset::Single { .. })));
    }

    #[test]
    fn extra_files_beside_a_pair_stay_single() {
        let assets = group_into_assets(paths(&["/p/X.tif", "/p/X.ORF", "/p/X.jpg"]));
        assert_eq!(
            assets,
            vec![
                Asset::Pair {
                    raw: file("/p/X.ORF"),
                    jpeg: file("/p/X.jpg"),
                    sidecar: SidecarName::Stem,
                },
                by_name("/p/X.tif"),
            ]
        );
    }

    #[test]
    fn an_acr_file_belongs_to_the_asset_alone_under_its_stem() {
        let acr = |names: &[&str]| -> Vec<Option<PathBuf>> {
            group_into_assets(paths(names))
                .iter()
                .map(Asset::camera_raw_path)
                .collect()
        };
        assert_eq!(
            acr(&["/p/P1.ORF", "/p/P1.JPG"]),
            [Some(PathBuf::from("/p/P1.acr"))]
        );
        assert_eq!(acr(&["/p/P1.ORF"]), [Some(PathBuf::from("/p/P1.acr"))]);
        assert_eq!(acr(&["/p/P1.JPG"]), [Some(PathBuf::from("/p/P1.acr"))]);
        assert_eq!(
            acr(&["/p/P1.ARW", "/p/P1.HEIC"]),
            [Some(PathBuf::from("/p/P1.acr")), None],
            "the RAW keeps STEM.acr; the HEIC beside it does not"
        );
        assert_eq!(
            acr(&["/p/P1.ARW", "/p/P1.ORF"]),
            [None, None],
            "two RAWs could each have made it"
        );
    }

    #[test]
    fn drops_sidecars_and_videos() {
        let assets = group_into_assets(paths(&[
            "/p/X.ORF", "/p/X.xmp", "/p/X.acr", "/p/V.MP4", "/p/X.jpg",
        ]));
        assert_eq!(
            assets,
            vec![Asset::Pair {
                raw: file("/p/X.ORF"),
                jpeg: file("/p/X.jpg"),
                sidecar: SidecarName::Stem,
            }]
        );
    }

    #[test]
    fn output_is_ordered_by_dir_then_stem() {
        let assets = group_into_assets(paths(&["/b/A.jpg", "/a/C.jpg", "/a/B.ORF", "/a/B.jpg"]));
        let primaries: Vec<&Path> = assets.iter().map(|a| a.primary().path()).collect();
        assert_eq!(
            primaries,
            vec![
                Path::new("/a/B.ORF"),
                Path::new("/a/C.jpg"),
                Path::new("/b/A.jpg")
            ]
        );
    }

    #[test]
    fn sidecar_of_a_single_is_beside_it() {
        assert_eq!(
            migrating("/p/P9021283.jpg").sidecar_path(),
            PathBuf::from("/p/P9021283.jpg.xmp")
        );
        assert_eq!(
            single("/p/DO01000190.DNG").sidecar_path(),
            PathBuf::from("/p/DO01000190.xmp")
        );
        assert_eq!(single("/p/DO01000190.DNG").old_sidecar_path(), None);
    }

    #[test]
    fn sidecar_of_a_pair_is_shared_stem_xmp() {
        let pair = Asset::Pair {
            raw: file("/p/P9021100.ORF"),
            jpeg: file("/p/P9021100.jpg"),
            sidecar: SidecarName::Stem,
        };
        assert_eq!(pair.sidecar_path(), PathBuf::from("/p/P9021100.xmp"));
    }

    #[test]
    fn sidecar_keeps_dots_inside_the_stem() {
        assert_eq!(
            single("/p/trip.day1.ARW").sidecar_path(),
            PathBuf::from("/p/trip.day1.xmp")
        );
    }

    #[test]
    fn heic_and_jpeg_with_one_stem_get_full_name_sidecars() {
        let assets = group_into_assets(paths(&["/p/IMG_2725.jpg", "/p/IMG_2725.HEIC"]));
        assert_eq!(
            assets,
            vec![
                shared_stem("/p/IMG_2725.HEIC"),
                shared_stem("/p/IMG_2725.jpg")
            ]
        );
        assert_eq!(
            sidecars(&assets),
            paths(&["/p/IMG_2725.HEIC.xmp", "/p/IMG_2725.jpg.xmp"])
        );
        let edited =
            group_into_assets(paths(&["/p/FullSizeRender.heic", "/p/FullSizeRender.jpeg"]));
        assert_eq!(
            sidecars(&edited),
            paths(&["/p/FullSizeRender.heic.xmp", "/p/FullSizeRender.jpeg.xmp"])
        );
    }

    #[test]
    fn a_pair_keeps_stem_xmp_beside_a_heic_of_the_same_stem() {
        let assets = group_into_assets(paths(&["/p/X.HEIC", "/p/X.jpg", "/p/X.ARW"]));
        assert_eq!(
            assets,
            vec![
                Asset::Pair {
                    raw: file("/p/X.ARW"),
                    jpeg: file("/p/X.jpg"),
                    sidecar: SidecarName::Stem,
                },
                by_name("/p/X.HEIC"),
            ]
        );
        assert_eq!(sidecars(&assets), paths(&["/p/X.xmp", "/p/X.HEIC.xmp"]));
    }

    #[test]
    fn a_lone_raw_keeps_stem_xmp_beside_a_non_jpeg() {
        let assets = group_into_assets(paths(&["/p/X.ORF", "/p/X.tif"]));
        assert_eq!(assets, vec![single("/p/X.ORF"), by_name("/p/X.tif")]);
        assert_eq!(sidecars(&assets), paths(&["/p/X.xmp", "/p/X.tif.xmp"]));
        let two_jpegs = group_into_assets(paths(&["/p/X.ORF", "/p/X.jpg", "/p/X.jpeg"]));
        assert_eq!(
            sidecars(&two_jpegs),
            paths(&["/p/X.xmp", "/p/X.jpeg.xmp", "/p/X.jpg.xmp"])
        );
    }

    #[test]
    fn only_files_sharing_a_stem_lose_their_old_stem_sidecar() {
        let assets = group_into_assets(paths(&["/p/A.HEIC", "/p/A.jpg", "/p/B.HEIC", "/q/A.jpg"]));
        assert_eq!(
            sidecars(&assets),
            paths(&[
                "/p/A.HEIC.xmp",
                "/p/A.jpg.xmp",
                "/p/B.HEIC.xmp",
                "/q/A.jpg.xmp"
            ])
        );
        let old: Vec<Option<PathBuf>> = assets.iter().map(Asset::old_sidecar_path).collect();
        assert_eq!(
            old,
            vec![None, None, Some("/p/B.xmp".into()), Some("/q/A.xmp".into())]
        );
    }

    /// Every combination of formats under one stem: sidecars stay distinct, a pair and a
    /// group's only RAW use `STEM.xmp`, and everything else `NAME.EXT.xmp`.
    #[test]
    fn one_stem_group_names_its_sidecars() {
        let exts = ["ORF", "DNG", "jpg", "JPEG", "HEIC", "tif", "png"];
        for mask in 1u32..(1 << exts.len()) {
            let names: Vec<String> = exts
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, ext)| format!("/p/X.{ext}"))
                .collect();
            let assets = group_into_assets(names.iter().map(PathBuf::from));
            let mut unique = sidecars(&assets);
            unique.sort();
            unique.dedup();
            assert_eq!(unique.len(), assets.len(), "{names:?}");

            let raws = names
                .iter()
                .filter(|n| n.ends_with("ORF") || n.ends_with("DNG"));
            for asset in &assets {
                let is_raw = asset.primary().format().is_raw();
                let expected = if matches!(asset, Asset::Pair { .. })
                    || (raws.clone().count() == 1 && is_raw)
                {
                    SidecarName::Stem
                } else if assets.len() == 1 && !is_raw {
                    SidecarName::FileNameAfterStem
                } else if raws.clone().count() > 1 || raws.clone().count() == 0 {
                    SidecarName::FileNameWithAmbiguousStem
                } else {
                    SidecarName::FileName
                };
                assert_eq!(asset.sidecar_name(), expected, "{names:?} {asset:?}");
            }
        }
    }

    #[test]
    fn full_name_sidecar_keeps_extension_case_and_inner_dots() {
        assert_eq!(
            by_name("/p/trip.day1.HEIC").sidecar_path(),
            PathBuf::from("/p/trip.day1.HEIC.xmp")
        );
    }

    #[test]
    fn pair_lists_raw_then_jpeg() {
        let pair = Asset::Pair {
            raw: file("/p/X.ORF"),
            jpeg: file("/p/X.jpg"),
            sidecar: SidecarName::Stem,
        };
        let names: Vec<&OsStr> = pair.files().map(File::name).collect();
        assert_eq!(names, vec![OsStr::new("X.ORF"), OsStr::new("X.jpg")]);
        assert_eq!(pair.primary().name(), "X.ORF");
    }

    #[test]
    fn ids_are_stable_and_distinct() {
        let raw = single("/p/X.ORF");
        assert_eq!(raw.id(), single("/p/X.ORF").id());

        let same_stem = single("/p/X.DNG");
        assert_ne!(raw.id(), same_stem.id());

        let pair = Asset::Pair {
            raw: file("/p/X.ORF"),
            jpeg: file("/p/X.jpg"),
            sidecar: SidecarName::Stem,
        };
        assert_eq!(pair.id(), raw.id(), "a pair keeps its RAW's id");
    }

    #[test]
    fn id_is_pinned() {
        assert_eq!(single("/p/X.ORF").id(), AssetId(7_562_253_046_189_392_342));
    }

    #[test]
    fn an_existing_full_name_sidecar_keeps_a_raws_destination_and_acr_owner() {
        for names in [
            vec!["/p/A.ORF", "/p/A.ORF.xmp"],
            vec!["/p/A.ORF", "/p/A.JPG", "/p/A.ORF.xmp"],
        ] {
            let assets = group_into_assets(paths(&names));
            assert_eq!(assets.len(), 1);
            assert_eq!(assets[0].sidecar_path(), PathBuf::from("/p/A.ORF.xmp"));
            assert_eq!(assets[0].camera_raw_path(), Some(PathBuf::from("/p/A.acr")));
        }
    }

    #[test]
    fn a_jpegs_own_sidecar_declines_pairing_with_normalized_names() {
        for names in [
            vec!["/p/A.ORF", "/p/A.JPG", "/p/a.jpg.xmp"],
            vec![
                "/p/Caf\u{e9}.ORF",
                "/p/Cafe\u{301}.JPG",
                "/p/Caf\u{e9}.JPG.xmp",
            ],
        ] {
            let assets = group_into_assets(paths(&names));
            assert_eq!(assets.len(), 2, "{names:?}");
            assert!(
                assets
                    .iter()
                    .all(|asset| matches!(asset, Asset::Single { .. }))
            );
            assert!(
                assets
                    .iter()
                    .all(|asset| asset.ambiguous_sidecar_path().is_some())
            );
        }
    }

    #[test]
    fn another_files_canonical_sidecar_is_never_an_ambiguous_legacy_candidate() {
        let assets = group_into_assets(paths(&[
            "/p/X.tif",
            "/p/X.tif.jpg",
            "/p/X.tif.ORF",
            "/p/X.tif.xmp",
        ]));
        let nested = assets
            .iter()
            .find(|asset| asset.primary().path() == Path::new("/p/X.tif.ORF"))
            .unwrap();
        assert_eq!(nested.sidecar_path(), PathBuf::from("/p/X.tif.ORF.xmp"));
        assert_eq!(nested.ambiguous_sidecar_path(), None);
    }

    #[test]
    fn a_sidecar_in_another_case_or_normalization_is_the_assets_own() {
        for (names, sidecar) in [
            (vec!["/p/IMG_1.ORF", "/p/IMG_1.XMP"], "/p/IMG_1.XMP"),
            (vec!["/p/IMG_1.ORF", "/p/img_1.xmp"], "/p/img_1.xmp"),
            (
                vec!["/p/IMG_1.ORF", "/p/IMG_1.JPG", "/p/img_1.xmp"],
                "/p/img_1.xmp",
            ),
            (vec!["/p/IMG_1.ORF", "/p/img_1.orf.XMP"], "/p/img_1.orf.XMP"),
            (vec!["/p/IMG_1.JPG", "/p/IMG_1.JPG.XMP"], "/p/IMG_1.JPG.XMP"),
            (
                vec!["/p/Caf\u{e9}.JPG", "/p/Cafe\u{301}.JPG.xmp"],
                "/p/Cafe\u{301}.JPG.xmp",
            ),
        ] {
            let assets = group_into_assets(paths(&names));
            assert_eq!(sidecars(&assets), paths(&[sidecar]), "{names:?}");
            assert_eq!(assets[0].ambiguous_sidecar_path(), None, "{names:?}");
        }
        let old = group_into_assets(paths(&["/p/A.JPG", "/p/a.XMP"]));
        assert_eq!(old[0].sidecar_path(), PathBuf::from("/p/A.JPG.xmp"));
        assert_eq!(old[0].old_sidecar_path(), Some(PathBuf::from("/p/a.XMP")));
        let shared = group_into_assets(paths(&["/p/A.JPG", "/p/A.png", "/p/A.XMP"]));
        for asset in shared {
            assert_eq!(
                asset.ambiguous_sidecar_path(),
                Some(PathBuf::from("/p/A.XMP"))
            );
        }
    }

    #[test]
    fn two_spellings_of_one_sidecar_are_a_conflict() {
        for photos in [
            vec!["/p/A.ORF"],
            vec!["/p/A.ORF", "/p/A.JPG"],
            vec!["/p/A.JPG"],
        ] {
            let names = [&photos[..], &["/p/A.xmp", "/p/A.XMP"]].concat();
            let assets = group_into_assets(paths(&names));
            assert_eq!(assets.len(), 1);
            assert_eq!(
                assets[0].sidecar_name(),
                SidecarName::FileNameWithAmbiguousStem,
                "{names:?}"
            );
            assert_eq!(
                assets[0].ambiguous_sidecar_path(),
                Some(PathBuf::from("/p/A.XMP"))
            );
        }
        for photo in ["/p/A.ORF", "/p/A.JPG"] {
            let (lower, upper) = (format!("{photo}.xmp"), format!("{photo}.XMP"));
            let assets = group_into_assets(paths(&[photo, &lower, &upper]));
            assert_eq!(assets[0].sidecar_path(), PathBuf::from(&upper));
            assert_eq!(
                assets[0].ambiguous_sidecar_path(),
                Some(assets[0].sidecar_path()),
                "the name itself is in doubt"
            );
            assert_eq!(assets[0].old_sidecar_path(), None);
        }
    }

    #[test]
    fn a_stem_spelled_twice_leaves_files_with_no_claim_on_it_alone() {
        let assets = group_into_assets(paths(&["/p/X.ORF", "/p/X.HEIC", "/p/X.xmp", "/p/x.xmp"]));
        assert_eq!(assets[0], by_name("/p/X.HEIC"));
        assert!(assets[1].ambiguous_sidecar_path().is_some());
    }

    /// Two photos whose names differ only by case exist only where case matters, and there
    /// each owns the sidecar spelled like it.
    #[test]
    fn photos_that_differ_only_by_case_keep_their_own_sidecars() {
        let photos = ["/p/A.JPG", "/p/a.JPG"];
        let sidecar_of = |names: &[&str]| sidecars(&group_into_assets(paths(names)));
        assert_eq!(
            sidecar_of(&[photos[0], photos[1], "/p/A.JPG.XMP", "/p/a.JPG.xmp"]),
            paths(&["/p/A.JPG.XMP", "/p/a.JPG.xmp"])
        );
        assert_eq!(
            sidecar_of(&[photos[0], photos[1], "/p/a.JPG.xmp"]),
            paths(&["/p/A.JPG.xmp", "/p/a.JPG.xmp"])
        );
        let unclaimed = group_into_assets(paths(&[photos[0], photos[1], "/p/A.jpg.xmp"]));
        assert!(
            unclaimed
                .iter()
                .all(|a| a.sidecar_name() == SidecarName::FileNameSpelledTwice),
            "{unclaimed:?}"
        );
    }
}
