//! Sidecar reading and patching. The writer never re-serializes a document: it splices new
//! values into the original bytes, so properties written by other apps survive untouched.

mod atomic;
mod descriptive;
mod edits;
mod ownership;
mod parse;
mod patch;
mod scan;
mod write;

use crema_core::{EditParams, Flag, KeywordPath, Rating};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;

pub use atomic::{write_atomically, write_if_unchanged};
pub use descriptive::{Descriptive, descriptive};
pub use edits::{EditsError, decode_edits, encode_edits};
pub use ownership::{
    SidecarStamp, owned_sidecars, read, read_descriptive, read_tracked, read_with_description,
    sidecar_stamp,
};
pub(crate) use parse::keyword_bags;
pub use parse::parse;
pub use patch::patch;
pub use scan::CREMA_NS;
pub use write::{Expects, Job, check_write, write, write_batch};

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
    #[error("XMP exceeds the limit for {what} ({maximum})")]
    Limit { what: &'static str, maximum: usize },
    #[error("cannot replace {0} without losing extra XMP fields")]
    UnsupportedProperty(&'static str),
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

pub(crate) fn escape_text(value: &str) -> String {
    quick_xml::escape::partial_escape(value).into_owned()
}
