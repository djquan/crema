//! Translate the properties found in the XML into ratings, keywords and versioned edits.

use crema_core::{EditParams, Flag, Keyword, KeywordPath, Rating};
use std::collections::{BTreeSet, HashSet};

use super::{
    BEFORE_LENS_VERSION, CREMA_VERSION, EditsError, Sidecar, XmpError,
    edits::decode_stored_edits,
    scan::{self, Item, Prop, Value},
};

pub fn parse(doc: &str) -> Result<Sidecar, XmpError> {
    let scan = scan::scan(doc)?;
    if scan.insertion.is_none() {
        return Err(XmpError::NoDescription);
    }
    let value = |prop: Prop| scan.found.iter().find(|f| f.prop == prop).map(|f| &f.value);
    let text = |prop: Prop| match value(prop) {
        Some(Value::Text(text)) => Some(text.as_str()),
        _ => None,
    };
    Ok(Sidecar {
        rating: text(Prop::Rating).map_or(Rating::UNRATED, parse_rating),
        flag: text(Prop::Flag).map_or(Flag::None, parse_flag),
        keywords: keywords(&scan),
        edits: edits_text(&scan).and_then(|stored| match stored {
            None => Ok(EditParams::default()),
            Some(text) => decode_stored_edits(text, before_lens(&scan)),
        }),
        newer_version: newer_version(&scan),
    })
}

/// Reading the first and writing to every copy would discard the other edits.
pub(super) fn edits_text(scan: &scan::Scan) -> Result<Option<&str>, EditsError> {
    let mut edits = scan.found.iter().filter(|f| f.prop == Prop::Edits);
    let Some(first) = edits.next() else {
        return Ok(None);
    };
    if edits.next().is_some() {
        return Err(EditsError::Multiple);
    }
    match &first.value {
        Value::Text(text) => Ok(Some(text)),
        Value::Markup | Value::Items(_) => Err(EditsError::NotText),
    }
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
pub(super) fn newer_version(scan: &scan::Scan) -> Option<String> {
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
pub(super) fn keywords(scan: &scan::Scan) -> BTreeSet<KeywordPath> {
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

/// Items in this bag that Crema does not read as keywords, which a patch
/// carries through as they are: a name with a comma another app wrote, an item holding
/// markup, a structure. Blank items are dropped.
pub(super) fn unread_items(found: &scan::Found) -> Vec<String> {
    let Value::Items(items) = &found.value else {
        return Vec::new();
    };
    let reads = |text: &str| match found.prop {
        Prop::Subject => Keyword::new(text).is_ok(),
        _ => KeywordPath::from_lightroom(text).is_ok(),
    };
    items
        .iter()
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
