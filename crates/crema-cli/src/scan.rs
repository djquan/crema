use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crema_core::{Asset, File, Format, group_into_assets};

#[derive(Debug, Default, PartialEq, Eq)]
struct FormatRow {
    files: usize,
    with_sidecar: usize,
    with_embedded_xmp: usize,
}

/// What `crema scan` found under one root. Read-only: nothing is decoded or written.
#[derive(Debug)]
pub struct Report {
    root: PathBuf,
    formats: BTreeMap<String, FormatRow>,
    others: BTreeMap<String, usize>,
    assets: usize,
    pairs: usize,
    assets_with_sidecar: usize,
    orphan_sidecars: usize,
    unreadable: Vec<String>,
}

pub fn scan(root: &Path) -> io::Result<Report> {
    let mut paths = Vec::new();
    walk(root, &mut paths)?;
    paths.sort();

    let assets = group_into_assets(paths.iter().cloned());
    let sidecars: HashSet<PathBuf> = assets.iter().map(Asset::sidecar_path).collect();
    let mut report = Report {
        root: root.to_path_buf(),
        formats: BTreeMap::new(),
        others: BTreeMap::new(),
        assets: assets.len(),
        pairs: assets
            .iter()
            .filter(|a| matches!(a, Asset::Pair { .. }))
            .count(),
        assets_with_sidecar: 0,
        orphan_sidecars: 0,
        unreadable: Vec::new(),
    };

    for asset in &assets {
        let has_sidecar = asset.sidecar_path().is_file();
        report.assets_with_sidecar += usize::from(has_sidecar);
        for file in asset.files() {
            let row = report.formats.entry(label(file)).or_default();
            row.files += 1;
            row.with_sidecar += usize::from(has_sidecar);
            match crema_io::embedded_xmp(file.path()) {
                Ok(packet) => row.with_embedded_xmp += usize::from(packet.is_some()),
                Err(e) => report.unreadable.push(e.to_string()),
            }
        }
    }

    for path in paths.iter().filter(|p| File::new(p.to_path_buf()).is_none()) {
        let ext = path
            .extension()
            .map_or_else(|| "(none)".to_string(), |e| e.to_string_lossy().to_lowercase());
        if ext == "xmp" && !sidecars.contains(path) {
            report.orphan_sidecars += 1;
        }
        *report.others.entry(ext).or_default() += 1;
    }
    Ok(report)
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

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            walk(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", self.root.display())?;
        writeln!(f, "{:<8}{:>7}{:>9}{:>14}", "format", "files", "sidecar", "embedded xmp")?;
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
            "assets {} ({} RAW+JPEG pairs), {} with a STEM.xmp sidecar",
            self.assets, self.pairs, self.assets_with_sidecar
        )?;
        writeln!(f, "sidecars with no asset: {}", self.orphan_sidecars)?;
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
            let path = std::env::temp_dir()
                .join(format!("crema-cli-scan-{}-{nanos}", std::process::id()));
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
        assert_eq!(report.formats["JPEG"], row(2, 1, 1));
        assert_eq!(report.formats["HEIC"], row(1, 0, 0));
        assert_eq!(report.formats["DNG"], row(1, 1, 0));
        assert_eq!(report.formats.len(), 4);
        assert_eq!(
            report.others,
            BTreeMap::from([("acr".into(), 1), ("mp4".into(), 1), ("xmp".into(), 3)])
        );
        assert_eq!((report.assets, report.pairs), (5, 1));
        assert_eq!(report.assets_with_sidecar, 2);
        assert_eq!(report.orphan_sidecars, 1);
        assert!(report.unreadable.is_empty(), "{:?}", report.unreadable);

        let text = report.to_string();
        assert!(text.contains("assets 5 (1 RAW+JPEG pairs), 2 with a STEM.xmp sidecar"), "{text}");
        assert!(text.contains("sidecars with no asset: 1"), "{text}");
    }

    #[test]
    fn missing_root_is_an_error() {
        assert!(scan(Path::new("/nonexistent/crema-scan-root")).is_err());
    }
}
