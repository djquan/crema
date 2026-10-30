use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Identifies an asset for the lifetime of a library. A blake3 hash of the asset's primary
/// file path (the RAW of a pair), so it is stable across processes and unique even when
/// several assets share a stem.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetId(u64);

impl AssetId {
    fn of_path(path: &Path) -> AssetId {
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
}

impl File {
    /// `None` for anything that is not an image Crema lists: sidecars, videos, `.acr`, no extension.
    pub fn new(path: PathBuf) -> Option<File> {
        path.file_stem()?;
        let format = Format::from_extension(path.extension()?)?;
        Some(File { path, format })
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
}

/// One grid cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asset {
    Single(File),
    Pair { raw: File, jpeg: File },
}

impl Asset {
    pub fn id(&self) -> AssetId {
        AssetId::of_path(self.primary().path())
    }

    /// The file that names the asset and that edits develop: the RAW of a pair.
    pub fn primary(&self) -> &File {
        match self {
            Asset::Single(file) => file,
            Asset::Pair { raw, .. } => raw,
        }
    }

    pub fn files(&self) -> impl Iterator<Item = &File> {
        let (first, second) = match self {
            Asset::Single(file) => (file, None),
            Asset::Pair { raw, jpeg } => (raw, Some(jpeg)),
        };
        std::iter::once(first).chain(second)
    }

    /// `STEM.xmp` beside the files. Both files of a pair share the stem, so they share it.
    pub fn sidecar_path(&self) -> PathBuf {
        self.primary().path().with_extension("xmp")
    }
}

/// Classifies `paths` and groups them by `(dir, stem)`. A group with exactly one RAW and
/// exactly one JPEG becomes a pair; every other file stands alone. Unclassified paths are
/// dropped. The result is ordered by directory, then stem, then path.
pub fn group_into_assets(paths: impl IntoIterator<Item = PathBuf>) -> Vec<Asset> {
    let mut groups: BTreeMap<(PathBuf, OsString), Vec<File>> = BTreeMap::new();
    for file in paths.into_iter().filter_map(File::new) {
        let dir = file.path.parent().unwrap_or(Path::new("")).to_path_buf();
        let stem = file.path.file_stem().unwrap_or_default().to_os_string();
        groups.entry((dir, stem)).or_default().push(file);
    }

    let mut assets = Vec::new();
    for mut files in groups.into_values() {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let raws = files.iter().filter(|f| f.format.is_raw()).count();
        let jpegs = files.iter().filter(|f| f.format == Format::Jpeg).count();
        if raws == 1 && jpegs == 1 {
            let (paired, rest): (Vec<File>, Vec<File>) = files
                .into_iter()
                .partition(|f| f.format.is_raw() || f.format == Format::Jpeg);
            let [a, b]: [File; 2] = paired.try_into().expect("one RAW and one JPEG");
            let (raw, jpeg) = if a.format.is_raw() { (a, b) } else { (b, a) };
            assets.push(Asset::Pair { raw, jpeg });
            assets.extend(rest.into_iter().map(Asset::Single));
        } else {
            assets.extend(files.into_iter().map(Asset::Single));
        }
    }
    assets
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
                jpeg: file("/p/X.jpg")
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
                jpeg: file("/p/X.JPG")
            }]
        );
        let assets = group_into_assets(paths(&["/p/Y.jpeg", "/p/Y.DNG"]));
        assert_eq!(
            assets,
            vec![Asset::Pair {
                raw: file("/p/Y.DNG"),
                jpeg: file("/p/Y.jpeg")
            }]
        );
    }

    #[test]
    fn does_not_pair_different_stems() {
        let assets = group_into_assets(paths(&["/p/X.ORF", "/p/Y.jpg"]));
        assert_eq!(
            assets,
            vec![
                Asset::Single(file("/p/X.ORF")),
                Asset::Single(file("/p/Y.jpg"))
            ]
        );
    }

    #[test]
    fn does_not_pair_across_directories() {
        let assets = group_into_assets(paths(&["/a/X.ORF", "/b/X.jpg"]));
        assert_eq!(
            assets,
            vec![
                Asset::Single(file("/a/X.ORF")),
                Asset::Single(file("/b/X.jpg"))
            ]
        );
    }

    #[test]
    fn stems_are_case_sensitive() {
        let assets = group_into_assets(paths(&["/p/X.ORF", "/p/x.jpg"]));
        assert_eq!(assets.len(), 2);
        assert!(assets.iter().all(|a| matches!(a, Asset::Single(_))));
    }

    #[test]
    fn raw_with_non_jpeg_does_not_pair() {
        for other in ["/p/X.tif", "/p/X.png", "/p/X.HEIC"] {
            let assets = group_into_assets(paths(&["/p/X.ORF", other]));
            assert_eq!(assets.len(), 2, "{other}");
            assert!(
                assets.iter().all(|a| matches!(a, Asset::Single(_))),
                "{other}"
            );
        }
    }

    #[test]
    fn ambiguous_groups_stay_single() {
        let two_raws = group_into_assets(paths(&["/p/X.ORF", "/p/X.DNG", "/p/X.jpg"]));
        assert_eq!(
            two_raws,
            vec![
                Asset::Single(file("/p/X.DNG")),
                Asset::Single(file("/p/X.ORF")),
                Asset::Single(file("/p/X.jpg")),
            ]
        );
        let two_jpegs = group_into_assets(paths(&["/p/X.ORF", "/p/X.jpg", "/p/X.jpeg"]));
        assert_eq!(two_jpegs.len(), 3);
        assert!(two_jpegs.iter().all(|a| matches!(a, Asset::Single(_))));
    }

    #[test]
    fn extra_files_beside_a_pair_stay_single() {
        let assets = group_into_assets(paths(&["/p/X.tif", "/p/X.ORF", "/p/X.jpg"]));
        assert_eq!(
            assets,
            vec![
                Asset::Pair {
                    raw: file("/p/X.ORF"),
                    jpeg: file("/p/X.jpg")
                },
                Asset::Single(file("/p/X.tif")),
            ]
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
                jpeg: file("/p/X.jpg")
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
    fn sidecar_of_a_single_is_stem_xmp_beside_it() {
        assert_eq!(
            Asset::Single(file("/p/P9021283.jpg")).sidecar_path(),
            PathBuf::from("/p/P9021283.xmp")
        );
        assert_eq!(
            Asset::Single(file("/p/DO01000190.DNG")).sidecar_path(),
            PathBuf::from("/p/DO01000190.xmp")
        );
    }

    #[test]
    fn sidecar_of_a_pair_is_shared_stem_xmp() {
        let pair = Asset::Pair {
            raw: file("/p/P9021100.ORF"),
            jpeg: file("/p/P9021100.jpg"),
        };
        assert_eq!(pair.sidecar_path(), PathBuf::from("/p/P9021100.xmp"));
    }

    #[test]
    fn sidecar_keeps_dots_inside_the_stem() {
        assert_eq!(
            Asset::Single(file("/p/trip.day1.ARW")).sidecar_path(),
            PathBuf::from("/p/trip.day1.xmp")
        );
    }

    #[test]
    fn pair_lists_raw_then_jpeg() {
        let pair = Asset::Pair {
            raw: file("/p/X.ORF"),
            jpeg: file("/p/X.jpg"),
        };
        let names: Vec<&OsStr> = pair.files().map(File::name).collect();
        assert_eq!(names, vec![OsStr::new("X.ORF"), OsStr::new("X.jpg")]);
        assert_eq!(pair.primary().name(), "X.ORF");
    }

    #[test]
    fn ids_are_stable_and_distinct() {
        let raw = Asset::Single(file("/p/X.ORF"));
        assert_eq!(raw.id(), Asset::Single(file("/p/X.ORF")).id());

        let same_stem = Asset::Single(file("/p/X.DNG"));
        assert_ne!(raw.id(), same_stem.id());

        let pair = Asset::Pair {
            raw: file("/p/X.ORF"),
            jpeg: file("/p/X.jpg"),
        };
        assert_eq!(pair.id(), raw.id(), "a pair keeps its RAW's id");
    }

    #[test]
    fn id_is_pinned() {
        assert_eq!(
            Asset::Single(file("/p/X.ORF")).id(),
            AssetId(7_562_253_046_189_392_342)
        );
    }
}
