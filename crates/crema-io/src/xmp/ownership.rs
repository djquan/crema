//! Resolve canonical, legacy and embedded documents and verify which photo owns them.

use crema_core::{Asset, fold_name};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, io, thread};

use super::{
    Descriptive, MOST_XMP_BYTES, Sidecar, XmpError,
    atomic::parent_dir,
    descriptive, parse,
    scan::{self, Prop, Value},
};
use crate::{FileStamp, embedded::embedded_xmp, untrusted::read_regular};

/// The asset's sidecar if it exists, else the sidecar an earlier Crema named differently
/// (see [`Asset::old_sidecar_path`]), else the first embedded packet among its files, else
/// an empty sidecar.
pub fn read(asset: &Asset) -> Result<Sidecar, XmpError> {
    read_tracked(asset, &mut None)
}

/// Keep the stamp sampled before reading. A blank canonical file can hide a changing legacy file.
pub fn read_tracked(asset: &Asset, stamp: &mut Option<SidecarStamp>) -> Result<Sidecar, XmpError> {
    match current_document(asset, stamp)? {
        Some(doc) => parse(&doc),
        None => Ok(Sidecar::default()),
    }
}

/// Existing XMP files that can safely move with the asset. A migrated sidecar
/// does not establish ownership of the legacy document it was seeded from.
pub fn owned_sidecars(asset: &Asset) -> Result<Vec<PathBuf>, XmpError> {
    let mut paths = Vec::new();
    let current = one_sidecar_path(asset)?;
    refuse_ambiguous_sidecar(asset)?;
    for path in std::iter::once(current).chain(asset.old_sidecar_path()) {
        match read_sidecar(&path)? {
            SidecarFile::Missing => {
                // A dangling link cannot establish ownership.
                match fs::symlink_metadata(&path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(source) => return Err(XmpError::Io { path, source }),
                    Ok(_) => return Err(XmpError::AmbiguousOwner(path)),
                }
            }
            SidecarFile::Empty => return Err(XmpError::Empty(path)),
            SidecarFile::Text(doc) => match owned_document(asset, &path, doc) {
                Ok(_) => paths.push(path),
                Err(XmpError::SourceMismatch(_)) => {}
                Err(error) => return Err(error),
            },
        }
    }
    Ok(paths)
}

/// Recheck the same packet that supplies an export's credits. The sidecar
/// may have changed while the photo waited in the queue.
pub fn read_descriptive(asset: &Asset) -> Result<Descriptive, XmpError> {
    let (sidecar, fields) = read_with_description(asset)?;
    if let Some(lock) = sidecar.edits_lock() {
        return Err(XmpError::EditsLocked(lock));
    }
    Ok(fields)
}

/// Read edits, keywords, ratings and credits from the same packet.
pub fn read_with_description(asset: &Asset) -> Result<(Sidecar, Descriptive), XmpError> {
    let Some(doc) = current_document(asset, &mut None)? else {
        return Ok(Default::default());
    };
    Ok((parse(&doc)?, descriptive(&doc)))
}

/// Follow links in the final component, including a dangling link to a new file.
/// A chain that exceeds the platform limit must never end at an intermediate link.
pub(super) fn follow_links(start: &Path) -> Result<PathBuf, XmpError> {
    let mut path = start.to_owned();
    let limit = if cfg!(target_os = "linux") { 40 } else { 32 };
    for _ in 0..=limit {
        match fs::read_link(&path) {
            Ok(target) => path = parent_dir(&path).join(target),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                return Ok(path);
            }
            Err(source) => return Err(XmpError::Io { path, source }),
        }
    }
    Err(XmpError::Io {
        path: start.to_owned(),
        source: io::Error::other("too many links to the sidecar"),
    })
}

/// The sidecar supplying metadata. A write acknowledgement may only know its time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SidecarStamp {
    Current(FileStamp),
    Legacy(FileStamp),
    Unverified(Option<SystemTime>),
}

impl SidecarStamp {
    pub fn modified(self) -> Option<SystemTime> {
        match self {
            Self::Current(file) | Self::Legacy(file) => Some(file.modified),
            Self::Unverified(time) => time,
        }
    }
}

/// Missing and unreadable must stay distinct, so a failed read can be retried.
pub fn sidecar_stamp(asset: &Asset) -> Option<SidecarStamp> {
    let read = |path: PathBuf, stamp: fn(FileStamp) -> SidecarStamp| match FileStamp::read(&path) {
        Ok(file) => Some(stamp(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some(SidecarStamp::Unverified(None)),
    };
    read(asset.sidecar_path(), SidecarStamp::Current).or_else(|| {
        asset
            .old_sidecar_path()
            .and_then(|old| read(old, SidecarStamp::Legacy))
    })
}

fn current_document(
    asset: &Asset,
    stamp: &mut Option<SidecarStamp>,
) -> Result<Option<String>, XmpError> {
    let path = one_sidecar_path(asset)?;
    if let Some(doc) = read_sidecar(&path)?.text() {
        return Ok(Some(owned_document(asset, &path, doc)?));
    }
    if matches!(stamp, Some(SidecarStamp::Current(_))) {
        *stamp = Some(SidecarStamp::Unverified(None));
    }
    refuse_ambiguous_sidecar(asset)?;
    if let Some(old) = asset.old_sidecar_path()
        && let Some(doc) = read_sidecar(&old)?.text()
    {
        return Ok(Some(owned_document(asset, &old, doc)?));
    }
    embedded_document(asset)
}

/// The sidecar supplying a write, including its name so a migration or a new
/// destination between staging and publication cannot silently replace it.
pub(super) fn sidecar_for_write(
    asset: &Asset,
    wait: Duration,
) -> Result<Option<(PathBuf, String)>, XmpError> {
    let current = one_sidecar_path(asset)?;
    let deadline = Instant::now() + wait;
    for path in std::iter::once(current).chain(asset.old_sidecar_path()) {
        loop {
            match read_sidecar(&path)? {
                SidecarFile::Empty if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(50));
                }
                SidecarFile::Empty => return Err(XmpError::Empty(path)),
                SidecarFile::Text(doc) => {
                    let owned = owned_document(asset, &path, doc)?;
                    return Ok(Some((path, owned)));
                }
                SidecarFile::Missing => break,
            }
        }
        refuse_ambiguous_sidecar(asset)?;
    }
    Ok(None)
}

pub(super) fn written_at(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

pub(super) fn source_file(asset: &Asset) -> String {
    let bytes = fold_name(asset.primary().name());
    match std::str::from_utf8(&bytes) {
        Ok(name)
            if name
                .chars()
                .all(|c| !c.is_control() && !matches!(c, '\u{FFFE}' | '\u{FFFF}')) =>
        {
            format!("name:{name}")
        }
        _ => format!(
            "bytes:{}",
            bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        ),
    }
}

fn owned_document(asset: &Asset, path: &Path, doc: String) -> Result<String, XmpError> {
    let mut canonical = asset.primary().name().to_os_string();
    canonical.push(".xmp");
    let assigned = fold_name(path.file_name().unwrap_or_default()) == fold_name(&canonical);
    if !assigned {
        check_link(asset, path)?;
    }
    // A full name assigns a regular file. A link can point to someone else's document.
    if assigned && follow_links(path)? == path {
        return Ok(doc);
    }
    let scan = scan::scan(&doc)?;
    if scan.insertion.is_none() {
        return Err(XmpError::NoDescription);
    }
    let mut sources = scan
        .found
        .iter()
        .filter(|found| found.prop == Prop::SourceFile);
    if let Some(first) = sources.next() {
        let Value::Text(owner) = &first.value else {
            return Err(XmpError::AmbiguousOwner(path.to_path_buf()));
        };
        let valid = owner
            .strip_prefix("name:")
            .is_some_and(|name| !name.is_empty())
            || owner.strip_prefix("bytes:").is_some_and(|bytes| {
                !bytes.is_empty()
                    && bytes.len().is_multiple_of(2)
                    && bytes.bytes().all(|b| b.is_ascii_hexdigit())
            });
        if !valid || sources.any(|other| other.value != first.value) {
            return Err(XmpError::AmbiguousOwner(path.to_path_buf()));
        }
        if *owner != source_file(asset) {
            return Err(XmpError::SourceMismatch(path.to_path_buf()));
        }
    } else if !assigned
        && scan
            .found
            .iter()
            .any(|found| matches!(found.prop, Prop::Edits | Prop::Flag | Prop::Version))
    {
        return Err(XmpError::AmbiguousOwner(path.to_path_buf()));
    }
    Ok(doc)
}

/// The asset's sidecar, unless its own name is the ambiguous one: a disk that tells cases
/// apart can hold two spellings of it, and reading either would lose the other's work.
fn one_sidecar_path(asset: &Asset) -> Result<PathBuf, XmpError> {
    let path = asset.sidecar_path();
    check_link(asset, &path)?;
    if asset.ambiguous_sidecar_path().as_ref() == Some(&path) {
        return Err(XmpError::AmbiguousOwner(path));
    }
    Ok(path)
}

fn check_link(asset: &Asset, path: &Path) -> Result<(), XmpError> {
    let target = follow_links(path)?;
    if target != path
        && link_has_other_owner(asset, &target).map_err(|source| XmpError::Io {
            path: path.to_owned(),
            source,
        })?
    {
        return Err(XmpError::SourceMismatch(path.to_owned()));
    }
    Ok(())
}

/// A linked document may belong to a live photo before Crema has written an owner tag.
/// Check both naming conventions, including different spellings on case-sensitive disks.
fn link_has_other_owner(asset: &Asset, target: &Path) -> io::Result<bool> {
    let Some(ext) = target.extension() else {
        return Ok(false);
    };
    if !ext.eq_ignore_ascii_case("xmp") {
        return Ok(crema_core::Format::from_extension(ext).is_some());
    }
    let name = fold_name(target.file_stem().unwrap_or_default());
    for entry in fs::read_dir(parent_dir(target))? {
        let photo = entry?.path();
        if photo
            .extension()
            .and_then(crema_core::Format::from_extension)
            .is_some()
            && (fold_name(photo.file_name().unwrap_or_default()) == name
                || fold_name(photo.file_stem().unwrap_or_default()) == name)
            && fs::canonicalize(&photo)? != fs::canonicalize(asset.primary().path())?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn refuse_ambiguous_sidecar(asset: &Asset) -> Result<(), XmpError> {
    let Some(path) = asset.ambiguous_sidecar_path() else {
        return Ok(());
    };
    match fs::symlink_metadata(&path) {
        Ok(_) => Err(XmpError::AmbiguousOwner(path)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(XmpError::Io { path, source }),
    }
}

enum SidecarFile {
    Text(String),
    /// Exists but holds nothing or only whitespace.
    Empty,
    Missing,
}

impl SidecarFile {
    fn text(self) -> Option<String> {
        match self {
            SidecarFile::Text(doc) => Some(doc),
            SidecarFile::Empty | SidecarFile::Missing => None,
        }
    }
}

fn read_sidecar(path: &Path) -> Result<SidecarFile, XmpError> {
    match read_regular(path, MOST_XMP_BYTES) {
        Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Ok(SidecarFile::Empty),
        Ok(bytes) => String::from_utf8(bytes)
            .map(SidecarFile::Text)
            .map_err(|_| XmpError::NotUtf8(path.to_path_buf())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(SidecarFile::Missing),
        Err(source) => Err(XmpError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn embedded_document(asset: &Asset) -> Result<Option<String>, XmpError> {
    for file in asset.files() {
        if let Some(packet) = embedded_xmp(file.path())? {
            return Ok(Some(packet));
        }
    }
    Ok(None)
}

/// The embedded packet a first sidecar starts from: one that properties can be written into.
/// Any other is left out, as the original keeps it whatever the sidecar says, and refusing
/// would leave the photo without a sidecar for good.
pub(super) fn embedded_seed(asset: &Asset) -> Result<Option<String>, XmpError> {
    let takes_properties =
        |packet: &str| scan::scan(packet).is_ok_and(|scan| scan.insertion.is_some());
    for file in asset.files() {
        match embedded_xmp(file.path()) {
            Ok(Some(packet)) if takes_properties(&packet) => return Ok(Some(packet)),
            Ok(_) | Err(XmpError::NotUtf8(_)) => {}
            Err(XmpError::Io { source, .. }) if source.kind() == io::ErrorKind::FileTooLarge => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use crema_core::{File, SidecarName};
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn source_identity_preserves_non_utf8_bytes_and_normalizes_valid_names() {
        let asset = |name| Asset::Single {
            file: File::new(PathBuf::from(name)).unwrap(),
            sidecar: SidecarName::Stem,
        };
        let invalid = asset(OsString::from_vec(b"PHOTO\xff.ORF".to_vec()));
        assert_eq!(source_file(&invalid), "bytes:70686f746fff2e6f7266");
        assert_eq!(
            source_file(&asset("photo\n.ORF".into())),
            "bytes:70686f746f0a2e6f7266"
        );
        assert_eq!(
            source_file(&asset("photo\u{1}.ORF".into())),
            "bytes:70686f746f012e6f7266"
        );
        assert_eq!(
            source_file(&asset("photo\u{FFFF}.ORF".into())),
            "bytes:70686f746fefbfbf2e6f7266"
        );
        assert_eq!(
            source_file(&asset("Caf\u{e9}.ORF".into())),
            source_file(&asset("Cafe\u{301}.orf".into()))
        );
    }
}
