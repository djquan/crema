//! Sidecar reading and patching. The writer never re-serializes a document: it splices new
//! values into the original bytes, so properties written by other apps survive untouched.

mod edits;
mod scan;

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crema_core::{Asset, EditParams, Flag, Keyword, KeywordPath, Rating};

pub use edits::{EditsError, decode_edits, encode_edits};
pub use scan::CREMA_NS;
use scan::{Children, InsertionPoint, Prop, RDF_NS, Site, Value, indent_at};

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
    /// From `lr:hierarchicalSubject` and `dc:subject`. See [`keywords`].
    pub keywords: BTreeSet<KeywordPath>,
    /// `Err` when `crema:Edits` is present but unreadable; callers use default edits then.
    pub edits: Result<EditParams, EditsError>,
}

impl Default for Sidecar {
    fn default() -> Sidecar {
        Sidecar {
            rating: Rating::UNRATED,
            flag: Flag::None,
            keywords: BTreeSet::new(),
            edits: Ok(EditParams::default()),
        }
    }
}

/// The properties to set. `None` leaves a property as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidecarChange {
    pub rating: Option<Rating>,
    pub flag: Option<Flag>,
    /// The whole set, replacing the one stored.
    pub keywords: Option<BTreeSet<KeywordPath>>,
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
    let value = |prop: Prop| scan.found.iter().find(|f| f.prop == prop).map(|f| &f.value);
    let text = |prop: Prop| match value(prop) {
        Some(Value::Text(text)) => Some(text.as_str()),
        _ => None,
    };
    let items = |prop: Prop| match value(prop) {
        Some(Value::Items(items)) => items.as_slice(),
        _ => &[],
    };
    Ok(Sidecar {
        rating: text(Prop::Rating).map_or(Rating::UNRATED, parse_rating),
        flag: text(Prop::Flag).map_or(Flag::None, parse_flag),
        keywords: keywords(items(Prop::Subject), items(Prop::HierarchicalSubject)),
        edits: match value(Prop::Edits) {
            None => Ok(EditParams::default()),
            Some(Value::Text(text)) => decode_edits(text),
            Some(Value::Markup | Value::Items(_)) => Err(EditsError::NotText),
        },
    })
}

/// Every path of `lr:hierarchicalSubject`, plus each `dc:subject` entry that is not a level
/// of one of them. Lightroom lists every level of a path in `dc:subject` as well, so `Dog`
/// beside `Animals|Dog` is the same keyword, while a `dc:subject` entry another app added on
/// its own is a flat keyword. Entries that are not valid keywords are skipped.
fn keywords(subject: &[String], hierarchical: &[String]) -> BTreeSet<KeywordPath> {
    let mut paths: BTreeSet<KeywordPath> = hierarchical
        .iter()
        .filter_map(|text| KeywordPath::from_lightroom(text).ok())
        .collect();
    let levels: HashSet<String> = paths
        .iter()
        .flat_map(|path| path.levels().iter().map(|k| k.as_str().to_string()))
        .collect();
    paths.extend(
        subject
            .iter()
            .filter_map(|text| Keyword::new(text).ok())
            .filter(|keyword| !levels.contains(keyword.as_str()))
            .map(KeywordPath::flat),
    );
    paths
}

/// What `dc:subject` and `lr:hierarchicalSubject` hold for `keywords`. `dc:subject` lists
/// every level once, as Lightroom does, so apps that read only flat keywords find
/// `Animals` and `Dog` in `Animals > Dog`. `lr:hierarchicalSubject` is written when a
/// keyword is hierarchical or the document already has one, and then lists every keyword.
fn keyword_bags(
    keywords: &BTreeSet<KeywordPath>,
    has_hierarchical: bool,
) -> (Vec<String>, Option<Vec<String>>) {
    let mut seen = HashSet::new();
    let subject = keywords
        .iter()
        .flat_map(|path| path.levels())
        .filter(|level| seen.insert(level.as_str()))
        .map(|level| level.as_str().to_string())
        .collect();
    let hierarchical = (has_hierarchical || keywords.iter().any(KeywordPath::is_hierarchical))
        .then(|| keywords.iter().map(KeywordPath::lightroom).collect());
    (subject, hierarchical)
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

enum NewValue {
    Text(String),
    Items(Vec<String>),
}

/// Applies `change` to `doc`, replacing each targeted property wherever it already is
/// (attribute or element form) and inserting missing ones on the first top-level
/// `rdf:Description`: text as attributes, bags as its first child elements. A bag found in
/// attribute form, which cannot hold one, moves to element form. Every other byte is copied
/// through.
pub fn patch(doc: &str, change: &SidecarChange) -> Result<String, XmpError> {
    let scan = scan::scan(doc)?;
    let edits = change.edits.as_ref().map(encode_edits).transpose()?;
    let touches_crema = change.flag.is_some() || edits.is_some();
    let has_hierarchical = scan
        .found
        .iter()
        .any(|f| f.prop == Prop::HierarchicalSubject);
    let (subject, hierarchical) = match &change.keywords {
        Some(keywords) => {
            let (subject, hierarchical) = keyword_bags(keywords, has_hierarchical);
            (Some(subject), hierarchical)
        }
        None => (None, None),
    };
    let new_value = |prop: Prop| -> Option<NewValue> {
        match prop {
            Prop::Rating => change.rating.map(|r| NewValue::Text(r.stars().to_string())),
            Prop::Version => touches_crema.then(|| NewValue::Text(CREMA_VERSION.to_string())),
            Prop::Flag => change
                .flag
                .map(|f| NewValue::Text(flag_value(f).to_string())),
            Prop::Edits => edits.clone().map(NewValue::Text),
            Prop::Subject => subject.clone().map(NewValue::Items),
            Prop::HierarchicalSubject => hierarchical.clone().map(NewValue::Items),
        }
    };

    let mut splices: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut missing: Vec<(Prop, NewValue)> = Vec::new();
    for prop in Prop::ALL {
        let Some(value) = new_value(prop) else {
            continue;
        };
        let mut placed = false;
        for found in scan.found.iter().filter(|f| f.prop == prop) {
            let rdf = found.rdf_prefix.as_deref();
            let (range, replacement) = match (&found.site, &value) {
                (Site::Attribute { value: range, .. }, NewValue::Text(text)) => {
                    (range.clone(), escape_attribute(text))
                }
                (Site::Attribute { whole, .. }, NewValue::Items(_)) => {
                    splices.push((whole.clone(), String::new()));
                    continue;
                }
                (Site::ElementContent(range), NewValue::Text(text)) => {
                    (range.clone(), escape_text(text))
                }
                (Site::ElementContent(range), NewValue::Items(items)) => (
                    range.clone(),
                    bag_content(items, indent_at(doc, range.start), rdf),
                ),
                (Site::EmptyElement { range, qname }, value) => {
                    let content = match value {
                        NewValue::Text(text) => escape_text(text),
                        NewValue::Items(items) => {
                            bag_content(items, indent_at(doc, range.start), rdf)
                        }
                    };
                    (range.clone(), format!("<{qname}>{content}</{qname}>"))
                }
            };
            splices.push((range, replacement));
            placed = true;
        }
        if !placed {
            missing.push((prop, value));
        }
    }

    if !missing.is_empty() {
        let point = scan.insertion.as_ref().ok_or(XmpError::NoDescription)?;
        let mut declarations = String::new();
        let mut attributes = String::new();
        let mut elements = String::new();
        let mut declared: Vec<(String, &str)> = Vec::new();
        let child_indent = format!("{} ", point.indent);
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
            let name = format!("{prefix}:{}", prop.local_name());
            match value {
                NewValue::Text(text) => attributes.push_str(&format!(
                    "{}{name}=\"{}\"",
                    point.separator,
                    escape_attribute(text)
                )),
                NewValue::Items(items) => elements.push_str(&format!(
                    "\n{child_indent}<{name}>{}</{name}>",
                    bag_content(items, &child_indent, point.prefix_for(RDF_NS))
                )),
            }
        }
        splices.push((point.at..point.at, declarations + &attributes));
        if !elements.is_empty() {
            splices.push(insert_children(point, elements));
        }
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

/// Where `elements` go to become the first children of the insertion point's description.
fn insert_children(point: &InsertionPoint, elements: String) -> (std::ops::Range<usize>, String) {
    match &point.children {
        Children::After(at) => (*at..*at, elements),
        Children::SelfClosing { close, qname } => (
            close.clone(),
            format!(">{elements}\n{}</{qname}>", point.indent),
        ),
    }
}

/// The content of a bag property on a line indented by `indent`, in the Adobe XMP SDK's
/// layout. Without an `rdf` prefix in scope the bag declares its own.
fn bag_content(items: &[String], indent: &str, rdf: Option<&str>) -> String {
    let (rdf, declaration) = match rdf {
        Some(prefix) => (prefix, String::new()),
        None => ("rdf", format!(" xmlns:rdf=\"{RDF_NS}\"")),
    };
    if items.is_empty() {
        return format!("\n{indent} <{rdf}:Bag{declaration}/>\n{indent}");
    }
    let mut out = format!("\n{indent} <{rdf}:Bag{declaration}>");
    for item in items {
        out.push_str(&format!(
            "\n{indent}  <{rdf}:li>{}</{rdf}:li>",
            escape_text(item)
        ));
    }
    out.push_str(&format!("\n{indent} </{rdf}:Bag>\n{indent}"));
    out
}

fn free_prefix(point: &InsertionPoint, preferred: &str) -> String {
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
