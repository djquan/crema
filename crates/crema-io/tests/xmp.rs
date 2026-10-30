mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{TempDir, raw_fixture, xmp_fixture};
use crema_core::{Asset, EditParams, File, Flag, Rating, SidecarName};
use crema_io::embedded_xmp;
use crema_io::xmp::{self, EditsError, SidecarChange};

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
    let asset = single(dir.path().join("B.ORF"));
    fs::write(asset.sidecar_path(), format!("\u{FEFF}{ELEMENT_FORM}")).unwrap();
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
             \n   crema:Version=\"1\"\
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

/// Every document shape the tests know, patched with every property, is well-formed XML.
#[test]
fn every_patched_document_is_well_formed() {
    let mut originals = vec![
        xmp_fixture(LIGHTROOM),
        ELEMENT_FORM.to_string(),
        DEFAULT_NAMESPACE.to_string(),
        format!("\u{FEFF}{ELEMENT_FORM}"),
        r#"<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about='' xmlns:xmp='http://ns.adobe.com/xap/1.0/' xmp:Rating='1'/></rdf:RDF></x:xmpmeta>"#.to_string(),
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:xmp="urn:not-xmp" xmlns:crema="urn:not-crema"/></rdf:RDF></x:xmpmeta>"#.to_string(),
    ];
    for name in ["P8050110.xmp", "DSC00294.xmp"] {
        originals.push(fs::read_to_string(raw_fixture(name)).unwrap());
    }
    for name in ["IMG_4002.JPG", "DSC00294.ARW", "IMG_4095.DNG"] {
        originals.push(embedded_xmp(&raw_fixture(name)).unwrap().unwrap());
    }
    for original in &originals {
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
            },
        )
        .unwrap();
        assert_well_formed(&again);
    }

    let dir = TempDir::new("well-formed");
    let asset = single(dir.path().join("fresh.png"));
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
        Err(xmp::XmpError::NoDescription)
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
    let asset = single(dir.path().join("DSC00294.ARW"));
    xmp::write(&asset, &full_change()).unwrap();
    let once = fs::read(&sidecar).unwrap();
    xmp::write(&asset, &full_change()).unwrap();
    assert_eq!(fs::read(&sidecar).unwrap(), once);
    assert_eq!(dir.entries(), ["DSC00294.xmp"], "no temp files left behind");
}

#[test]
fn write_seeds_a_new_sidecar_from_the_jpeg_packet() {
    let dir = TempDir::new("seed");
    let jpeg = dir.copy_raw_fixture("IMG_4002.JPG");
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
    assert_eq!(inserted_text(&packet, &sidecar), " xmp:Rating=\"3\"");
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

#[test]
fn an_empty_sidecar_reads_as_absent_and_takes_a_write() {
    let dir = TempDir::new("empty-sidecar");
    for blank in ["", " \n\t\r\n"] {
        let raw = single(dir.copy_raw_fixture("P8020007.ORF"));
        fs::write(raw.sidecar_path(), blank).unwrap();
        assert_eq!(xmp::read(&raw).unwrap().rating, Rating::UNRATED);
        xmp::write(
            &raw,
            &SidecarChange {
                rating: Some(rating(3)),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        assert_eq!(xmp::read(&raw).unwrap().rating, rating(3), "{blank:?}");

        let jpeg = dir.copy_raw_fixture("IMG_4002.JPG");
        let asset = single(jpeg.clone());
        fs::write(asset.sidecar_path(), blank).unwrap();
        let packet = embedded_xmp(&jpeg).unwrap().unwrap();
        assert_eq!(
            xmp::read(&asset).unwrap().rating,
            xmp::parse(&packet).unwrap().rating,
            "an empty sidecar falls back to the embedded packet"
        );
        xmp::write(
            &asset,
            &SidecarChange {
                rating: Some(rating(2)),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        let sidecar = fs::read_to_string(asset.sidecar_path()).unwrap();
        assert_eq!(inserted_text(&packet, &sidecar), " xmp:Rating=\"2\"");
    }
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
    let asset = single(dir.path().join("nothing.png"));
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
        std::thread::scope(|scope| {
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
    fs::write(&target, ELEMENT_FORM).unwrap();
    symlink("synced/real.xmp", dir.path().join("hop.xmp")).unwrap();
    let asset = single(dir.copy_raw_fixture("P8020007.ORF"));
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

#[cfg(unix)]
#[test]
fn write_keeps_the_sidecar_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("perms");
    let sidecar = dir.copy_raw_fixture("DSC00294.xmp");
    fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o640)).unwrap();
    xmp::write(&single(dir.path().join("DSC00294.ARW")), &full_change()).unwrap();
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
    let asset = single(dir.path().join("lr.ARW"));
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
