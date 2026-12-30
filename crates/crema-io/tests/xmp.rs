mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use common::{TempDir, raw_fixture, xmp_fixture};
use crema_core::{Asset, EditParams, File, Flag, KeywordPath, Rating, SidecarName};
use crema_io::xmp::{self, EditsError, EditsLock, Job, KeywordChange, SidecarChange, XmpError};
use crema_io::{FileStamp, embedded_xmp, write_atomically};

const LIGHTROOM: &str = "lightroom-attribute-form.xmp";

/// Element form as the Adobe XMP SDK writes it, with deliberately non-canonical prefixes so
/// lookups must go through the namespace URI.
const ELEMENT_FORM: &str = r#"<?xpacket begin="﻿" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="XMP Core 5.5.0">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xap="http://ns.adobe.com/xap/1.0/"
    xmlns:c="https://crema.photo/ns/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/">
   <xap:Rating>2</xap:Rating>
   <c:Version>1</c:Version>
   <c:Flag>rejected</c:Flag>
   <c:Edits>[tone]
enabled = true

[tone.params]
exposure_ev = 0.5
</c:Edits>
   <crs:Exposure2012>+0.30</crs:Exposure2012>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;

fn rating(stars: u8) -> Rating {
    Rating::new(stars).unwrap()
}

fn sample_edits() -> EditParams {
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = 0.75;
    edits.tone.params.shadows = -0.25;
    edits.white_balance.enabled = true;
    edits.white_balance.params.temperature_k = 5200.0;
    edits
}

fn full_change() -> SidecarChange {
    SidecarChange {
        rating: Some(rating(4)),
        flag: Some(Flag::Picked),
        edits: Some(sample_edits()),
        ..SidecarChange::default()
    }
}

/// Asserts `patched` is `original` with one run of bytes inserted, and returns that run.
fn inserted_text<'a>(original: &str, patched: &'a str) -> &'a str {
    let prefix = original
        .bytes()
        .zip(patched.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = original[prefix..]
        .bytes()
        .rev()
        .zip(patched[prefix..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    assert_eq!(
        prefix + suffix,
        original.len(),
        "patch changed bytes of the original instead of only inserting"
    );
    &patched[prefix..patched.len() - suffix]
}

/// The differing middle of two strings: (old run, new run).
fn changed_run<'a>(old: &'a str, new: &'a str) -> (&'a str, &'a str) {
    let prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = old[prefix..]
        .bytes()
        .rev()
        .zip(new[prefix..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    )
}

fn single(path: PathBuf) -> Asset {
    Asset::Single {
        file: File::new(path).expect("classified"),
        sidecar: SidecarName::Stem,
    }
}

/// A photo with nothing inside that Crema could read.
fn photo(dir: &TempDir, name: &str) -> PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, b"").unwrap();
    path
}

fn bound_to_source(doc: &str, asset: &Asset) -> String {
    let name = String::from_utf8(crema_core::fold_name(asset.primary().name())).unwrap();
    doc.replacen(
        "<rdf:Description",
        &format!(
            "<rdf:Description xmlns:owner=\"{}\" owner:SourceFile=\"name:{name}\"",
            xmp::CREMA_NS
        ),
        1,
    )
}

#[test]
fn lightroom_fixture_parses_as_unrated_and_unflagged() {
    let sidecar = xmp::parse(&xmp_fixture(LIGHTROOM)).unwrap();
    assert_eq!(sidecar.rating, Rating::UNRATED);
    assert_eq!(sidecar.flag, Flag::None);
    assert_eq!(sidecar.edits.unwrap(), EditParams::default());
}

#[test]
fn element_form_parses_through_namespace_uris() {
    let sidecar = xmp::parse(ELEMENT_FORM).unwrap();
    assert_eq!(sidecar.rating, rating(2));
    assert_eq!(sidecar.flag, Flag::Rejected);
    let mut expected = EditParams::default();
    expected.lens.enabled = false;
    expected.tone.enabled = true;
    expected.tone.params.exposure_ev = 0.5;
    assert_eq!(sidecar.edits.unwrap(), expected);
}

#[test]
fn attribute_form_parses_rating_flag_and_escaped_edits() {
    let patched = xmp::patch(&xmp_fixture(LIGHTROOM), &full_change()).unwrap();
    let sidecar = xmp::parse(&patched).unwrap();
    assert_eq!(sidecar.rating, rating(4));
    assert_eq!(sidecar.flag, Flag::Picked);
    assert_eq!(sidecar.edits.unwrap(), sample_edits());
}

#[test]
fn prefixes_bound_to_other_namespaces_are_not_crema() {
    let doc = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:crema="http://example.com/impostor/" xmlns:xmp="http://example.com/not-xmp/"
    crema:Flag="picked" xmp:Rating="5"/>
</rdf:RDF></x:xmpmeta>"#;
    let sidecar = xmp::parse(doc).unwrap();
    assert_eq!(sidecar.rating, Rating::UNRATED);
    assert_eq!(sidecar.flag, Flag::None);

    let patched = xmp::patch(doc, &full_change()).unwrap();
    let inserted = inserted_text(doc, &patched);
    assert!(
        inserted.contains(r#"xmlns:crema2="https://crema.photo/ns/1.0/""#),
        "{inserted}"
    );
    assert!(inserted.contains(r#"crema2:Flag="picked""#), "{inserted}");
    assert!(
        inserted.contains(r#"xmlns:xmp2="http://ns.adobe.com/xap/1.0/""#),
        "{inserted}"
    );
    assert!(inserted.contains(r#"xmp2:Rating="4""#), "{inserted}");
    let reparsed = xmp::parse(&patched).unwrap();
    assert_eq!((reparsed.rating, reparsed.flag), (rating(4), Flag::Picked));
}

#[test]
fn properties_inside_nested_descriptions_are_ignored() {
    let doc = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
 <rdf:Description rdf:about="" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/">
  <crs:Look><rdf:Description xmlns:crema="https://crema.photo/ns/1.0/" crema:Flag="picked"/></crs:Look>
 </rdf:Description>
</rdf:RDF>"#;
    assert_eq!(xmp::parse(doc).unwrap().flag, Flag::None);
    let patched = xmp::patch(
        doc,
        &SidecarChange {
            flag: Some(Flag::Rejected),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert!(
        patched.contains(r#"crema:Flag="picked"/></crs:Look>"#),
        "nested value untouched"
    );
    assert_eq!(xmp::parse(&patched).unwrap().flag, Flag::Rejected);
}

#[test]
fn malformed_edits_are_a_typed_error_beside_valid_properties() {
    let doc = ELEMENT_FORM.replace("exposure_ev = 0.5", "exposure_ev = = broken");
    let sidecar = xmp::parse(&doc).unwrap();
    assert_eq!(sidecar.rating, rating(2));
    assert_eq!(sidecar.flag, Flag::Rejected);
    assert!(matches!(sidecar.edits, Err(EditsError::Malformed(_))));

    let markup = ELEMENT_FORM.replace(
        "<c:Edits>[tone]",
        "<c:Edits><rdf:Alt><rdf:li>x</rdf:li></rdf:Alt>[tone]",
    );
    assert!(matches!(
        xmp::parse(&markup).unwrap().edits,
        Err(EditsError::NotText)
    ));
}

#[test]
fn element_text_reads_through_cdata_comments_and_references() {
    let doc = |content: &str| {
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crema="https://crema.photo/ns/1.0/">
   <xmp:Rating>{content}</xmp:Rating>
   <crema:Flag>pi<!-- c -->ck<![CDATA[ed]]></crema:Flag>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#
        )
    };
    for content in [
        "<![CDATA[3]]>",
        "3<!-- stars -->",
        "<!-- stars -->3",
        "<?pi x?>3",
        "&#51;",
        " <![CDATA[3]]> ",
    ] {
        let read = xmp::parse(&doc(content)).unwrap();
        assert_eq!(
            (read.rating, read.flag),
            (rating(3), Flag::Picked),
            "{content}"
        );
        let patched = xmp::patch(
            &doc(content),
            &SidecarChange {
                rating: Some(rating(5)),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        assert_eq!(xmp::parse(&patched).unwrap().rating, rating(5), "{content}");
    }
    let nested = doc("<rdf:Alt><rdf:li>3</rdf:li></rdf:Alt>");
    assert_eq!(
        xmp::parse(&nested).unwrap().rating,
        Rating::UNRATED,
        "markup is not text"
    );
}

#[test]
fn odd_ratings_and_flags_read_as_defaults() {
    for (value, stars) in [
        ("3", 3),
        ("3.0", 3),
        (" 5 ", 5),
        ("0", 0),
        ("-1", 0),
        ("6", 0),
        ("2.5", 0),
        ("abc", 0),
        ("", 0),
    ] {
        let doc = ELEMENT_FORM.replace("<xap:Rating>2<", &format!("<xap:Rating>{value}<"));
        assert_eq!(xmp::parse(&doc).unwrap().rating, rating(stars), "{value:?}");
    }
    for (value, flag) in [
        ("picked", Flag::Picked),
        ("rejected", Flag::Rejected),
        ("none", Flag::None),
        ("PICKED", Flag::None),
        ("1", Flag::None),
    ] {
        let doc = ELEMENT_FORM.replace("<c:Flag>rejected<", &format!("<c:Flag>{value}<"));
        assert_eq!(xmp::parse(&doc).unwrap().flag, flag, "{value:?}");
    }
}

#[test]
fn malformed_xml_is_an_error() {
    for doc in [
        "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description>",
        "<a></b>",
        "<rdf:Description undeclared:Rating=\"1\"/>",
    ] {
        assert!(xmp::parse(doc).is_err(), "{doc}");
    }
}

#[test]
fn a_document_opening_with_a_byte_order_mark_reads_and_patches() {
    for original in [xmp_fixture(LIGHTROOM), ELEMENT_FORM.to_string()] {
        let plain = xmp::patch(&original, &full_change()).unwrap();
        let bom = format!("\u{FEFF}{original}");
        let patched = xmp::patch(&bom, &full_change()).unwrap();
        assert_eq!(
            patched,
            format!("\u{FEFF}{plain}"),
            "the BOM stays and nothing shifts"
        );
        let read = xmp::parse(&patched).unwrap();
        assert_eq!((read.rating, read.flag), (rating(4), Flag::Picked));
        assert_eq!(read.edits.unwrap(), sample_edits());
    }
    let rated = format!("\u{FEFF}{ELEMENT_FORM}");
    assert_eq!(xmp::parse(&rated).unwrap().rating, rating(2));
}

#[test]
fn a_sidecar_opening_with_a_byte_order_mark_takes_a_write() {
    let dir = TempDir::new("bom");
    let asset = single(photo(&dir, "B.ORF"));
    fs::write(
        asset.sidecar_path(),
        format!("\u{FEFF}{}", bound_to_source(ELEMENT_FORM, &asset)),
    )
    .unwrap();
    assert_eq!(xmp::read(&asset).unwrap().rating, rating(2));
    xmp::write(
        &asset,
        &SidecarChange {
            rating: Some(rating(5)),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let after = fs::read_to_string(asset.sidecar_path()).unwrap();
    assert!(after.starts_with('\u{FEFF}'));
    assert_eq!(xmp::read(&asset).unwrap().rating, rating(5));
}

#[test]
fn patching_lightroom_only_inserts_attributes_on_the_first_description() {
    let original = xmp_fixture(LIGHTROOM);
    let patched = xmp::patch(&original, &full_change()).unwrap();
    let inserted = inserted_text(&original, &patched);
    let edits = xmp::encode_edits(&sample_edits())
        .unwrap()
        .replace('"', "&quot;")
        .replace('\n', "&#xA;");
    assert_eq!(
        inserted,
        format!(
            "\n   xmlns:crema=\"https://crema.photo/ns/1.0/\"\
             \n   xmp:Rating=\"4\"\
             \n   crema:Version=\"3\"\
             \n   crema:Flag=\"picked\"\
             \n   crema:Edits=\"{edits}\""
        )
    );
    let anchor = r#"crs:AlreadyApplied="False""#;
    assert!(
        patched.contains(&format!("{anchor}{inserted}>")),
        "inserted right after the first description's last attribute"
    );
}

#[test]
fn patching_is_idempotent() {
    for original in [xmp_fixture(LIGHTROOM), ELEMENT_FORM.to_string()] {
        let once = xmp::patch(&original, &full_change()).unwrap();
        let twice = xmp::patch(&once, &full_change()).unwrap();
        assert_eq!(once, twice);
    }
}

#[test]
fn repatching_changes_only_the_value_in_place() {
    let once = xmp::patch(&xmp_fixture(LIGHTROOM), &full_change()).unwrap();
    let again = xmp::patch(
        &once,
        &SidecarChange {
            rating: Some(rating(1)),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(changed_run(&once, &again), ("4", "1"));

    let flagged = xmp::patch(
        &once,
        &SidecarChange {
            flag: Some(Flag::None),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(changed_run(&once, &flagged), ("picked", "none"));
    assert_eq!(xmp::parse(&flagged).unwrap().flag, Flag::None);
}

#[test]
fn element_form_values_are_replaced_in_place() {
    let patched = xmp::patch(
        ELEMENT_FORM,
        &SidecarChange {
            rating: Some(rating(5)),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(changed_run(ELEMENT_FORM, &patched), ("2", "5"));
    assert!(patched.contains("<xap:Rating>5</xap:Rating>"));
    assert!(
        !patched.contains("Rating=\""),
        "no attribute added beside the element"
    );

    let edited = xmp::patch(ELEMENT_FORM, &full_change()).unwrap();
    assert_eq!(
        edited.matches("Rating").count(),
        2,
        "one element, open and close"
    );
    assert_eq!(edited.matches(":Flag").count(), 2);
    assert_eq!(edited.matches(":Edits").count(), 2);
    assert!(!edited.contains("xmlns:crema="), "reuses the c: prefix");
    let sidecar = xmp::parse(&edited).unwrap();
    assert_eq!(sidecar.rating, rating(4));
    assert_eq!(sidecar.flag, Flag::Picked);
    assert_eq!(sidecar.edits.unwrap(), sample_edits());
    assert!(edited.contains("<crs:Exposure2012>+0.30</crs:Exposure2012>"));
}

#[test]
fn empty_property_elements_gain_content() {
    let doc = ELEMENT_FORM.replace("<xap:Rating>2</xap:Rating>", "<xap:Rating/>");
    assert_eq!(xmp::parse(&doc).unwrap().rating, Rating::UNRATED);
    let patched = xmp::patch(
        &doc,
        &SidecarChange {
            rating: Some(rating(3)),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(changed_run(&doc, &patched), ("/", ">3</xap:Rating"));
}

#[test]
fn an_empty_property_keeps_the_namespace_and_attributes_it_carries() {
    let change = SidecarChange {
        rating: Some(rating(3)),
        keywords: KeywordChange {
            add: BTreeSet::from([KeywordPath::parse("Dog").unwrap()]),
            ..KeywordChange::default()
        },
        ..SidecarChange::default()
    };
    let rating_tag = r#"<q:Rating xmlns:q="http://ns.adobe.com/xap/1.0/" xml:lang='en' />"#;
    let subject_tag = r#"<s:subject xmlns:s="http://purl.org/dc/elements/1.1/"/>"#;
    let resource = r#"<xap:Rating rdf:resource="urn:none" xml:lang="en"/>"#;
    let doc = ELEMENT_FORM.replace(
        "<xap:Rating>2</xap:Rating>",
        &format!("{rating_tag}{subject_tag}{resource}"),
    );
    let patched = xmp::patch(&doc, &change).unwrap();
    for kept in [
        r#"<q:Rating xmlns:q="http://ns.adobe.com/xap/1.0/" xml:lang='en'>3</q:Rating>"#,
        r#"<s:subject xmlns:s="http://purl.org/dc/elements/1.1/">"#,
        r#"<xap:Rating xml:lang="en">3</xap:Rating>"#,
    ] {
        assert!(patched.contains(kept), "{kept} in {patched}");
    }
    let sidecar = xmp::parse(&patched).unwrap();
    assert_eq!(sidecar.rating, rating(3));
    assert_eq!(sidecar.keywords, change.keywords.add);
}

/// A description that binds the xmp namespace as its default namespace. Attributes never take
/// the default namespace, so an inserted `xmp:Rating` needs a prefix of its own.
const DEFAULT_NAMESPACE: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns="http://ns.adobe.com/xap/1.0/" xmlns:crema="https://crema.photo/ns/1.0/">
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#;

#[test]
fn a_default_namespace_binding_is_not_used_as_a_prefix() {
    let patched = xmp::patch(
        DEFAULT_NAMESPACE,
        &SidecarChange {
            rating: Some(rating(4)),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(
        inserted_text(DEFAULT_NAMESPACE, &patched),
        " xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"4\""
    );
    assert_well_formed(&patched);
    assert_eq!(xmp::parse(&patched).unwrap().rating, rating(4));
}

/// Fails unless libxml2, a strict, namespace-aware parser other apps share, accepts `doc`.
fn assert_well_formed(doc: &str) {
    use std::io::Write;
    let mut lint = Command::new("xmllint")
        .args(["--noout", "-"])
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("xmllint must be installed for the well-formedness test");
    lint.stdin
        .take()
        .unwrap()
        .write_all(doc.as_bytes())
        .unwrap();
    let output = lint.wait_with_output().unwrap();
    // xmllint exits 0 on namespace errors such as an unprefixed `:Rating`, so any
    // diagnostic counts as a rejection.
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "xmllint rejects the document: {}\n{doc}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn camera_packets_and_sidecars_keep_valid_xml_through_edits_and_keyword_changes() {
    for name in ["P8050110.xmp", "DSC00294.xmp"] {
        let original = fs::read_to_string(raw_fixture(name)).unwrap();
        check_property_changes(&original);
        check_keyword_changes(&original);
    }
    for name in ["IMG_4002.JPG", "DSC00294.ARW", "IMG_4095.DNG"] {
        let original = embedded_xmp(&raw_fixture(name))
            .unwrap()
            .unwrap_or_else(|| panic!("expected embedded XMP in {name}"));
        check_property_changes(&original);
        check_keyword_changes(&original);
    }
}

fn check_property_changes(original: &str) {
    assert_well_formed(original);
    let once = xmp::patch(original, &full_change()).unwrap();
    assert_well_formed(&once);
    let read = xmp::parse(&once).unwrap();
    assert_eq!((read.rating, read.flag), (rating(4), Flag::Picked));
    assert_eq!(read.edits.unwrap(), sample_edits());
    let again = xmp::patch(
        &once,
        &SidecarChange {
            rating: Some(rating(1)),
            flag: Some(Flag::Rejected),
            edits: Some(EditParams::default()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_well_formed(&again);
}

#[test]
fn every_patched_document_is_well_formed() {
    for original in [
        xmp_fixture(LIGHTROOM),
        ELEMENT_FORM.to_string(),
        DEFAULT_NAMESPACE.to_string(),
        format!("\u{FEFF}{ELEMENT_FORM}"),
        r#"<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about='' xmlns:xmp='http://ns.adobe.com/xap/1.0/' xmp:Rating='1'/></rdf:RDF></x:xmpmeta>"#.to_string(),
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="urn:not-xmp" xmlns:crema="urn:not-crema"/></rdf:RDF></x:xmpmeta>"#.to_string(),
        KEYWORDED.to_string(),
        format!("\u{FEFF}{KEYWORDED}"),
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="urn:not-dc" xmlns:lr="urn:not-lr"/></rdf:RDF></x:xmpmeta>"#.to_string(),
    ] {
        check_property_changes(&original);
        check_keyword_changes(&original);
    }

    let dir = TempDir::new("well-formed");
    let asset = single(photo(&dir, "fresh.png"));
    xmp::write(&asset, &full_change()).unwrap();
    assert_well_formed(&fs::read_to_string(asset.sidecar_path()).unwrap());
}

#[test]
fn rating_only_change_leaves_crema_namespace_alone() {
    let original = xmp_fixture(LIGHTROOM);
    let patched = xmp::patch(
        &original,
        &SidecarChange {
            rating: Some(rating(2)),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(inserted_text(&original, &patched), "\n   xmp:Rating=\"2\"");
}

#[test]
fn empty_change_is_the_identity() {
    for doc in [xmp_fixture(LIGHTROOM), ELEMENT_FORM.to_string()] {
        assert_eq!(xmp::patch(&doc, &SidecarChange::default()).unwrap(), doc);
    }
}

#[test]
fn document_without_a_description_cannot_take_new_properties() {
    let doc = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"></rdf:RDF>"#;
    assert!(matches!(
        xmp::patch(doc, &full_change()),
        Err(XmpError::NoDescription)
    ));
}

#[test]
fn write_patches_an_existing_sidecar_and_leaves_the_pair_untouched() {
    let dir = TempDir::new("pair");
    let raw = dir.copy_raw_fixture("P8050110.ORF");
    let jpeg = dir.copy_raw_fixture("P8050110.JPG");
    let sidecar = dir.copy_raw_fixture("P8050110.xmp");
    let before = fs::read_to_string(&sidecar).unwrap();
    let asset = Asset::Pair {
        raw: File::new(raw.clone()).unwrap(),
        jpeg: File::new(jpeg.clone()).unwrap(),
        sidecar: SidecarName::Stem,
    };

    xmp::write(&asset, &full_change()).unwrap();

    let after = fs::read_to_string(&sidecar).unwrap();
    inserted_text(&before, &after);
    assert_eq!(
        fs::read(&raw).unwrap(),
        fs::read(raw_fixture("P8050110.ORF")).unwrap()
    );
    assert_eq!(
        fs::read(&jpeg).unwrap(),
        fs::read(raw_fixture("P8050110.JPG")).unwrap()
    );
    assert_eq!(
        dir.entries(),
        ["P8050110.JPG", "P8050110.ORF", "P8050110.xmp"]
    );
    let read = xmp::read(&asset).unwrap();
    assert_eq!((read.rating, read.flag), (rating(4), Flag::Picked));
}

#[test]
fn writing_twice_gives_the_same_bytes() {
    let dir = TempDir::new("twice");
    let sidecar = dir.copy_raw_fixture("DSC00294.xmp");
    let asset = single(photo(&dir, "DSC00294.ARW"));
    xmp::write(&asset, &full_change()).unwrap();
    let once = fs::read(&sidecar).unwrap();
    xmp::write(&asset, &full_change()).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), once);
    assert_eq!(
        dir.entries(),
        ["DSC00294.ARW", "DSC00294.xmp"],
        "no temp files left behind"
    );
}

#[test]
fn write_seeds_a_new_sidecar_from_the_jpeg_packet() {
    let dir = TempDir::new("seed");
    let jpeg = dir.path().join("IMG_4002.JPG");
    fs::copy(raw_fixture("IMG_4002.JPG"), &jpeg).unwrap();
    let asset = single(jpeg.clone());
    let packet = embedded_xmp(&jpeg).unwrap().unwrap();

    xmp::write(
        &asset,
        &SidecarChange {
            rating: Some(rating(3)),
            ..SidecarChange::default()
        },
    )
    .unwrap();

    let sidecar = fs::read_to_string(dir.path().join("IMG_4002.xmp")).unwrap();
    assert_eq!(
        inserted_text(&packet, &sidecar),
        " xmp:Rating=\"3\" xmlns:crema=\"https://crema.photo/ns/1.0/\" crema:Version=\"2\" crema:SourceFile=\"name:img_4002.jpg\""
    );
    assert_eq!(
        fs::read(&jpeg).unwrap(),
        fs::read(raw_fixture("IMG_4002.JPG")).unwrap()
    );
    assert_eq!(xmp::read(&asset).unwrap().rating, rating(3));
}

#[test]
fn write_starts_from_a_minimal_document_without_any_packet() {
    let dir = TempDir::new("minimal");
    let png = dir.path().join("scan.png");
    fs::write(&png, b"not decoded here").unwrap();
    let asset = single(png);
    xmp::write(&asset, &full_change()).unwrap();
    let doc = fs::read_to_string(dir.path().join("scan.xmp")).unwrap();
    assert!(doc.starts_with("<x:xmpmeta"), "{doc}");
    let sidecar = xmp::parse(&doc).unwrap();
    assert_eq!(sidecar.rating, rating(4));
    assert_eq!(sidecar.flag, Flag::Picked);
    assert_eq!(sidecar.edits.unwrap(), sample_edits());
}

/// A JPEG of nothing but an XMP packet.
fn jpeg_with_packet(packet: &[u8]) -> Vec<u8> {
    let payload = [&b"http://ns.adobe.com/xap/1.0/\0"[..], packet].concat();
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    jpeg.extend(u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
    jpeg.extend(payload);
    jpeg.extend([0xFF, 0xD9]);
    jpeg
}

#[test]
fn a_photo_whose_own_packet_is_unreadable_still_takes_a_rating() {
    let dir = TempDir::new("bad-packets");
    let utf_16: Vec<u8> = ELEMENT_FORM
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let no_description = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"/></x:xmpmeta>"#;
    let undeclared = ELEMENT_FORM.replace("xmlns:xap=", "xmlns:other=");
    for (name, packet) in [
        ("utf-16.jpg", &utf_16[..]),
        ("undeclared.jpg", undeclared.as_bytes()),
        ("no-description.jpg", no_description.as_bytes()),
        ("not-xml.jpg", b"<x:xmpmeta"),
    ] {
        let path = dir.path().join(name);
        let jpeg = jpeg_with_packet(packet);
        fs::write(&path, &jpeg).unwrap();
        let asset = single(path.clone());
        let rated = SidecarChange {
            rating: Some(rating(4)),
            ..SidecarChange::default()
        };
        let written = xmp::write(&asset, &rated).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(written.rating, rating(4), "{name}");
        assert_eq!(xmp::read(&asset).unwrap(), written, "{name}");
        assert_eq!(
            fs::read(&path).unwrap(),
            jpeg,
            "{name}: the photo is as it was"
        );
    }
}

#[test]
fn an_unreadable_sidecar_is_refused_and_not_started_again() {
    let dir = TempDir::new("bad-sidecar");
    let path = dir.path().join("a.jpg");
    fs::write(&path, jpeg_with_packet(ELEMENT_FORM.as_bytes())).unwrap();
    let asset = single(path);
    fs::write(asset.sidecar_path(), "<x:xmpmeta").unwrap();
    let rated = SidecarChange {
        rating: Some(rating(4)),
        ..SidecarChange::default()
    };
    assert!(xmp::write(&asset, &rated).is_err());
    let kept = fs::read_to_string(asset.sidecar_path()).unwrap();
    assert_eq!(kept, "<x:xmpmeta");
}

#[test]
fn a_damaged_original_still_takes_a_flag() {
    let dir = TempDir::new("damaged");
    let arw = fs::read(raw_fixture("DSC00294.ARW")).unwrap();
    let jpeg = fs::read(raw_fixture("IMG_4002.JPG")).unwrap();
    for (name, bytes) in [
        ("empty.jpg", &[][..]),
        ("short.ARW", &arw[..64]),
        ("cut.jpg", &jpeg[..40]),
    ] {
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        let asset = single(path);
        let before = xmp::read(&asset).unwrap();
        assert_eq!(
            (before.rating, before.flag),
            (Rating::UNRATED, Flag::None),
            "{name}"
        );

        xmp::write(
            &asset,
            &SidecarChange {
                flag: Some(Flag::Rejected),
                ..SidecarChange::default()
            },
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        let doc = fs::read_to_string(asset.sidecar_path()).unwrap();
        assert!(
            doc.starts_with("<x:xmpmeta"),
            "{name}: seeded from the minimal document"
        );
        assert_eq!(xmp::read(&asset).unwrap().flag, Flag::Rejected, "{name}");
    }
}

/// An empty sidecar reads as no sidecar, but a write must not take it for one: another app
/// may have truncated it to rewrite it in place, and patching a bare document over it would
/// lose everything that app was about to write back.
#[test]
fn an_empty_sidecar_reads_as_absent_but_refuses_a_write() {
    let dir = TempDir::new("empty-sidecar");
    for blank in ["", " \n\t\r\n"] {
        let raw = single(dir.copy_raw_fixture("P8020007.ORF"));
        fs::write(raw.sidecar_path(), blank).unwrap();
        assert_eq!(xmp::read(&raw).unwrap().rating, Rating::UNRATED);
        let started = Instant::now();
        let refused = xmp::write(
            &raw,
            &SidecarChange {
                rating: Some(rating(3)),
                ..SidecarChange::default()
            },
        )
        .unwrap_err();
        assert!(
            matches!(&refused, XmpError::Empty(p) if *p == raw.sidecar_path()),
            "{refused}"
        );
        assert!(refused.to_string().contains("is empty"), "{refused}");
        assert!(
            started.elapsed() >= Duration::from_millis(900),
            "waited for it to fill"
        );
        assert_eq!(
            fs::read_to_string(raw.sidecar_path()).unwrap(),
            blank,
            "{blank:?}: untouched"
        );

        let jpeg = dir.copy_raw_fixture("IMG_4002.JPG");
        let asset = single(jpeg.clone());
        fs::write(asset.sidecar_path(), blank).unwrap();
        let packet = embedded_xmp(&jpeg).unwrap().unwrap();
        assert_eq!(
            xmp::read(&asset).unwrap().rating,
            xmp::parse(&packet).unwrap().rating,
            "an empty sidecar falls back to the embedded packet for reading"
        );
    }
}

/// Another app rewrites a sidecar in place: truncate, pause, write it back. A Crema write
/// landing in the pause waits for the document and patches it, so both apps' work lands.
#[test]
fn a_write_during_another_apps_in_place_rewrite_keeps_that_apps_document() {
    let dir = TempDir::new("in-place-rewrite");
    let asset = single(dir.copy_raw_fixture("DSC00294.ARW"));
    let sidecar = dir.copy_raw_fixture("DSC00294.xmp");
    let lightroom = fs::read_to_string(&sidecar).unwrap();
    let crs_lines = lightroom.lines().filter(|l| l.contains("crs:")).count();
    assert!(crs_lines > 100, "the fixture holds a full develop");

    let (truncated, emptied) = std::sync::mpsc::channel();
    let other_app = {
        let (sidecar, lightroom) = (sidecar.clone(), lightroom.clone());
        thread::spawn(move || {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&sidecar)
                .unwrap();
            truncated.send(()).unwrap();
            thread::sleep(Duration::from_millis(400));
            std::io::Write::write_all(&mut file, lightroom.as_bytes()).unwrap();
        })
    };
    emptied.recv().unwrap();
    let change = SidecarChange {
        rating: Some(rating(5)),
        ..SidecarChange::default()
    };
    let result = xmp::write(&asset, &change);
    other_app.join().unwrap();
    assert!(result.is_ok(), "{result:?}");

    let after = fs::read_to_string(&sidecar).unwrap();
    assert_eq!(
        after.lines().filter(|l| l.contains("crs:")).count(),
        crs_lines
    );
    let read = xmp::read(&asset).unwrap();
    assert_eq!(read.rating, rating(5));
}

/// A directory another process holds locked stalls a write only for a bounded time, with
/// an error that says so; once released, the write goes through.
#[test]
fn a_locked_folder_stalls_a_write_only_until_released() {
    let dir = TempDir::new("locked-folder");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    let holder = fs::File::open(dir.path()).unwrap();
    holder.lock().unwrap();
    let released = Instant::now() + Duration::from_millis(600);
    let unlocker = thread::spawn(move || {
        thread::sleep(Duration::from_millis(600));
        drop(holder);
    });
    let change = SidecarChange {
        rating: Some(rating(2)),
        ..SidecarChange::default()
    };
    xmp::write(&asset, &change).unwrap();
    assert!(Instant::now() >= released, "the write waited for the lock");
    unlocker.join().unwrap();
    assert_eq!(xmp::read(&asset).unwrap().rating, rating(2));
}

/// Slow (the writer's whole wait): a lock no one releases gives a clear error, and the
/// sidecar stays as it was.
#[test]
fn a_folder_locked_for_good_fails_the_write_with_a_clear_error() {
    let dir = TempDir::new("locked-forever");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    let holder = fs::File::open(dir.path()).unwrap();
    holder.lock().unwrap();
    let started = Instant::now();
    let refused = xmp::write(
        &asset,
        &SidecarChange {
            rating: Some(rating(2)),
            ..SidecarChange::default()
        },
    )
    .unwrap_err();
    assert!(
        started.elapsed() >= Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    let text = refused.to_string();
    assert!(text.contains("held this folder's lock"), "{text}");
    assert!(
        text.starts_with(&dir.path().display().to_string()),
        "{text}"
    );
    assert_eq!(
        dir.entries(),
        ["IMG_4002.JPG"],
        "nothing written, no temp left"
    );
    drop(holder);
}

#[cfg(unix)]
#[test]
fn a_read_only_sidecar_is_left_alone_with_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("read-only");
    let sidecar = dir.copy_raw_fixture("DSC00294.xmp");
    let before = fs::read(&sidecar).unwrap();
    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o444)).unwrap();
    let refused = xmp::write(&single(photo(&dir, "DSC00294.ARW")), &full_change()).unwrap_err();
    assert!(
        matches!(&refused, XmpError::Io { path, source } if *path == sidecar && source.kind() == std::io::ErrorKind::PermissionDenied),
        "{refused}"
    );
    assert_eq!(fs::read(&sidecar).unwrap(), before);
    assert_eq!(
        fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777,
        0o444
    );
    assert_eq!(
        dir.entries(),
        ["DSC00294.ARW", "DSC00294.xmp"],
        "no temp left"
    );
    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o644)).unwrap();
}

#[cfg(unix)]
#[test]
fn asking_whether_a_write_would_succeed_changes_nothing_and_answers_as_the_write_does() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("check-write");
    let sidecar = dir.copy_raw_fixture("DSC00294.xmp");
    let asset = single(photo(&dir, "DSC00294.ARW"));
    let before = fs::read(&sidecar).unwrap();
    xmp::check_write(&asset, &full_change()).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), before);
    assert_eq!(
        dir.entries(),
        ["DSC00294.ARW", "DSC00294.xmp"],
        "no temp left"
    );

    let bare = single(dir.copy_raw_fixture("P8020007.ORF"));
    xmp::check_write(&bare, &full_change()).unwrap();
    assert_eq!(
        dir.entries(),
        ["DSC00294.ARW", "DSC00294.xmp", "P8020007.ORF"],
        "no sidecar made"
    );

    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o444)).unwrap();
    let asked = xmp::check_write(&asset, &full_change()).unwrap_err();
    let written = xmp::write(&asset, &full_change()).unwrap_err();
    assert_eq!(asked.to_string(), written.to_string());
    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o644)).unwrap();

    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
    let refused = xmp::check_write(&asset, &full_change());
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(refused.is_err(), "the folder takes no new file");
    fs::write(&sidecar, "not xmp").unwrap();
    assert!(xmp::check_write(&asset, &full_change()).is_err());
}

/// The temporary file's name must fit NAME_MAX even when the sidecar's own name nearly does.
#[test]
fn a_sidecar_whose_name_nearly_fills_name_max_is_written() {
    let dir = TempDir::new("long-name");
    for stem_len in [236, 241, 247] {
        let stem = "x".repeat(stem_len);
        let raw = dir.path().join(format!("{stem}.ORF"));
        fs::copy(raw_fixture("P8020007.ORF"), &raw).unwrap();
        let asset = single(raw);
        xmp::write(
            &asset,
            &SidecarChange {
                rating: Some(rating(4)),
                ..SidecarChange::default()
            },
        )
        .unwrap_or_else(|e| panic!("stem of {stem_len}: {e}"));
        assert_eq!(xmp::read(&asset).unwrap().rating, rating(4));
    }
    assert_eq!(dir.entries().len(), 6, "no temp files: {:?}", dir.entries());
}

/// Temporary files a killed writer left behind are removed by the next write in that folder
/// once they are old; a fresh one, which may be another process mid-write, stays, and so
/// does every hidden file that is not Crema's.
#[test]
fn stale_temp_files_of_a_killed_writer_are_swept_by_the_next_write() {
    let dir = TempDir::new("stale-temps");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    let old = dir.path().join(".IMG_4002.xmp.crema-12345-7.tmp");
    let fresh = dir.path().join(".IMG_4002.xmp.crema-12345-8.tmp");
    let foreign = dir.path().join(".other.tmp");
    let ds_store = dir.path().join(".DS_Store");
    for path in [&old, &fresh, &foreign, &ds_store] {
        fs::write(path, b"leftover").unwrap();
    }
    let an_hour_ago = SystemTime::now() - Duration::from_secs(3600);
    for path in [&old, &foreign, &ds_store] {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(an_hour_ago)
            .unwrap();
    }
    xmp::write(
        &asset,
        &SidecarChange {
            rating: Some(rating(1)),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(
        dir.entries(),
        [
            ".DS_Store",
            ".IMG_4002.xmp.crema-12345-8.tmp",
            ".other.tmp",
            "IMG_4002.JPG",
            "IMG_4002.xmp"
        ]
    );
}

#[test]
fn write_atomically_sweeps_stale_temps_beside_its_file() {
    let dir = TempDir::new("stale-temps-atomic");
    let old = dir.path().join(".config.toml.crema-12345-7.tmp");
    let fresh = dir.path().join(".config.toml.crema-12345-8.tmp");
    let foreign = dir.path().join(".other.tmp");
    for path in [&old, &fresh, &foreign] {
        fs::write(path, b"leftover").unwrap();
    }
    let an_hour_ago = SystemTime::now() - Duration::from_secs(3600);
    for path in [&old, &foreign] {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(an_hour_ago)
            .unwrap();
    }
    let linked = dir.path().join(".config.toml.crema-12345-9.tmp");
    fs::hard_link(&foreign, &linked).unwrap();
    let before = FileStamp::read(&foreign).unwrap();
    write_atomically(&dir.path().join("config.toml"), b"new").unwrap();
    assert_eq!(FileStamp::read(&foreign).unwrap(), before);
    assert_eq!(
        dir.entries(),
        [
            ".config.toml.crema-12345-8.tmp",
            ".config.toml.crema-12345-9.tmp",
            ".other.tmp",
            "config.toml"
        ]
    );
}

/// A batch writes the same bytes one-by-one writes would, in job order; a job that cannot
/// be written fails alone.
#[test]
fn a_batch_writes_each_job_like_a_lone_write_and_fails_jobs_on_their_own() {
    let one_by_one = TempDir::new("batch-sequential");
    let batched = TempDir::new("batch");
    let setup = |dir: &TempDir| -> Vec<Asset> {
        let a = single(dir.copy_raw_fixture("IMG_4002.JPG"));
        let b = single(dir.copy_raw_fixture("P8020007.ORF"));
        let c = single(dir.copy_raw_fixture("DSC00294.ARW"));
        dir.copy_raw_fixture("DSC00294.xmp");
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        let d = single(sub.join("IMG_4095.DNG"));
        fs::copy(raw_fixture("IMG_4095.DNG"), d.primary().path()).unwrap();
        fs::create_dir(b.sidecar_path()).unwrap();
        vec![a, b, c, d]
    };
    let changes = [
        SidecarChange {
            rating: Some(rating(1)),
            ..SidecarChange::default()
        },
        SidecarChange {
            rating: Some(rating(2)),
            ..SidecarChange::default()
        },
        full_change(),
        SidecarChange {
            flag: Some(Flag::Rejected),
            ..SidecarChange::default()
        },
    ];

    let assets = setup(&one_by_one);
    let lone: Vec<Result<(), String>> = assets
        .iter()
        .zip(&changes)
        .map(|(asset, change)| {
            xmp::write(asset, change)
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .collect();
    let assets = setup(&batched);
    let jobs: Vec<Job> = (assets.iter().zip(&changes))
        .map(|(asset, change)| Job::unbound(asset, change))
        .collect();
    let results = xmp::write_batch(&jobs);
    assert_eq!(results.len(), 4);

    for (i, (asset, result)) in assets.iter().zip(&results).enumerate() {
        match (&lone[i], result) {
            (Ok(()), Ok(sidecar)) => {
                let rel = asset
                    .sidecar_path()
                    .strip_prefix(batched.path())
                    .unwrap()
                    .to_path_buf();
                assert_eq!(
                    fs::read(batched.path().join(&rel)).unwrap(),
                    fs::read(one_by_one.path().join(&rel)).unwrap(),
                    "job {i}: same bytes as a lone write"
                );
                assert_eq!(
                    *sidecar,
                    xmp::read(asset).unwrap(),
                    "job {i}: result is what is on disk"
                );
            }
            (Err(lone), Err(batched)) => {
                let tail = |text: &str| text.rsplit_once('/').map(|(_, t)| t.to_string());
                assert_eq!(tail(lone), tail(&batched.to_string()), "job {i}");
            }
            other => panic!("job {i}: lone and batched disagree: {other:?}"),
        }
    }
    assert!(results[1].is_err(), "the sidecar that is a directory");
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 3);
    assert_eq!(xmp::read(&assets[0]).unwrap().rating, rating(1));
    assert_eq!(xmp::read(&assets[2]).unwrap().flag, Flag::Picked);
    assert_eq!(xmp::read(&assets[3]).unwrap().flag, Flag::Rejected);
    let mut entries = batched.entries();
    entries.retain(|e| e.starts_with('.'));
    assert!(entries.is_empty(), "no temp files: {entries:?}");
}

/// A batch takes each directory's turn once: a batch of many jobs in one folder finishes
/// while a lone write to that folder waits behind it, instead of interleaving.
#[test]
fn a_batch_holds_the_folders_turn_until_its_last_job() {
    let dir = TempDir::new("batch-turn");
    let assets: Vec<Asset> = (0..6)
        .map(|n| {
            let path = dir.path().join(format!("IMG_{n}.JPG"));
            fs::copy(raw_fixture("IMG_4002.JPG"), &path).unwrap();
            single(path)
        })
        .collect();
    let change = SidecarChange {
        rating: Some(rating(3)),
        ..SidecarChange::default()
    };
    let holder = fs::File::open(dir.path()).unwrap();
    holder.lock().unwrap();
    let batch = thread::spawn({
        let assets = assets.clone();
        move || {
            let jobs: Vec<Job> = assets.iter().map(|a| Job::unbound(a, &change)).collect();
            let results = xmp::write_batch(&jobs);
            assert!(results.iter().all(Result::is_ok), "{results:?}");
        }
    });
    thread::sleep(Duration::from_millis(300));
    assert!(!batch.is_finished(), "it waits for its turn");
    assert!(
        assets.iter().all(|a| !a.sidecar_path().exists()),
        "nothing written while the folder is held"
    );
    drop(holder);
    batch.join().unwrap();
    for asset in &assets {
        assert_eq!(xmp::read(asset).unwrap().rating, rating(3));
    }
}

/// A batch that names one sidecar twice writes the second change on top of the first, as
/// two lone writes would, and each result is the sidecar right after its own change.
#[test]
fn a_batch_naming_a_sidecar_twice_applies_both_changes_in_order() {
    let dir = TempDir::new("batch-twice");
    let a = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    let b = single(dir.copy_raw_fixture("DSC00294.ARW"));
    dir.copy_raw_fixture("DSC00294.xmp");
    let two = SidecarChange {
        rating: Some(rating(2)),
        ..SidecarChange::default()
    };
    let picked = SidecarChange {
        flag: Some(Flag::Picked),
        ..SidecarChange::default()
    };
    let five = SidecarChange {
        rating: Some(rating(5)),
        ..SidecarChange::default()
    };
    let results = xmp::write_batch(&[
        Job::unbound(&a, &two),
        Job::unbound(&b, &two),
        Job::unbound(&a, &picked),
        Job::unbound(&b, &five),
        Job::unbound(&a, &five),
    ]);
    let seen: Vec<(Rating, Flag)> = results
        .into_iter()
        .map(|r| {
            let sidecar = r.unwrap();
            (sidecar.rating, sidecar.flag)
        })
        .collect();
    assert_eq!(
        seen,
        [
            (rating(2), Flag::None),
            (rating(2), Flag::None),
            (rating(2), Flag::Picked),
            (rating(5), Flag::None),
            (rating(5), Flag::Picked),
        ]
    );
    let a_now = xmp::read(&a).unwrap();
    assert_eq!((a_now.rating, a_now.flag), (rating(5), Flag::Picked));
    assert_eq!(xmp::read(&b).unwrap().rating, rating(5));
    let lightroom = fs::read_to_string(b.sidecar_path()).unwrap();
    assert!(lightroom.contains("crs:"), "Lightroom's properties kept");
    assert_eq!(
        dir.entries(),
        [
            "DSC00294.ARW",
            "DSC00294.xmp",
            "IMG_4002.JPG",
            "IMG_4002.xmp"
        ],
        "no temp files"
    );
}

#[test]
fn a_batch_never_seeds_a_jpeg_from_an_earlier_raw_owned_stem_write() {
    let dir = TempDir::new("batch-old-sidecar");
    let raw = dir.path().join("IMG_4002.ARW");
    fs::copy(raw_fixture("DSC00294.ARW"), &raw).unwrap();
    let raw = single(raw);
    let jpeg = Asset::Single {
        file: File::new(dir.copy_raw_fixture("IMG_4002.JPG")).unwrap(),
        sidecar: SidecarName::FileNameAfterStem,
    };
    assert_eq!(jpeg.old_sidecar_path(), Some(raw.sidecar_path()));
    let three = SidecarChange {
        rating: Some(rating(3)),
        ..SidecarChange::default()
    };
    let picked = SidecarChange {
        flag: Some(Flag::Picked),
        ..SidecarChange::default()
    };
    let results = xmp::write_batch(&[Job::unbound(&raw, &three), Job::unbound(&jpeg, &picked)]);
    assert!(results[0].is_ok());
    assert!(matches!(results[1], Err(XmpError::SourceMismatch(_))));
    assert!(!jpeg.sidecar_path().exists());
    assert_eq!(xmp::read(&raw).unwrap().rating, rating(3));
}

fn lone_jpeg(dir: &TempDir) -> Asset {
    let jpeg = dir.copy_raw_fixture("IMG_4002.JPG");
    let assets = crema_core::group_into_assets([jpeg]);
    assert_eq!(assets[0].sidecar_name(), SidecarName::FileNameAfterStem);
    assets.into_iter().next().unwrap()
}

/// An earlier Crema wrote a lone JPEG's sidecar as `STEM.xmp`. It is read until the first
/// write, which seeds `NAME.EXT.xmp` from it; the old file is never changed or removed.
#[test]
fn an_owner_bound_jpeg_stem_sidecar_is_migrated_by_the_first_write() {
    let dir = TempDir::new("migrate-stem");
    let asset = lone_jpeg(&dir);
    let old = dir.path().join("IMG_4002.xmp");
    let new = dir.path().join("IMG_4002.JPG.xmp");
    assert_eq!(
        (asset.old_sidecar_path().as_ref(), asset.sidecar_path()),
        (Some(&old), new.clone())
    );
    let packet = embedded_xmp(&dir.path().join("IMG_4002.JPG"))
        .unwrap()
        .unwrap();
    let legacy = xmp::patch(
        &packet,
        &SidecarChange {
            rating: Some(rating(4)),
            flag: Some(Flag::Picked),
            edits: Some(sample_edits()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let legacy = bound_to_source(&legacy, &asset);
    fs::write(&old, &legacy).unwrap();

    let read = xmp::read(&asset).unwrap();
    assert_eq!((read.rating, read.flag), (rating(4), Flag::Picked));
    assert_eq!(read.edits.unwrap(), sample_edits());

    xmp::write(
        &asset,
        &SidecarChange {
            rating: Some(rating(2)),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(&old).unwrap(),
        legacy,
        "the old sidecar is left alone"
    );
    let seeded = fs::read_to_string(&new).unwrap();
    assert_eq!(
        changed_run(&legacy, &seeded),
        ("4", "2"),
        "seeded from the old one"
    );
    let read = xmp::read(&asset).unwrap();
    assert_eq!((read.rating, read.flag), (rating(2), Flag::Picked));
    assert_eq!(read.edits.unwrap(), sample_edits());

    fs::write(&old, legacy.replace("xmp:Rating=\"4\"", "xmp:Rating=\"5\"")).unwrap();
    assert_eq!(
        xmp::read(&asset).unwrap().rating,
        rating(2),
        "once migrated, the old one is not read"
    );
}

/// A non-RAW file whose stem another asset shares never reads `STEM.xmp`: it could be the
/// other's, or a RAW's that Lightroom keeps there.
#[test]
fn a_jpeg_sharing_its_stem_does_not_read_stem_xmp() {
    let dir = TempDir::new("shared-stem-no-legacy");
    let jpeg = dir.copy_raw_fixture("IMG_4002.JPG");
    let png = dir.path().join("IMG_4002.png");
    fs::write(&png, b"not decoded").unwrap();
    let old = dir.path().join("IMG_4002.xmp");
    fs::write(
        &old,
        xmp_fixture(LIGHTROOM).replace("rdf:about=\"\"", "rdf:about=\"\" xmp:Rating=\"5\""),
    )
    .unwrap();
    for asset in crema_core::group_into_assets([jpeg, png]) {
        assert_eq!(asset.old_sidecar_path(), None, "{asset:?}");
        assert_eq!(asset.sidecar_name(), SidecarName::FileNameWithAmbiguousStem);
        assert!(matches!(
            xmp::read(&asset),
            Err(XmpError::AmbiguousOwner(_))
        ));
    }
}

/// A sidecar from a newer Crema whose edits this build cannot read loads as unedited, but
/// a write of edits must not replace what it holds: it is refused, while rating, flag, and
/// keyword writes still land and leave the edits and the version as they were.
#[test]
fn edits_this_version_cannot_read_are_never_overwritten() {
    let dir = TempDir::new("newer-edits");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    let future = "[tone]\nenabled = true\n\n[tone.params]\nexposure_ev = 1.0\n\n[geometry]\nenabled = true\n\n[geometry.params]\nrotation = \"deg45\"\n";
    let doc = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crema="https://crema.photo/ns/1.0/" xmp:Rating="4" crema:Version="4" crema:Edits="{}"/></rdf:RDF></x:xmpmeta>"#,
        future.replace('"', "&quot;").replace('\n', "&#xA;")
    );
    let doc = bound_to_source(&doc, &asset);
    fs::write(asset.sidecar_path(), &doc).unwrap();
    let read = xmp::read(&asset).unwrap();
    assert!(
        matches!(read.edits, Err(EditsError::Malformed(_))),
        "{:?}",
        read.edits
    );

    let mut wb = EditParams::default();
    wb.white_balance.enabled = true;
    wb.white_balance.params.temperature_k = 6200.0;
    let refused = xmp::write(
        &asset,
        &SidecarChange {
            edits: Some(wb.clone()),
            ..SidecarChange::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(refused, XmpError::EditsLocked(EditsLock::Newer(ref v)) if v == "4"),
        "{refused}"
    );
    assert_eq!(
        fs::read_to_string(asset.sidecar_path()).unwrap(),
        doc,
        "untouched"
    );

    xmp::write(
        &asset,
        &SidecarChange {
            rating: Some(rating(1)),
            flag: Some(Flag::Picked),
            keywords: exactly(&["Sunset"]),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let after = fs::read_to_string(asset.sidecar_path()).unwrap();
    assert!(
        after.contains("crema:Version=\"4\""),
        "the version is never lowered: {after}"
    );
    assert!(
        after.contains(&format!(
            "crema:Edits=\"{}\"",
            future.replace('"', "&quot;").replace('\n', "&#xA;")
        )),
        "{after}"
    );
    let read = xmp::read(&asset).unwrap();
    assert_eq!((read.rating, read.flag), (rating(1), Flag::Picked));
    assert_eq!(shown(&read), ["Sunset"]);

    // The same edits at this build's version: unreadable, so still refused, but by what
    // they hold rather than by the version.
    fs::write(
        asset.sidecar_path(),
        doc.replace("crema:Version=\"4\"", "crema:Version=\"1\""),
    )
    .unwrap();
    let refused = xmp::write(
        &asset,
        &SidecarChange {
            edits: Some(wb),
            ..SidecarChange::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(
            refused,
            XmpError::EditsLocked(EditsLock::Unreadable(EditsError::Malformed(_)))
        ),
        "{refused}"
    );
    assert!(
        refused
            .to_string()
            .contains("cannot be changed by this version"),
        "{refused}"
    );
}

/// A module this version does not know, in a sidecar it can otherwise read, survives every
/// edit this version writes.
#[test]
fn modules_from_a_newer_version_survive_an_edit() {
    let dir = TempDir::new("future-module");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    let future = "[film_grain]\nenabled = true\n\n[film_grain.params]\namount = 0.3\n\n[tone]\nenabled = true\n\n[tone.params]\nexposure_ev = 1.0\n";
    let doc = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:crema="https://crema.photo/ns/1.0/" crema:Version="1" crema:Edits="{}"/></rdf:RDF></x:xmpmeta>"#,
        future.replace('"', "&quot;").replace('\n', "&#xA;")
    );
    let doc = bound_to_source(&doc, &asset);
    fs::write(asset.sidecar_path(), &doc).unwrap();
    let mut edits = xmp::read(&asset).unwrap().edits.unwrap();
    assert_eq!(edits.tone.params.exposure_ev, 1.0);
    edits.white_balance.enabled = true;
    edits.white_balance.params.temperature_k = 6200.0;
    xmp::write(
        &asset,
        &SidecarChange {
            edits: Some(edits.clone()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let read = xmp::read(&asset).unwrap();
    assert_eq!(read.edits.unwrap(), edits);
    let after = fs::read_to_string(asset.sidecar_path()).unwrap();
    assert!(
        after.contains("[film_grain.params]&#xA;amount = 0.3"),
        "{after}"
    );
    assert!(after.contains("temperature_k = 6200.0"), "{after}");
    assert!(after.contains("exposure_ev = 1.0"), "{after}");

    xmp::write(
        &asset,
        &SidecarChange {
            edits: Some(EditParams::default()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let after = fs::read_to_string(asset.sidecar_path()).unwrap();
    assert!(
        after.contains("[film_grain.params]&#xA;amount = 0.3"),
        "{after}"
    );
    assert!(!after.contains("[tone]"), "{after}");
    assert_eq!(
        xmp::read(&asset).unwrap().edits.unwrap(),
        EditParams::default()
    );
}

#[test]
fn a_version_this_build_cannot_parse_is_kept_and_locks_edits() {
    let doc = ELEMENT_FORM.replace(
        "<c:Version>1</c:Version>",
        "<c:Version>2.1-beta</c:Version>",
    );
    let patched = xmp::patch(
        &doc,
        &SidecarChange {
            flag: Some(Flag::Picked),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert!(
        patched.contains("<c:Version>2.1-beta</c:Version>"),
        "{patched}"
    );
    assert!(patched.contains("<c:Flag>picked</c:Flag>"), "{patched}");
    let refused = xmp::patch(&doc, &full_change()).unwrap_err();
    assert!(
        matches!(refused, XmpError::EditsLocked(EditsLock::Newer(ref v)) if v == "2.1-beta"),
        "{refused}"
    );
}

/// A write returns what the sidecar holds afterwards, so a rating another app set since the
/// last read reaches the caller along with the change it just made.
#[test]
fn a_write_returns_the_merged_sidecar() {
    let dir = TempDir::new("write-returns");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    xmp::write(&asset, &add(&["Dog"])).unwrap();
    exiftool(
        &[
            "-overwrite_original",
            "-XMP-xmp:Rating=5",
            "-XMP-dc:Subject+=Cat",
        ],
        &asset.sidecar_path(),
    );
    let after = xmp::write(
        &asset,
        &SidecarChange {
            flag: Some(Flag::Picked),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!((after.rating, after.flag), (rating(5), Flag::Picked));
    assert_eq!(shown(&after), ["Cat", "Dog"]);
    assert_eq!(after, xmp::read(&asset).unwrap());
    let unchanged = xmp::write(&asset, &SidecarChange::default()).unwrap();
    assert_eq!(
        unchanged, after,
        "a write that changes nothing still reports the truth"
    );
}

#[test]
fn a_change_that_leaves_the_document_as_it_is_writes_nothing() {
    let dir = TempDir::new("noop");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    xmp::write(&asset, &SidecarChange::default()).unwrap();
    assert_eq!(dir.entries(), ["IMG_4002.JPG"]);
}

#[test]
fn read_prefers_the_sidecar_over_the_embedded_packet() {
    let dir = TempDir::new("prefer");
    let asset = single(dir.copy_raw_fixture("DSC00294.ARW"));
    let embedded = embedded_xmp(&raw_fixture("DSC00294.ARW")).unwrap().unwrap();
    let embedded_rated = embedded.replace("<xmp:Rating>0<", "<xmp:Rating>5<");
    assert_ne!(embedded, embedded_rated);

    assert_eq!(
        xmp::read(&asset).unwrap().rating,
        Rating::UNRATED,
        "embedded packet"
    );
    fs::write(asset.sidecar_path(), &embedded_rated).unwrap();
    assert_eq!(xmp::read(&asset).unwrap().rating, rating(5), "sidecar wins");
}

#[test]
fn read_without_sidecar_or_packet_is_empty() {
    let dir = TempDir::new("empty");
    let path = dir.path().join("nothing.png");
    fs::write(&path, []).unwrap();
    let asset = single(path);
    let sidecar = xmp::read(&asset).unwrap();
    assert_eq!(
        (sidecar.rating, sidecar.flag),
        (Rating::UNRATED, Flag::None)
    );
    assert_eq!(sidecar.edits.unwrap(), EditParams::default());
}

/// Writers that each open their own handles, as two processes would, never lose each other's
/// property: every round ends with all three.
#[test]
fn concurrent_writers_to_one_sidecar_keep_every_update() {
    let dir = TempDir::new("race");
    let asset = single(dir.copy_raw_fixture("P8020007.ORF"));
    for round in 0..40u8 {
        let _ = fs::remove_file(asset.sidecar_path());
        let stars = rating(round % 5 + 1);
        let mut edits = EditParams::default();
        edits.tone.enabled = true;
        edits.tone.params.exposure_ev = f32::from(round) / 8.0;
        let changes = [
            SidecarChange {
                rating: Some(stars),
                ..SidecarChange::default()
            },
            SidecarChange {
                flag: Some(Flag::Picked),
                ..SidecarChange::default()
            },
            SidecarChange {
                edits: Some(edits.clone()),
                ..SidecarChange::default()
            },
        ];
        let barrier = std::sync::Barrier::new(changes.len());
        thread::scope(|scope| {
            for change in &changes {
                let (asset, barrier) = (&asset, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    xmp::write(asset, change).unwrap();
                });
            }
        });
        let read = xmp::read(&asset).unwrap();
        assert_eq!(
            (read.rating, read.flag),
            (stars, Flag::Picked),
            "round {round}"
        );
        assert_eq!(read.edits.unwrap(), edits, "round {round}");
    }
    assert_eq!(
        dir.entries(),
        ["P8020007.ORF", "P8020007.xmp"],
        "no lock or temp files"
    );
}

#[cfg(unix)]
#[test]
fn a_symlinked_sidecar_is_written_through_to_its_target() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new("symlink");
    fs::create_dir(dir.path().join("synced")).unwrap();
    let target = dir.path().join("synced/real.xmp");
    let asset = single(dir.copy_raw_fixture("P8020007.ORF"));
    fs::write(&target, bound_to_source(ELEMENT_FORM, &asset)).unwrap();
    symlink("synced/real.xmp", dir.path().join("hop.xmp")).unwrap();
    symlink("hop.xmp", asset.sidecar_path()).unwrap();

    xmp::write(&asset, &full_change()).unwrap();

    for link in [asset.sidecar_path(), dir.path().join("hop.xmp")] {
        let kind = fs::symlink_metadata(&link).unwrap().file_type();
        assert!(kind.is_symlink(), "{} is still a link", link.display());
    }
    let written = fs::read_to_string(&target).unwrap();
    assert!(fs::symlink_metadata(&target).unwrap().is_file());
    assert!(
        written.contains("<crs:Exposure2012>+0.30</crs:Exposure2012>"),
        "{written}"
    );
    let read = xmp::read(&asset).unwrap();
    assert_eq!((read.rating, read.flag), (rating(4), Flag::Picked));
    let mut synced: Vec<String> = fs::read_dir(dir.path().join("synced"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    synced.sort();
    assert_eq!(
        synced,
        ["real.xmp"],
        "the temp file was renamed beside the target"
    );
}

#[cfg(unix)]
#[test]
fn a_dangling_sidecar_link_creates_its_target() {
    let dir = TempDir::new("dangling");
    let asset = single(dir.copy_raw_fixture("P8020007.ORF"));
    std::os::unix::fs::symlink("elsewhere.xmp", asset.sidecar_path()).unwrap();
    xmp::write(&asset, &full_change()).unwrap();
    assert!(
        fs::symlink_metadata(asset.sidecar_path())
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let target =
        xmp::parse(&fs::read_to_string(dir.path().join("elsewhere.xmp")).unwrap()).unwrap();
    assert_eq!(target.rating, rating(4));
}

#[test]
fn a_change_to_a_photo_that_is_gone_is_refused_and_leaves_the_sidecar_as_it_was() {
    for has_sidecar in [false, true] {
        let dir = TempDir::new("gone");
        let asset = single(photo(&dir, "DSC00294.ARW"));
        let sidecar = has_sidecar.then(|| dir.copy_raw_fixture("DSC00294.xmp"));
        fs::remove_file(asset.primary().path()).unwrap();
        let before = dir.entries();
        let error = xmp::write(&asset, &full_change()).unwrap_err();
        assert!(
            matches!(&error, XmpError::Io { path, .. } if path == asset.primary().path()),
            "{error}"
        );
        assert_eq!(dir.entries(), before);
        if let Some(sidecar) = sidecar {
            let original = fs::read(raw_fixture("DSC00294.xmp")).unwrap();
            assert_eq!(fs::read(sidecar).unwrap(), original);
        }
    }
}

#[cfg(unix)]
#[test]
fn write_keeps_the_sidecar_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("perms");
    let sidecar = dir.copy_raw_fixture("DSC00294.xmp");
    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o640)).unwrap();
    xmp::write(&single(photo(&dir, "DSC00294.ARW")), &full_change()).unwrap();
    let mode = fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o640);
}

fn exiftool(args: &[&str], file: &Path) {
    let output = Command::new("exiftool")
        .args(args)
        .arg(file)
        .output()
        .expect("exiftool must be installed for the interoperability test");
    assert!(
        output.status.success(),
        "exiftool failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn crema_properties_survive_an_exiftool_rewrite() {
    let dir = TempDir::new("exiftool");
    let sidecar = dir.path().join("lr.xmp");
    fs::write(&sidecar, xmp_fixture(LIGHTROOM)).unwrap();
    let asset = single(photo(&dir, "lr.ARW"));
    xmp::write(&asset, &full_change()).unwrap();
    let crema_written = fs::read_to_string(&sidecar).unwrap();

    exiftool(&["-overwrite_original", "-XMP-xmp:Rating=3"], &sidecar);

    let rewritten = fs::read_to_string(&sidecar).unwrap();
    assert_ne!(
        rewritten, crema_written,
        "exiftool re-serialized the document"
    );
    let read = xmp::read(&asset).unwrap();
    assert_eq!(read.rating, rating(3));
    assert_eq!(read.flag, Flag::Picked);
    assert_eq!(read.edits.unwrap(), sample_edits());

    xmp::write(
        &asset,
        &SidecarChange {
            flag: Some(Flag::Rejected),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let after = fs::read_to_string(&sidecar).unwrap();
    assert_eq!(rewritten.matches("picked").count(), 1);
    assert_eq!(after, rewritten.replacen("picked", "rejected", 1));
}

fn paths(texts: &[&str]) -> BTreeSet<KeywordPath> {
    texts
        .iter()
        .map(|text| KeywordPath::parse(text).unwrap())
        .collect()
}

/// Every keyword any document in these tests holds, so `keywords` can mean "exactly these".
const UNIVERSE: &[&str] = &[
    "Animals",
    "Animals > Dog",
    "Animals > Cat",
    "Dog",
    "Cat",
    "Beach",
    "Salt & Pepper",
    "Sunset",
    "Places > Italy > Rome",
    "A > B > C",
    "A > D",
    "Loose",
    "Embedded",
    "Trips > Embedded",
    "R&D > <Lab",
];

/// The change that leaves exactly `texts` stored: it adds them and removes every other
/// keyword a test document can hold.
fn keywords(texts: &[&str]) -> SidecarChange {
    SidecarChange {
        keywords: exactly(texts),
        ..SidecarChange::default()
    }
}

fn exactly(texts: &[&str]) -> KeywordChange {
    let add = paths(texts);
    let remove = paths(UNIVERSE).difference(&add).cloned().collect();
    KeywordChange { add, remove }
}

fn add(texts: &[&str]) -> SidecarChange {
    SidecarChange {
        keywords: KeywordChange {
            add: paths(texts),
            remove: BTreeSet::new(),
        },
        ..SidecarChange::default()
    }
}

fn remove(texts: &[&str]) -> SidecarChange {
    SidecarChange {
        keywords: KeywordChange {
            add: BTreeSet::new(),
            remove: paths(texts),
        },
        ..SidecarChange::default()
    }
}

fn shown(sidecar: &xmp::Sidecar) -> Vec<String> {
    sidecar.keywords.iter().map(ToString::to_string).collect()
}

/// The bags as the Adobe XMP SDK lays them out, for a property line indented by `indent`.
fn bag(indent: &str, qname: &str, items: &[&str]) -> String {
    let mut out = format!("\n{indent}<{qname}>\n{indent} <rdf:Bag>");
    for item in items {
        out.push_str(&format!("\n{indent}  <rdf:li>{item}</rdf:li>"));
    }
    out.push_str(&format!("\n{indent} </rdf:Bag>\n{indent}</{qname}>"));
    out
}

/// Element form with both keyword bags as Lightroom writes them: every level of a path in
/// `dc:subject`, and the paths in `lr:hierarchicalSubject`. Prefixes are non-canonical.
const KEYWORDED: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:d="http://purl.org/dc/elements/1.1/"
    xmlns:l="http://ns.adobe.com/lightroom/1.0/"
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
   xmp:Rating="3">
   <d:subject>
    <rdf:Bag>
     <rdf:li>Animals</rdf:li>
     <rdf:li>Dog</rdf:li>
     <rdf:li>Beach</rdf:li>
     <rdf:li>Salt &amp; Pepper</rdf:li>
    </rdf:Bag>
   </d:subject>
   <l:hierarchicalSubject>
    <rdf:Bag>
     <rdf:li>Animals|Dog</rdf:li>
     <rdf:li>Beach</rdf:li>
    </rdf:Bag>
   </l:hierarchicalSubject>
   <d:format>image/jpeg</d:format>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
"#;

#[test]
fn keywords_read_from_both_bags_through_namespace_uris() {
    let sidecar = xmp::parse(KEYWORDED).unwrap();
    assert_eq!(
        shown(&sidecar),
        ["Animals > Dog", "Beach", "Salt & Pepper"],
        "Animals and Dog are levels of Animals|Dog; Salt & Pepper is flat"
    );
    assert_eq!(sidecar.rating, rating(3));
}

#[test]
fn without_a_hierarchy_every_subject_entry_is_a_flat_keyword() {
    let doc = KEYWORDED.replace(
        &KEYWORDED[KEYWORDED.find("   <l:hierarchicalSubject>").unwrap()
            ..KEYWORDED.find("   <d:format>").unwrap()],
        "",
    );
    assert_eq!(
        shown(&xmp::parse(&doc).unwrap()),
        ["Animals", "Beach", "Dog", "Salt & Pepper"]
    );
}

#[test]
fn keyword_entries_that_are_not_keywords_are_skipped_when_read_and_kept_when_written() {
    let doc = KEYWORDED
        .replace("<rdf:li>Beach</rdf:li>\n     <rdf:li>Salt", "<rdf:li>Smith, John</rdf:li>\n     <rdf:li>  </rdf:li>\n     <rdf:li><rdf:Bag/></rdf:li>\n     <rdf:li/>\n     <rdf:li>Salt")
        .replace("<rdf:li>Beach</rdf:li>\n    </rdf:Bag>\n   </l:", "<rdf:li>A||B</rdf:li>\n     <rdf:li>Trip<!-- c -->s|<![CDATA[Rome]]></rdf:li>\n    </rdf:Bag>\n   </l:");
    assert_eq!(
        shown(&xmp::parse(&doc).unwrap()),
        ["Animals > Dog", "Salt & Pepper", "Trips > Rome"]
    );

    let patched = xmp::patch(&doc, &add(&["Sunset"])).unwrap();
    assert_well_formed(&patched);
    assert_eq!(
        shown(&xmp::parse(&patched).unwrap()),
        ["Animals > Dog", "Salt & Pepper", "Sunset", "Trips > Rome"]
    );
    let subject =
        &patched[patched.find("<d:subject>").unwrap()..patched.find("</d:subject>").unwrap()];
    assert_eq!(
        subject,
        "<d:subject>\n    <rdf:Bag>\n     <rdf:li>Animals</rdf:li>\n     <rdf:li>Dog</rdf:li>\n     <rdf:li>Salt &amp; Pepper</rdf:li>\n     <rdf:li>Sunset</rdf:li>\n     <rdf:li>Trips</rdf:li>\n     <rdf:li>Rome</rdf:li>\n     <rdf:li>Smith, John</rdf:li>\n     <rdf:li><rdf:Bag/></rdf:li>\n    </rdf:Bag>\n   "
    );
    let hier = &patched[patched.find("<l:hierarchicalSubject>").unwrap()
        ..patched.find("</l:hierarchicalSubject>").unwrap()];
    assert!(hier.contains("<rdf:li>A||B</rdf:li>"), "{hier}");
    assert!(
        hier.contains("<rdf:li>Trips|Rome</rdf:li>"),
        "regenerated from what was read: {hier}"
    );
    assert!(!hier.contains("<!-- c -->"), "{hier}");
    assert_eq!(
        xmp::patch(&patched, &add(&["Sunset"])).unwrap(),
        patched,
        "idempotent"
    );
}

/// Keywords another app added while Crema held an older set survive Crema's write, because
/// the change is applied to the document on disk, not to the set Crema last read.
#[test]
fn a_keyword_change_is_applied_to_what_is_on_disk() {
    let dir = TempDir::new("keyword-merge");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    xmp::write(&asset, &add(&["Dog"])).unwrap();
    exiftool(
        &["-overwrite_original", "-XMP-dc:Subject+=Cat"],
        &asset.sidecar_path(),
    );
    xmp::write(&asset, &add(&["Bird"])).unwrap();
    assert_eq!(shown(&xmp::read(&asset).unwrap()), ["Bird", "Cat", "Dog"]);

    exiftool(
        &[
            "-overwrite_original",
            "-XMP-dc:Subject+=Lake",
            "-XMP-lr:HierarchicalSubject+=Places|Lake",
        ],
        &asset.sidecar_path(),
    );
    xmp::write(&asset, &remove(&["Dog"])).unwrap();
    assert_eq!(
        shown(&xmp::read(&asset).unwrap()),
        ["Bird", "Cat", "Places > Lake"]
    );
    xmp::write(&asset, &remove(&["Dog", "Nobody"])).unwrap();
    assert_eq!(
        shown(&xmp::read(&asset).unwrap()),
        ["Bird", "Cat", "Places > Lake"]
    );
}

#[test]
fn later_changes_fold_into_earlier_ones() {
    let first = SidecarChange {
        rating: Some(rating(2)),
        flag: Some(Flag::Picked),
        keywords: KeywordChange {
            add: paths(&["Dog", "Cat"]),
            remove: paths(&["Beach"]),
        },
        ..SidecarChange::default()
    };
    let later = SidecarChange {
        rating: Some(rating(4)),
        keywords: KeywordChange {
            add: paths(&["Beach"]),
            remove: paths(&["Cat"]),
        },
        edits: Some(sample_edits()),
        ..SidecarChange::default()
    };
    let folded = first.clone().then(later);
    assert_eq!(folded.rating, Some(rating(4)));
    assert_eq!(folded.flag, Some(Flag::Picked));
    assert_eq!(folded.edits, Some(sample_edits()));
    assert_eq!(
        folded.keywords,
        KeywordChange {
            add: paths(&["Dog", "Beach"]),
            remove: paths(&["Cat"]),
        }
    );
    assert_eq!(first.clone().then(SidecarChange::default()), first);
    assert_eq!(
        folded.keywords.apply(paths(&["Beach", "Cat", "Tree"])),
        paths(&["Beach", "Dog", "Tree"])
    );
}

/// Inserted text matches the document's line ending and indentation unit, and a new
/// `lr:hierarchicalSubject` lands after an existing `dc:subject`.
#[test]
fn inserted_bags_follow_the_documents_layout_and_order() {
    let crlf = KEYWORDED.replace('\n', "\r\n");
    let patched = xmp::patch(&crlf, &add(&["Sunset"])).unwrap();
    assert!(!patched.contains("\n\n"), "{patched:?}");
    assert_eq!(
        patched.matches('\n').count(),
        patched.matches("\r\n").count()
    );
    assert_eq!(
        shown(&xmp::parse(&patched).unwrap()),
        ["Animals > Dog", "Beach", "Salt & Pepper", "Sunset"]
    );

    let tabbed = KEYWORDED
        .replace("    ", "\t\t\t\t")
        .replace("   ", "\t\t\t")
        .replace("  ", "\t\t")
        .replace("\n ", "\n\t");
    assert!(tabbed.contains("\n\t\t\t<d:subject>"), "{tabbed}");
    let patched = xmp::patch(&tabbed, &add(&["Sunset"])).unwrap();
    assert!(
        patched
            .contains("\n\t\t\t<d:subject>\n\t\t\t\t<rdf:Bag>\n\t\t\t\t\t<rdf:li>Animals</rdf:li>"),
        "{patched}"
    );
    assert!(!patched.contains("\t "), "{patched}");

    let flat_only = KEYWORDED.replace(
        "   <l:hierarchicalSubject>\n    <rdf:Bag>\n     <rdf:li>Animals|Dog</rdf:li>\n     <rdf:li>Beach</rdf:li>\n    </rdf:Bag>\n   </l:hierarchicalSubject>\n",
        "",
    ).replace("<rdf:li>Animals</rdf:li>\n     <rdf:li>Dog</rdf:li>\n     ", "");
    assert_eq!(
        shown(&xmp::parse(&flat_only).unwrap()),
        ["Beach", "Salt & Pepper"]
    );
    let patched = xmp::patch(&flat_only, &add(&["Animals > Dog"])).unwrap();
    assert_well_formed(&patched);
    let dc_end = patched.find("</d:subject>").unwrap();
    let lr = patched.find("<l:hierarchicalSubject>").unwrap();
    assert!(lr > dc_end, "{patched}");
    assert_eq!(
        &patched[dc_end..lr],
        "</d:subject>\n   ",
        "right after it, at the same indent"
    );
    assert!(
        patched.contains("</l:hierarchicalSubject>\n   <d:format>"),
        "{patched}"
    );
    assert_eq!(
        shown(&xmp::parse(&patched).unwrap()),
        ["Animals > Dog", "Beach", "Salt & Pepper"]
    );
}

#[test]
fn a_seq_or_an_attribute_also_holds_keywords() {
    let seq = KEYWORDED.replace("rdf:Bag>", "rdf:Seq>");
    assert_eq!(
        shown(&xmp::parse(&seq).unwrap()),
        ["Animals > Dog", "Beach", "Salt & Pepper"]
    );
    let attribute = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" dc:subject="Dog"/></rdf:RDF>"#;
    assert_eq!(shown(&xmp::parse(attribute).unwrap()), ["Dog"]);
}

#[test]
fn empty_bags_and_elements_read_as_no_keywords() {
    for (bag, label) in [
        ("<d:subject><rdf:Bag/></d:subject>", "empty bag"),
        (
            "<d:subject>\n    <rdf:Bag>\n    </rdf:Bag>\n   </d:subject>",
            "bag without items",
        ),
        ("<d:subject/>", "empty element"),
    ] {
        let start = KEYWORDED.find("<d:subject>").unwrap();
        let end = KEYWORDED.find("<d:format>").unwrap();
        let doc = format!("{}{bag}\n   {}", &KEYWORDED[..start], &KEYWORDED[end..]);
        assert!(xmp::parse(&doc).unwrap().keywords.is_empty(), "{label}");
        assert_well_formed(&doc);
        let patched = xmp::patch(&doc, &keywords(&["Sunset"])).unwrap();
        assert_well_formed(&patched);
        assert_eq!(shown(&xmp::parse(&patched).unwrap()), ["Sunset"], "{label}");
        assert_eq!(
            patched.matches("subject>").count(),
            2,
            "{label}: one element"
        );
    }
}

#[test]
fn documents_without_keywords_read_none() {
    assert!(
        xmp::parse(&xmp_fixture(LIGHTROOM))
            .unwrap()
            .keywords
            .is_empty()
    );
    assert!(xmp::parse(ELEMENT_FORM).unwrap().keywords.is_empty());
}

#[test]
fn keywords_insert_as_elements_into_lightroom_attribute_form() {
    let original = xmp_fixture(LIGHTROOM);
    let patched = xmp::patch(&original, &keywords(&["Animals > Dog", "Sunset"])).unwrap();
    let anchor = r#"crs:AlreadyApplied="False""#;
    let expected = original.replacen(
        &format!("{anchor}>"),
        &format!(
            "{anchor}\n   xmlns:lr=\"http://ns.adobe.com/lightroom/1.0/\">{}{}",
            bag("   ", "dc:subject", &["Animals", "Dog", "Sunset"]),
            bag("   ", "lr:hierarchicalSubject", &["Animals|Dog", "Sunset"]),
        ),
        1,
    );
    assert_eq!(patched, expected, "dc: is reused, lr: is declared");
    assert_well_formed(&patched);
    assert_eq!(
        shown(&xmp::parse(&patched).unwrap()),
        ["Animals > Dog", "Sunset"]
    );
}

#[test]
fn flat_keywords_alone_write_no_hierarchy() {
    let original = xmp_fixture(LIGHTROOM);
    let patched = xmp::patch(&original, &keywords(&["Sunset", "Beach"])).unwrap();
    let anchor = "crs:AlreadyApplied=\"False\">";
    assert_eq!(
        patched,
        original.replacen(
            anchor,
            &format!("{anchor}{}", bag("   ", "dc:subject", &["Beach", "Sunset"])),
            1
        )
    );
    assert!(!patched.contains("lightroom"));
}

#[test]
fn existing_bags_are_replaced_in_place() {
    let patched = xmp::patch(KEYWORDED, &keywords(&["Animals > Cat", "Beach"])).unwrap();
    let expected = KEYWORDED
        .replace(
            "     <rdf:li>Dog</rdf:li>\n     <rdf:li>Beach</rdf:li>\n     <rdf:li>Salt &amp; Pepper</rdf:li>",
            "     <rdf:li>Cat</rdf:li>\n     <rdf:li>Beach</rdf:li>",
        )
        .replace("<rdf:li>Animals|Dog</rdf:li>", "<rdf:li>Animals|Cat</rdf:li>");
    assert_eq!(patched, expected);
    assert!(!patched.contains("xmlns:dc="), "reuses the d: prefix");
}

#[test]
fn an_existing_hierarchy_keeps_listing_keywords_once_all_are_flat() {
    let patched = xmp::patch(KEYWORDED, &keywords(&["Sunset"])).unwrap();
    assert!(patched.contains("<l:hierarchicalSubject>\n    <rdf:Bag>\n     <rdf:li>Sunset</rdf:li>\n    </rdf:Bag>\n   </l:hierarchicalSubject>"), "{patched}");
    assert_eq!(shown(&xmp::parse(&patched).unwrap()), ["Sunset"]);
}

#[test]
fn removing_every_keyword_leaves_empty_bags() {
    let patched = xmp::patch(KEYWORDED, &keywords(&[])).unwrap();
    assert!(
        patched.contains("<d:subject>\n    <rdf:Bag/>\n   </d:subject>"),
        "{patched}"
    );
    assert!(
        patched.contains("<l:hierarchicalSubject>\n    <rdf:Bag/>\n   </l:hierarchicalSubject>")
    );
    assert_well_formed(&patched);
    assert!(xmp::parse(&patched).unwrap().keywords.is_empty());

    let original = xmp_fixture(LIGHTROOM);
    assert_eq!(
        xmp::patch(&original, &keywords(&[])).unwrap(),
        original.replacen(
            "crs:AlreadyApplied=\"False\">",
            "crs:AlreadyApplied=\"False\">\n   <dc:subject>\n    <rdf:Bag/>\n   </dc:subject>",
            1
        ),
        "an empty set still states that there are none"
    );
}

#[test]
fn a_self_closing_description_opens_to_take_the_bags() {
    let doc = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  <rdf:Description rdf:about=\"\"/>\n </rdf:RDF>\n</x:xmpmeta>\n";
    let patched = xmp::patch(doc, &keywords(&["Animals > Dog"])).unwrap();
    let expected = format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  <rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:lr=\"http://ns.adobe.com/lightroom/1.0/\">{}{}\n  </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n",
        bag("   ", "dc:subject", &["Animals", "Dog"]),
        bag("   ", "lr:hierarchicalSubject", &["Animals|Dog"]),
    );
    assert_eq!(patched, expected);

    let spaced = doc.replace("\"\"/>", "\"\" />");
    let patched = xmp::patch(&spaced, &full_change_with_keywords()).unwrap();
    assert_well_formed(&patched);
    let read = xmp::parse(&patched).unwrap();
    assert_eq!((read.rating, read.flag), (rating(4), Flag::Picked));
    assert_eq!(shown(&read), ["Animals > Dog", "Sunset"]);
    assert!(
        patched.contains("crema:Edits=\""),
        "text stays in attributes"
    );
}

fn full_change_with_keywords() -> SidecarChange {
    SidecarChange {
        keywords: exactly(&["Animals > Dog", "Sunset"]),
        ..full_change()
    }
}

#[test]
fn a_subject_in_attribute_form_moves_to_an_element() {
    let doc = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" dc:subject="Dog" dc:format="image/jpeg"/></rdf:RDF></x:xmpmeta>"#;
    let patched = xmp::patch(doc, &keywords(&["Dog", "Cat"])).unwrap();
    assert_eq!(
        patched,
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" dc:format="image/jpeg">{}
</rdf:Description></rdf:RDF></x:xmpmeta>"#,
            bag(" ", "dc:subject", &["Cat", "Dog"])
        )
    );
    assert_well_formed(&patched);
    assert_eq!(shown(&xmp::parse(&patched).unwrap()), ["Cat", "Dog"]);
    assert_eq!(
        xmp::patch(&patched, &keywords(&["Dog", "Cat"])).unwrap(),
        patched
    );
}

#[test]
fn a_bag_without_an_rdf_prefix_in_scope_declares_its_own() {
    let doc = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <RDF xmlns="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <Description xmlns:rdf="urn:not-rdf" rdf:about=""/>
 </RDF>
</x:xmpmeta>
"#;
    let patched = xmp::patch(doc, &keywords(&["Dog"])).unwrap();
    assert!(
        patched.contains("<rdf:Bag xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">"),
        "{patched}"
    );
    assert!(patched.contains("</Description>"), "{patched}");
    assert_well_formed(&patched);
    assert_eq!(shown(&xmp::parse(&patched).unwrap()), ["Dog"]);
}

#[test]
fn keyword_text_is_escaped() {
    let change = SidecarChange {
        keywords: exactly(&["R&D > <Lab"]),
        ..SidecarChange::default()
    };
    let patched = xmp::patch(&xmp_fixture(LIGHTROOM), &change).unwrap();
    assert!(
        patched.contains("<rdf:li>R&amp;D|&lt;Lab</rdf:li>"),
        "{patched}"
    );
    assert_well_formed(&patched);
    assert_eq!(shown(&xmp::parse(&patched).unwrap()), ["R&D > <Lab"]);
}

#[test]
fn patching_keywords_is_idempotent_and_leaves_other_properties_alone() {
    for original in [
        xmp_fixture(LIGHTROOM),
        ELEMENT_FORM.to_string(),
        KEYWORDED.to_string(),
        format!("\u{FEFF}{ELEMENT_FORM}"),
        String::from(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about=""/></rdf:RDF></x:xmpmeta>"#,
        ),
    ] {
        let before = xmp::parse(&original).unwrap();
        let change = keywords(&["Places > Italy > Rome", "Sunset"]);
        let once = xmp::patch(&original, &change).unwrap();
        assert_eq!(xmp::patch(&once, &change).unwrap(), once);
        let after = xmp::parse(&once).unwrap();
        assert_eq!(shown(&after), ["Places > Italy > Rome", "Sunset"]);
        assert_eq!((after.rating, after.flag), (before.rating, before.flag));
        let after_keywords = shown(&after);
        assert_eq!(after.edits.unwrap(), before.edits.unwrap());
        assert!(!once.contains("crema:Version") || original.contains("Version"));
        let rated = xmp::patch(
            &once,
            &SidecarChange {
                rating: Some(rating(2)),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        assert_eq!(shown(&xmp::parse(&rated).unwrap()), after_keywords);
    }
}

#[test]
fn a_bom_document_takes_keywords_without_shifting() {
    for original in [xmp_fixture(LIGHTROOM), KEYWORDED.to_string()] {
        let plain = xmp::patch(&original, &keywords(&["Animals > Dog"])).unwrap();
        let bom = xmp::patch(
            &format!("\u{FEFF}{original}"),
            &keywords(&["Animals > Dog"]),
        )
        .unwrap();
        assert_eq!(bom, format!("\u{FEFF}{plain}"));
        assert_eq!(shown(&xmp::parse(&bom).unwrap()), ["Animals > Dog"]);
    }
}

fn check_keyword_changes(original: &str) {
    let once = xmp::patch(original, &full_change_with_keywords()).unwrap();
    assert_well_formed(&once);
    let read = xmp::parse(&once).unwrap();
    assert_eq!(shown(&read), ["Animals > Dog", "Sunset"]);
    assert_eq!((read.rating, read.flag), (rating(4), Flag::Picked));
    assert_eq!(
        once,
        xmp::patch(&once, &full_change_with_keywords()).unwrap()
    );
    for set in [&["Beach"][..], &[][..], &["A > B > C", "A > D"][..]] {
        let again = xmp::patch(&once, &keywords(set)).unwrap();
        assert_well_formed(&again);
        assert_eq!(xmp::parse(&again).unwrap().keywords, paths(set), "{set:?}");
    }
}

/// `doc` with its `dc:subject` and `lr:hierarchicalSubject` elements cut out.
fn without_bags(doc: &str) -> String {
    let mut out = doc.to_string();
    for qname in ["dc:subject", "lr:hierarchicalSubject"] {
        let start = out.find(&format!("<{qname}>")).unwrap();
        let close = format!("</{qname}>");
        let end = out.find(&close).unwrap() + close.len();
        out.replace_range(start..end, "");
    }
    out
}

/// `(dc:subject, lr:hierarchicalSubject)` as exiftool reads them, one string per item.
fn exiftool_keywords(file: &Path) -> (Vec<String>, Vec<String>) {
    let output = Command::new("exiftool")
        .args([
            "-s3",
            "-f",
            "-sep",
            "##",
            "-XMP-dc:Subject",
            "-XMP-lr:HierarchicalSubject",
        ])
        .arg(file)
        .output()
        .expect("exiftool must be installed for the interoperability test");
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let mut lines = text.lines().map(|line| {
        if line == "-" {
            Vec::new()
        } else {
            line.split("##").map(str::to_string).collect()
        }
    });
    (lines.next().unwrap(), lines.next().unwrap())
}

#[test]
fn exiftool_reads_back_the_keywords_crema_writes() {
    let dir = TempDir::new("exiftool-keywords");
    let asset = single(photo(&dir, "lr.ARW"));
    fs::write(asset.sidecar_path(), xmp_fixture(LIGHTROOM)).unwrap();
    xmp::write(
        &asset,
        &keywords(&["Animals > Dog", "Places > Italy > Rome", "Sunset"]),
    )
    .unwrap();
    assert_eq!(
        exiftool_keywords(&asset.sidecar_path()),
        (
            vec![
                "Animals".into(),
                "Dog".into(),
                "Places".into(),
                "Italy".into(),
                "Rome".into(),
                "Sunset".into()
            ],
            vec![
                "Animals|Dog".into(),
                "Places|Italy|Rome".into(),
                "Sunset".into()
            ],
        )
    );

    let path = dir.path().join("fresh.png");
    fs::write(&path, []).unwrap();
    let fresh = single(path);
    xmp::write(&fresh, &keywords(&["Salt & Pepper"])).unwrap();
    assert_eq!(
        exiftool_keywords(&fresh.sidecar_path()),
        (vec!["Salt & Pepper".into()], Vec::new())
    );
}

#[test]
fn keywords_exiftool_writes_read_and_patch_in_place() {
    let dir = TempDir::new("exiftool-written");
    let asset = single(photo(&dir, "lr.ARW"));
    fs::write(asset.sidecar_path(), xmp_fixture(LIGHTROOM)).unwrap();
    xmp::write(&asset, &full_change()).unwrap();
    exiftool(
        &[
            "-overwrite_original",
            "-XMP-dc:Subject=Animals",
            "-XMP-dc:Subject=Dog",
            "-XMP-dc:Subject=Loose",
            "-XMP-lr:HierarchicalSubject=Animals|Dog",
        ],
        &asset.sidecar_path(),
    );
    let rewritten = fs::read_to_string(asset.sidecar_path()).unwrap();
    assert_well_formed(&rewritten);
    let read = xmp::read(&asset).unwrap();
    assert_eq!(shown(&read), ["Animals > Dog", "Loose"]);
    assert_eq!(read.flag, Flag::Picked, "crema: survives exiftool");

    xmp::write(&asset, &keywords(&["Animals > Cat", "Loose"])).unwrap();
    let after = fs::read_to_string(asset.sidecar_path()).unwrap();
    assert_well_formed(&after);
    assert_eq!(
        without_bags(&after),
        without_bags(&rewritten),
        "only the bags changed"
    );
    assert_eq!(
        exiftool_keywords(&asset.sidecar_path()),
        (
            vec!["Animals".into(), "Cat".into(), "Loose".into()],
            vec!["Animals|Cat".into(), "Loose".into()],
        )
    );
    let read = xmp::read(&asset).unwrap();
    assert_eq!(shown(&read), ["Animals > Cat", "Loose"]);
    assert_eq!((read.rating, read.flag), (rating(4), Flag::Picked));
    xmp::write(&asset, &keywords(&["Animals > Cat", "Loose"])).unwrap();
    assert_eq!(
        fs::read_to_string(asset.sidecar_path()).unwrap(),
        after,
        "idempotent"
    );
}

#[test]
fn keywords_read_from_the_embedded_packet_without_a_sidecar() {
    let dir = TempDir::new("embedded-keywords");
    let jpeg = dir.path().join("embedded.jpg");
    image::RgbImage::new(8, 8).save(&jpeg).unwrap();
    exiftool(
        &[
            "-overwrite_original",
            "-XMP-xmp:Rating=1",
            "-XMP-dc:Subject=Embedded",
            "-XMP-lr:HierarchicalSubject=Trips|Embedded",
        ],
        &jpeg,
    );
    let bytes = fs::read(&jpeg).unwrap();
    let asset = crema_core::group_into_assets([jpeg.clone()]).remove(0);
    assert!(!asset.sidecar_path().exists());
    let original = xmp::read(&asset).unwrap();
    assert_eq!(shown(&original), ["Trips > Embedded"]);
    assert_eq!(original.rating, rating(1));

    let change = SidecarChange {
        rating: Some(rating(4)),
        ..SidecarChange::default()
    };
    xmp::write(&asset, &change).unwrap();
    let saved = dir.path().join("embedded.jpg.xmp");
    let sidecar = fs::read_to_string(&saved).unwrap();
    assert_well_formed(&sidecar);
    let read = xmp::parse(&sidecar).unwrap();
    assert_eq!(read.rating, rating(4));
    assert_eq!(read.keywords, original.keywords);
    xmp::write(&asset, &change).unwrap();
    assert_eq!(fs::read_to_string(saved).unwrap(), sidecar);
    assert!(!dir.path().join("embedded.xmp").exists());
    assert_eq!(fs::read(jpeg).unwrap(), bytes);
}

#[test]
fn reading_a_sidecar_says_whether_its_edits_may_be_replaced() {
    assert_eq!(xmp::parse(ELEMENT_FORM).unwrap().edits_lock(), None);

    let newer = xmp::parse(&ELEMENT_FORM.replace("<c:Version>1<", "<c:Version>4<")).unwrap();
    assert_eq!(newer.edits_lock(), Some(EditsLock::Newer("4".into())));
    assert_eq!(
        newer.edits.as_ref().unwrap().tone.params.exposure_ev,
        0.5,
        "a newer Crema's edits still show as far as this version reads them"
    );
    let named = xmp::parse(&ELEMENT_FORM.replace("<c:Version>1<", "<c:Version>2.1-beta<"))
        .unwrap()
        .edits_lock();
    assert_eq!(named, Some(EditsLock::Newer("2.1-beta".into())));

    let broken = ELEMENT_FORM.replace("exposure_ev = 0.5", "exposure_ev = = broken");
    let lock = xmp::parse(&broken).unwrap().edits_lock();
    assert!(
        matches!(lock, Some(EditsLock::Unreadable(EditsError::Malformed(_)))),
        "{lock:?}"
    );

    for doc in [
        ELEMENT_FORM.replace("<c:Version>1<", "<c:Version>4<"),
        broken,
    ] {
        let lock = xmp::parse(&doc).unwrap().edits_lock().unwrap();
        let XmpError::EditsLocked(refused) = xmp::patch(&doc, &full_change()).unwrap_err() else {
            panic!("a refusal of the edits");
        };
        assert_eq!(refused, lock, "reading and writing agree on the lock");
    }
}

#[test]
fn every_version_property_protects_newer_edits() {
    for versions in [
        "<c:Version>1</c:Version><c:Version>4</c:Version>",
        "<c:Version>4</c:Version><c:Version>1</c:Version>",
        "<c:Version><rdf:value>4</rdf:value></c:Version>",
        "<c:Version>1</c:Version><c:Version>future</c:Version>",
    ] {
        let doc = ELEMENT_FORM.replace("<c:Version>1</c:Version>", versions);
        assert!(
            xmp::parse(&doc).unwrap().edits_lock().is_some(),
            "{versions}"
        );
        assert!(
            matches!(
                xmp::patch(&doc, &full_change()),
                Err(XmpError::EditsLocked(_))
            ),
            "{versions}"
        );
        let flagged = xmp::patch(
            &doc,
            &SidecarChange {
                flag: Some(Flag::Picked),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        assert!(
            flagged.contains(versions),
            "version bytes changed: {flagged}"
        );
        assert!(flagged.contains("<c:Flag>picked</c:Flag>"), "{flagged}");
        assert!(
            xmp::parse(&flagged).unwrap().edits_lock().is_some(),
            "{flagged}"
        );
    }
}

#[test]
fn known_version_properties_still_allow_edits() {
    for versions in [
        "<c:Version>0</c:Version><c:Version>1</c:Version>",
        "<c:Version>1</c:Version><c:Version>1</c:Version>",
    ] {
        let doc = ELEMENT_FORM.replace("<c:Version>1</c:Version>", versions);
        assert!(
            xmp::parse(&doc).unwrap().edits_lock().is_none(),
            "{versions}"
        );
        assert!(xmp::patch(&doc, &full_change()).is_ok(), "{versions}");
    }
}

#[test]
fn patching_metadata_never_changes_a_protected_source_owner() {
    let asset = single(PathBuf::from("/p/A.ORF"));
    let doc = bound_to_source(ELEMENT_FORM, &asset);
    let patched = xmp::patch(&doc, &full_change()).unwrap();
    assert!(patched.contains("owner:SourceFile=\"name:a.orf\""));
    assert!(!patched.contains("crema:SourceFile"));
    assert_eq!(xmp::parse(&patched).unwrap().edits.unwrap(), sample_edits());
}

#[test]
fn a_renamed_stem_owner_is_refused_until_a_full_name_explicitly_reassigns_it() {
    let dir = TempDir::new("different-source");
    let a = single(dir.copy_raw_fixture("P8020007.ORF"));
    xmp::write(&a, &full_change()).unwrap();
    let bytes = fs::read(a.sidecar_path()).unwrap();
    let b_path = dir.path().join("Other.ORF");
    fs::copy(a.primary().path(), &b_path).unwrap();
    let b = single(b_path.clone());
    fs::write(b.sidecar_path(), &bytes).unwrap();
    assert!(matches!(xmp::read(&b), Err(XmpError::SourceMismatch(_))));
    assert!(matches!(
        xmp::write(&b, &full_change()),
        Err(XmpError::SourceMismatch(_))
    ));
    assert_eq!(fs::read(b.sidecar_path()).unwrap(), bytes);

    let assigned = Asset::Single {
        file: File::new(b_path).unwrap(),
        sidecar: SidecarName::FileName,
    };
    fs::rename(b.sidecar_path(), assigned.sidecar_path()).unwrap();
    assert_eq!(xmp::read(&assigned).unwrap().edits.unwrap(), sample_edits());
    xmp::write(
        &assigned,
        &SidecarChange {
            rating: Some(rating(2)),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let rebound = fs::read_to_string(assigned.sidecar_path()).unwrap();
    assert!(
        rebound.contains("SourceFile=\"name:other.orf\""),
        "{rebound}"
    );
    assert!(!rebound.contains("name:p8020007.orf"), "{rebound}");
    assert_eq!(xmp::read(&assigned).unwrap().edits.unwrap(), sample_edits());
    assert_eq!(fs::read(a.sidecar_path()).unwrap(), bytes);
}

#[cfg(target_os = "linux")]
#[test]
fn source_ownership_round_trips_non_utf8_names_without_guessing() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let dir = TempDir::new("non-utf8-owner");
    let path = dir
        .path()
        .join(OsString::from_vec(b"photo\xff.ORF".to_vec()));
    fs::copy(raw_fixture("P8020007.ORF"), &path).unwrap();
    let asset = single(path);
    xmp::write(&asset, &full_change()).unwrap();
    assert!(
        fs::read_to_string(asset.sidecar_path())
            .unwrap()
            .contains("SourceFile=\"bytes:")
    );
    assert_eq!(xmp::read(&asset).unwrap().edits.unwrap(), sample_edits());
}

/// A sidecar bound to `asset` with `version` and `edits` as given, as an older Crema left it.
fn sidecar_with(asset: &Asset, version: Option<&str>, edits: Option<&str>) -> String {
    let version = version.map_or(String::new(), |v| format!(" crema:Version=\"{v}\""));
    let edits = edits.map_or(String::new(), |e| {
        format!(
            " crema:Edits=\"{}\"",
            e.replace('"', "&quot;").replace('\n', "&#xA;")
        )
    });
    let doc = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:crema="https://crema.photo/ns/1.0/"{version}{edits}/></rdf:RDF></x:xmpmeta>"#
    );
    let doc = bound_to_source(&doc, asset);
    fs::write(asset.sidecar_path(), &doc).unwrap();
    doc
}

fn stored_version(asset: &Asset) -> Option<String> {
    let doc = fs::read_to_string(asset.sidecar_path()).unwrap();
    let at = doc.find("crema:Version=\"")? + "crema:Version=\"".len();
    Some(doc[at..].split('"').next().unwrap().to_string())
}

fn lens_on(asset: &Asset) -> bool {
    xmp::read(asset).unwrap().edits.unwrap().lens.enabled
}

fn change_edits(edits: EditParams) -> SidecarChange {
    SidecarChange {
        edits: Some(edits),
        ..SidecarChange::default()
    }
}

const OLD_TONE: &str = "[tone]\nenabled = true\n\n[tone.params]\nexposure_ev = 1.0\n";

#[test]
fn edits_saved_before_the_lens_existed_read_with_it_off_and_newer_ones_with_it_on() {
    let dir = TempDir::new("lens-read");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    let cases: [(Option<&str>, Option<&str>, bool, &str); 10] = [
        (
            Some("2"),
            Some(OLD_TONE),
            false,
            "version 2 edits that say nothing of the lens",
        ),
        (Some("1"), Some(OLD_TONE), false, "version 1 edits"),
        (None, Some(OLD_TONE), false, "edits with no version"),
        (
            Some("2"),
            Some("[lens]\nenabled = true\n"),
            true,
            "version 2 edits that name the lens",
        ),
        (
            Some("3"),
            Some(OLD_TONE),
            true,
            "version 3 edits with no lens entry",
        ),
        (
            Some("3"),
            Some("[lens]\nenabled = false\n"),
            false,
            "version 3 edits with it off",
        ),
        (
            Some("2"),
            Some("[tone]\nenabled = false\n\n[tone.params]\nexposure_ev = 1.0\n"),
            true,
            "old edits with every section off leave the picture unedited",
        ),
        (Some("2"), None, true, "no edits"),
        (Some("2"), Some(""), true, "empty edits are no edits"),
        (None, None, true, "no version and no edits"),
    ];
    for (version, edits, want, what) in cases {
        sidecar_with(&asset, version, edits);
        assert_eq!(lens_on(&asset), want, "{what}");
    }
}

#[test]
fn a_flag_or_rating_beside_old_edits_leaves_them_old_so_their_lens_stays_off() {
    let dir = TempDir::new("lens-flag");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    for (stored, kept) in [(Some("2"), "2"), (Some("1"), "2"), (None, "2")] {
        sidecar_with(&asset, stored, Some(OLD_TONE));
        xmp::write(
            &asset,
            &SidecarChange {
                flag: Some(Flag::Picked),
                rating: Some(rating(3)),
                keywords: exactly(&["Sunset"]),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        assert_eq!(
            stored_version(&asset).as_deref(),
            Some(kept),
            "from {stored:?}"
        );
        let read = xmp::read(&asset).unwrap();
        assert!(!read.edits.unwrap().lens.enabled, "from {stored:?}");
        assert_eq!(read.flag, Flag::Picked);
    }
}

#[test]
fn rewriting_old_edits_makes_them_version_3_and_keeps_the_lens_the_way_the_picture_had_it() {
    let dir = TempDir::new("lens-rewrite");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    sidecar_with(&asset, Some("2"), Some(OLD_TONE));
    let original = xmp::read(&asset).unwrap().edits.unwrap();
    assert!(!original.lens.enabled);

    let mut edited = original.clone();
    edited.white_balance.enabled = true;
    edited.white_balance.params.temperature_k = 5000.0;
    xmp::write(&asset, &change_edits(edited.clone())).unwrap();
    assert_eq!(stored_version(&asset).as_deref(), Some("3"));
    assert_eq!(
        xmp::read(&asset).unwrap().edits.unwrap(),
        edited,
        "still off"
    );

    xmp::write(&asset, &change_edits(original.clone())).unwrap();
    assert_eq!(
        xmp::read(&asset).unwrap().edits.unwrap(),
        original,
        "undone, still off"
    );

    let mut on = original.clone();
    on.lens.enabled = true;
    xmp::write(&asset, &change_edits(on.clone())).unwrap();
    let doc = fs::read_to_string(asset.sidecar_path()).unwrap();
    assert!(!doc.contains("lens"), "{doc}");
    assert_eq!(xmp::read(&asset).unwrap().edits.unwrap(), on);

    xmp::write(
        &asset,
        &SidecarChange {
            flag: Some(Flag::Rejected),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(
        stored_version(&asset).as_deref(),
        Some("3"),
        "a flag keeps it"
    );
    assert!(lens_on(&asset));
}

#[test]
fn a_picture_never_edited_has_the_lens_on_through_flags_and_edits_alike() {
    let dir = TempDir::new("lens-fresh");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    assert!(lens_on(&asset));

    xmp::write(
        &asset,
        &SidecarChange {
            flag: Some(Flag::Picked),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert_eq!(stored_version(&asset).as_deref(), Some("2"));
    assert!(lens_on(&asset));

    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = 0.5;
    xmp::write(&asset, &change_edits(edits.clone())).unwrap();
    assert_eq!(stored_version(&asset).as_deref(), Some("3"));
    assert_eq!(xmp::read(&asset).unwrap().edits.unwrap(), edits);
    assert!(lens_on(&asset));

    edits.lens.enabled = false;
    xmp::write(&asset, &change_edits(edits.clone())).unwrap();
    assert_eq!(xmp::read(&asset).unwrap().edits.unwrap(), edits);
    xmp::write(
        &asset,
        &SidecarChange {
            rating: Some(rating(2)),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    assert!(!lens_on(&asset), "the off survives a rating");

    xmp::write(&asset, &change_edits(EditParams::default())).unwrap();
    assert!(
        lens_on(&asset),
        "everything undone is the unedited picture again"
    );
    assert_eq!(stored_version(&asset).as_deref(), Some("3"));
}

#[test]
fn an_old_edit_with_the_lens_off_and_nothing_else_set_is_stored_as_just_that() {
    let dir = TempDir::new("lens-only");
    let asset = single(dir.copy_raw_fixture("IMG_4002.JPG"));
    let mut off = EditParams::default();
    off.lens.enabled = false;
    xmp::write(&asset, &change_edits(off.clone())).unwrap();
    let doc = fs::read_to_string(asset.sidecar_path()).unwrap();
    assert!(
        doc.contains("crema:Edits=\"[lens]&#xA;enabled = false&#xA;\""),
        "{doc}"
    );
    assert_eq!(xmp::read(&asset).unwrap().edits.unwrap(), off);
}

#[test]
fn changes_one_after_the_other_are_one_change_and_the_later_wins() {
    let paths = |names: &[&str]| -> BTreeSet<KeywordPath> {
        names
            .iter()
            .map(|n| KeywordPath::parse(n).unwrap())
            .collect()
    };
    let keywords = |add: &[&str], remove: &[&str]| SidecarChange {
        keywords: KeywordChange {
            add: paths(add),
            remove: paths(remove),
        },
        ..SidecarChange::default()
    };
    let rated = |stars| SidecarChange {
        rating: Some(rating(stars)),
        ..SidecarChange::default()
    };
    let all = keywords(&["Beach", "Dog"], &["Old"])
        .then(rated(3))
        .then(keywords(&["Animals > Dog", "Old"], &["Dog"]))
        .then(rated(4));
    assert_eq!(all.rating, Some(rating(4)));
    assert_eq!(all.keywords.add, paths(&["Animals > Dog", "Beach", "Old"]));
    assert_eq!(all.keywords.remove, paths(&["Dog"]));
}

#[test]
fn a_change_for_one_file_is_refused_when_another_takes_the_name_while_the_folder_is_locked() {
    let dir = TempDir::new("xmp-another-file");
    let photo = dir.path().join("a.jpg");
    fs::write(&photo, b"one").unwrap();
    let asset = Asset::Single {
        file: File::new(photo.clone()).unwrap(),
        sidecar: SidecarName::FileName,
    };
    let change = SidecarChange {
        rating: Some(rating(5)),
        ..SidecarChange::default()
    };
    let file = FileStamp::read(&photo).ok();
    let write = |file| {
        let job = Job {
            file,
            ..Job::unbound(&asset, &change)
        };
        xmp::write_batch(&[job]).remove(0)
    };
    let holder = fs::File::open(dir.path()).unwrap();
    holder.lock().unwrap();
    thread::scope(|scope| {
        let waits = scope.spawn(|| write(file));
        thread::sleep(Duration::from_millis(300));
        fs::write(&photo, b"another").unwrap();
        holder.unlock().unwrap();
        let refused = waits.join().unwrap();
        assert!(matches!(refused, Err(XmpError::Replaced(_))), "{refused:?}");
    });
    assert!(!asset.sidecar_path().exists());
    assert_eq!(
        write(FileStamp::read(&photo).ok()).unwrap().rating,
        rating(5)
    );
}

#[test]
fn a_save_keeps_an_unrelated_temporary_file() {
    let dir = TempDir::new("other-temp");
    let other = dir.path().join(".trip.crema-backup.tmp");
    fs::write(&other, b"notes").unwrap();
    fs::File::open(&other)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    write_atomically(&dir.path().join("config.toml"), b"").unwrap();
    assert_eq!(fs::read(other).unwrap(), b"notes");
}

#[test]
fn an_empty_title_preserves_a_creator_and_rights() {
    let doc = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:dc="http://purl.org/dc/elements/1.1/"><rdf:Description><dc:title/><dc:creator><rdf:Seq><rdf:li>Ann</rdf:li></rdf:Seq></dc:creator><dc:rights><rdf:Alt><rdf:li xml:lang="x-default">Owner</rdf:li></rdf:Alt></dc:rights></rdf:Description></rdf:RDF>"#;
    let read = xmp::descriptive(doc);
    assert_eq!(read.creators, ["Ann"]);
    assert_eq!(read.rights.as_deref(), Some("Owner"));
}

#[test]
fn adding_the_owner_never_makes_a_sidecar_too_large_to_reopen() {
    let dir = TempDir::new("sidecar-limit");
    let path = dir.path().join("a.jpg");
    image::RgbImage::new(8, 8).save(&path).unwrap();
    let asset = crema_core::group_into_assets([path]).remove(0);
    let mut original = ELEMENT_FORM.as_bytes().to_vec();
    original.resize(64 << 20, b' ');
    let sidecar = asset.sidecar_path();
    fs::write(&sidecar, &original).unwrap();
    assert_eq!(xmp::read(&asset).unwrap().rating, rating(2));
    let change = SidecarChange {
        rating: Some(rating(4)),
        ..Default::default()
    };
    let result = xmp::write(&asset, &change);
    assert!(matches!(result, Err(XmpError::Io { path, source })
        if path == sidecar && source.kind() == std::io::ErrorKind::FileTooLarge));
    assert!(fs::read(&sidecar).unwrap() == original);
    assert_eq!(dir.entries().len(), 2);
}

#[test]
fn a_replacement_during_batch_staging_is_not_rated() {
    replace_during_staging(Replacement::Photo);
}

#[test]
fn a_cli_rating_does_not_follow_a_name_to_a_different_photo_during_staging() {
    replace_during_staging(Replacement::UnboundPhoto);
}

#[test]
fn staging_preserves_a_new_sidecar_written_by_someone_else() {
    replace_during_staging(Replacement::Sidecar);
}

#[test]
fn a_replacement_at_a_temporary_path_is_neither_published_nor_deleted() {
    replace_during_staging(Replacement::Temporary);
}

#[test]
fn staging_refuses_a_temporary_that_gained_another_name() {
    replace_during_staging(Replacement::Linked);
}

enum Replacement {
    Photo,
    UnboundPhoto,
    Sidecar,
    Linked,
    Temporary,
}

fn replace_during_staging(what: Replacement) {
    let dir = TempDir::new("staged");
    let photo = |name: &str| {
        let path = dir.path().join(name);
        image::RgbImage::new(8, 8).save(&path).unwrap();
        crema_core::group_into_assets(vec![path]).remove(0)
    };
    let (a, b) = (photo("a.jpg"), photo("b.jpg"));
    let change = SidecarChange {
        rating: Some(rating(4)),
        ..Default::default()
    };
    let original = FileStamp::read(a.primary().path()).unwrap();
    let waiting = b.sidecar_path();
    fs::write(&waiting, b"").unwrap();
    thread::scope(|scope| {
        let writer = scope.spawn(|| {
            xmp::write_batch(&[
                Job {
                    file: (!matches!(what, Replacement::UnboundPhoto)).then_some(original),
                    ..Job::unbound(&a, &change)
                },
                Job::unbound(&b, &change),
            ])
        });
        let start = Instant::now();
        let temporary = loop {
            if let Some(name) = dir
                .entries()
                .into_iter()
                .find(|name| name.starts_with(".a.jpg.xmp.crema-"))
            {
                break dir.path().join(name);
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(2));
        };
        let path = a.primary().path();
        match what {
            Replacement::Photo | Replacement::UnboundPhoto => {
                fs::rename(path, dir.path().join("away.jpg")).unwrap();
                image::RgbImage::new(72, 48).save(path).unwrap();
                assert_ne!(FileStamp::read(path).unwrap(), original);
            }
            Replacement::Linked => fs::hard_link(&temporary, dir.path().join("link")).unwrap(),
            Replacement::Temporary => {
                let notes = dir.path().join("my-notes");
                fs::write(&notes, b"unrelated replacement").unwrap();
                fs::rename(notes, &temporary).unwrap();
            }
            Replacement::Sidecar => fs::write(a.sidecar_path(), ELEMENT_FORM).unwrap(),
        }
        fs::write(&waiting, ELEMENT_FORM).unwrap();
        let result = writer.join().unwrap();
        assert!(result[1].is_ok(), "{result:?}");
        let error = result[0].as_ref().unwrap_err();
        match what {
            Replacement::Photo | Replacement::UnboundPhoto => {
                assert!(matches!(error, XmpError::Replaced(p) if p == path));
                assert!(!a.sidecar_path().exists());
                assert!(!temporary.exists());
            }
            Replacement::Linked => {
                assert!(!a.sidecar_path().exists());
                assert_eq!(
                    FileStamp::read(&temporary).unwrap(),
                    FileStamp::read(&dir.path().join("link")).unwrap()
                );
            }
            Replacement::Temporary => {
                assert_eq!(fs::read(&temporary).unwrap(), b"unrelated replacement");
                assert!(!a.sidecar_path().exists());
            }
            Replacement::Sidecar => {
                assert!(matches!(error, XmpError::Outdated(p) if p == &a.sidecar_path()));
                assert_eq!(fs::read_to_string(a.sidecar_path()).unwrap(), ELEMENT_FORM);
                assert!(!temporary.exists());
            }
        }
    });
}

#[test]
fn cleanup_keeps_malformed_names_links_and_active_writes() {
    let dir = TempDir::new("sweep");
    let old = SystemTime::now() - Duration::from_secs(3600);
    let names = [
        ".name.crema-0-1.tmp",
        ".name.crema-1-2-3.tmp",
        ".name.crema-1-.tmp",
        ".name.crema-01-1.tmp",
        ".name.crema-1-+1.tmp",
        ".name.crema--3.tmp",
        "..crema-1-1.tmp",
        "name.crema-1-1.tmp",
        ".name.crema-1-2.tmp.bak",
        ".name.crema-3-2.tmp",
        ".name.crema-3-3.tmp",
    ];
    for name in names {
        let path = dir.path().join(name);
        fs::write(&path, b"private").unwrap();
        fs::File::open(path).unwrap().set_modified(old).unwrap();
    }
    let active = fs::File::open(dir.path().join(".name.crema-3-2.tmp")).unwrap();
    active.lock().unwrap();
    let link = dir.path().join(".name.crema-7-8.tmp");
    std::os::unix::fs::symlink(dir.path().join(names[0]), &link).unwrap();
    let fresh = dir.path().join(".name.crema-7-9.tmp");
    fs::write(&fresh, b"fresh").unwrap();
    write_atomically(&dir.path().join("config"), b"saved").unwrap();
    for name in &names[..names.len() - 1] {
        assert_eq!(
            fs::read(dir.path().join(name)).unwrap(),
            b"private",
            "{name}"
        );
    }
    assert!(!dir.path().join(".name.crema-3-3.tmp").exists());
    assert!(link.is_symlink());
    assert_eq!(fs::read(fresh).unwrap(), b"fresh");
}

#[test]
fn an_unreadable_photo_stamp_refuses_a_write() {
    let dir = TempDir::new("loop");
    let photo = dir.path().join("loop.jpg");
    std::os::unix::fs::symlink(&photo, &photo).unwrap();
    let asset = single(photo.clone());
    let change = SidecarChange {
        rating: Some(rating(2)),
        ..Default::default()
    };
    assert!(matches!(xmp::write(&asset, &change), Err(XmpError::Io {path, ..}) if path == photo));
    assert!(!asset.sidecar_path().exists());
}

#[test]
fn a_surviving_raw_leaves_its_former_siblings_sidecar_alone() {
    use common::dng;
    let dir = TempDir::new("survivor");
    let path = dir.path().join("a.dng");
    let raw = dng::file(dng::tags(32, 32, dng::Photometric::Bayer), &[750; 32 * 32]);
    fs::write(&path, &raw).unwrap();
    let survivor = single(path.clone());
    let stem = survivor.sidecar_path();
    let former = single(dir.path().join("a.orf"));
    let document = bound_to_source(ELEMENT_FORM, &former);
    fs::write(&stem, &document).unwrap();
    assert!(xmp::owned_sidecars(&survivor).unwrap().is_empty());
    assert!(matches!(
        xmp::read(&survivor),
        Err(XmpError::SourceMismatch(_))
    ));
    assert!(matches!(
        xmp::write(&survivor, &full_change()),
        Err(XmpError::SourceMismatch(_))
    ));
    assert_eq!(fs::read_to_string(&stem).unwrap(), document);
    let conflict = document.replace(
        "<c:Version>",
        "<c:SourceFile>name:a.dng</c:SourceFile><c:Version>",
    );
    fs::write(&stem, &conflict).unwrap();
    assert!(matches!(
        xmp::owned_sidecars(&survivor),
        Err(XmpError::AmbiguousOwner(_))
    ));
    assert_eq!(fs::read_to_string(&stem).unwrap(), conflict);
    assert_eq!(fs::read(path).unwrap(), raw);
}

#[test]
fn a_save_refuses_a_temporary_overwritten_in_place() {
    let dir = TempDir::new("overwrite");
    let photo = |name: &str| {
        let path = dir.path().join(name);
        image::RgbImage::new(8, 8).save(&path).unwrap();
        single(path)
    };
    let (a, b) = (photo("a.jpg"), photo("b.jpg"));
    fs::write(b.sidecar_path(), bound_to_source(ELEMENT_FORM, &b)).unwrap();
    let change = SidecarChange {
        rating: Some(rating(4)),
        ..Default::default()
    };
    let overwrite = |_: &xmp::Sidecar, _: Option<SystemTime>| {
        let name = dir
            .entries()
            .into_iter()
            .find(|name| name.starts_with(".a.xmp.crema-"))
            .unwrap();
        let path = dir.path().join(name);
        let len = fs::metadata(&path).unwrap().len() as usize;
        assert!(len > 0);
        fs::write(path, vec![b'x'; len]).unwrap();
        true
    };
    let result = xmp::write_batch(&[
        Job::unbound(&a, &change),
        Job {
            expects: Some(&overwrite),
            ..Job::unbound(&b, &change)
        },
    ]);
    assert!(
        matches!(&result[0], Err(XmpError::Outdated(path)) if path == &a.sidecar_path()),
        "{result:?}"
    );
    assert!(!a.sidecar_path().exists());
    assert!(result[1].is_ok());
    assert_eq!(xmp::read(&b).unwrap().rating, rating(4));
}

#[test]
fn a_link_cannot_redirect_an_edit_to_another_photos_sidecar() {
    let dir = TempDir::new("foreign-link");
    let src = dir.path().join("src.jpg");
    let dst = dir.path().join("dst.jpg");
    for path in [&src, &dst] {
        image::RgbImage::new(8, 8).save(path).unwrap();
    }
    let mut assets = crema_core::group_into_assets(vec![src, dst]);
    let a = assets.remove(0);
    let b = assets.remove(0);
    std::os::unix::fs::symlink(a.sidecar_path(), b.sidecar_path()).unwrap();
    assert!(matches!(
        xmp::write(&b, &full_change()),
        Err(XmpError::SourceMismatch(_))
    ));
    assert!(!a.sidecar_path().exists());
    fs::write(a.sidecar_path(), ELEMENT_FORM).unwrap();
    assert!(matches!(xmp::read(&b), Err(XmpError::SourceMismatch(_))));
    xmp::write(&a, &full_change()).unwrap();
    let original = fs::read(a.sidecar_path()).unwrap();
    let result = xmp::write(
        &b,
        &SidecarChange {
            rating: Some(rating(2)),
            ..Default::default()
        },
    );
    assert!(matches!(result, Err(XmpError::SourceMismatch(_))));
    assert_eq!(fs::read(a.sidecar_path()).unwrap(), original);
}

#[test]
fn a_full_name_link_can_still_save_to_a_private_sync_folder() {
    let dir = TempDir::new("private-link");
    let path = dir.path().join("photo.jpg");
    image::RgbImage::new(8, 8).save(&path).unwrap();
    let asset = crema_core::group_into_assets(vec![path]).remove(0);
    let sync = dir.path().join("sync");
    fs::create_dir(&sync).unwrap();
    let target = sync.join("photo.jpg.xmp");
    fs::write(&target, ELEMENT_FORM).unwrap();
    std::os::unix::fs::symlink(&target, asset.sidecar_path()).unwrap();
    xmp::write(&asset, &full_change()).unwrap();
    assert!(asset.sidecar_path().is_symlink());
    assert_eq!(xmp::read(&asset).unwrap().rating, rating(4));
    assert!(
        fs::read_to_string(target)
            .unwrap()
            .contains("name:photo.jpg")
    );
}

#[test]
fn a_save_refuses_replacement_and_in_place_edits_even_with_the_same_size_and_mtime() {
    for replace in [true, false] {
        let dir = TempDir::new("stamp-collision");
        let photo = dir.path().join("a.jpg");
        let next = dir.path().join("other.jpg");
        image::RgbImage::new(8, 8).save(&photo).unwrap();
        image::RgbImage::from_pixel(8, 8, image::Rgb([255, 255, 255]))
            .save(&next)
            .unwrap();
        let asset = crema_core::group_into_assets([photo.clone()]).remove(0);
        let mut first = fs::read(&photo).unwrap();
        let mut second = fs::read(&next).unwrap();
        assert_ne!(first, second);
        let size = first.len().max(second.len());
        first.resize(size, 0);
        second.resize(size, 0);
        fs::write(&photo, first).unwrap();
        let expected = FileStamp::read(&photo).unwrap();
        if replace {
            fs::write(&next, &second).unwrap();
            fs::rename(&next, &photo).unwrap();
        } else {
            thread::sleep(Duration::from_millis(25));
            fs::write(&photo, &second).unwrap();
        }
        fs::File::open(&photo)
            .unwrap()
            .set_modified(expected.modified)
            .unwrap();
        let now = FileStamp::read(&photo).unwrap();
        assert_eq!((now.size, now.modified), (expected.size, expected.modified));
        assert_eq!(now.inode != expected.inode, replace);
        let change = SidecarChange {
            rating: Some(rating(5)),
            ..Default::default()
        };
        let result = xmp::write_batch(&[Job {
            file: Some(expected),
            ..Job::unbound(&asset, &change)
        }]);
        assert!(result[0].is_err());
        assert!(!asset.sidecar_path().exists());
        assert_eq!(fs::read(&photo).unwrap(), second);
    }
}

#[test]
fn a_link_cannot_claim_a_live_raws_stem_sidecar_without_an_owner_tag() {
    let dir = TempDir::new("foreign-stem");
    let photo = dir.path().join("photo.jpg");
    image::RgbImage::new(8, 8).save(&photo).unwrap();
    let asset = crema_core::group_into_assets([photo]).remove(0);
    let raw = dir.path().join("other.orf");
    fs::write(&raw, b"raw").unwrap();
    let sidecar = raw.with_extension("xmp");
    fs::write(&sidecar, ELEMENT_FORM).unwrap();
    std::os::unix::fs::symlink(&sidecar, asset.sidecar_path()).unwrap();
    assert!(matches!(
        xmp::write(&asset, &full_change()),
        Err(XmpError::SourceMismatch(_))
    ));
    assert_eq!(fs::read_to_string(sidecar).unwrap(), ELEMENT_FORM);
}

#[test]
fn a_linked_legacy_name_does_not_import_another_photos_edits() {
    let dir = TempDir::new("linked-old-name");
    let src = dir.path().join("src.jpg");
    let dst = dir.path().join("dst.jpg");
    image::RgbImage::new(8, 8).save(&src).unwrap();
    image::RgbImage::new(9, 9).save(&dst).unwrap();
    let mut assets = crema_core::group_into_assets(vec![src, dst]);
    let a = assets.remove(0);
    let b = assets.remove(0);
    let mut adobe = ELEMENT_FORM.to_owned();
    adobe.replace_range(
        adobe.find("<c:Version>").unwrap()..adobe.find("<crs:Exposure2012>").unwrap(),
        "",
    );
    fs::write(a.sidecar_path(), &adobe).unwrap();
    std::os::unix::fs::symlink(a.sidecar_path(), b.old_sidecar_path().unwrap()).unwrap();
    let read = xmp::read(&b).map(|data| data.rating.stars());
    let written = xmp::write(
        &b,
        &SidecarChange {
            rating: Some(rating(4)),
            ..Default::default()
        },
    );
    assert!(matches!(read, Err(XmpError::SourceMismatch(_))));
    assert!(matches!(written, Err(XmpError::SourceMismatch(_))));
    assert!(!b.sidecar_path().exists());
    assert_eq!(fs::read_to_string(a.sidecar_path()).unwrap(), adobe);
}

fn photo_with_sidecar(dir: &TempDir, name: &str) -> Asset {
    let path = dir.path().join(name);
    image::RgbImage::new(8, 8).save(&path).unwrap();
    let asset = crema_core::group_into_assets([path]).remove(0);
    fs::write(asset.sidecar_path(), bound_to_source(ELEMENT_FORM, &asset)).unwrap();
    asset
}

#[test]
fn a_batch_refuses_a_sidecar_redirected_after_it_chose_the_folder() {
    let dir = TempDir::new("changed-destination");
    let a = photo_with_sidecar(&dir, "a.jpg");
    let b = photo_with_sidecar(&dir, "b.jpg");
    let link = b.sidecar_path();
    let first = dir.path().join("first.xmp");
    let other = dir.path().join("other");
    fs::create_dir(&other).unwrap();
    let second = other.join("second.xmp");
    fs::rename(&link, &first).unwrap();
    fs::copy(&first, &second).unwrap();
    let before = fs::read(&first).unwrap();
    std::os::unix::fs::symlink(&first, &link).unwrap();
    let redirect = |_: &xmp::Sidecar, _: Option<SystemTime>| {
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&second, &link).unwrap();
        true
    };
    let change = full_change();
    let result = xmp::write_batch(&[
        Job {
            expects: Some(&redirect),
            ..Job::unbound(&a, &change)
        },
        Job::unbound(&b, &change),
    ]);
    assert!(result[0].is_ok());
    assert!(
        matches!(result[1], Err(XmpError::Outdated(_))),
        "{result:?}"
    );
    assert_eq!(fs::read_link(&link).unwrap(), second);
    assert_eq!(fs::read(first).unwrap(), before);
    assert_eq!(fs::read(second).unwrap(), before);
    xmp::write(&b, &change).unwrap();
    assert_eq!(xmp::read(&b).unwrap().rating, rating(4));
}

#[test]
fn a_large_batch_preserves_unrelated_fields_and_reports_each_refusal_in_order() {
    let dir = TempDir::new("many-sidecars");
    let photos: Vec<_> = (0..71)
        .map(|i| photo_with_sidecar(&dir, &format!("shot-{i:02}.jpg")))
        .collect();
    let change = SidecarChange {
        rating: Some(rating(5)),
        ..Default::default()
    };
    let refuse = |_: &xmp::Sidecar, _: Option<SystemTime>| false;
    let jobs: Vec<_> = photos
        .iter()
        .enumerate()
        .map(|(i, asset)| {
            let mut job = Job::unbound(asset, &change);
            if i % 13 == 0 {
                job.expects = Some(&refuse);
            }
            job
        })
        .collect();
    let names = dir.entries();
    let before: Vec<_> = photos
        .iter()
        .map(|asset| fs::read(asset.sidecar_path()).unwrap())
        .collect();
    let results = xmp::write_batch(&jobs);
    assert_eq!(results.len(), jobs.len());
    for (i, (asset, result)) in photos.iter().zip(results).enumerate() {
        let path = asset.sidecar_path();
        if i % 13 == 0 {
            assert!(matches!(result, Err(XmpError::Outdated(ref p)) if *p == path));
            assert_eq!(fs::read(&path).unwrap(), before[i]);
        } else {
            assert_eq!(result.unwrap().rating, rating(5));
            assert_eq!(xmp::read(asset).unwrap().rating, rating(5));
            assert!(
                fs::read_to_string(&path)
                    .unwrap()
                    .contains("<crs:Exposure2012>+0.30</crs:Exposure2012>")
            );
        }
    }
    assert_eq!(dir.entries(), names);
}

#[test]
fn an_interrupted_batch_leaves_no_temporary_and_can_be_retried() {
    let dir = TempDir::new("unwind-staging");
    let a = photo_with_sidecar(&dir, "a.jpg");
    let b = photo_with_sidecar(&dir, "b.jpg");
    let before = dir.entries();
    let original = fs::read(a.sidecar_path()).unwrap();
    let change = full_change();
    let interrupt =
        |_: &xmp::Sidecar, _: Option<SystemTime>| -> bool { panic!("interrupted batch") };
    let failed = std::panic::catch_unwind(|| {
        xmp::write_batch(&[
            Job::unbound(&a, &change),
            Job {
                expects: Some(&interrupt),
                ..Job::unbound(&b, &change)
            },
        ])
    });
    assert!(failed.is_err());
    assert_eq!(dir.entries(), before);
    assert_eq!(fs::read(a.sidecar_path()).unwrap(), original);
    let results = xmp::write_batch(&[Job::unbound(&a, &change), Job::unbound(&b, &change)]);
    assert!(results.iter().all(Result::is_ok));
    for asset in [&a, &b] {
        assert_eq!(xmp::read(asset).unwrap().rating, rating(4));
        assert!(
            fs::read_to_string(asset.sidecar_path())
                .unwrap()
                .contains("<crs:Exposure2012>+0.30</crs:Exposure2012>")
        );
    }
}

#[test]
fn a_long_chain_of_sidecar_links_never_loses_an_intermediate_link() {
    let dir = TempDir::new("long-links");
    let asset = photo_with_sidecar(&dir, "a.jpg");
    let first = asset.sidecar_path();
    let target = dir.path().join("private.xmp");
    fs::rename(&first, &target).unwrap();
    let before = fs::read(&target).unwrap();
    let mut links = vec![first];
    links.extend((1..=32).map(|n| dir.path().join(format!("next-{n}"))));
    links.push(target.clone());
    for pair in links.windows(2) {
        std::os::unix::fs::symlink(&pair[1], &pair[0]).unwrap();
    }
    let result = xmp::write(&asset, &full_change());
    for pair in links.windows(2) {
        assert_eq!(fs::read_link(&pair[0]).unwrap(), pair[1]);
    }
    match result {
        Ok(_) => assert_eq!(
            xmp::parse(&fs::read_to_string(target).unwrap())
                .unwrap()
                .rating,
            rating(4)
        ),
        Err(_) => assert_eq!(fs::read(target).unwrap(), before),
    }
}

#[test]
fn a_noop_cannot_report_an_old_rating_if_another_editor_just_saved() {
    let dir = TempDir::new("noop-changed");
    let asset = photo_with_sidecar(&dir, "a.jpg");
    let before = fs::read_to_string(asset.sidecar_path()).unwrap();
    let after = before.replace("<xap:Rating>2", "<xap:Rating>5");
    assert_ne!(before, after);
    let modify = |_: &xmp::Sidecar, _: Option<SystemTime>| {
        fs::write(asset.sidecar_path(), &after).unwrap();
        true
    };
    let change = SidecarChange {
        rating: Some(rating(2)),
        ..Default::default()
    };
    let result = xmp::write_batch(&[Job {
        expects: Some(&modify),
        ..Job::unbound(&asset, &change)
    }]);
    assert!(matches!(result[0], Err(XmpError::Outdated(_))));
    assert_eq!(fs::read_to_string(asset.sidecar_path()).unwrap(), after);
}

#[test]
fn a_nested_packet_never_supplies_or_receives_the_photos_rating() {
    let dir = TempDir::new("nested-rating");
    let path = dir.path().join("photo.jpg");
    image::RgbImage::new(12, 8).save(&path).unwrap();
    let original = fs::read(&path).unwrap();
    let asset = single(path.clone());
    let embedded = r#"<history:reference><r:RDF><r:Description x:Rating="5"><dc:subject><r:Bag><r:li>Private</r:li></r:Bag></dc:subject></r:Description></r:RDF></history:reference>"#;
    let packet = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
        <r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:dc="http://purl.org/dc/elements/1.1/">
          <r:Description xmlns:x="http://ns.adobe.com/xap/1.0/" xmlns:history="urn:history">
            {embedded}
          </r:Description>
        </r:RDF>
    </x:xmpmeta>"#
    );
    let sidecar = asset.sidecar_path();
    fs::write(&sidecar, packet).unwrap();
    let before = xmp::read(&asset).unwrap();
    assert_eq!(before.rating, Rating::UNRATED);
    assert!(before.keywords.is_empty());
    xmp::write(
        &asset,
        &SidecarChange {
            rating: Some(rating(3)),
            ..Default::default()
        },
    )
    .unwrap();
    let saved = fs::read_to_string(&sidecar).unwrap();
    assert!(saved.contains(embedded), "{saved}");
    assert_eq!(xmp::read(&asset).unwrap().rating, rating(3));
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn exports_take_only_the_photos_own_description_and_direct_list_items() {
    let doc = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
        xmlns:d="http://purl.org/dc/elements/1.1/" xmlns:job="urn:history">
      <r:Description>
        <job:source><r:Description d:title="Private title" d:rights="Reference only">
          <d:description>Private notes</d:description>
          <d:creator><r:Seq><r:li>Reference artist</r:li></r:Seq></d:creator>
        </r:Description></job:source>
        <job:history><r:RDF><r:Description d:description="Private history"/></r:RDF></job:history>
        <d:title><r:Alt><r:li xml:lang="x-default">Photo title</r:li></r:Alt></d:title>
        <d:creator><r:Seq><r:li>Photographer</r:li>
          <r:li><r:Description><job:work><r:Seq><r:li>Private</r:li></r:Seq></job:work></r:Description></r:li>
        </r:Seq></d:creator>
      </r:Description>
    </r:RDF>"#;
    let fields = xmp::descriptive(doc);
    assert_eq!(fields.title.as_deref(), Some("Photo title"));
    assert_eq!(fields.creators, ["Photographer"]);
    assert_eq!(fields.description, None);
    assert_eq!(fields.rights, None);
}

#[test]
fn repeated_keyword_bags_do_not_multiply_keywords_or_unrecognized_items() {
    let original = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:d="http://purl.org/dc/elements/1.1/">
  <r:Description xmlns:f="urn:first">
    <d:subject><r:Bag><r:li>Dog</r:li><r:li><f:info>First</f:info></r:li></r:Bag></d:subject>
  </r:Description>
  <r:Description xmlns:f="urn:second">
    <d:subject><r:Bag><r:li>Cat</r:li><r:li>Smith, John</r:li><r:li><f:info>Second</f:info></r:li></r:Bag></d:subject>
  </r:Description>
</r:RDF>"#;
    let patched = xmp::patch(original, &add(&["Fox"])).unwrap();
    assert_well_formed(&patched);
    assert_eq!(shown(&xmp::parse(&patched).unwrap()), ["Cat", "Dog", "Fox"]);
    let (first, second) = patched.split_once("</r:Description>").unwrap();
    for text in [
        "Cat",
        "Dog",
        "Fox",
        "Smith, John",
        "<f:info>First</f:info>",
        "<f:info>Second</f:info>",
    ] {
        assert_eq!(patched.matches(text).count(), 1, "{patched}");
    }
    assert!(first.contains("<f:info>First</f:info>"));
    assert!(second.contains("<f:info>Second</f:info>"));
    assert!(second.contains("Smith, John"));
    assert_eq!(xmp::patch(&patched, &add(&["Fox"])).unwrap(), patched);
    let removed = xmp::patch(&patched, &remove(&["Cat"])).unwrap();
    assert_eq!(shown(&xmp::parse(&removed).unwrap()), ["Dog", "Fox"]);
}

#[test]
fn a_new_keyword_bag_uses_the_namespace_of_the_description_that_declares_it() {
    let doc = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
 <r:Description xmlns:lr="http://ns.adobe.com/lightroom/1.0/"/>
 <r:Description xmlns:lr="urn:other" xmlns:d="http://purl.org/dc/elements/1.1/">
  <d:subject><r:Bag><r:li>Beach</r:li></r:Bag></d:subject>
  <lr:hierarchicalSubject>untouched</lr:hierarchicalSubject>
 </r:Description>
</r:RDF>"#;
    let patched = xmp::patch(doc, &add(&["Animals > Dog"])).unwrap();
    assert_well_formed(&patched);
    assert!(patched.contains("<lr:hierarchicalSubject>untouched</lr:hierarchicalSubject>"));
    assert_eq!(
        shown(&xmp::parse(&patched).unwrap()),
        ["Animals > Dog", "Beach"],
        "{patched}"
    );
    assert_eq!(
        xmp::patch(&patched, &add(&["Animals > Dog"])).unwrap(),
        patched
    );
}

#[test]
fn a_long_indent_is_not_repeated_for_every_keyword() {
    let items = (0..100)
        .map(|i| format!("<rdf:li>Tag{i}</rdf:li>"))
        .collect::<String>();
    let doc = KEYWORDED
        .replace(
            "   <d:subject>",
            &format!("{}<d:subject>", " ".repeat(32768)),
        )
        .replace("<rdf:li>Salt &amp; Pepper</rdf:li>", &items);
    let patched = xmp::patch(&doc, &add(&["New"])).unwrap();
    assert!(
        patched.len() < doc.len() * 2,
        "{} to {}",
        doc.len(),
        patched.len()
    );
    assert_eq!(xmp::parse(&patched).unwrap().keywords.len(), 103);
    assert_eq!(xmp::patch(&patched, &add(&["New"])).unwrap(), patched);
}

#[test]
fn a_keyword_edit_keeps_namespaces_declared_on_the_list_itself() {
    for (list, item) in [
        (
            r#"s:Bag xmlns:s="http://www.w3.org/1999/02/22-rdf-syntax-ns#""#,
            "s:li",
        ),
        (
            r#"Seq xmlns="http://www.w3.org/1999/02/22-rdf-syntax-ns#""#,
            "li",
        ),
    ] {
        let tag = list.split_whitespace().next().unwrap();
        let other = format!("<{item}><e:info>Other</e:info></{item}>");
        let doc = format!(
            r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
 <r:Description xmlns:e="urn:outer" xmlns:d="http://purl.org/dc/elements/1.1/">
  <d:subject>
   <{list} xmlns:e="urn:inner" e:order="kept"><{item}>Dog</{item}>{other}</{tag}>
  </d:subject>
 </r:Description>
</r:RDF>"#
        );
        let patched = xmp::patch(&doc, &add(&["Fox"])).unwrap();
        assert!(
            patched.contains(&format!(r#"<{list} xmlns:e="urn:inner" e:order="kept">"#)),
            "{patched}"
        );
        assert!(patched.contains(&other));
        assert_well_formed(&patched);
        assert_eq!(shown(&xmp::parse(&patched).unwrap()), ["Dog", "Fox"]);
        assert_eq!(xmp::patch(&patched, &add(&["Fox"])).unwrap(), patched);
    }
}

#[test]
fn moving_an_unrecognized_keyword_attribute_keeps_it_under_a_valid_prefix() {
    let doc = r#"<RDF xmlns="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:d="http://purl.org/dc/elements/1.1/">
 <Description xmlns:old="http://www.w3.org/1999/02/22-rdf-syntax-ns#" d:subject="Smith, John"/>
 <Description><d:subject><Bag><li>Dog</li></Bag></d:subject></Description>
</RDF>"#;
    let patched = xmp::patch(doc, &add(&["Fox"])).unwrap();
    assert_well_formed(&patched);
    assert_eq!(shown(&xmp::parse(&patched).unwrap()), ["Dog", "Fox"]);
    assert_eq!(patched.matches("Smith, John").count(), 1);
    assert_eq!(xmp::patch(&patched, &add(&["Fox"])).unwrap(), patched);
}

#[test]
fn two_lists_in_one_keyword_property_never_get_combined_under_one_namespace() {
    let doc = KEYWORDED.replacen(
        "</rdf:Bag>",
        r#"</rdf:Bag><rdf:Seq xmlns:o="urn:extra"><rdf:li><o:work/></rdf:li></rdf:Seq>"#,
        1,
    );
    assert!(matches!(
        xmp::patch(&doc, &add(&["Fox"])),
        Err(XmpError::Xml(_))
    ));
}

#[test]
fn conflicting_edits_stay_locked_without_preventing_a_rating_change() {
    let dir = TempDir::new("two-edits");
    let path = dir.path().join("photo.jpg");
    image::RgbImage::new(9, 8).save(&path).unwrap();
    let source = fs::read(&path).unwrap();
    let asset = Asset::Single {
        file: File::new(path.clone()).unwrap(),
        sidecar: SidecarName::FileName,
    };
    let sidecar = asset.sidecar_path();
    for second in [
        "<c:Edits>[tone]\nenabled = false</c:Edits>",
        "<c:Edits><rdf:value>newer</rdf:value></c:Edits>",
        "<c:Edits>damaged</c:Edits>",
    ] {
        let doc = ELEMENT_FORM.replace("</c:Edits>", &format!("</c:Edits>{second}"));
        fs::write(&sidecar, &doc).unwrap();
        let locked = xmp::read(&asset)
            .unwrap()
            .edits_lock()
            .expect("ambiguous edits");
        assert!(
            matches!(xmp::write(&asset, &full_change()), Err(XmpError::EditsLocked(ref why)) if why == &locked)
        );
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), doc);
        let rated = xmp::write(
            &asset,
            &SidecarChange {
                rating: Some(rating(3)),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rated.rating, rating(3));
        assert_eq!(rated.edits_lock(), Some(locked));
        let saved = fs::read_to_string(&sidecar).unwrap();
        assert!(saved.contains(second));
        assert!(saved.contains("exposure_ev = 0.5"));
    }
    assert_eq!(fs::read(&path).unwrap(), source);
}

#[test]
fn descriptions_of_different_photos_never_share_edits_or_export_credits() {
    let dir = TempDir::new("two-subjects");
    let path = dir.path().join("photo.jpg");
    image::RgbImage::new(9, 8).save(&path).unwrap();
    let asset = single(path);
    let doc = r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:d="http://purl.org/dc/elements/1.1/">
        <r:Description r:about="a&amp;b" d:title="Portrait"/>
        <r:Description r:about="other" d:description="Private notes"/>
    </r:RDF>"#;
    fs::write(asset.sidecar_path(), doc).unwrap();
    assert!(xmp::read(&asset).is_err());
    assert!(xmp::read_descriptive(&asset).is_err());
    assert!(xmp::write(&asset, &full_change()).is_err());
    assert_eq!(fs::read_to_string(asset.sidecar_path()).unwrap(), doc);
    let same = doc.replace("other", "a&#38;b");
    fs::write(asset.sidecar_path(), same).unwrap();
    let fields = xmp::read_descriptive(&asset).unwrap();
    assert_eq!(fields.title.as_deref(), Some("Portrait"));
    assert_eq!(fields.description.as_deref(), Some("Private notes"));
}

#[test]
fn a_reference_outside_the_main_rdf_packet_is_never_the_photo() {
    let packet = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/" xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:d="http://purl.org/dc/elements/1.1/" xmlns:p="http://ns.adobe.com/xap/1.0/">
    <extra xmlns="urn:history"><r:RDF><r:Description d:title="Reference" p:Rating="5"/></r:RDF></extra>
    <r:RDF><r:Description d:title="Portrait"/></r:RDF>
    </x:xmpmeta>"#;
    assert_eq!(xmp::parse(packet).unwrap().rating, Rating::UNRATED);
    assert_eq!(xmp::descriptive(packet).title.as_deref(), Some("Portrait"));
    let patched = xmp::patch(
        packet,
        &SidecarChange {
            rating: Some(rating(2)),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(patched.contains(r#"d:title="Reference" p:Rating="5""#));
    assert_eq!(xmp::parse(&patched).unwrap().rating, rating(2));
    assert!(xmp::parse(&format!("{packet}{packet}")).is_err());
    let extra = packet.replace(
        "</x:xmpmeta>",
        r#"<r:RDF><r:Description p:Rating="5"/></r:RDF></x:xmpmeta>"#,
    );
    assert!(xmp::parse(&extra).is_err());
}

#[test]
fn rating_or_flag_changes_cannot_erase_another_editors_qualifiers() {
    let dir = TempDir::new("qualified-properties");
    let path = dir.path().join("photo.jpg");
    image::RgbImage::new(12, 8).save(&path).unwrap();
    let original = fs::read(&path).unwrap();
    let asset = Asset::Single {
        file: File::new(path.clone()).unwrap(),
        sidecar: SidecarName::FileName,
    };
    let sidecar = asset.sidecar_path();
    let rate = SidecarChange {
        rating: Some(rating(4)),
        ..Default::default()
    };
    let flag = SidecarChange {
        flag: Some(Flag::Picked),
        ..Default::default()
    };
    for (field, value, change, other) in [
        ("x:Rating", "2", &rate, &flag),
        ("c:Flag", "rejected", &flag, &rate),
    ] {
        let qualified = format!(
            r#"<{field} r:parseType="Resource"><r:value>{value}</r:value><n:Author>Photographer</n:Author></{field}>"#
        );
        for first in [String::new(), format!(r#" {field}="{value}""#)] {
            let doc = format!(
                r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
                xmlns:x="http://ns.adobe.com/xap/1.0/" xmlns:c="https://crema.photo/ns/1.0/" xmlns:n="urn:notes">
                <r:Description{first}>{qualified}</r:Description></r:RDF>"#
            );
            fs::write(&sidecar, &doc).unwrap();
            let error = xmp::write(&asset, change).unwrap_err();
            assert!(
                matches!(error, XmpError::UnsupportedProperty(name) if field.ends_with(name)),
                "{error}"
            );
            assert_eq!(fs::read_to_string(&sidecar).unwrap(), doc);
            xmp::write(&asset, other).unwrap();
            assert!(fs::read_to_string(&sidecar).unwrap().contains(&qualified));
            let saved = xmp::read(&asset).unwrap();
            assert_eq!(saved.clone().with(other), saved);
        }
    }
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn unfamiliar_keyword_structures_survive_unrelated_changes_and_refuse_replacement() {
    for payload in [
        "<r:Description><r:value>Unusual</r:value></r:Description>",
        "<r:Bag><r:_1>Unusual</r:_1></r:Bag>",
        r#"<r:Bag><r:li r:resource="urn:catalog:bird"/></r:Bag>"#,
        r#"<r:Bag><r:li xml:lang="fr">Oiseau</r:li></r:Bag>"#,
        r#"<r:Seq><r:li xmlns:t="urn:test" t:note="Otto">Owl</r:li></r:Seq>"#,
        "Unusual",
        "<![CDATA[Unusual]]>",
    ] {
        let doc = format!(
            r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:d="http://purl.org/dc/elements/1.1/">
        <r:Description><d:subject>{payload}</d:subject></r:Description></r:RDF>"#
        );
        assert!(xmp::patch(&doc, &add(&["Cat"])).is_err(), "{payload}");
        let rated = xmp::patch(
            &doc,
            &SidecarChange {
                rating: Some(rating(4)),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(rated.contains(payload));
        assert_eq!(xmp::parse(&rated).unwrap().rating, rating(4));
    }
}

#[test]
fn extreme_xml_structures_are_refused_without_changing_the_photo_or_sidecar() {
    let dir = TempDir::new("xmp-structure");
    let image = dir.path().join("limited.jpg");
    image::RgbImage::new(8, 8).save(&image).unwrap();
    let original = fs::read(&image).unwrap();
    let asset = Asset::Single {
        file: File::new(image.clone()).unwrap(),
        sidecar: SidecarName::FileName,
    };
    let attrs = (0..4097).map(|i| format!(" a{i}='1'")).collect::<String>();
    let namespaces = (0..513)
        .map(|i| format!(" xmlns:x{i}='urn:x{i}'"))
        .collect::<String>();
    let level = "a|".repeat(262144);
    let long = "e".repeat(257);
    for (case, content) in [
        (
            "nesting",
            format!("{}{}", "<v>".repeat(257), "</v>".repeat(257)),
        ),
        ("attributes", format!("<v{attrs}/>")),
        ("namespaces", format!("<v{namespaces}/>")),
        ("name", format!("<{long}/>")),
        ("properties", "<p:Rating>4</p:Rating>".repeat(4097)),
        (
            "keyword levels",
            format!(
                "<l:hierarchicalSubject><r:Bag><r:li>{level}z</r:li></r:Bag></l:hierarchicalSubject>"
            ),
        ),
        (
            "keyword list items",
            format!(
                "<d:subject><r:Bag>{}</r:Bag></d:subject>",
                "<r:li/>".repeat(131_073)
            ),
        ),
        (
            "list items",
            format!(
                "<d:title><r:Alt>{}</r:Alt></d:title>",
                "<r:li/>".repeat(524_289)
            ),
        ),
    ] {
        let doc = format!(
            r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:d="http://purl.org/dc/elements/1.1/" xmlns:p="http://ns.adobe.com/xap/1.0/" xmlns:l="http://ns.adobe.com/lightroom/1.0/"><r:Description>{content}</r:Description></r:RDF>"#
        );
        fs::write(asset.sidecar_path(), &doc).unwrap();
        let error = xmp::read(&asset).unwrap_err().to_string();
        assert!(error.contains(case), "{case}: {error}");
        assert!(xmp::write(&asset, &add(&["New"])).is_err(), "{case}");
        assert_eq!(fs::read_to_string(asset.sidecar_path()).unwrap(), doc);
    }
    // A valid document at the limit can exceed it when a new field is inserted.
    let doc = format!(
        r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:p="http://ns.adobe.com/xap/1.0/"><r:Description>{}</r:Description></r:RDF>"#,
        "<p:Rating>4</p:Rating>".repeat(4096)
    );
    fs::write(asset.sidecar_path(), &doc).unwrap();
    assert_eq!(xmp::read(&asset).unwrap().rating, rating(4));
    assert!(matches!(
        xmp::write(&asset, &add(&["New"])),
        Err(XmpError::Limit { .. })
    ));
    assert_eq!(fs::read_to_string(asset.sidecar_path()).unwrap(), doc);
    assert_eq!(fs::read(image).unwrap(), original);
}

#[test]
fn large_flat_keyword_lists_and_late_default_translations_still_work() {
    let words = (0..50000)
        .map(|i| format!("<r:li>Tag{i}</r:li>"))
        .collect::<String>();
    let translations = "<r:li>Fallback</r:li>".repeat(5000);
    let doc = format!(
        r#"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:d="http://purl.org/dc/elements/1.1/"><r:Description>
    <d:subject><r:Bag>{words}</r:Bag></d:subject>
    <d:title><r:Alt>{translations}<r:li xml:lang="x-default">Preferred</r:li><r:li xml:lang="x-default">Later</r:li></r:Alt></d:title>
    </r:Description></r:RDF>"#
    );
    assert_eq!(xmp::parse(&doc).unwrap().keywords.len(), 50000);
    assert_eq!(xmp::descriptive(&doc).title.as_deref(), Some("Preferred"));
}
