//! Locates Crema's properties in an XMP document without building a tree, recording the byte
//! ranges a patch must replace so everything else can be copied through untouched.
//!
//! ```text
//! <x:xmpmeta>
//!  <rdf:RDF>
//!   <rdf:Description xmp:Rating="2" ...>    top-level description: attribute form
//!    <xmp:Rating>2</xmp:Rating>             top-level description: element form
//!    <crs:Look><rdf:Description crs:..>     nested description: ignored
//! ```

use std::ops::Range;

use quick_xml::Reader;
use quick_xml::events::Event;

use super::XmpError;

pub(super) const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
pub(super) const XMP_NS: &str = "http://ns.adobe.com/xap/1.0/";
pub const CREMA_NS: &str = "https://crema.photo/ns/1.0/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Prop {
    Rating,
    Version,
    Flag,
    Edits,
}

impl Prop {
    /// Insertion order, which is also the order the plan's example shows.
    pub(super) const ALL: [Prop; 4] = [Prop::Rating, Prop::Version, Prop::Flag, Prop::Edits];

    pub(super) fn namespace(self) -> &'static str {
        match self {
            Prop::Rating => XMP_NS,
            Prop::Version | Prop::Flag | Prop::Edits => CREMA_NS,
        }
    }

    pub(super) fn local_name(self) -> &'static str {
        match self {
            Prop::Rating => "Rating",
            Prop::Version => "Version",
            Prop::Flag => "Flag",
            Prop::Edits => "Edits",
        }
    }

    pub(super) fn preferred_prefix(self) -> &'static str {
        match self.namespace() {
            XMP_NS => "xmp",
            _ => "crema",
        }
    }

    fn lookup(namespace: &str, local: &str) -> Option<Prop> {
        Prop::ALL
            .into_iter()
            .find(|p| p.namespace() == namespace && p.local_name() == local)
    }
}

/// Where a property's value sits and how to write a new one there.
#[derive(Debug)]
pub(super) enum Site {
    /// The bytes between an attribute's quotes.
    AttributeValue(Range<usize>),
    /// The bytes between `<p:Name>` and `</p:Name>`.
    ElementContent(Range<usize>),
    /// A whole `<p:Name/>`, to be replaced with an element that has content.
    EmptyElement { range: Range<usize>, qname: String },
}

#[derive(Debug)]
pub(super) struct Found {
    pub prop: Prop,
    /// The unescaped value, or `None` when the element holds markup rather than text.
    pub value: Option<String>,
    pub site: Site,
}

/// The first top-level `rdf:Description`, where missing properties are inserted.
#[derive(Debug)]
pub(super) struct InsertionPoint {
    /// Just past the last attribute (or the element name when there are none).
    pub at: usize,
    /// The whitespace that precedes the tag's last attribute, reused for inserted ones so they
    /// line up with Lightroom's one-attribute-per-line layout.
    pub separator: String,
    /// Prefix bindings in scope at the tag, innermost last.
    pub bindings: Vec<(String, String)>,
}

impl InsertionPoint {
    /// A prefix an attribute can use for `namespace`. The default namespace never applies to
    /// attributes, so an empty prefix does not count.
    pub(super) fn prefix_for(&self, namespace: &str) -> Option<&str> {
        self.bindings
            .iter()
            .rev()
            .find(|(prefix, uri)| {
                !prefix.is_empty()
                    && uri == namespace
                    && self.binding(prefix).is_some_and(|bound| bound == namespace)
            })
            .map(|(prefix, _)| prefix.as_str())
    }

    pub(super) fn binding(&self, prefix: &str) -> Option<&str> {
        self.bindings
            .iter()
            .rev()
            .find(|(p, _)| p == prefix)
            .map(|(_, uri)| uri.as_str())
    }
}

#[derive(Debug)]
pub(super) struct Scan {
    pub found: Vec<Found>,
    pub insertion: Option<InsertionPoint>,
}

enum Role {
    Other,
    Rdf,
    TopDescription,
    Property {
        prop: Prop,
        content_start: usize,
        has_markup: bool,
        /// Character data so far: text and references unescaped, CDATA as is. Comments and
        /// processing instructions add nothing.
        text: String,
    },
}

struct Frame {
    role: Role,
    declared: usize,
}

pub(super) fn scan(doc: &str) -> Result<Scan, XmpError> {
    // quick-xml skips a byte order mark and counts positions from after it, so the reader
    // gets the document without one and every position is shifted back by its length.
    let body = doc.strip_prefix('\u{FEFF}').unwrap_or(doc);
    let base = doc.len() - body.len();
    let mut reader = Reader::from_str(body);
    let mut stack: Vec<Frame> = Vec::new();
    let mut bindings: Vec<(String, String)> =
        vec![("xml".into(), "http://www.w3.org/XML/1998/namespace".into())];
    let mut scan = Scan {
        found: Vec::new(),
        insertion: None,
    };

    loop {
        let start = base + position(&reader);
        let event = reader
            .read_event()
            .map_err(|e| XmpError::Xml(e.to_string()))?;
        let end = base + position(&reader);
        match event {
            Event::Start(_) | Event::Empty(_) => {
                let is_empty = matches!(event, Event::Empty(_));
                let tag = lex_tag(doc, start..end)?;
                let declared = tag.declarations().count();
                bindings.extend(
                    tag.declarations()
                        .map(|(prefix, uri)| (prefix.to_string(), uri.to_string())),
                );
                let parent = stack.last_mut();
                if let Some(Frame {
                    role: Role::Property { has_markup, .. },
                    ..
                }) = parent
                {
                    *has_markup = true;
                }
                let parent_role = stack.last().map(|f| &f.role);
                let (namespace, local) = resolve_element(&bindings, tag.name)?;
                let role = match (parent_role, namespace, local) {
                    (_, Some(RDF_NS), "RDF") => Role::Rdf,
                    (Some(Role::Rdf), Some(RDF_NS), "Description") => {
                        record_description(&mut scan, &tag, &bindings, doc)?;
                        Role::TopDescription
                    }
                    (Some(Role::TopDescription), Some(ns), local) => {
                        match Prop::lookup(ns, local) {
                            Some(prop) if is_empty => {
                                scan.found.push(Found {
                                    prop,
                                    value: Some(String::new()),
                                    site: Site::EmptyElement {
                                        range: start..end,
                                        qname: tag.name.to_string(),
                                    },
                                });
                                Role::Other
                            }
                            Some(prop) => Role::Property {
                                prop,
                                content_start: end,
                                has_markup: false,
                                text: String::new(),
                            },
                            None => Role::Other,
                        }
                    }
                    _ => Role::Other,
                };
                if is_empty {
                    bindings.truncate(bindings.len() - declared);
                } else {
                    stack.push(Frame { role, declared });
                }
            }
            Event::End(_) => {
                let frame = stack
                    .pop()
                    .ok_or_else(|| XmpError::Xml("unbalanced end tag".into()))?;
                bindings.truncate(bindings.len() - frame.declared);
                if let Role::Property {
                    prop,
                    content_start,
                    has_markup,
                    text,
                } = frame.role
                {
                    scan.found.push(Found {
                        prop,
                        value: (!has_markup).then_some(text),
                        site: Site::ElementContent(content_start..start),
                    });
                }
            }
            Event::Text(_) | Event::GeneralRef(_) | Event::CData(_) => {
                if let Some(Frame {
                    role: Role::Property { text, .. },
                    ..
                }) = stack.last_mut()
                {
                    let raw = &doc[start..end];
                    match raw.strip_prefix("<![CDATA[") {
                        Some(cdata) => text.push_str(cdata.strip_suffix("]]>").unwrap_or(cdata)),
                        None => text.push_str(&unescape(raw)?),
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(XmpError::Xml("unclosed element".into()));
    }
    Ok(scan)
}

fn position(reader: &Reader<&[u8]>) -> usize {
    usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX)
}

fn record_description(
    scan: &mut Scan,
    tag: &Tag<'_>,
    bindings: &[(String, String)],
    doc: &str,
) -> Result<(), XmpError> {
    for attr in &tag.attrs {
        let Some((prefix, local)) = attr.name.split_once(':') else {
            continue;
        };
        if prefix == "xmlns" {
            continue;
        }
        let namespace = lookup(bindings, prefix)
            .ok_or_else(|| XmpError::Xml(format!("undeclared prefix {prefix:?}")))?;
        if let Some(prop) = Prop::lookup(namespace, local) {
            scan.found.push(Found {
                prop,
                value: Some(unescape(&doc[attr.value.clone()])?),
                site: Site::AttributeValue(attr.value.clone()),
            });
        }
    }
    if scan.insertion.is_none() {
        scan.insertion = Some(InsertionPoint {
            at: tag.attrs.last().map_or(tag.name_end, |a| a.value.end + 1),
            separator: tag
                .attrs
                .last()
                .map_or_else(|| " ".to_string(), |a| a.leading_space.to_string()),
            bindings: bindings.to_vec(),
        });
    }
    Ok(())
}

fn lookup<'b>(bindings: &'b [(String, String)], prefix: &str) -> Option<&'b str> {
    bindings
        .iter()
        .rev()
        .find(|(p, _)| p == prefix)
        .map(|(_, uri)| uri.as_str())
}

fn resolve_element<'n, 'b>(
    bindings: &'b [(String, String)],
    qname: &'n str,
) -> Result<(Option<&'b str>, &'n str), XmpError> {
    match qname.split_once(':') {
        Some((prefix, local)) => lookup(bindings, prefix)
            .map(|ns| (Some(ns), local))
            .ok_or_else(|| XmpError::Xml(format!("undeclared prefix {prefix:?}"))),
        None => Ok((lookup(bindings, ""), qname)),
    }
}

fn unescape(raw: &str) -> Result<String, XmpError> {
    quick_xml::escape::unescape(raw)
        .map(|s| s.into_owned())
        .map_err(|e| XmpError::Xml(e.to_string()))
}

struct Attr<'a> {
    name: &'a str,
    leading_space: &'a str,
    /// Absolute byte range of the value, between the quotes.
    value: Range<usize>,
    raw_value: &'a str,
}

struct Tag<'a> {
    name: &'a str,
    name_end: usize,
    attrs: Vec<Attr<'a>>,
}

impl<'a> Tag<'a> {
    fn declarations(&self) -> impl Iterator<Item = (&'a str, &'a str)> + '_ {
        self.attrs.iter().filter_map(|a| {
            if a.name == "xmlns" {
                Some(("", a.raw_value))
            } else {
                a.name.strip_prefix("xmlns:").map(|p| (p, a.raw_value))
            }
        })
    }
}

/// Splits a start or empty tag (`<name a="1" b='2'>`) into its name and attributes, keeping
/// absolute byte offsets. quick-xml has already checked the document is well formed enough to
/// tokenize; this only needs to find the boundaries.
fn lex_tag(doc: &str, range: Range<usize>) -> Result<Tag<'_>, XmpError> {
    let malformed = || XmpError::Xml(format!("malformed tag at byte {}", range.start));
    let bytes = doc.as_bytes();
    let end = range.end;
    let is_name_end = |b: u8| b.is_ascii_whitespace() || b == b'/' || b == b'>' || b == b'=';
    let mut i = range.start + 1;
    let name_start = i;
    while i < end && !is_name_end(bytes[i]) {
        i += 1;
    }
    let name_end = i;
    let mut attrs = Vec::new();
    loop {
        let space_start = i;
        while i < end && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= end || bytes[i] == b'/' || bytes[i] == b'>' {
            break;
        }
        let attr_name_start = i;
        while i < end && !is_name_end(bytes[i]) {
            i += 1;
        }
        let attr_name_end = i;
        while i < end && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= end || bytes[i] != b'=' {
            return Err(malformed());
        }
        i += 1;
        while i < end && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let quote = *bytes.get(i).ok_or_else(malformed)?;
        if quote != b'"' && quote != b'\'' {
            return Err(malformed());
        }
        let value_start = i + 1;
        let value_end = value_start
            + doc[value_start..end]
                .bytes()
                .position(|b| b == quote)
                .ok_or_else(malformed)?;
        attrs.push(Attr {
            name: &doc[attr_name_start..attr_name_end],
            leading_space: &doc[space_start..attr_name_start],
            value: value_start..value_end,
            raw_value: &doc[value_start..value_end],
        });
        i = value_end + 1;
    }
    Ok(Tag {
        name: &doc[name_start..name_end],
        name_end,
        attrs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_attributes_with_offsets_and_both_quote_styles() {
        let doc = "<a:b  x=\"1\"\n   y = 'two' z=\"\"/>";
        let tag = lex_tag(doc, 0..doc.len()).unwrap();
        assert_eq!(tag.name, "a:b");
        let attrs: Vec<(&str, &str, &str)> = tag
            .attrs
            .iter()
            .map(|a| (a.name, a.leading_space, &doc[a.value.clone()]))
            .collect();
        assert_eq!(
            attrs,
            vec![("x", "  ", "1"), ("y", "\n   ", "two"), ("z", " ", "")]
        );
    }

    #[test]
    fn lexes_a_tag_with_no_attributes() {
        let doc = "<rdf:Description>";
        let tag = lex_tag(doc, 0..doc.len()).unwrap();
        assert_eq!(tag.name, "rdf:Description");
        assert_eq!(tag.name_end, doc.len() - 1);
        assert!(tag.attrs.is_empty());
    }

    #[test]
    fn values_may_contain_the_other_quote_and_angle_brackets_escaped() {
        let doc = r#"<a x="it's &lt;b&gt;">"#;
        let tag = lex_tag(doc, 0..doc.len()).unwrap();
        assert_eq!(tag.attrs[0].raw_value, "it's &lt;b&gt;");
    }

    #[test]
    fn rejects_attribute_without_value() {
        let doc = "<a x>";
        assert!(lex_tag(doc, 0..doc.len()).is_err());
    }
}
