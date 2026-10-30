use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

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

/// How a sidecar is named beside its asset's files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SidecarName {
    /// `STEM.xmp`, the name Lightroom reads.
    Stem,
    /// `NAME.EXT.xmp`, darktable's convention. Given to a file whose stem it shares with
    /// another asset in its directory, so the two never write the same sidecar.
    FileName,
}

/// One grid cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asset {
    Single {
        file: File,
        sidecar: SidecarName,
    },
    /// `SidecarName::Stem` unless another file in the directory is named after the stem,
    /// since `STEM.xmp` is also where Lightroom keeps the RAW's rating.
    Pair {
        raw: File,
        jpeg: File,
        sidecar: SidecarName,
    },
}

impl Asset {
    pub fn id(&self) -> AssetId {
        AssetId::of_path(self.primary().path())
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

    /// The asset's one sidecar, beside its primary file.
    pub fn sidecar_path(&self) -> PathBuf {
        let path = self.primary().path();
        match self.sidecar_name() {
            SidecarName::Stem => path.with_extension("xmp"),
            SidecarName::FileName => {
                let mut name = path.as_os_str().to_os_string();
                name.push(".xmp");
                PathBuf::from(name)
            }
        }
    }
}

/// Classifies `paths` and groups them by directory and stem, ignoring case, the way APFS and
/// NTFS compare names. A group with exactly one RAW and exactly one JPEG becomes a pair; every
/// other file stands alone. Unclassified paths are dropped. The result is ordered by
/// directory, then case-folded stem, then path.
///
/// When a group holds several assets, the one containing the group's only RAW keeps
/// `STEM.xmp` and the rest are named `NAME.EXT.xmp`. With no RAW, or several, every asset in
/// the group is named `NAME.EXT.xmp`. So is every asset of a group whose stem is the full name
/// of another file in the directory (`X.tif.jpg` beside `X.tif`), since its `STEM.xmp` could
/// be that file's `NAME.EXT.xmp`. No two assets in a directory ever share a sidecar, even on a
/// case-insensitive filesystem.
pub fn group_into_assets(paths: impl IntoIterator<Item = PathBuf>) -> Vec<Asset> {
    let files: Vec<File> = paths.into_iter().filter_map(File::new).collect();
    let dir_of = |file: &File| file.path.parent().unwrap_or(Path::new("")).to_path_buf();
    let names: HashSet<(PathBuf, Vec<u8>)> = files
        .iter()
        .map(|file| (dir_of(file), fold_name(file.name())))
        .collect();
    let mut groups: BTreeMap<(PathBuf, Vec<u8>), Vec<File>> = BTreeMap::new();
    for file in files {
        let stem = fold_name(file.path.file_stem().unwrap_or_default());
        groups.entry((dir_of(&file), stem)).or_default().push(file);
    }

    let mut assets = Vec::new();
    for (key, mut files) in groups {
        let stem_is_a_name = names.contains(&key);
        let stem_or_name = |stem_ok: bool| {
            if stem_ok && !stem_is_a_name {
                SidecarName::Stem
            } else {
                SidecarName::FileName
            }
        };
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let raws = files.iter().filter(|f| f.format.is_raw()).count();
        let jpegs = files.iter().filter(|f| f.format == Format::Jpeg).count();
        let paired = raws == 1 && jpegs == 1;
        if paired {
            let (two, rest): (Vec<File>, Vec<File>) = files
                .into_iter()
                .partition(|f| f.format.is_raw() || f.format == Format::Jpeg);
            let [a, b]: [File; 2] = two.try_into().expect("one RAW and one JPEG");
            let (raw, jpeg) = if a.format.is_raw() { (a, b) } else { (b, a) };
            assets.push(Asset::Pair {
                raw,
                jpeg,
                sidecar: stem_or_name(true),
            });
            files = rest;
        }
        let alone = !paired && files.len() == 1;
        assets.extend(files.into_iter().map(|file| {
            let sidecar = stem_or_name(alone || (raws == 1 && file.format.is_raw()));
            Asset::Single { file, sidecar }
        }));
    }
    assets
}

/// A name as a case-insensitive filesystem compares it. Lowercasing approximates APFS's case
/// folding, and NFC makes `Café` typed on macOS (NFD) and `Café` from Windows or a zip (NFC)
/// one name, as APFS and HFS+ do. Names that are not UTF-8 fold only their ASCII letters.
pub fn fold_name(name: &OsStr) -> Vec<u8> {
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
        assert_eq!(assets, vec![single("/p/X.ORF"), single("/p/Y.jpg")]);
    }

    #[test]
    fn does_not_pair_across_directories() {
        let assets = group_into_assets(paths(&["/a/X.ORF", "/b/X.jpg"]));
        assert_eq!(assets, vec![single("/a/X.ORF"), single("/b/X.jpg")]);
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
            assets.iter().all(|a| a.sidecar_name() == SidecarName::FileName),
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
        assert_eq!(assets, vec![by_name("/p/X.jpg"), by_name("/p/x.png")]);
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
                by_name("/p/X.HEIC"),
                by_name("/p/X.jpg"),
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
    fn a_stem_named_like_a_file_elsewhere_keeps_stem_xmp() {
        let assets = group_into_assets(paths(&["/p/X.tif.jpg", "/q/X.tif"]));
        assert_eq!(sidecars(&assets), paths(&["/p/X.tif.xmp", "/q/X.xmp"]));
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
            let assets = group_into_assets(paths(&["/p/X.ORF", other]));
            assert_eq!(assets.len(), 2, "{other}");
            assert!(
                assets.iter().all(|a| matches!(a, Asset::Single { .. })),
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
                by_name("/p/X.DNG"),
                by_name("/p/X.ORF"),
                by_name("/p/X.jpg"),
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
    fn sidecar_of_a_single_is_stem_xmp_beside_it() {
        assert_eq!(
            single("/p/P9021283.jpg").sidecar_path(),
            PathBuf::from("/p/P9021283.xmp")
        );
        assert_eq!(
            single("/p/DO01000190.DNG").sidecar_path(),
            PathBuf::from("/p/DO01000190.xmp")
        );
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
            vec![by_name("/p/IMG_2725.HEIC"), by_name("/p/IMG_2725.jpg")]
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
    fn only_files_sharing_a_stem_change_their_sidecar_name() {
        let assets = group_into_assets(paths(&["/p/A.HEIC", "/p/A.jpg", "/p/B.HEIC", "/q/A.jpg"]));
        assert_eq!(
            sidecars(&assets),
            paths(&["/p/A.HEIC.xmp", "/p/A.jpg.xmp", "/p/B.xmp", "/q/A.xmp"])
        );
    }

    /// Every combination of formats under one stem: sidecars stay distinct, a lone file and
    /// a pair always use `STEM.xmp`, and so does a group's only RAW.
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
                let expected = if assets.len() == 1
                    || matches!(asset, Asset::Pair { .. })
                    || (raws.clone().count() == 1 && asset.primary().format().is_raw())
                {
                    SidecarName::Stem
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
}
