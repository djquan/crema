//! Sidecar reading and patching. The writer never re-serializes a document: it splices new
//! values into the original bytes, so properties written by other apps survive untouched.

mod descriptive;
mod edits;
mod scan;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crema_core::{Asset, EditParams, Flag, Keyword, KeywordPath, Rating, fold_name};
use serde::{Deserialize, Serialize};

pub use descriptive::{Descriptive, descriptive};
pub use edits::{EditsError, decode_edits, encode_edits};
use edits::{MergeError, decode_stored_edits, merge_edits};
pub use scan::CREMA_NS;
use scan::{Children, InsertionPoint, Item, Prop, RDF_NS, Site, Value, indent_at};

use crate::FileStamp;
use crate::embedded::embedded_xmp;
use crate::untrusted::{open_regular_with, read_regular};

/// The most bytes of XMP Crema reads from a sidecar or a photo. The largest real packets,
/// with masks painted in another editor, take a few megabytes.
pub(crate) const MOST_XMP_BYTES: u64 = 64 << 20;

#[derive(Debug, thiserror::Error)]
pub enum XmpError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: not UTF-8", .0.display())]
    NotUtf8(PathBuf),
    #[error("{}: is empty; another program may be writing it, else delete it", .0.display())]
    Empty(PathBuf),
    #[error("{}: not an image Crema reads", .0.display())]
    UnknownFormat(PathBuf),
    #[error("{}: sidecar ownership is ambiguous; keep one sidecar, named as its owner's full image name plus .xmp", .0.display())]
    AmbiguousOwner(PathBuf),
    #[error("{}: the sidecar belongs to a different source file", .0.display())]
    SourceMismatch(PathBuf),
    #[error("{}: another file has its name now", .0.display())]
    Replaced(PathBuf),
    #[error("{}: the sidecar was changed meanwhile", .0.display())]
    Outdated(PathBuf),
    #[error("malformed XMP: {0}")]
    Xml(String),
    #[error("XMP has no top-level rdf:Description to hold properties")]
    NoDescription,
    #[error("could not encode edits: {0}")]
    EncodeEdits(#[from] toml::ser::Error),
    #[error(transparent)]
    EditsLocked(EditsLock),
}

/// Why this version must leave a sidecar's edits as they are: writing over them would lose
/// an edit it cannot read, or one a newer Crema made.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum EditsLock {
    #[error("the sidecar's edits were written by a newer Crema (version {0}) and can only be read")]
    Newer(String),
    #[error("the sidecar's edits cannot be changed by this version of Crema: {0}")]
    Unreadable(EditsError),
}

/// What Crema reads from a sidecar. A missing property reads as its default.
#[derive(Clone, Debug, PartialEq)]
pub struct Sidecar {
    pub rating: Rating,
    pub flag: Flag,
    /// Paths from `lr:hierarchicalSubject` plus flat `dc:subject` keywords
    /// that do not already appear at a level of those paths.
    pub keywords: BTreeSet<KeywordPath>,
    /// `Err` when `crema:Edits` is present but unreadable; callers use default edits then.
    pub edits: Result<EditParams, EditsError>,
    /// `crema:Version` when a newer Crema wrote it.
    pub newer_version: Option<String>,
}

impl Sidecar {
    /// Why this version must leave the sidecar's edits as they are, if it must. A write of
    /// edits refuses with the same lock.
    pub fn edits_lock(&self) -> Option<EditsLock> {
        match (&self.newer_version, &self.edits) {
            (Some(version), _) => Some(EditsLock::Newer(version.clone())),
            (None, Err(e)) => Some(EditsLock::Unreadable(e.clone())),
            (None, Ok(_)) => None,
        }
    }

    /// What a write of `change` would leave here.
    pub fn with(mut self, change: &SidecarChange) -> Sidecar {
        self.rating = change.rating.unwrap_or(self.rating);
        self.flag = change.flag.unwrap_or(self.flag);
        self.keywords = change.keywords.apply(self.keywords);
        if let Some(edits) = &change.edits {
            self.edits = Ok(edits.clone());
        }
        self
    }
}

impl Default for Sidecar {
    fn default() -> Sidecar {
        Sidecar {
            rating: Rating::UNRATED,
            flag: Flag::None,
            keywords: BTreeSet::new(),
            edits: Ok(EditParams::default()),
            newer_version: None,
        }
    }
}

/// The properties to set. `None` leaves a property as it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SidecarChange {
    pub rating: Option<Rating>,
    pub flag: Option<Flag>,
    #[serde(skip_serializing_if = "KeywordChange::is_empty")]
    pub keywords: KeywordChange,
    pub edits: Option<EditParams>,
}

impl SidecarChange {
    /// What `sidecar` holds of the rating, flag and edits this sets.
    pub fn held_by(&self, sidecar: &Sidecar) -> SidecarChange {
        SidecarChange {
            rating: self.rating.map(|_| sidecar.rating),
            flag: self.flag.map(|_| sidecar.flag),
            edits: self
                .edits
                .as_ref()
                .and(sidecar.edits.as_ref().ok())
                .cloned(),
            keywords: KeywordChange::default(),
        }
    }

    /// This change followed by `later`, as one change: the later value of a property wins,
    /// and keyword additions and removals fold together.
    pub fn then(self, later: SidecarChange) -> SidecarChange {
        SidecarChange {
            rating: later.rating.or(self.rating),
            flag: later.flag.or(self.flag),
            keywords: self.keywords.then(later.keywords),
            edits: later.edits.or(self.edits),
        }
    }

    /// Takes out what `other` sets too, to whatever value.
    pub fn drop_what(&mut self, other: &SidecarChange) {
        if other.rating.is_some() {
            self.rating = None;
        }
        if other.flag.is_some() {
            self.flag = None;
        }
        if other.edits.is_some() {
            self.edits = None;
        }
        let theirs = &other.keywords;
        let kept = |k: &KeywordPath| !theirs.add.contains(k) && !theirs.remove.contains(k);
        self.keywords.add.retain(kept);
        self.keywords.remove.retain(kept);
    }
}

/// Keywords to add to and remove from the set stored, applied to what is on disk at write
/// time, so keywords another app added meanwhile are kept. Removing a keyword that is not
/// there and adding one that is are no-ops. Empty leaves the keywords as they are.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeywordChange {
    pub add: BTreeSet<KeywordPath>,
    pub remove: BTreeSet<KeywordPath>,
}

impl KeywordChange {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }

    fn then(self, later: KeywordChange) -> KeywordChange {
        let add = self
            .add
            .difference(&later.remove)
            .chain(&later.add)
            .cloned()
            .collect();
        let remove = self
            .remove
            .difference(&later.add)
            .chain(&later.remove)
            .cloned()
            .collect();
        KeywordChange { add, remove }
    }

    /// `keywords` with this change made to them.
    pub fn apply(&self, mut keywords: BTreeSet<KeywordPath>) -> BTreeSet<KeywordPath> {
        keywords.retain(|k| !self.remove.contains(k));
        keywords.extend(self.add.iter().cloned());
        keywords
    }
}

/// The format version this build writes into `crema:Version` with edits. A sidecar carrying
/// a higher one was written by a newer Crema whose edits this build may read but must not
/// rewrite.
const CREMA_VERSION: u32 = 3;

/// The last version whose edits say nothing of the lens. Their pictures were made without
/// the correction, so a write that does not rewrite the edits must not raise the version
/// past this, or the edits would read as having the lens on.
const BEFORE_LENS_VERSION: u32 = 2;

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
    Ok(Sidecar {
        rating: text(Prop::Rating).map_or(Rating::UNRATED, parse_rating),
        flag: text(Prop::Flag).map_or(Flag::None, parse_flag),
        keywords: keywords(&scan),
        edits: match value(Prop::Edits) {
            None => Ok(EditParams::default()),
            Some(Value::Text(text)) => decode_stored_edits(text, before_lens(&scan)),
            Some(Value::Markup | Value::Items(_)) => Err(EditsError::NotText),
        },
        newer_version: newer_version(&scan),
    })
}

/// Whether the sidecar's edits were written before the lens correction existed: it has no
/// `crema:Version`, or one that old.
fn before_lens(scan: &scan::Scan) -> bool {
    scan.found
        .iter()
        .filter(|found| found.prop == Prop::Version)
        .all(|found| match &found.value {
            Value::Text(text) => text
                .trim()
                .parse::<u32>()
                .is_ok_and(|n| n <= BEFORE_LENS_VERSION),
            Value::Markup | Value::Items(_) => false,
        })
}

/// `crema:Version` when it is not one this build or an older one wrote: a number above
/// [`CREMA_VERSION`], or anything that is not a number.
fn newer_version(scan: &scan::Scan) -> Option<String> {
    scan.found
        .iter()
        .filter(|found| found.prop == Prop::Version)
        .find_map(|found| match &found.value {
            Value::Text(text) => {
                let version = text.trim();
                match version.parse::<u32>() {
                    Ok(n) if n <= CREMA_VERSION => None,
                    _ => Some(version.to_string()),
                }
            }
            Value::Markup | Value::Items(_) => Some("non-text value".to_string()),
        })
}

/// The items of every bag found for `prop`, in document order.
fn bag_items(scan: &scan::Scan, prop: Prop) -> impl Iterator<Item = &Item> {
    scan.found
        .iter()
        .filter(move |f| f.prop == prop)
        .filter_map(|f| match &f.value {
            Value::Items(items) => Some(items.as_slice()),
            _ => None,
        })
        .flatten()
}

/// Every path of `lr:hierarchicalSubject`, plus each `dc:subject` entry that is not a level
/// of one of them. Lightroom lists every level of a path in `dc:subject` as well, so `Dog`
/// beside `Animals|Dog` is the same keyword, while a `dc:subject` entry another app added on
/// its own is a flat keyword. Entries that are not valid keywords are skipped.
fn keywords(scan: &scan::Scan) -> BTreeSet<KeywordPath> {
    let mut paths: BTreeSet<KeywordPath> = bag_items(scan, Prop::HierarchicalSubject)
        .filter_map(|item| KeywordPath::from_lightroom(item.text.as_deref()?).ok())
        .collect();
    let levels: HashSet<String> = paths
        .iter()
        .flat_map(|path| path.levels().iter().map(|k| k.as_str().to_string()))
        .collect();
    paths.extend(
        bag_items(scan, Prop::Subject)
            .filter_map(|item| Keyword::new(item.text.as_deref()?).ok())
            .filter(|keyword| !levels.contains(keyword.as_str()))
            .map(KeywordPath::flat),
    );
    paths
}

/// Items of the bags found for `prop` that Crema does not read as keywords, which a patch
/// carries through as they are: a name with a comma another app wrote, an item holding
/// markup, a structure. Blank items are dropped.
fn unread_items(scan: &scan::Scan, prop: Prop) -> Vec<String> {
    let reads = |text: &str| match prop {
        Prop::Subject => Keyword::new(text).is_ok(),
        _ => KeywordPath::from_lightroom(text).is_ok(),
    };
    bag_items(scan, prop)
        .filter(|item| match &item.text {
            Some(text) => !text.trim().is_empty() && !reads(text),
            None => true,
        })
        .map(|item| item.raw.clone())
        .collect()
}

/// What `dc:subject` and `lr:hierarchicalSubject` hold for `keywords`. `dc:subject` lists
/// every level once, as Lightroom does, so apps that read only flat keywords find
/// `Animals` and `Dog` in `Animals > Dog`. `lr:hierarchicalSubject` is written when a
/// keyword is hierarchical or the document already has one, and then lists every keyword.
pub(crate) fn keyword_bags(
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
    /// A bag's items: keyword texts to escape, then items carried through as markup.
    Items {
        texts: Vec<String>,
        raw: Vec<String>,
    },
}

/// Applies `change` to `doc`, replacing each targeted property wherever it already is
/// (attribute or element form) and inserting missing ones on the first top-level
/// `rdf:Description`: text as attributes, bags as child elements after any bag already
/// there, else first. A bag found in attribute form, which cannot hold one, moves to element
/// form. Nonblank items Crema cannot interpret as keywords keep their original markup.
/// The patch preserves unrelated bytes and uses the document's line endings and indentation.
pub fn patch(doc: &str, change: &SidecarChange) -> Result<String, XmpError> {
    patch_with_source(doc, change, None)
}

fn patch_with_source(
    doc: &str,
    change: &SidecarChange,
    source: Option<&str>,
) -> Result<String, XmpError> {
    let scan = scan::scan(doc)?;
    let layout = Layout::of(doc);
    let value = |prop: Prop| scan.found.iter().find(|f| f.prop == prop).map(|f| &f.value);
    let stored_version = match value(Prop::Version) {
        Some(Value::Text(text)) => Some(text.trim().to_string()),
        _ => None,
    };
    let version = stored_version
        .as_deref()
        .map(|text| text.parse::<u32>().map_err(|_| text.to_string()));
    let edits = change
        .edits
        .as_ref()
        .map(|ours| match newer_version(&scan) {
            Some(version) => Err(XmpError::EditsLocked(EditsLock::Newer(version))),
            None => match value(Prop::Edits) {
                None => Ok(encode_edits(ours)?),
                Some(Value::Text(stored)) => merge_edits(stored, ours).map_err(|e| match e {
                    MergeError::Unreadable(e) => XmpError::EditsLocked(EditsLock::Unreadable(e)),
                    MergeError::Encode(e) => XmpError::EncodeEdits(e),
                }),
                Some(Value::Markup | Value::Items(_)) => Err(XmpError::EditsLocked(
                    EditsLock::Unreadable(EditsError::NotText),
                )),
            },
        })
        .transpose()?;
    let touches_crema = (change.flag.is_some() || edits.is_some() || source.is_some())
        && newer_version(&scan).is_none();
    // Never below what is stored: a flag written by this build must not make a newer
    // Crema's sidecar look like this build's. And only edits written now are of this build's
    // version: a flag beside older edits leaves them the version they were made in.
    let written = if edits.is_some() {
        CREMA_VERSION
    } else {
        BEFORE_LENS_VERSION
    };
    let new_version = match &version {
        Some(Ok(n)) => n.max(&written).to_string(),
        Some(Err(text)) => text.clone(),
        None => written.to_string(),
    };
    let has_hierarchical = scan
        .found
        .iter()
        .any(|f| f.prop == Prop::HierarchicalSubject);
    let (subject, hierarchical) = if change.keywords.is_empty() {
        (None, None)
    } else {
        let (subject, hierarchical) =
            keyword_bags(&change.keywords.apply(keywords(&scan)), has_hierarchical);
        (Some(subject), hierarchical)
    };
    let new_value = |prop: Prop| -> Option<NewValue> {
        let bag = |texts: Option<Vec<String>>| {
            texts.map(|texts| NewValue::Items {
                texts,
                raw: unread_items(&scan, prop),
            })
        };
        match prop {
            Prop::Rating => change.rating.map(|r| NewValue::Text(r.stars().to_string())),
            Prop::Version => touches_crema.then(|| NewValue::Text(new_version.clone())),
            Prop::Flag => change
                .flag
                .map(|f| NewValue::Text(flag_value(f).to_string())),
            Prop::Edits => edits.clone().map(NewValue::Text),
            Prop::SourceFile => source.map(|source| NewValue::Text(source.to_string())),
            Prop::Subject => bag(subject.clone()),
            Prop::HierarchicalSubject => bag(hierarchical.clone()),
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
                (Site::Attribute { whole, .. }, NewValue::Items { .. }) => {
                    splices.push((whole.clone(), String::new()));
                    continue;
                }
                (Site::ElementContent(range), NewValue::Text(text)) => {
                    (range.clone(), escape_text(text))
                }
                (Site::ElementContent(range), NewValue::Items { texts, raw }) => (
                    range.clone(),
                    bag_content(texts, raw, indent_at(doc, range.start), rdf, &layout),
                ),
                (Site::EmptyElement { range, open, qname }, value) => {
                    let content = match value {
                        NewValue::Text(text) => escape_text(text),
                        NewValue::Items { texts, raw } => {
                            bag_content(texts, raw, indent_at(doc, range.start), rdf, &layout)
                        }
                    };
                    (range.clone(), format!("{open}{content}</{qname}>"))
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
        // New bags go after the last bag already in element form, so `lr:hierarchicalSubject`
        // follows `dc:subject` as Lightroom orders them, else first among the children.
        let after_bag = scan
            .found
            .iter()
            .filter(|f| f.prop.is_bag() && f.after.is_some())
            .max_by_key(|f| f.after)
            .map(|f| {
                let start = match &f.site {
                    Site::ElementContent(range) | Site::EmptyElement { range, .. } => range.start,
                    Site::Attribute { whole, .. } => whole.start,
                };
                (
                    f.after.expect("filtered"),
                    indent_at(doc, start).to_string(),
                )
            });
        let child_indent = match &after_bag {
            Some((_, indent)) => indent.clone(),
            None => format!("{}{}", point.indent, layout.unit),
        };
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
                NewValue::Items { texts, raw } => elements.push_str(&format!(
                    "{}{child_indent}<{name}>{}</{name}>",
                    layout.newline,
                    bag_content(texts, raw, &child_indent, point.prefix_for(RDF_NS), &layout)
                )),
            }
        }
        splices.push((point.at..point.at, declarations + &attributes));
        if !elements.is_empty() {
            splices.push(match after_bag {
                Some((at, _)) => (at..at, elements),
                None => insert_children(point, elements, &layout),
            });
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
fn insert_children(
    point: &InsertionPoint,
    elements: String,
    layout: &Layout,
) -> (std::ops::Range<usize>, String) {
    match &point.children {
        Children::After(at) => (*at..*at, elements),
        Children::SelfClosing { close, qname } => (
            close.clone(),
            format!(">{elements}{}{}</{qname}>", layout.newline, point.indent),
        ),
    }
}

/// How the document breaks lines and steps indentation, so inserted text matches it.
struct Layout {
    newline: &'static str,
    unit: &'static str,
}

impl Layout {
    fn of(doc: &str) -> Layout {
        let newline = if doc.contains("\r\n") { "\r\n" } else { "\n" };
        let unit = if doc.lines().any(|line| line.starts_with('\t')) {
            "\t"
        } else {
            " "
        };
        Layout { newline, unit }
    }
}

/// The content of a bag property on a line indented by `indent`, in the Adobe XMP SDK's
/// layout: keyword `texts` escaped, then `raw` items as they were. Without an `rdf` prefix
/// in scope the bag declares its own.
fn bag_content(
    texts: &[String],
    raw: &[String],
    indent: &str,
    rdf: Option<&str>,
    layout: &Layout,
) -> String {
    let (rdf, declaration) = match rdf {
        Some(prefix) => (prefix, String::new()),
        None => ("rdf", format!(" xmlns:rdf=\"{RDF_NS}\"")),
    };
    let (nl, unit) = (layout.newline, layout.unit);
    if texts.is_empty() && raw.is_empty() {
        return format!("{nl}{indent}{unit}<{rdf}:Bag{declaration}/>{nl}{indent}");
    }
    let mut out = format!("{nl}{indent}{unit}<{rdf}:Bag{declaration}>");
    for text in texts {
        out.push_str(&format!(
            "{nl}{indent}{unit}{unit}<{rdf}:li>{}</{rdf}:li>",
            escape_text(text)
        ));
    }
    for item in raw {
        out.push_str(&format!("{nl}{indent}{unit}{unit}{item}"));
    }
    out.push_str(&format!("{nl}{indent}{unit}</{rdf}:Bag>{nl}{indent}"));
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

/// What the asset's current document (see [`read`]) says describes the picture.
pub fn read_descriptive(asset: &Asset) -> Descriptive {
    current_document(asset, &mut None)
        .ok()
        .flatten()
        .map_or_else(Descriptive::default, |doc| descriptive(&doc))
}

/// Patches the asset's current document (see [`read`]) into its sidecar: a one-job
/// [`write_batch`]. Returns what the sidecar holds afterwards, which includes whatever
/// other apps wrote since the asset was last read.
pub fn write(asset: &Asset, change: &SidecarChange) -> Result<Sidecar, XmpError> {
    let job = Job::unbound(asset, change);
    write_batch(&[job]).pop().expect("one job")
}

/// Whether [`write()`] would take this change now, without making it. It goes as far as the
/// temporary file that a write renames into place, then removes it, so a read-only sidecar,
/// a folder that cannot be written, and a sidecar Crema must leave alone all say so here.
pub fn check_write(asset: &Asset, change: &SidecarChange) -> Result<(), XmpError> {
    let path = follow_links(&asset.sidecar_path());
    let dir = parent_dir(&path).to_path_buf();
    let _turn = lock_dir(&dir).map_err(|source| XmpError::Io { path: dir, source })?;
    let mut staged = Vec::new();
    let job = Job::unbound(asset, change);
    let refused = stage(0, &job, path, &mut staged);
    for s in staged {
        remove_temp(&s.tmp, &s.lock).map_err(|source| XmpError::Io {
            path: s.tmp.clone(),
            source,
        })?;
    }
    match refused {
        Some(Err(e)) => Err(e),
        _ => Ok(()),
    }
}

/// How long a writer waits for another process to finish with a directory before giving up.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// How long a writer waits for an empty sidecar to fill in before refusing to touch it.
const EMPTY_WAIT: Duration = Duration::from_secs(1);

/// Patches each job's change into its asset's sidecar, starting from a minimal document when
/// there is none; an old sidecar under another name, or else an embedded packet that can be
/// read, seeds the new one and stays as it was.
/// Results come back in job order, and one job's failure never fails another.
///
/// Each write is atomic and skipped when the document would not change. Writers take turns
/// on a sidecar's directory, so another process writing the same sidecar never loses this
/// change or has its own lost; a directory's jobs share one turn and one directory fsync. A
/// symlinked sidecar stays a link, and the file it points to is replaced.
///
/// A job waits up to ten seconds for a directory lock and one second for an empty
/// sidecar to fill in, since another app may be rewriting it in place. A timeout,
/// a read-only sidecar, or a mismatch with the expected photo or sidecar contents
/// leaves the sidecar unchanged.
pub fn write_batch(jobs: &[Job]) -> Vec<Result<Sidecar, XmpError>> {
    let mut results: Vec<Option<Result<Sidecar, XmpError>>> =
        (0..jobs.len()).map(|_| None).collect();
    let mut by_dir: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
    for (index, job) in jobs.iter().enumerate() {
        let dir = parent_dir(&follow_links(&job.asset.sidecar_path())).to_path_buf();
        by_dir.entry(dir).or_default().push(index);
    }
    for (dir, indices) in by_dir {
        let turn = match lock_dir(&dir) {
            Ok(turn) => turn,
            Err(e) => {
                for index in indices {
                    results[index] = Some(Err(XmpError::Io {
                        path: dir.clone(),
                        source: io::Error::new(e.kind(), e.to_string()),
                    }));
                }
                continue;
            }
        };
        sweep_stale_temps(&dir);
        let mut staged: Vec<Staged> = Vec::new();
        let mut destinations = HashSet::new();
        let mut bytes = 0;
        let mut written = false;
        for &index in &indices {
            let job = &jobs[index];
            let path = follow_links(&job.asset.sidecar_path());
            let old = job.asset.old_sidecar_path().map(|old| follow_links(&old));
            if STAGED_FILES.load(Ordering::Relaxed) >= 32
                || bytes >= 8 << 20
                || destinations.contains(&path)
                || old.is_some_and(|old| destinations.contains(&old))
            {
                written |= commit(&turn, &mut staged, jobs, &mut results);
                destinations.clear();
                bytes = 0;
            }
            // ENFILE and EMFILE are 23 and 24 on Linux and macOS.
            let result = stage(index, job, path.clone(), &mut staged);
            results[index] = if !staged.is_empty()
                && let Some(Err(XmpError::Io { source, .. })) = &result
                && matches!(source.raw_os_error(), Some(23 | 24))
            {
                written |= commit(&turn, &mut staged, jobs, &mut results);
                destinations.clear();
                bytes = 0;
                stage(index, job, path, &mut staged)
            } else {
                result
            };
            if results[index].is_none() {
                let saved = staged.last().expect("staged job");
                destinations.insert(saved.path.clone());
                bytes +=
                    saved.doc.len() + saved.original.as_ref().map_or(0, |(_, text)| text.len());
            }
        }
        written |= commit(&turn, &mut staged, jobs, &mut results);
        if written && let Err(error) = turn.sync_all() {
            for index in indices {
                if results[index].as_ref().is_some_and(Result::is_ok) {
                    results[index] = Some(Err(XmpError::Io {
                        path: jobs[index].asset.sidecar_path(),
                        source: io::Error::new(error.kind(), error.to_string()),
                    }));
                }
            }
        }
        drop(turn);
    }
    results
        .into_iter()
        .map(|r| r.expect("every job ran"))
        .collect()
}

/// One change for [`write_batch`].
#[derive(Clone, Copy)]
pub struct Job<'a> {
    pub asset: &'a Asset,
    pub change: &'a SidecarChange,
    /// The photo's file the change is for, if it is not for whichever one has the name.
    pub file: Option<FileStamp>,
    /// Whether the change may still go over what the sidecar holds, and since when it does.
    /// It is not asked if there is no sidecar.
    pub expects: Option<&'a Expects<'a>>,
}

/// See [`Job::expects`].
pub type Expects<'a> = dyn Fn(&Sidecar, Option<SystemTime>) -> bool + 'a;

impl<'a> Job<'a> {
    pub fn unbound(asset: &'a Asset, change: &'a SidecarChange) -> Job<'a> {
        Job {
            asset,
            change,
            file: None,
            expects: None,
        }
    }
}

// Folder writers share this limit so validation and other workers can still open files.
// A writer can finish staging its current job before it sees another writer hit the limit.
static STAGED_FILES: AtomicUsize = AtomicUsize::new(0);

/// A job's patched document in a temporary file beside its sidecar, waiting for [`commit`].
struct Staged {
    index: usize,
    photo: FileStamp,
    path: PathBuf,
    tmp: PathBuf,
    lock: fs::File,
    original: Option<(PathBuf, String)>,
    doc: String,
}

impl Drop for Staged {
    fn drop(&mut self) {
        STAGED_FILES.fetch_sub(1, Ordering::Relaxed);
    }
}

fn check_photo(asset: &Asset, file: Option<FileStamp>) -> Result<FileStamp, XmpError> {
    let photo = asset.primary().path();
    let now = FileStamp::opened(photo).map_err(|source| XmpError::Io {
        path: photo.to_path_buf(),
        source,
    })?;
    if file.is_some_and(|expected| now != expected) {
        return Err(XmpError::Replaced(photo.to_path_buf()));
    }
    Ok(now)
}

/// Patches one job's change into the document at `path`, its asset's sidecar, with the
/// directory's turn already taken. A changed document joins `staged` in a temporary file and
/// gets its result from [`commit`]; any other job's result comes back here.
fn stage(
    index: usize,
    &Job {
        asset,
        change,
        file,
        expects,
    }: &Job,
    path: PathBuf,
    staged: &mut Vec<Staged>,
) -> Option<Result<Sidecar, XmpError>> {
    let photo = match check_photo(asset, file) {
        Ok(stamp) => stamp,
        Err(error) => return Some(Err(error)),
    };
    let original = match sidecar_for_write(asset, EMPTY_WAIT) {
        Ok(original) => original,
        Err(e) => return Some(Err(e)),
    };
    let embedded = if original.is_none() {
        match embedded_seed(asset) {
            Ok(doc) => doc,
            Err(e) => return Some(Err(e)),
        }
    } else {
        None
    };
    let current = original
        .as_ref()
        .map(|(_, text)| text)
        .or(embedded.as_ref());
    if let (Some(expects), Some(doc)) = (expects, &current)
        && let Some(written) = written_at(&path).or_else(|| written_at(&asset.old_sidecar_path()?))
        && parse(doc).is_ok_and(|now| !expects(&now, Some(written)))
    {
        return Some(Err(XmpError::Outdated(path)));
    }
    let patched = match patch(current.map_or(MINIMAL_DOCUMENT, String::as_str), change) {
        Ok(patched) => patched,
        Err(e) => return Some(Err(e)),
    };
    if current == Some(&patched) {
        return Some(parse(&patched));
    }
    let source = source_file(asset);
    let patched = match patch_with_source(&patched, &SidecarChange::default(), Some(&source)) {
        Ok(patched) => patched,
        Err(e) => return Some(Err(e)),
    };
    if patched.len() as u64 > MOST_XMP_BYTES {
        return Some(Err(XmpError::Io {
            path,
            source: crate::untrusted::too_large(MOST_XMP_BYTES),
        }));
    }
    match write_temp(&path, patched.as_bytes(), 0o666) {
        Ok((tmp, lock)) => {
            STAGED_FILES.fetch_add(1, Ordering::Relaxed);
            staged.push(Staged {
                photo,
                original,
                lock,
                index,
                path,
                tmp,
                doc: patched,
            });
            None
        }
        Err(source) => Some(Err(XmpError::Io { path, source })),
    }
}

/// Renames the staged temporaries into place once the drive holds them, so a crash leaves
/// each sidecar old or new, and records each job's result. Returns whether any sidecar was
/// replaced, which leaves the directory needing an fsync.
///
/// One drive flush covers every temporary: each was written through to the drive as it was
/// made, and the flush empties the drive's cache. Flushing each one on its own costs about
/// 5 ms a file on Apple storage.
fn commit(
    dir: &fs::File,
    staged: &mut Vec<Staged>,
    jobs: &[Job],
    results: &mut [Option<Result<Sidecar, XmpError>>],
) -> bool {
    if staged.is_empty() {
        return false;
    }
    let flushed = dir.sync_all();
    let mut written = false;
    for s in staged.drain(..) {
        let job = &jobs[s.index];
        let error = |source| XmpError::Io {
            path: s.path.clone(),
            source,
        };
        let publish = || {
            if let Err(e) = &flushed {
                return Err(error(io::Error::new(e.kind(), e.to_string())));
            }
            let saved = parse(&s.doc)?;
            if !contents_match(&s.lock, s.doc.as_bytes()).map_err(error)? {
                return Err(XmpError::Outdated(s.path.clone()));
            }
            if follow_links(&job.asset.sidecar_path()) != s.path
                || sidecar_for_write(job.asset, Duration::ZERO)? != s.original
            {
                return Err(XmpError::Outdated(s.path.clone()));
            }
            check_photo(job.asset, Some(s.photo))?;
            verify_temp(&s.tmp, &s.lock).map_err(error)?;
            fs::rename(&s.tmp, &s.path).map_err(error)?;
            Ok(saved)
        };
        results[s.index] = Some(match publish() {
            Ok(saved) => {
                written = true;
                Ok(saved)
            }
            Err(error) => {
                let _ = remove_temp(&s.tmp, &s.lock);
                Err(error)
            }
        });
    }
    written
}

/// An exclusive advisory lock on `dir`, held until the handle drops. Waits up to
/// [`LOCK_WAIT`] for another process to let go. Filesystems without locks are refused.
fn lock_dir(dir: &Path) -> io::Result<fs::File> {
    let handle = fs::File::open(dir)?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match handle.try_lock() {
            Ok(()) => return Ok(handle),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(fs::TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "another program has held this folder's lock for {} seconds; try again once it is done",
                        LOCK_WAIT.as_secs()
                    ),
                ));
            }
            Err(fs::TryLockError::Error(e)) if locks_unsupported(&e) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this filesystem cannot lock the folder; sidecars cannot be written safely",
                ));
            }
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

/// Whether a lock error means the filesystem has no locks (NFS without lockd, some SMB
/// mounts) rather than a failure to report. ENOLCK is 77 on macOS and the BSDs, 37 on Linux.
fn locks_unsupported(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
    ) || e.raw_os_error() == Some(if cfg!(target_os = "linux") { 37 } else { 77 })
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
fn sidecar_for_write(asset: &Asset, wait: Duration) -> Result<Option<(PathBuf, String)>, XmpError> {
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

fn written_at(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

fn source_file(asset: &Asset) -> String {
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
    if assigned && follow_links(path) == path {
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
    let target = follow_links(path);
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
fn embedded_seed(asset: &Asset) -> Result<Option<String>, XmpError> {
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

/// Writes to a temporary file beside `path`, flushes it to the drive, renames it into place,
/// and flushes the directory, so a crash leaves either the old file or the new one. An
/// existing file keeps its permissions, a new one is private, and a read-only file returns an
/// error. A final symlink is replaced at `path`; its target is never replaced. Sidecar
/// writes resolve their intentional links before reaching this boundary.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_checked(path, bytes, || Ok(()))
}

/// Recheck a previously inspected output after staging, just before renaming it into place.
pub fn write_if_unchanged(
    path: &Path,
    bytes: &[u8],
    previous: Option<FileStamp>,
) -> io::Result<()> {
    write_checked(path, bytes, || {
        if FileStamp::for_replacement(path)? != previous {
            return Err(io::Error::other("the output changed while saving"));
        }
        Ok(())
    })
}

fn write_checked(
    path: &Path,
    bytes: &[u8],
    check: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let dir = parent_dir(path);
    sweep_stale_temps(dir);
    let (tmp, lock) = write_temp(path, bytes, 0o600)?;
    let renamed = flush_drive(dir)
        .and_then(|()| {
            if contents_match(&lock, bytes)? {
                verify_temp(&tmp, &lock)
            } else {
                Err(io::Error::other("the temporary contents changed"))
            }
        })
        .and_then(|()| check())
        .and_then(|()| fs::rename(&tmp, path));
    if renamed.is_err() {
        let _ = remove_temp(&tmp, &lock);
    }
    renamed?;
    flush_drive(dir)
}

/// Asks the drive to put everything written so far on stable storage: `F_FULLFSYNC` on Apple
/// systems, where a plain fsync leaves data in the drive's cache.
fn flush_drive(dir: &Path) -> io::Result<()> {
    fs::File::open(dir)?.sync_all()
}

/// The longest file name most filesystems take, in bytes.
const NAME_MAX: usize = 255;

/// The marker in a temporary file's name, `.NAME.crema-PID-N.tmp`, that lets a later writer
/// tell Crema's leftovers from other hidden files.
const TEMP_MARKER: &str = ".crema-";

/// Opening a file with this flag makes each write reach the drive before it returns, as
/// fsync(2) would, without the drive-cache flush that [`flush_drive`] does once for a batch.
/// std's `sync_all` is that flush on Apple systems, and calling fsync(2) itself needs unsafe.
/// Apple's open(2) does not document O_SYNC, but XNU passes it to the filesystem as IO_SYNC, and
/// on APFS a write with it costs a write plus fsync (48 against 31 microseconds for 4 KiB,
/// against 5.6 for a cached write), so it does what it says.
#[cfg(target_os = "linux")]
const O_SYNC: i32 = 0o4010000;
#[cfg(not(target_os = "linux"))]
const O_SYNC: i32 = 0x80;

/// Writes `bytes` to a new temporary file beside `path`, through to the drive, and returns
/// its path and lock. Refuses when `path` exists and is read-only.
fn write_temp(path: &Path, bytes: &[u8], mode: u32) -> io::Result<(PathBuf, fs::File)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = parent_dir(path);
    let existing = match open_regular_with(path, fs::File::options().write(true)) {
        Ok(file) => Some(file.metadata()?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (tmp, mut file) = loop {
        let suffix = format!(
            "{TEMP_MARKER}{}-{}.tmp",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let room = NAME_MAX - 1 - suffix.len();
        let mut keep = name.len().min(room);
        while !name.is_char_boundary(keep) {
            keep -= 1;
        }
        let tmp = dir.join(format!(".{}{suffix}", &name[..keep]));
        match fs::OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(O_SYNC)
            .open(&tmp)
        {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        file.try_lock().map_err(io::Error::from)?;
        if let Some(meta) = &existing {
            file.set_permissions(meta.permissions())?;
        }
        file.write_all(bytes)
    })();
    match result {
        Ok(()) => Ok((tmp, file)),
        Err(e) => {
            let _ = remove_temp(&tmp, &file);
            Err(e)
        }
    }
}

// Advisory locks do not stop another program writing through the same inode.
fn contents_match(file: &fs::File, bytes: &[u8]) -> io::Result<bool> {
    if file.metadata()?.len() != bytes.len() as u64 {
        return Ok(false);
    }
    const CHUNK: usize = 16 << 10;
    let mut buffer = [0; CHUNK];
    for (i, chunk) in bytes.chunks(buffer.len()).enumerate() {
        let part = &mut buffer[..chunk.len()];
        file.read_exact_at(part, (i * CHUNK) as u64)?;
        if part != chunk {
            return Ok(false);
        }
    }
    Ok(file.metadata()?.len() == bytes.len() as u64)
}

/// A file manager can replace even a locked temporary by renaming over it.
fn verify_temp(path: &Path, lock: &fs::File) -> io::Result<()> {
    let held = lock.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if held.nlink() != 1 {
        Err(io::Error::other(
            "the temporary file no longer has exactly one name",
        ))
    } else if held.dev() == named.dev() && held.ino() == named.ino() {
        Ok(())
    } else {
        Err(io::Error::other("another file replaced the temporary"))
    }
}

fn remove_temp(path: &Path, lock: &fs::File) -> io::Result<()> {
    verify_temp(path, lock)?;
    fs::remove_file(path)
}

/// How old a temporary file must be before a later writer takes it for a leftover of a
/// writer that was killed mid-write.
const STALE_TEMP: Duration = Duration::from_secs(60);

fn is_temp(name: &str) -> bool {
    let Some((base, id)) = name
        .strip_prefix('.')
        .and_then(|name| name.strip_suffix(".tmp"))
        .and_then(|name| name.rsplit_once(TEMP_MARKER))
    else {
        return false;
    };
    let Some((pid, counter)) = id.split_once('-') else {
        return false;
    };
    !base.is_empty()
        && pid
            .parse::<u32>()
            .is_ok_and(|n| n != 0 && n.to_string() == pid)
        && counter
            .parse::<u64>()
            .is_ok_and(|n| n.to_string() == counter)
}

/// Removes temporary files left in `dir` by a writer killed mid-write, once per directory
/// per process, so sync tools do not carry them around forever. Only Crema's own names are
/// touched (see [`TEMP_MARKER`]), and only once they are [`STALE_TEMP`] old.
fn sweep_stale_temps(dir: &Path) {
    static SWEPT: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    if !SWEPT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(dir.to_path_buf())
    {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_temp(name) {
            continue;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_file())
            && let Ok(file) = crate::open_regular(&entry.path())
            && file.try_lock().is_ok()
            && file
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age >= STALE_TEMP)
        {
            let _ = remove_temp(&entry.path(), &file);
        }
    }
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
