use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crema_core::{Asset, File, Format, SidecarName, group_into_assets};
use crema_library::{Root, walk};

use crate::thumbs::problem_label;

#[derive(Debug, Default, PartialEq, Eq)]
struct FormatRow {
    files: usize,
    with_sidecar: usize,
    with_embedded_xmp: usize,
}

/// What `crema scan` found under one root, and how long the library's own scan of it took.
/// Read-only: nothing is decoded or written. Hidden files are skipped, as the library skips
/// them.
#[derive(Debug)]
pub struct Report {
    root: PathBuf,
    formats: BTreeMap<String, FormatRow>,
    others: BTreeMap<String, usize>,
    assets: usize,
    pairs: usize,
    assets_with_sidecar: usize,
    orphan_sidecars: usize,
    full_name_sidecars: usize,
    /// Assets still read from an old `STEM.xmp` that the next write migrates.
    old_stem_sidecars: usize,
    unreadable: Vec<String>,
    library: LibraryScan,
}

/// `crema_library::scan` over the root: what the grid would load, and when.
#[derive(Debug, Default)]
struct LibraryScan {
    assets: usize,
    took: Duration,
    first_batch: Duration,
    warnings: BTreeMap<&'static str, usize>,
}

pub fn scan(root: &Path) -> io::Result<Report> {
    let root = fs::canonicalize(root)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", root.display())))?;
    let mut report = Report {
        root: root.clone(),
        formats: BTreeMap::new(),
        others: BTreeMap::new(),
        assets: 0,
        pairs: 0,
        assets_with_sidecar: 0,
        orphan_sidecars: 0,
        full_name_sidecars: 0,
        old_stem_sidecars: 0,
        unreadable: Vec::new(),
        library: LibraryScan::default(),
    };
    let roots = [Root {
        path: root,
        subfolders: true,
    }];
    for listing in walk(&roots) {
        match listing {
            Ok(listing) => report.add(&listing.files),
            Err(warning) if warning.path == report.root => return Err(io::Error::other(warning)),
            Err(warning) => report.unreadable.push(warning.to_string()),
        }
    }
    report.library = library_scan(&roots);
    Ok(report)
}

fn library_scan(roots: &[Root]) -> LibraryScan {
    let started = Instant::now();
    let mut scan = LibraryScan::default();
    let mut first_batch = None;
    crema_library::scan(roots, |batch| {
        first_batch.get_or_insert_with(|| started.elapsed());
        scan.assets += batch.assets.len();
        for warning in &batch.warnings {
            *scan
                .warnings
                .entry(problem_label(&warning.problem))
                .or_default() += 1;
        }
        ControlFlow::Continue(())
    });
    scan.took = started.elapsed();
    scan.first_batch = first_batch.unwrap_or_default();
    scan
}

impl Report {
    fn add(&mut self, paths: &[PathBuf]) {
        let assets = group_into_assets(paths.iter().cloned());
        let mut sidecars: HashSet<PathBuf> = assets.iter().map(Asset::sidecar_path).collect();
        self.assets += assets.len();
        self.pairs += assets
            .iter()
            .filter(|a| matches!(a, Asset::Pair { .. }))
            .count();
        self.full_name_sidecars += assets
            .iter()
            .filter(|a| a.sidecar_name() != SidecarName::Stem)
            .count();

        for asset in &assets {
            let old = asset
                .old_sidecar_path()
                .filter(|old| old.is_file() && !asset.sidecar_path().is_file());
            let has_sidecar = asset.sidecar_path().is_file() || old.is_some();
            self.old_stem_sidecars += usize::from(old.is_some());
            sidecars.extend(old);
            self.assets_with_sidecar += usize::from(has_sidecar);
            for file in asset.files() {
                let row = self.formats.entry(label(file)).or_default();
                row.files += 1;
                row.with_sidecar += usize::from(has_sidecar);
                match crema_io::embedded_xmp(file.path()) {
                    Ok(packet) => row.with_embedded_xmp += usize::from(packet.is_some()),
                    Err(e) => self.unreadable.push(e.to_string()),
                }
            }
        }

        for path in paths
            .iter()
            .filter(|p| File::new(p.to_path_buf()).is_none())
        {
            let ext = path.extension().map_or_else(
                || "(none)".to_string(),
                |e| e.to_string_lossy().to_lowercase(),
            );
            if ext == "xmp" && !sidecars.contains(path) {
                self.orphan_sidecars += 1;
            }
            *self.others.entry(ext).or_default() += 1;
        }
    }
}

fn label(file: &File) -> String {
    match file.format() {
        Format::Raw(_) => file
            .path()
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_uppercase(),
        Format::Jpeg => "JPEG".into(),
        Format::Png => "PNG".into(),
        Format::Tiff => "TIFF".into(),
        Format::Heic => "HEIC".into(),
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", self.root.display())?;
        writeln!(
            f,
            "{:<8}{:>7}{:>9}{:>14}",
            "format", "files", "sidecar", "embedded xmp"
        )?;
        for (label, row) in &self.formats {
            writeln!(
                f,
                "{label:<8}{:>7}{:>9}{:>14}",
                row.files, row.with_sidecar, row.with_embedded_xmp
            )?;
        }
        let images: usize = self.formats.values().map(|r| r.files).sum();
        writeln!(f, "{:<8}{images:>7}", "total")?;
        writeln!(f)?;
        writeln!(f, "not images")?;
        for (ext, count) in &self.others {
            writeln!(f, "{ext:<8}{count:>7}")?;
        }
        writeln!(f)?;
        writeln!(
            f,
            "assets {} ({} RAW+JPEG pairs), {} with a sidecar",
            self.assets, self.pairs, self.assets_with_sidecar
        )?;
        writeln!(f, "sidecars with no asset: {}", self.orphan_sidecars)?;
        writeln!(
            f,
            "assets named NAME.EXT.xmp: {}, of which {} still read an old STEM.xmp",
            self.full_name_sidecars, self.old_stem_sidecars
        )?;
        let library = &self.library;
        writeln!(
            f,
            "library scan: {} assets in {:.2} s (first batch {:.2} s)",
            library.assets,
            library.took.as_secs_f64(),
            library.first_batch.as_secs_f64()
        )?;
        for (label, count) in &library.warnings {
            writeln!(f, "  {label:<18}{count:>6}")?;
        }
        if !self.unreadable.is_empty() {
            writeln!(f, "unreadable: {}", self.unreadable.len())?;
            for reason in &self.unreadable {
                writeln!(f, "  {reason}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> TempDir {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("crema-cli-scan-{}-{nanos}", std::process::id()));
            fs::create_dir_all(path.join("sub")).unwrap();
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn jpeg_with_xmp() -> Vec<u8> {
        let payload = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>";
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpeg.extend_from_slice(&u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
        jpeg.extend_from_slice(payload);
        jpeg.extend_from_slice(&[0xFF, 0xDA]);
        jpeg
    }

    #[test]
    fn counts_formats_sidecars_and_leftovers_recursively() {
        let dir = TempDir::new();
        let files: &[(&str, &[u8])] = &[
            ("P1.ORF", b"IIRO\x08\0\0\0"),
            ("P1.JPG", &jpeg_with_xmp()),
            ("P1.xmp", b"<x:xmpmeta/>"),
            ("P2.ORF", b"IIRO\x08\0\0\0"),
            ("IMG_1.JPG", &[0xFF, 0xD8, 0xFF, 0xDA]),
            ("IMG_2.HEIC", b"heic"),
            ("IMG_2.MP4", b"mp4"),
            ("IMG_2.acr", b"acr"),
            ("lonely.xmp", b"<x:xmpmeta/>"),
            ("._P1.ORF", b"resource fork"),
            ("Q.HEIC", b"heic"),
            ("Q.JPG", &[0xFF, 0xD8, 0xFF, 0xDA]),
            ("Q.JPG.xmp", b"<x:xmpmeta/>"),
            ("R.JPG", &[0xFF, 0xD8, 0xFF, 0xDA]),
            ("R.xmp", b"<x:xmpmeta/>"),
            ("sub/D.DNG", b"II*\0\x08\0\0\0\0\0\0\0\0\0"),
            ("sub/D.xmp", b"<x:xmpmeta/>"),
        ];
        for (name, bytes) in files {
            fs::write(dir.0.join(name), bytes).unwrap();
        }

        let report = scan(&dir.0).unwrap();
        let row = |files, with_sidecar, with_embedded_xmp| FormatRow {
            files,
            with_sidecar,
            with_embedded_xmp,
        };
        assert_eq!(report.formats["ORF"], row(2, 1, 0));
        assert_eq!(report.formats["JPEG"], row(4, 3, 1));
        assert_eq!(report.formats["HEIC"], row(2, 0, 0));
        assert_eq!(report.formats["DNG"], row(1, 1, 0));
        assert_eq!(report.formats.len(), 4);
        assert_eq!(
            report.others,
            BTreeMap::from([("acr".into(), 1), ("mp4".into(), 1), ("xmp".into(), 5)])
        );
        assert_eq!((report.assets, report.pairs), (8, 1));
        assert_eq!(
            report.full_name_sidecars, 5,
            "every asset but the pair, the lone ORF, and the DNG"
        );
        assert_eq!(report.old_stem_sidecars, 1, "R.JPG still reads R.xmp");
        assert_eq!(report.assets_with_sidecar, 4);
        assert_eq!(report.orphan_sidecars, 1, "lonely.xmp; R.xmp is R.JPG's");
        assert!(report.unreadable.is_empty(), "{:?}", report.unreadable);
        assert_eq!(
            report.library.assets, 8,
            "the library lists what the inventory counts"
        );
        assert_eq!(
            report.library.warnings,
            BTreeMap::from([("bad exif", 8), ("bad sidecar", 4)]),
            "every image and each of the four asset sidecars is a stub"
        );

        let text = report.to_string();
        assert!(
            text.contains("assets 8 (1 RAW+JPEG pairs), 4 with a sidecar"),
            "{text}"
        );
        assert!(text.contains("sidecars with no asset: 1"), "{text}");
        assert!(
            text.contains("assets named NAME.EXT.xmp: 5, of which 1 still read an old STEM.xmp"),
            "{text}"
        );
        assert!(text.contains("library scan: 8 assets in "), "{text}");
        assert!(text.contains("  bad exif               8\n"), "{text}");
    }

    #[test]
    fn missing_root_is_an_error() {
        assert!(scan(Path::new("/nonexistent/crema-scan-root")).is_err());
    }
}
