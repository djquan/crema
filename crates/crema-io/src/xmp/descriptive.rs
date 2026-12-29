//! The descriptive properties an export carries over from a sidecar or embedded packet:
//! what the picture is called and shows, who made it, and who holds the rights.

use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{Namespace, ResolveResult};
use quick_xml::reader::NsReader;

use super::scan::{DC_NS, MAX_DEPTH, MAX_LIST_ITEMS, RDF_NS};

/// A language alternative reads as its `x-default` entry, else its first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Descriptive {
    pub title: Option<String>,
    pub description: Option<String>,
    pub creators: Vec<String>,
    pub rights: Option<String>,
}

impl Descriptive {
    pub fn is_empty(&self) -> bool {
        *self == Descriptive::default()
    }

    fn set(&mut self, property: &str, values: Vec<(bool, String)>) {
        let mut values = values.into_iter().map(|(_, text)| text);
        match property {
            "title" if self.title.is_none() => self.title = values.next(),
            "description" if self.description.is_none() => self.description = values.next(),
            "rights" if self.rights.is_none() => self.rights = values.next(),
            "creator" if self.creators.is_empty() => self.creators = values.collect(),
            _ => {}
        }
    }
}

const PROPERTIES: [&str; 4] = ["title", "description", "creator", "rights"];

fn is_ns(resolved: &ResolveResult, namespace: &str) -> bool {
    matches!(resolved, ResolveResult::Bound(Namespace(ns)) if *ns == namespace)
}

/// Extracts completed fields up to the first XML fault. For exports,
/// [`super::read_descriptive`] validates the packet before reading its fields.
pub fn descriptive(doc: &str) -> Descriptive {
    let mut out = Descriptive::default();
    let mut reader = NsReader::from_str(doc);
    reader.config_mut().expand_empty_elements = true;
    // Only direct properties of the photo and direct members of their lists
    // belong in the export. A reference image can have its own description.
    #[derive(Clone, Copy)]
    enum Scope {
        Document,
        Envelope,
        Rdf,
        Description,
        Field,
        Container,
        Item,
        Ignore,
    }
    use Scope::*;
    let mut stack = Vec::new();
    let mut values: Vec<(bool, String)> = Vec::new();
    let mut creators = false;
    let mut item: Option<(bool, String)> = None;
    loop {
        let Ok((resolved, event)) = reader.read_resolved_event() else {
            return out;
        };
        match event {
            Event::Eof => return out,
            Event::Start(e) => {
                if stack.len() >= MAX_DEPTH {
                    return out;
                }
                let parent = stack.last().copied().unwrap_or(Document);
                let rdf = is_ns(&resolved, RDF_NS);
                let local = e.local_name();
                let scope = match (parent, rdf, local.as_ref()) {
                    (Document | Envelope, true, "RDF") => Rdf,
                    (Document, ..) => Envelope,
                    (Rdf, true, "Description") => {
                        attributes(&reader, &e, &mut out);
                        Description
                    }
                    (Description, _, name)
                        if is_ns(&resolved, DC_NS) && PROPERTIES.contains(&name) =>
                    {
                        creators = name == "creator";
                        item = Some((true, String::new()));
                        Field
                    }
                    (Field, true, "Alt" | "Seq" | "Bag") => {
                        item = None;
                        Container
                    }
                    (Container, true, "li") => {
                        item = Some((is_default(&e), String::new()));
                        Item
                    }
                    (Item | Field, ..) => {
                        item = None;
                        Ignore
                    }
                    _ => Ignore,
                };
                stack.push(scope);
            }
            Event::Text(text) => {
                if let Some((_, value)) = &mut item {
                    value.push_str(&text.into_inner());
                }
            }
            Event::CData(text) => {
                if let Some((_, value)) = &mut item {
                    value.push_str(&text.into_inner());
                }
            }
            Event::GeneralRef(entity) => {
                if let Some((_, value)) = &mut item {
                    value.push_str(&character(entity.as_ref()));
                }
            }
            Event::End(e) => {
                let scope = stack.pop();
                if matches!(scope, Some(Field | Item))
                    && let Some(done) = item.take()
                    && !done.1.trim().is_empty()
                {
                    // Only creators are cumulative. Keep a single alternative
                    // until the first nonempty x-default replaces it.
                    if creators || values.is_empty() {
                        if values.len() >= MAX_LIST_ITEMS {
                            return out;
                        }
                        values.push(done);
                    } else if done.0 && !values[0].0 {
                        values[0] = done;
                    }
                }
                if matches!(scope, Some(Field)) {
                    out.set(e.local_name().as_ref(), std::mem::take(&mut values));
                }
            }
            _ => {}
        }
    }
}

fn is_default(item: &BytesStart) -> bool {
    item.attributes()
        .flatten()
        .any(|a| a.key.as_ref() == "xml:lang" && a.value.as_ref() == "x-default")
}

/// A property written as an attribute of a description.
fn attributes(reader: &NsReader<&[u8]>, description: &BytesStart, out: &mut Descriptive) {
    for attribute in description.attributes().flatten() {
        let (resolved, local) = reader.resolver().resolve_attribute(attribute.key);
        if is_ns(&resolved, DC_NS)
            && let Ok(value) = quick_xml::escape::unescape(&attribute.value)
            && !value.trim().is_empty()
        {
            out.set(local.as_ref(), vec![(true, value.into_owned())]);
        }
    }
}

/// The text of a predefined or numeric entity; an unknown one stays as written.
fn character(name: &str) -> String {
    let code = name
        .strip_prefix("#x")
        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
        .or_else(|| name.strip_prefix('#').and_then(|n| n.parse().ok()));
    if let Some(c) = code.and_then(char::from_u32) {
        return c.to_string();
    }
    match name {
        "amp" => "&".into(),
        "lt" => "<".into(),
        "gt" => ">".into(),
        "quot" => "\"".into(),
        "apos" => "'".into(),
        other => format!("&{other};"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ELEMENTS: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
   <dc:title><rdf:Alt>
     <rdf:li xml:lang="de-DE">Titel</rdf:li>
     <rdf:li xml:lang="x-default">Lake &amp; sky</rdf:li>
   </rdf:Alt></dc:title>
   <dc:description><rdf:Alt>
     <rdf:li xml:lang="x-default">exiftool wrote this</rdf:li>
   </rdf:Alt></dc:description>
   <dc:creator><rdf:Seq>
     <rdf:li>Dan</rdf:li><rdf:li>Ann</rdf:li>
   </rdf:Seq></dc:creator>
   <dc:rights><rdf:Alt>
     <rdf:li xml:lang="fr">Droits</rdf:li>
   </rdf:Alt></dc:rights>
   <dc:subject><rdf:Bag><rdf:li>Dog</rdf:li></rdf:Bag></dc:subject>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#;

    #[test]
    fn blank_attributes_do_not_hide_later_descriptions() {
        let packet = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
            xmlns:dc="http://purl.org/dc/elements/1.1/">
            <rdf:Description dc:title="" dc:creator=" &#32;"/>
            <rdf:Description><dc:title>Lake</dc:title><dc:creator>Ada</dc:creator></rdf:Description>
        </rdf:RDF>"#;
        let fields = descriptive(packet);
        assert_eq!(fields.title.as_deref(), Some("Lake"));
        assert_eq!(fields.creators, ["Ada"]);
    }

    #[test]
    fn empty_fields_do_not_hide_later_values_or_cdata() {
        let packet = ELEMENTS
            .replace(
                "<dc:title>",
                "<dc:title/><dc:creator/><dc:rights/><dc:title>",
            )
            .replace("Lake &amp; sky", "<![CDATA[Lake & sky]]>");
        assert_eq!(descriptive(&packet), descriptive(ELEMENTS));
        let packet = ELEMENTS.replace(
            "<dc:title>",
            "<dc:title><![CDATA[Plain & direct]]></dc:title><dc:title>",
        );
        assert_eq!(
            descriptive(&packet).title.as_deref(),
            Some("Plain & direct")
        );
    }

    #[test]
    fn elements_read_with_x_default_first() {
        assert_eq!(
            descriptive(ELEMENTS),
            Descriptive {
                title: Some("Lake & sky".into()),
                description: Some("exiftool wrote this".into()),
                creators: vec!["Dan".into(), "Ann".into()],
                rights: Some("Droits".into()),
            }
        );
    }

    #[test]
    fn attributes_read_whatever_prefix_the_namespace_has() {
        let doc = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
          <rdf:Description xmlns:e="http://purl.org/dc/elements/1.1/"
            e:description="Cap &amp; gown"/></rdf:RDF>"#;
        assert_eq!(descriptive(doc).description.as_deref(), Some("Cap & gown"));
    }

    #[test]
    fn nothing_there_reads_empty_and_a_fault_keeps_what_came_before() {
        assert!(descriptive("<a/>").is_empty());
        assert!(descriptive("not xml").is_empty());
        let broken = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
           xmlns:dc="http://purl.org/dc/elements/1.1/"><rdf:Description>
           <dc:title><rdf:Alt><rdf:li>T</rdf:li></rdf:Alt></dc:title>
           <dc:rights></oops>"#;
        assert_eq!(descriptive(broken).title.as_deref(), Some("T"));
    }

    #[test]
    fn a_namesake_in_another_namespace_is_not_read() {
        let doc = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
           xmlns:o="urn:other"><rdf:Description>
           <o:title><rdf:Alt><rdf:li>No</rdf:li></rdf:Alt></o:title>
           </rdf:Description></rdf:RDF>"#;
        assert!(descriptive(doc).is_empty());
    }
}
