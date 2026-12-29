//! Locates Crema's properties in an XMP document without building a tree, recording the byte
//! ranges a patch must replace so everything else can be copied through untouched.
//!
//! ```text
//! <x:xmpmeta>
//!  <rdf:RDF>
//!   <rdf:Description xmp:Rating="2" ...>    top-level description: attribute form
//!    <xmp:Rating>2</xmp:Rating>             top-level description: element form
//!    <dc:subject>                           a bag: its rdf:li texts are the value
//!     <rdf:Bag><rdf:li>Dog</rdf:li></rdf:Bag>
//!    </dc:subject>
//!    <crs:Look><rdf:Description crs:..>     nested description: ignored
//! ```

use std::ops::Range;

use quick_xml::Reader;
use quick_xml::events::Event;

use super::XmpError;

// Small tags can allocate many more bytes of parser state than their XML.
pub(super) const MAX_DEPTH: usize = 256;
const MAX_NAME_BYTES: usize = 256;
const MAX_ATTRIBUTES: usize = 4096;
const MAX_NAMESPACES: usize = 512;
const MAX_PROPERTIES: usize = 4096;
const MAX_KEYWORD_ITEMS: usize = 131_072;
const MAX_KEYWORD_LEVELS: usize = 262_144;
pub(super) const MAX_LIST_ITEMS: usize = 524_288;

fn limit(what: &'static str, actual: usize, maximum: usize) -> Result<(), XmpError> {
    if actual > maximum {
        return Err(XmpError::Limit { what, maximum });
    }
    Ok(())
}

pub(super) const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
pub(super) const XMP_NS: &str = "http://ns.adobe.com/xap/1.0/";
pub(super) const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
pub(super) const LR_NS: &str = "http://ns.adobe.com/lightroom/1.0/";
pub const CREMA_NS: &str = "https://crema.photo/ns/1.0/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Prop {
    Rating,
    Version,
    Flag,
    Edits,
    SourceFile,
    /// `dc:subject`, a bag of flat keywords.
    Subject,
    /// `lr:hierarchicalSubject`, a bag of `Parent|Child` keyword paths.
    HierarchicalSubject,
}

impl Prop {
    /// Insertion order: attributes first, bags last, and `dc:subject` before the hierarchy
    /// that elaborates it.
    pub(super) const ALL: [Prop; 7] = [
        Prop::Rating,
        Prop::Version,
        Prop::Flag,
        Prop::Edits,
        Prop::SourceFile,
        Prop::Subject,
        Prop::HierarchicalSubject,
    ];

    pub(super) fn namespace(self) -> &'static str {
        match self {
            Prop::Rating => XMP_NS,
            Prop::Version | Prop::Flag | Prop::Edits | Prop::SourceFile => CREMA_NS,
            Prop::Subject => DC_NS,
            Prop::HierarchicalSubject => LR_NS,
        }
    }

    pub(super) fn local_name(self) -> &'static str {
        match self {
            Prop::Rating => "Rating",
            Prop::Version => "Version",
            Prop::Flag => "Flag",
            Prop::Edits => "Edits",
            Prop::SourceFile => "SourceFile",
            Prop::Subject => "subject",
            Prop::HierarchicalSubject => "hierarchicalSubject",
        }
    }

    pub(super) fn preferred_prefix(self) -> &'static str {
        match self.namespace() {
            XMP_NS => "xmp",
            DC_NS => "dc",
            LR_NS => "lr",
            _ => "crema",
        }
    }

    /// Whether the value is an `rdf:Bag` of texts, which only element form can hold.
    pub(super) fn is_bag(self) -> bool {
        matches!(self, Prop::Subject | Prop::HierarchicalSubject)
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
    /// The bytes between an attribute's quotes, and the whole attribute with the space
    /// before it, which a bag replaces with an element.
    Attribute {
        value: Range<usize>,
        whole: Range<usize>,
    },
    /// The bytes between `<p:Name>` and `</p:Name>`.
    ElementContent {
        range: Range<usize>,
        /// The list's qualified name and attributes, including local namespaces.
        list: Option<Range<usize>>,
    },
    /// A whole `<p:Name/>`, to be replaced with `open`, content, and `</qname>`.
    EmptyElement {
        range: Range<usize>,
        open: String,
        qname: String,
    },
}

#[derive(Debug, PartialEq)]
pub(super) enum Value {
    /// Unescaped character data.
    Text(String),
    /// Markup where text was expected.
    Markup,
    /// A bag's items, in document order.
    Items(Vec<Item>),
}

/// One `rdf:li` of a bag.
#[derive(Debug, PartialEq)]
pub(super) struct Item {
    /// Its unescaped character data, or `None` when it holds markup.
    pub text: Option<String>,
    /// The item as the document spells it, `<rdf:li ...>...</rdf:li>`, so a patch can
    /// carry through an item it does not understand without touching a byte of it.
    pub raw: String,
}

#[derive(Debug)]
pub(super) struct Found {
    pub prop: Prop,
    pub value: Value,
    pub site: Site,
    /// A prefix bound to the RDF namespace where the property sits.
    pub rdf_prefix: Option<String>,
    /// Just past the element, for a property in element form, where a sibling can be
    /// inserted after it.
    pub after: Option<usize>,
}

/// The first top-level `rdf:Description`, where missing properties are inserted:
/// attributes and namespace declarations at the end of its tag, elements as its first
/// children.
#[derive(Debug)]
pub(super) struct InsertionPoint {
    /// Just past the last attribute (or the element name when there are none).
    pub at: usize,
    /// The whitespace that precedes the tag's last attribute, reused for inserted ones so they
    /// line up with Lightroom's one-attribute-per-line layout.
    pub separator: String,
    /// Prefix bindings in scope at the tag, innermost last.
    pub bindings: Vec<(String, String)>,
    pub children: Children,
    /// New elements must stay where these namespace bindings apply.
    pub end: usize,
    subject: String,
    /// The whitespace that starts the tag's line.
    pub indent: String,
}

#[derive(Debug)]
pub(super) enum Children {
    /// Just past the start tag's `>`.
    After(usize),
    /// The tag closes itself: its `/>`, which must become `>` children `</qname>`.
    SelfClosing { close: Range<usize>, qname: String },
}

impl InsertionPoint {
    /// A prefix an attribute or a child element can use for `namespace`.
    pub(super) fn prefix_for(&self, namespace: &str) -> Option<&str> {
        prefix_for(&self.bindings, namespace)
    }

    pub(super) fn binding(&self, prefix: &str) -> Option<&str> {
        lookup(&self.bindings, prefix)
    }
}

/// A prefix bound to `namespace` and not shadowed. The default namespace never applies to
/// attributes, so an empty prefix does not count.
fn prefix_for<'b>(bindings: &'b [(String, String)], namespace: &str) -> Option<&'b str> {
    bindings
        .iter()
        .rev()
        .find(|(prefix, uri)| {
            !prefix.is_empty()
                && uri == namespace
                && lookup(bindings, prefix).is_some_and(|bound| bound == namespace)
        })
        .map(|(prefix, _)| prefix.as_str())
}

const MAX_LAYOUT_BYTES: usize = 128;

/// The whitespace at the start of a line, when short enough to reuse.
pub(super) fn indent_at(doc: &str, at: usize) -> &str {
    let line_start = doc[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = &doc[line_start..at];
    // A long whitespace run belongs to the original line. Repeating it
    // for every keyword can turn a small sidecar into hundreds of MiB.
    let width = line.len() - line.trim_start().len();
    if width <= MAX_LAYOUT_BYTES {
        &line[..width]
    } else {
        ""
    }
}

#[derive(Debug)]
pub(super) struct Scan {
    pub found: Vec<Found>,
    pub insertion: Option<InsertionPoint>,
    pub unsupported_keywords: bool,
}

enum Role {
    Envelope,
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
    BagProperty {
        prop: Prop,
        content_start: usize,
        items: Vec<Item>,
        list: Option<Range<usize>>,
    },
    /// An `rdf:Bag`, `rdf:Seq`, or `rdf:Alt` holding a bag property's items.
    Container,
    Item {
        start: usize,
        has_markup: bool,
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
        unsupported_keywords: false,
    };
    let mut seen_root = false;
    let mut seen_packet = false;
    let mut list_items = 0;
    let mut keyword_items = 0;

    loop {
        let start = base + position(&reader);
        let event = reader
            .read_event()
            .map_err(|e| XmpError::Xml(e.to_string()))?;
        let end = base + position(&reader);
        match event {
            Event::Start(_) | Event::Empty(_) => {
                if stack.is_empty() {
                    if seen_root {
                        return Err(XmpError::Xml("more than one document root".into()));
                    }
                    seen_root = true;
                }
                limit("element nesting", stack.len() + 1, MAX_DEPTH)?;
                let is_empty = matches!(event, Event::Empty(_));
                let tag = lex_tag(doc, start..end)?;
                let declared = tag.declarations().count();
                // Exclude the built-in xml prefix.
                limit(
                    "active namespaces",
                    bindings.len() - 1 + declared,
                    MAX_NAMESPACES,
                )?;
                bindings.extend(
                    tag.declarations()
                        .map(|(prefix, uri)| (prefix.to_string(), uri.to_string())),
                );
                if let Some(Frame {
                    role: Role::Property { has_markup, .. } | Role::Item { has_markup, .. },
                    ..
                }) = stack.last_mut()
                {
                    *has_markup = true;
                }
                let parent_role = stack.last_mut().map(|f| &mut f.role);
                let (namespace, local) = resolve_element(&bindings, tag.name)?;
                if namespace == Some(RDF_NS) && local == "li" {
                    list_items += 1;
                    limit("list items", list_items, MAX_LIST_ITEMS)?;
                }
                let role = match (parent_role, namespace, local) {
                    // An editing history may contain an entire second packet.
                    (None | Some(Role::Envelope), Some(RDF_NS), "RDF") => {
                        if seen_packet {
                            return Err(XmpError::Xml("more than one top-level RDF packet".into()));
                        }
                        seen_packet = true;
                        Role::Rdf
                    }
                    (None, _, _) => Role::Envelope,
                    (Some(Role::Rdf), Some(RDF_NS), "Description") => {
                        record_description(&mut scan, &tag, &bindings, doc, start..end, is_empty)?;
                        Role::TopDescription
                    }
                    (Some(Role::TopDescription), Some(ns), local) => {
                        match Prop::lookup(ns, local) {
                            Some(prop) if is_empty => {
                                scan.found.push(Found {
                                    prop,
                                    value: if prop.is_bag() {
                                        Value::Items(Vec::new())
                                    } else {
                                        Value::Text(String::new())
                                    },
                                    site: Site::EmptyElement {
                                        range: start..end,
                                        open: opened(doc, start..end, &tag, &bindings),
                                        qname: tag.name.to_string(),
                                    },
                                    rdf_prefix: prefix_for(&bindings, RDF_NS).map(str::to_string),
                                    after: Some(end),
                                });
                                Role::Other
                            }
                            Some(prop) if prop.is_bag() => Role::BagProperty {
                                prop,
                                content_start: end,
                                items: Vec::new(),
                                list: None,
                            },
                            Some(prop) => Role::Property {
                                prop,
                                content_start: end,
                                has_markup: false,
                                text: String::new(),
                            },
                            None => Role::Other,
                        }
                    }
                    (Some(Role::BagProperty { list, .. }), Some(RDF_NS), "Bag" | "Seq" | "Alt") => {
                        if list.is_some() {
                            return Err(XmpError::Xml(
                                "multiple lists in one keyword property".into(),
                            ));
                        }
                        *list = Some(start + 1..end - if is_empty { 2 } else { 1 });
                        Role::Container
                    }
                    (Some(Role::Container), Some(RDF_NS), "li") => {
                        // Rebuilding a list from text would erase qualifiers on individual items.
                        scan.unsupported_keywords |= tag.attrs.len() != declared;
                        keyword_items += 1;
                        limit("keyword list items", keyword_items, MAX_KEYWORD_ITEMS)?;
                        Role::Item {
                            start,
                            has_markup: false,
                            text: String::new(),
                        }
                    }
                    (Some(Role::Container | Role::BagProperty { .. }), _, _) => {
                        scan.unsupported_keywords = true;
                        Role::Other
                    }
                    _ => Role::Other,
                };
                if is_empty {
                    if let Role::Item { .. } = role {
                        push_item(
                            &mut stack,
                            Item {
                                text: Some(String::new()),
                                raw: doc[start..end].to_string(),
                            },
                        );
                    }
                    bindings.truncate(bindings.len() - declared);
                } else {
                    stack.push(Frame { role, declared });
                }
            }
            Event::End(_) => {
                let frame = stack
                    .pop()
                    .ok_or_else(|| XmpError::Xml("unbalanced end tag".into()))?;
                match frame.role {
                    Role::TopDescription => {
                        if let Some(point) = &mut scan.insertion {
                            point.end = point.end.min(end);
                        }
                    }
                    Role::Property {
                        prop,
                        content_start,
                        has_markup,
                        text,
                    } => scan.found.push(Found {
                        prop,
                        value: if has_markup {
                            Value::Markup
                        } else {
                            Value::Text(text)
                        },
                        site: Site::ElementContent {
                            range: content_start..start,
                            list: None,
                        },
                        rdf_prefix: prefix_for(&bindings, RDF_NS).map(str::to_string),
                        after: Some(end),
                    }),
                    Role::BagProperty {
                        prop,
                        content_start,
                        items,
                        list,
                    } => scan.found.push(Found {
                        prop,
                        value: Value::Items(items),
                        site: Site::ElementContent {
                            range: content_start..start,
                            list,
                        },
                        rdf_prefix: prefix_for(&bindings, RDF_NS).map(str::to_string),
                        after: Some(end),
                    }),
                    Role::Item {
                        start: item_start,
                        has_markup,
                        text,
                    } => push_item(
                        &mut stack,
                        Item {
                            text: (!has_markup).then_some(text),
                            raw: doc[item_start..end].to_string(),
                        },
                    ),
                    _ => {}
                }
                bindings.truncate(bindings.len() - frame.declared);
            }
            Event::Text(_) | Event::GeneralRef(_) | Event::CData(_) => {
                if matches!(
                    stack.last().map(|f| &f.role),
                    Some(Role::Container | Role::BagProperty { .. })
                ) && !doc[start..end].trim().is_empty()
                {
                    scan.unsupported_keywords = true;
                }
                if let Some(Frame {
                    role: Role::Property { text, .. } | Role::Item { text, .. },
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
        limit("recognized properties", scan.found.len(), MAX_PROPERTIES)?;
    }
    if !stack.is_empty() {
        return Err(XmpError::Xml("unclosed element".into()));
    }
    // A single hierarchical item can expand into many allocated keyword levels.
    let mut levels = 0;
    for found in &scan.found {
        if let Value::Items(items) = &found.value {
            for text in items.iter().filter_map(|item| item.text.as_deref()) {
                levels += 1;
                if found.prop == Prop::HierarchicalSubject {
                    levels += text.bytes().filter(|&byte| byte == b'|').count();
                }
                limit("keyword levels", levels, MAX_KEYWORD_LEVELS)?;
            }
        }
    }
    Ok(scan)
}

/// The empty element `tag` as a start tag. RDF's own attributes, such as `rdf:resource`,
/// stand for a value, so they give way to the content; the rest are not Crema's to drop.
fn opened(doc: &str, range: Range<usize>, tag: &Tag<'_>, bindings: &[(String, String)]) -> String {
    let mut open = String::new();
    let mut at = range.start;
    for attr in &tag.attrs {
        let prefix = attr.name.split_once(':').map(|(prefix, _)| prefix);
        if prefix.and_then(|prefix| lookup(bindings, prefix)) == Some(RDF_NS) {
            open.push_str(&doc[at..attr.whole.start]);
            at = attr.whole.end;
        }
    }
    open.push_str(doc[at..range.end].trim_end_matches("/>").trim_end());
    open.push('>');
    open
}

fn push_item(stack: &mut [Frame], item: Item) {
    if let Some(items) = stack.iter_mut().rev().find_map(|f| match &mut f.role {
        Role::BagProperty { items, .. } => Some(items),
        _ => None,
    }) {
        items.push(item);
    }
}

fn position(reader: &Reader<&[u8]>) -> usize {
    usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX)
}

fn record_description(
    scan: &mut Scan,
    tag: &Tag<'_>,
    bindings: &[(String, String)],
    doc: &str,
    range: Range<usize>,
    is_empty: bool,
) -> Result<(), XmpError> {
    let mut subject = None;
    for attr in &tag.attrs {
        let Some((prefix, local)) = attr.name.split_once(':') else {
            continue;
        };
        if prefix == "xmlns" {
            continue;
        }
        let namespace = lookup(bindings, prefix)
            .ok_or_else(|| XmpError::Xml(format!("undeclared prefix {prefix:?}")))?;
        if namespace == RDF_NS && local == "about" {
            if subject.is_some() {
                return Err(XmpError::Xml("repeated rdf:about".into()));
            }
            subject = Some(unescape(&doc[attr.value.clone()])?);
        }
        if let Some(prop) = Prop::lookup(namespace, local) {
            let text = unescape(&doc[attr.value.clone()])?;
            scan.found.push(Found {
                prop,
                value: if prop.is_bag() {
                    // A converted attribute can land in a different description.
                    Value::Items(vec![Item {
                        raw: format!(r#"<li xmlns="{RDF_NS}">{}</li>"#, super::escape_text(&text)),
                        text: Some(text),
                    }])
                } else {
                    Value::Text(text)
                },
                site: Site::Attribute {
                    value: attr.value.clone(),
                    whole: attr.whole.clone(),
                },
                rdf_prefix: prefix_for(bindings, RDF_NS).map(str::to_string),
                after: None,
            });
        }
    }
    let subject = subject.unwrap_or_default();
    if let Some(first) = &scan.insertion {
        if first.subject != subject {
            return Err(XmpError::Xml(
                "descriptions refer to different photos".into(),
            ));
        }
    } else {
        let children = if is_empty {
            let close = range.end - 2..range.end;
            if &doc[close.clone()] != "/>" {
                return Err(XmpError::Xml(format!(
                    "malformed tag at byte {}",
                    range.start
                )));
            }
            Children::SelfClosing {
                close,
                qname: tag.name.to_string(),
            }
        } else {
            Children::After(range.end)
        };
        scan.insertion = Some(InsertionPoint {
            subject,
            at: tag.attrs.last().map_or(tag.name_end, |a| a.value.end + 1),
            separator: tag
                .attrs
                .last()
                .filter(|a| a.leading_space.len() <= MAX_LAYOUT_BYTES)
                .map_or_else(|| " ".to_string(), |a| a.leading_space.to_string()),
            bindings: bindings.to_vec(),
            children,
            end: if is_empty { range.end } else { doc.len() },
            indent: indent_at(doc, range.start).to_string(),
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
    /// From the start of the leading space to just past the closing quote.
    whole: Range<usize>,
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
    limit("XML name bytes", name_end - name_start, MAX_NAME_BYTES)?;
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
        limit("attributes per tag", attrs.len() + 1, MAX_ATTRIBUTES)?;
        limit(
            "XML name bytes",
            attr_name_end - attr_name_start,
            MAX_NAME_BYTES,
        )?;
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
            whole: space_start..value_end + 1,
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
        let wholes: Vec<&str> = tag.attrs.iter().map(|a| &doc[a.whole.clone()]).collect();
        assert_eq!(wholes, ["  x=\"1\"", "\n   y = 'two'", " z=\"\""]);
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
