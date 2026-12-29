//! Splice changes into the original XML, preserving unrelated fields and layout.

use crema_core::Flag;

use super::{
    BEFORE_LENS_VERSION, CREMA_VERSION, EditsLock, SidecarChange, XmpError,
    edits::{MergeError, merge_edits},
    encode_edits, escape_text, keyword_bags,
    parse::{edits_text, keywords, newer_version, unread_items},
    scan::{self, Children, InsertionPoint, Prop, RDF_NS, Site, Value, indent_at},
};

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

pub(super) fn patch_with_source(
    doc: &str,
    change: &SidecarChange,
    source: Option<&str>,
) -> Result<String, XmpError> {
    let scan = scan::scan(doc)?;
    if scan.unsupported_keywords && !change.keywords.is_empty() {
        return Err(XmpError::UnsupportedProperty("keywords"));
    }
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
            None => match edits_text(&scan) {
                Ok(None) => Ok(encode_edits(ours)?),
                Ok(Some(stored)) => merge_edits(stored, ours).map_err(|e| match e {
                    MergeError::Unreadable(e) => XmpError::EditsLocked(EditsLock::Unreadable(e)),
                    MergeError::Encode(e) => XmpError::EncodeEdits(e),
                }),
                Err(e) => Err(XmpError::EditsLocked(EditsLock::Unreadable(e))),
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
                raw: scan
                    .found
                    .iter()
                    .filter(|f| f.prop == prop && matches!(f.site, Site::Attribute { .. }))
                    .flat_map(unread_items)
                    .collect(),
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
        let Some(mut value) = new_value(prop) else {
            continue;
        };
        let mut placed = false;
        for found in scan.found.iter().filter(|f| f.prop == prop) {
            if matches!(found.value, Value::Markup) {
                return Err(XmpError::UnsupportedProperty(prop.local_name()));
            }
            if let NewValue::Items { raw, .. } = &mut value
                && !matches!(found.site, Site::Attribute { .. })
            {
                raw.extend(unread_items(found));
            }
            let rdf = found.rdf_prefix.as_deref();
            let (range, replacement) = match (&found.site, &value) {
                (Site::Attribute { value: range, .. }, NewValue::Text(text)) => {
                    (range.clone(), escape_attribute(text))
                }
                (Site::Attribute { whole, .. }, NewValue::Items { .. }) => {
                    splices.push((whole.clone(), String::new()));
                    continue;
                }
                (Site::ElementContent { range, .. }, NewValue::Text(text)) => {
                    (range.clone(), escape_text(text))
                }
                (Site::ElementContent { range, list }, NewValue::Items { texts, raw }) => (
                    range.clone(),
                    bag_content(
                        texts,
                        raw,
                        indent_at(doc, range.start),
                        rdf,
                        list.clone().map(|r| &doc[r]),
                        &layout,
                    ),
                ),
                (Site::EmptyElement { range, open, qname }, value) => {
                    let content = match value {
                        NewValue::Text(text) => escape_text(text),
                        NewValue::Items { texts, raw } => {
                            bag_content(texts, raw, indent_at(doc, range.start), rdf, None, &layout)
                        }
                    };
                    (range.clone(), format!("{open}{content}</{qname}>"))
                }
            };
            splices.push((range, replacement));
            // The first element gets the merged keywords. Unrecognized
            // entries stay once each, under their original namespaces.
            if let NewValue::Items { texts, raw } = &mut value {
                texts.clear();
                raw.clear();
            }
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
            .filter(|f| f.prop.is_bag() && f.after.is_some_and(|end| end <= point.end))
            .max_by_key(|f| f.after)
            .map(|f| {
                let start = match &f.site {
                    Site::ElementContent { range, .. } | Site::EmptyElement { range, .. } => {
                        range.start
                    }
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
                    bag_content(
                        texts,
                        raw,
                        &child_indent,
                        point.prefix_for(RDF_NS),
                        None,
                        &layout
                    )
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
    existing: Option<&str>,
    layout: &Layout,
) -> String {
    // An opaque entry may use a prefix declared only on the original list.
    let generated;
    let open = match existing {
        Some(tag) => tag,
        None => {
            generated = match rdf {
                Some(prefix) => format!("{prefix}:Bag"),
                None => format!(r#"rdf:Bag xmlns:rdf="{RDF_NS}""#),
            };
            &generated
        }
    };
    let name = open.split_ascii_whitespace().next().unwrap_or(open);
    let item = name
        .split_once(':')
        .map_or_else(|| "li".into(), |(prefix, _)| format!("{prefix}:li"));
    let (nl, unit) = (layout.newline, layout.unit);
    if texts.is_empty() && raw.is_empty() {
        return format!("{nl}{indent}{unit}<{open}/>{nl}{indent}");
    }
    let mut out = format!("{nl}{indent}{unit}<{open}>");
    for text in texts {
        out.push_str(&format!(
            "{nl}{indent}{unit}{unit}<{item}>{}</{item}>",
            escape_text(text)
        ));
    }
    for item in raw {
        out.push_str(&format!("{nl}{indent}{unit}{unit}{item}"));
    }
    out.push_str(&format!("{nl}{indent}{unit}</{name}>{nl}{indent}"));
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
