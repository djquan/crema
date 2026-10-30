//! Sidecar reading and patching. The writer never re-serializes a document: it splices new
//! values into the original bytes, so properties written by other apps survive untouched.

mod edits;
mod scan;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crema_core::{Asset, EditParams, Flag, Rating};

pub use edits::{EditsError, decode_edits, encode_edits};
pub use scan::CREMA_NS;
use scan::{Found, Prop, Site};

use crate::embedded::embedded_xmp;

#[derive(Debug, thiserror::Error)]
pub enum XmpError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: not UTF-8", .0.display())]
    NotUtf8(PathBuf),
    #[error("{}: not an image Crema reads", .0.display())]
    UnknownFormat(PathBuf),
    #[error("malformed XMP: {0}")]
    Xml(String),
    #[error("XMP has no top-level rdf:Description to hold properties")]
    NoDescription,
    #[error("could not encode edits: {0}")]
    EncodeEdits(#[from] toml::ser::Error),
}

/// What Crema reads from a sidecar. A missing property reads as its default.
#[derive(Debug)]
pub struct Sidecar {
    pub rating: Rating,
    pub flag: Flag,
    /// `Err` when `crema:Edits` is present but unreadable; callers use default edits then.
    pub edits: Result<EditParams, EditsError>,
}

impl Default for Sidecar {
    fn default() -> Sidecar {
        Sidecar {
            rating: Rating::UNRATED,
            flag: Flag::None,
            edits: Ok(EditParams::default()),
        }
    }
}

/// The properties to set. `None` leaves a property as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidecarChange {
    pub rating: Option<Rating>,
    pub flag: Option<Flag>,
    pub edits: Option<EditParams>,
}

const CREMA_VERSION: &str = "1";

pub(crate) const MINIMAL_DOCUMENT: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Crema">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""/>
 </rdf:RDF>
</x:xmpmeta>
"#;

pub fn parse(doc: &str) -> Result<Sidecar, XmpError> {
    let scan = scan::scan(doc)?;
    let value = |prop: Prop| {
        scan.found
            .iter()
            .find(|f| f.prop == prop)
            .map(|f| f.value.as_deref())
    };
    Ok(Sidecar {
        rating: value(Prop::Rating)
            .flatten()
            .map_or(Rating::UNRATED, parse_rating),
        flag: value(Prop::Flag).flatten().map_or(Flag::None, parse_flag),
        edits: match value(Prop::Edits) {
            None => Ok(EditParams::default()),
            Some(None) => Err(EditsError::NotText),
            Some(Some(text)) => decode_edits(text),
        },
    })
}

/// XMP stores Rating as a real; -1 is Adobe's "rejected", which Crema keeps in `crema:Flag`
/// instead. Anything that is not a whole number from 0 to 5 reads as unrated.
fn parse_rating(text: &str) -> Rating {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.fract() == 0.0 && (0.0..=5.0).contains(v))
        .and_then(|v| Rating::new(v as u8))
        .unwrap_or(Rating::UNRATED)
}

fn parse_flag(text: &str) -> Flag {
    match text.trim() {
        "picked" => Flag::Picked,
        "rejected" => Flag::Rejected,
        _ => Flag::None,
    }
}

fn flag_value(flag: Flag) -> &'static str {
    match flag {
        Flag::None => "none",
        Flag::Picked => "picked",
        Flag::Rejected => "rejected",
    }
}

/// Applies `change` to `doc`, replacing each targeted property wherever it already is
/// (attribute or element form) and inserting missing ones as attributes on the first
/// top-level `rdf:Description`. Every other byte is copied through.
pub fn patch(doc: &str, change: &SidecarChange) -> Result<String, XmpError> {
    let edits = change.edits.as_ref().map(encode_edits).transpose()?;
    let touches_crema = change.flag.is_some() || edits.is_some();
    let new_value = |prop: Prop| -> Option<String> {
        match prop {
            Prop::Rating => change.rating.map(|r| r.stars().to_string()),
            Prop::Version => touches_crema.then(|| CREMA_VERSION.to_string()),
            Prop::Flag => change.flag.map(|f| flag_value(f).to_string()),
            Prop::Edits => edits.clone(),
        }
    };

    let scan = scan::scan(doc)?;
    let mut splices: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut missing: Vec<(Prop, String)> = Vec::new();
    for prop in Prop::ALL {
        let Some(value) = new_value(prop) else {
            continue;
        };
        let mut sites = scan.found.iter().filter(|f| f.prop == prop).peekable();
        if sites.peek().is_none() {
            missing.push((prop, value));
            continue;
        }
        for Found { site, .. } in sites {
            splices.push(match site {
                Site::AttributeValue(range) => (range.clone(), escape_attribute(&value)),
                Site::ElementContent(range) => (range.clone(), escape_text(&value)),
                Site::EmptyElement { range, qname } => (
                    range.clone(),
                    format!("<{qname}>{}</{qname}>", escape_text(&value)),
                ),
            });
        }
    }

    if !missing.is_empty() {
        let point = scan.insertion.as_ref().ok_or(XmpError::NoDescription)?;
        let mut declarations = String::new();
        let mut properties = String::new();
        let mut declared: Vec<(String, &str)> = Vec::new();
        for (prop, value) in &missing {
            let namespace = prop.namespace();
            let bound = point.prefix_for(namespace).map(str::to_string).or_else(|| {
                declared
                    .iter()
                    .find(|(_, ns)| *ns == namespace)
                    .map(|(prefix, _)| prefix.clone())
            });
            let prefix = bound.unwrap_or_else(|| {
                let prefix = free_prefix(point, prop.preferred_prefix());
                declarations.push_str(&format!(
                    "{}xmlns:{prefix}=\"{namespace}\"",
                    point.separator
                ));
                declared.push((prefix.clone(), namespace));
                prefix
            });
            properties.push_str(&format!(
                "{}{prefix}:{}=\"{}\"",
                point.separator,
                prop.local_name(),
                escape_attribute(value)
            ));
        }
        let inserted = declarations + &properties;
        splices.push((point.at..point.at, inserted));
    }

    splices.sort_by_key(|(range, _)| (range.start, range.end));
    let mut out = String::with_capacity(doc.len() + 256);
    let mut cursor = 0;
    for (range, replacement) in splices {
        out.push_str(&doc[cursor..range.start]);
        out.push_str(&replacement);
        cursor = range.end;
    }
    out.push_str(&doc[cursor..]);
    Ok(out)
}

fn free_prefix(point: &scan::InsertionPoint, preferred: &str) -> String {
    std::iter::once(preferred.to_string())
        .chain((2..).map(|n| format!("{preferred}{n}")))
        .find(|candidate| point.binding(candidate).is_none())
        .unwrap_or_else(|| preferred.to_string())
}

/// Attribute values also escape whitespace control characters, because XML attribute-value
/// normalization would otherwise turn TOML's newlines into spaces.
fn escape_attribute(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            '\t' => out.push_str("&#x9;"),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn escape_text(value: &str) -> String {
    quick_xml::escape::partial_escape(value).into_owned()
}

/// The asset's sidecar if it exists, else the first embedded packet among its files, else
/// an empty sidecar.
pub fn read(asset: &Asset) -> Result<Sidecar, XmpError> {
    match current_document(asset)? {
        Some(doc) => parse(&doc),
        None => Ok(Sidecar::default()),
    }
}

/// Patches the asset's current document (see [`read`]) into its sidecar, starting from a
/// minimal document when there is none. The write is atomic and skipped when the document
/// would not change. Writers take turns on the sidecar's directory, so another process
/// writing the same sidecar never loses this change or has its own lost. A symlinked sidecar
/// stays a link, and the file it points to is replaced.
pub fn write(asset: &Asset, change: &SidecarChange) -> Result<(), XmpError> {
    let path = follow_links(&asset.sidecar_path());
    let io_error = |source| XmpError::Io {
        path: path.clone(),
        source,
    };
    let _turn = lock_dir(parent_dir(&path)).map_err(io_error)?;
    let current = current_document(asset)?;
    let patched = patch(current.as_deref().unwrap_or(MINIMAL_DOCUMENT), change)?;
    if current.as_deref() == Some(patched.as_str()) {
        return Ok(());
    }
    write_atomically(&path, patched.as_bytes()).map_err(io_error)
}

/// An exclusive advisory lock on `dir`, held until the handle drops. `None` on a filesystem
/// without locks, where writers fall back to racing as they did before.
fn lock_dir(dir: &Path) -> io::Result<Option<fs::File>> {
    let handle = fs::File::open(dir)?;
    match handle.lock() {
        Ok(()) => Ok(Some(handle)),
        Err(e) if e.kind() == io::ErrorKind::Unsupported => Ok(None),
        Err(e) => Err(e),
    }
}

/// `path` with every symlink in its last component followed, so a write replaces the file a
/// link points to instead of the link. A dangling link resolves to its missing target.
fn follow_links(path: &Path) -> PathBuf {
    let mut path = path.to_path_buf();
    // MAXSYMLINKS on macOS and FreeBSD; Linux stops at 40.
    for _ in 0..32 {
        match fs::read_link(&path) {
            Ok(target) => path = parent_dir(&path).join(target),
            Err(_) => break,
        }
    }
    path
}

fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

fn current_document(asset: &Asset) -> Result<Option<String>, XmpError> {
    match read_sidecar(&asset.sidecar_path())? {
        Some(doc) => Ok(Some(doc)),
        None => embedded_document(asset),
    }
}

/// The sidecar's text, or `None` when there is no sidecar. An empty or blank file counts as
/// none, since another app may have created it and crashed before writing a document.
fn read_sidecar(path: &Path) -> Result<Option<String>, XmpError> {
    match fs::read(path) {
        Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Ok(None),
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| XmpError::NotUtf8(path.to_path_buf())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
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

/// Writes to a temporary file beside `path`, fsyncs it, and renames it into place, so a crash
/// leaves either the old file or the new one. An existing file's permissions carry over. When
/// `path` is a symlink, the link stays and the file it points to is replaced, beside itself.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let path = &follow_links(path);
    let dir = parent_dir(path);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        if let Ok(meta) = fs::metadata(path) {
            file.set_permissions(meta.permissions())?;
        }
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        fs::File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
