//! The export sheet and the help overlay, driven through `update` with real batches.

use std::collections::BTreeSet;
use std::num::NonZeroU32;

use crema_core::KeywordPath;
use crema_io::{Copyright, Dpi, ExportFormat, JpegQuality, KeptMetadata, Tags};
use crema_library::{
    AfterExport, Border, BorderWidth, ExportKind, MetadataPolicy, NamePattern, PatternError, Srgb8,
};

use super::*;
use crate::export::{BorderColor, FormError, Phase};
use crate::keymap::Scope;
use crate::panel::Knob;
use crate::testing::TempDir;

fn sheet(h: &Harness) -> &ExportSheet {
    h.app.export_sheet().expect("the export sheet is open")
}

fn phase(h: &Harness) -> &Phase {
    &sheet(h).phase
}

fn edit(h: &mut Harness, edit: FormEdit) {
    h.send(Message::ExportForm(edit));
}

/// Opens the sheet over these grid indices and points it at a fresh folder.
fn open_over(h: &mut Harness, indices: &[usize], out: &Path) {
    h.click(indices[0], Mods::NONE);
    for &i in &indices[1..] {
        h.click(i, Mods::COMMAND);
    }
    h.key("cmd+e");
    edit(h, FormEdit::Folder(out.display().to_string()));
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn cmd_e_opens_the_sheet_over_the_selection_from_the_config_defaults() {
    let mut h = Harness::fixtures();
    h.key("cmd+e");
    assert!(
        h.app.dialog.is_none(),
        "nothing selected, nothing to export"
    );

    h.app.config.export.format = ExportKind::Png;
    h.app.config.export.long_edge = NonZeroU32::new(1600);
    h.app.config.export.folder = Some(PathBuf::from("/exports/web"));
    h.click(5, Mods::NONE);
    h.click(2, Mods::COMMAND);
    h.key("cmd+e");
    assert_eq!(h.app.scope(), Scope::Dialog);
    let open = sheet(&h);
    let ids: Vec<String> = open
        .targets
        .iter()
        .map(|target| name(&h.app, target.id))
        .collect();
    assert_eq!(ids, ["IMG_4002.JPG", "P8020007.ORF"], "grid order");
    assert_eq!(open.phase, Phase::Editing);
    let form = &open.form;
    assert_eq!(form.kind, ExportKind::Png);
    assert_eq!((form.resize, form.long_edge.as_str()), (true, "1600"));
    assert_eq!(form.folder, "/exports/web");
    assert_eq!(form.pattern, "{name}");
    assert_eq!(form.metadata, MetadataPolicy::Keep);
    assert_eq!(form.after, AfterExport::Nothing);

    h.key("3");
    assert_eq!(
        h.meta("IMG_4002.JPG").rating,
        Rating::UNRATED,
        "the sheet swallows culling"
    );
    h.key("cmd+e");
    assert_eq!(sheet(&h).targets.len(), 2, "a second cmd+E changes nothing");
    h.key("Escape");
    assert!(h.app.dialog.is_none());
}

#[test]
fn the_sheet_opens_from_the_viewer_over_the_shown_asset() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id("P8050110.ORF")));
    h.key("cmd+e");
    let ids: Vec<String> = sheet(&h)
        .targets
        .iter()
        .map(|target| name(&h.app, target.id))
        .collect();
    assert_eq!(ids, ["P8050110.ORF"]);
    h.key("Escape");
    assert!(h.app.dialog.is_none());
    assert!(
        h.app.viewer().is_some(),
        "closing the sheet leaves the viewer open"
    );
}

#[test]
fn a_fresh_config_proposes_the_default_folder() {
    let mut h = Harness::fixtures();
    h.click(0, Mods::NONE);
    h.key("cmd+e");
    let folder = &sheet(&h).form.folder;
    assert!(folder.ends_with("Pictures/Crema Exports"), "{folder}");
}

#[test]
fn every_field_edits_and_validates() {
    let mut h = Harness::fixtures();
    open_over(&mut h, &[2], Path::new("/exports"));
    edit(&mut h, FormEdit::Kind(ExportKind::Tiff16));
    edit(&mut h, FormEdit::Quality(0));
    assert_eq!(sheet(&h).form.quality, 1, "quality clamps to 1..=100");
    edit(&mut h, FormEdit::Quality(250));
    assert_eq!(sheet(&h).form.quality, 100);
    edit(&mut h, FormEdit::Quality(72));
    edit(&mut h, FormEdit::Metadata(MetadataPolicy::Strip));
    edit(&mut h, FormEdit::After(AfterExport::Reveal));
    edit(&mut h, FormEdit::Pattern("{date}-{n}".into()));
    edit(&mut h, FormEdit::LongEdge("abc".into()));
    let form = &sheet(&h).form;
    let valid = form
        .validate()
        .expect("resize is off, so the long edge is not read");
    assert_eq!(valid.format, ExportKind::Tiff16);
    assert_eq!(valid.jpeg_quality, JpegQuality::new(72).unwrap());
    assert_eq!(valid.long_edge, None);
    assert_eq!(valid.metadata, MetadataPolicy::Strip);
    assert_eq!(valid.folder, Some(PathBuf::from("/exports")));
    assert_eq!(
        valid.name_pattern,
        NamePattern::parse("{date}-{n}").unwrap()
    );
    assert_eq!(valid.after, AfterExport::Reveal);

    let check = |h: &mut Harness, e: FormEdit, expected: Result<(), FormError>| {
        edit(h, e.clone());
        assert_eq!(sheet(h).form.validate().map(|_| ()), expected, "{e:?}");
    };
    check(&mut h, FormEdit::Resize(true), Err(FormError::LongEdge));
    check(
        &mut h,
        FormEdit::LongEdge("0".into()),
        Err(FormError::LongEdge),
    );
    check(&mut h, FormEdit::LongEdge(" 1200 ".into()), Ok(()));
    assert_eq!(
        sheet(&h).form.validate().unwrap().long_edge,
        NonZeroU32::new(1200)
    );
    check(&mut h, FormEdit::BorderColor(BorderColor::Custom), Ok(()));
    check(&mut h, FormEdit::BorderHex("#zzzzzz".into()), Ok(()));
    check(
        &mut h,
        FormEdit::Bordered(true),
        Err(FormError::BorderColor),
    );
    check(&mut h, FormEdit::BorderHex("#0a0b0c".into()), Ok(()));
    check(
        &mut h,
        FormEdit::Copyright("line one\nline two".into()),
        Err(FormError::Copyright(crema_io::CopyrightError::Control)),
    );
    check(&mut h, FormEdit::Copyright(String::new()), Ok(()));
    check(
        &mut h,
        FormEdit::Folder("  ".into()),
        Err(FormError::NoFolder),
    );
    check(
        &mut h,
        FormEdit::Folder("exports".into()),
        Err(FormError::RelativeFolder),
    );
    check(&mut h, FormEdit::Folder("~/out".into()), Ok(()));
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap();
    assert_eq!(
        sheet(&h).form.validate().unwrap().folder,
        Some(home.join("out"))
    );
    check(
        &mut h,
        FormEdit::Pattern("{size}".into()),
        Err(FormError::Pattern(PatternError::UnknownToken(
            "size".into(),
        ))),
    );

    let before = h.saved.len();
    h.key("Enter");
    assert_eq!(*phase(&h), Phase::Editing, "an invalid form does not start");
    assert!(h.exports.is_empty());
    assert_eq!(h.saved.len(), before);
}

#[test]
fn starting_saves_the_defaults_and_names_each_item_by_the_pattern() {
    let mut h = Harness::fixtures();
    let out = h.dir.path().join("out");
    h.click(0, Mods::NONE);
    h.key("4");
    h.app
        .library
        .meta_mut(h.id("P8050110.ORF"))
        .unwrap()
        .edits
        .tone
        .enabled = true;
    let keywords: BTreeSet<KeywordPath> =
        [KeywordPath::parse("Animals > Duckling").unwrap()].into();
    h.app
        .library
        .meta_mut(h.id("DSC00294.ARW"))
        .unwrap()
        .keywords = keywords.clone();
    open_over(&mut h, &[0, 2, 6], &out);
    edit(&mut h, FormEdit::Pattern("{rating}_{name}_{n}".into()));
    edit(&mut h, FormEdit::Resize(true));
    edit(&mut h, FormEdit::LongEdge("640".into()));
    edit(&mut h, FormEdit::Bordered(true));
    edit(&mut h, FormEdit::BorderWidth(BorderWidth::new(30).unwrap()));
    edit(&mut h, FormEdit::BorderColor(BorderColor::Gray));
    edit(&mut h, FormEdit::Dpi(Dpi::new(96).unwrap()));
    edit(&mut h, FormEdit::Copyright(" © Dan ".into()));
    h.key("Enter");

    let saved = h.saved.last().unwrap();
    assert_eq!(saved.export.folder, Some(out.clone()));
    assert_eq!(saved.export.long_edge, NonZeroU32::new(640));
    let border = Border {
        width: BorderWidth::new(30).unwrap(),
        color: Srgb8::GRAY,
    };
    assert_eq!((saved.export.bordered, saved.export.border), (true, border));
    assert_eq!(saved.export.dpi, Dpi::new(96).unwrap());
    let copyright = Copyright::new("© Dan").unwrap();
    assert_eq!(saved.export.copyright, Some(copyright.clone()));
    assert_eq!(saved.export.name_pattern.to_string(), "{rating}_{name}_{n}");
    assert_eq!(h.app.config.export, saved.export);

    let Phase::Running {
        progress,
        cancelling,
    } = phase(&h)
    else {
        panic!("running: {:?}", phase(&h));
    };
    assert_eq!(
        (progress.total, progress.done(), *cancelling),
        (3, 0, false)
    );
    let (batch, items, settings) = &h.exports[0];
    assert_eq!(*batch, progress.batch);
    assert_eq!(
        *settings,
        ExportSettings {
            metadata: MetadataPolicy::Keep,
            format: ExportFormat::Jpeg(JpegQuality::new(90).unwrap()),
            long_edge: NonZeroU32::new(640),
            border: Some(border),
            dpi: Dpi::new(96).unwrap(),
            copyright: Some(copyright),
            folder: out.clone(),
        }
    );
    let stems: Vec<&str> = items.iter().map(|i| i.stem.as_str()).collect();
    assert_eq!(stems, ["4_DSC00294_1", "0_IMG_4002_2", "0_P8050110_3"]);
    assert_eq!(
        items[2].source(),
        h.path("P8050110.ORF"),
        "a pair exports its RAW"
    );
    assert!(items[2].edits.tone.enabled, "with the asset's edits");
    let meta = h.meta("DSC00294.ARW");
    assert_eq!(
        items[0].metadata,
        Some(KeptMetadata {
            camera: meta.camera.clone(),
            exposure: meta.exposure.clone(),
            captured: meta.captured,
            gps: None,
            rating: Rating::new(4).unwrap(),
            keywords,
            descriptive: Default::default(),
        })
    );

    h.key("Enter");
    assert_eq!(h.exports.len(), 1, "Enter while running starts nothing");
    edit(&mut h, FormEdit::Pattern("changed".into()));
    assert_eq!(
        sheet(&h).form.pattern,
        "{rating}_{name}_{n}",
        "the form is frozen"
    );
}

#[test]
fn a_batch_reports_progress_failures_and_never_overwrites() {
    let mut h = Harness::fixtures();
    let out = h.dir.path().join("out");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("0.jpg"), b"already here").unwrap();
    fs::write(h.path("IMG_4095.DNG"), b"not a DNG").unwrap();
    open_over(&mut h, &[1, 2, 3, 5], &out);
    edit(&mut h, FormEdit::Pattern("{rating}".into()));
    edit(&mut h, FormEdit::Resize(true));
    edit(&mut h, FormEdit::LongEdge("200".into()));
    edit(&mut h, FormEdit::After(AfterExport::Reveal));
    h.key("Enter");
    h.run_exports();

    let Phase::Finished {
        progress,
        cancelled,
    } = phase(&h)
    else {
        panic!("finished: {:?}", phase(&h));
    };
    assert!(!cancelled);
    assert_eq!(progress.total, 4, "the HEIC exports with the rest");
    assert_eq!(
        progress.written,
        [
            out.join("0-1.jpg"),
            out.join("0-2.jpg"),
            out.join("0-3.jpg")
        ]
    );
    assert_eq!(progress.failed.len(), 1, "the broken DNG cannot be decoded");
    assert!(
        progress.failed[0].reason.contains("IMG_4095.DNG"),
        "{}",
        progress.failed[0].reason
    );
    assert_eq!(names_in(&out), ["0-1.jpg", "0-2.jpg", "0-3.jpg", "0.jpg"]);
    assert_eq!(fs::read(out.join("0.jpg")).unwrap(), b"already here");
    let written = image::open(out.join("0-1.jpg")).unwrap();
    assert_eq!(written.width().max(written.height()), 200);
    assert_eq!(
        h.reveals,
        std::slice::from_ref(&progress.written),
        "reveal shows what was written"
    );

    h.key("Enter");
    assert!(h.app.dialog.is_none(), "Enter closes a finished sheet");
    assert!(h.cancels.is_empty());
}

#[test]
fn cancelling_stops_the_batch_and_keeps_the_sheet_until_it_ends() {
    let mut h = Harness::fixtures();
    let out = h.dir.path().join("out");
    open_over(&mut h, &[2, 5], &out);
    h.key("Enter");
    let batch = h.exports[0].0;
    h.send(Message::Exported {
        batch: batch + 7,
        result: Ok(PathBuf::from("/elsewhere.jpg")),
    });
    h.send(Message::Exported {
        batch,
        result: Ok(PathBuf::from("/out/IMG_4002.jpg")),
    });
    h.key("Escape");
    assert_eq!(h.cancels, [batch]);
    let Phase::Running {
        progress,
        cancelling,
    } = phase(&h)
    else {
        panic!("still running");
    };
    assert!(*cancelling);
    assert_eq!(
        progress.written,
        [PathBuf::from("/out/IMG_4002.jpg")],
        "other batches ignored"
    );
    h.key("Escape");
    assert_eq!(h.cancels, [batch], "one cancel is enough");

    h.send(Message::ExportDone {
        batch: batch + 7,
        cancelled: false,
    });
    assert!(matches!(phase(&h), Phase::Running { .. }));
    h.send(Message::ExportDone {
        batch,
        cancelled: true,
    });
    assert!(matches!(
        phase(&h),
        Phase::Finished {
            cancelled: true,
            ..
        }
    ));
    assert!(h.reveals.is_empty(), "nothing to reveal unless asked");
    h.key("Escape");
    assert!(h.app.dialog.is_none());
}

#[test]
fn the_running_export_sheet_keeps_the_folder_from_switching() {
    let dir = TempDir::new("export-switch");
    dir.copy("IMG_4002.JPG");
    let other = TempDir::new("export-switch-other");
    other.copy("P8020007.ORF");
    let (app, effects) = App::new(
        Config::default(),
        vec![dir.path().to_path_buf(), other.path().to_path_buf()],
        WINDOW,
    );
    let mut h = Harness {
        app,
        ..Harness::open(dir)
    };
    h.perform(effects);
    let out = h.dir.path().join("out");
    open_over(&mut h, &[0], &out);
    h.key("Enter");
    h.send(Message::SelectFolder(1));
    assert!(h.cancels.is_empty(), "the sheet covers the sidebar");
    assert_eq!(h.app.folder_index(), Some(0));
    assert!(h.app.export_sheet().is_some());
}

#[test]
fn an_export_through_the_app_matches_the_cli_render_of_the_same_sidecar() {
    let mut h = Harness::fixtures();
    let out = h.dir.path().join("out");
    h.view("IMG_4002.JPG");
    h.send(Message::SetKnob(Knob::Exposure, 0.8));
    h.send(Message::SetKnob(Knob::Contrast, 0.3));
    h.key("]");
    h.flush_writes();
    open_over(&mut h, &[2], &out);
    edit(&mut h, FormEdit::Metadata(MetadataPolicy::Strip));
    h.key("Enter");
    h.run_exports();
    let Phase::Finished { progress, .. } = phase(&h) else {
        panic!("finished");
    };
    assert!(progress.failed.is_empty());
    let exported = fs::read(&progress.written[0]).unwrap();

    // `crema render`'s composition: the sidecar's edits, develop at full size, JPEG 90.
    let asset = h.app.library.asset(h.id("IMG_4002.JPG")).unwrap().clone();
    let edits = xmp::read(&asset).unwrap().edits.unwrap();
    assert!(edits.tone.enabled && edits.geometry.enabled, "{edits:?}");
    let image = crema_library::develop(&h.path("IMG_4002.JPG"), &edits, None, None).unwrap();
    let upright =
        crema_library::develop(&h.path("IMG_4002.JPG"), &EditParams::default(), None, None)
            .unwrap();
    assert_eq!(
        (image.width(), image.height()),
        (upright.height(), upright.width()),
        "full size, turned a quarter"
    );
    let cli = crema_io::encode(
        &image,
        ExportFormat::Jpeg(JpegQuality::new(90).unwrap()),
        &Tags::default(),
    )
    .unwrap();
    assert!(exported == cli, "the app and the CLI write the same bytes");
}

#[test]
fn a_framed_tiff_with_a_copyright_matches_the_cli_render() {
    let mut h = Harness::fixtures();
    let out = h.dir.path().join("out");
    open_over(&mut h, &[2], &out);
    for change in [
        FormEdit::Kind(ExportKind::Tiff16),
        FormEdit::Resize(true),
        FormEdit::LongEdge("500".into()),
        FormEdit::Bordered(true),
        FormEdit::BorderWidth(BorderWidth::new(45).unwrap()),
        FormEdit::BorderColor(BorderColor::Custom),
        FormEdit::BorderHex("#336699".into()),
        FormEdit::Dpi(Dpi::new(360).unwrap()),
        FormEdit::Metadata(MetadataPolicy::Strip),
        FormEdit::Copyright("© 2026 Crema".into()),
    ] {
        edit(&mut h, change);
    }
    h.key("Enter");
    h.run_exports();
    let Phase::Finished { progress, .. } = phase(&h) else {
        panic!("finished");
    };
    assert!(progress.failed.is_empty());
    let exported = fs::read(&progress.written[0]).unwrap();

    let border = Border {
        width: BorderWidth::new(45).unwrap(),
        color: Srgb8([0x33, 0x66, 0x99]),
    };
    let edge = NonZeroU32::new(500);
    let image = crema_library::develop(
        &h.path("IMG_4002.JPG"),
        &EditParams::default(),
        edge,
        Some(border),
    )
    .unwrap();
    assert_eq!(
        image.width().max(image.height()),
        500 + 2 * 23,
        "4.5% of 500 is 22.5, rounded up, on each side"
    );
    let copyright = Copyright::new("© 2026 Crema").unwrap();
    let tags = Tags {
        dpi: Dpi::new(360).unwrap(),
        copyright: Some(&copyright),
        kept: None,
    };
    let cli = crema_io::encode(&image, ExportFormat::Tiff16, &tags).unwrap();
    assert!(exported == cli, "the app and the CLI write the same bytes");
}

#[test]
fn question_mark_toggles_the_help_and_never_covers_another_dialog() {
    let mut h = Harness::fixtures();
    h.key("shift+?");
    assert_eq!(h.app.dialog, Some(Dialog::Help));
    h.key("3");
    h.key("shift+?");
    assert_eq!(h.app.dialog, None);
    h.key("cmd+/");
    assert_eq!(h.app.dialog, Some(Dialog::Help));
    h.key("Escape");
    assert_eq!(h.app.dialog, None);
    h.send(Message::CellOpened(h.id("IMG_4002.JPG")));
    h.key("cmd+/");
    assert_eq!(
        h.app.dialog,
        Some(Dialog::Help),
        "help opens over the viewer"
    );
    h.key("Enter");
    assert_eq!(h.app.dialog, None);

    h.click(0, Mods::NONE);
    h.key("Delete");
    assert!(matches!(h.app.dialog, Some(Dialog::Trash(_))));
    h.key("shift+?");
    assert!(
        matches!(h.app.dialog, Some(Dialog::Trash(_))),
        "the trash prompt stays"
    );
}

#[test]
fn an_export_keeping_metadata_carries_what_describes_the_picture() {
    let dir = TempDir::new("export-descriptive");
    let jpeg = dir.copy("IMG_4002.JPG");
    fs::write(
        jpeg.with_file_name("IMG_4002.JPG.xmp"),
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF
             xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
           <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
            <dc:description><rdf:Alt>
             <rdf:li xml:lang="x-default">exiftool wrote this</rdf:li>
            </rdf:Alt></dc:description>
            <dc:creator><rdf:Seq><rdf:li>Dan</rdf:li></rdf:Seq></dc:creator>
           </rdf:Description></rdf:RDF></x:xmpmeta>"#,
    )
    .unwrap();
    let mut h = Harness::open(dir);
    let out = h.dir.path().join("out");
    open_over(&mut h, &[0], &out);
    h.key("Enter");
    h.run_exports();
    let written = out.join(&names_in(&out)[0]);
    let packet = crema_io::embedded_xmp(&written).unwrap().expect("a packet");
    let found = xmp::descriptive(&packet);
    assert_eq!(found.description.as_deref(), Some("exiftool wrote this"));
    assert_eq!(found.creators, ["Dan"]);
}

/// A batch of two running, one of them finished.
fn running_export(h: &mut Harness, out: &Path) -> u64 {
    open_over(h, &[0, 2], out);
    h.key("Enter");
    let Phase::Running { progress, .. } = phase(h) else {
        panic!("{:?}", phase(h));
    };
    let batch = progress.batch;
    h.send(Message::Exported {
        batch,
        result: Ok(out.join("first.jpg")),
    });
    batch
}

fn done(h: &mut Harness, batch: u64, cancelled: bool) {
    h.send(Message::ExportDone { batch, cancelled });
}

#[test]
fn quitting_during_an_export_asks_and_keep_exporting_goes_on() {
    let out = TempDir::new("quit-keep");
    let mut h = Harness::fixtures();
    let batch = running_export(&mut h, out.path());
    h.send(Message::Closing);
    assert_eq!(h.exits, 0, "the window stays open");
    assert_eq!(h.app.quit(), Some(Quit::Export));
    assert!(h.cancels.is_empty(), "nothing stops until the user says so");
    assert!(h.app.export_sheet().is_some());

    h.send(Message::KeepExporting);
    assert_eq!(h.app.quit(), None);
    assert!(h.cancels.is_empty());
    done(&mut h, batch, false);
    assert_eq!(h.exits, 0, "the export ends and the app stays");
    assert!(matches!(phase(&h), Phase::Finished { .. }));
}

#[test]
fn escape_at_the_question_keeps_exporting() {
    let out = TempDir::new("quit-esc");
    let mut h = Harness::fixtures();
    running_export(&mut h, out.path());
    h.send(Message::Closing);
    h.key("Escape");
    assert_eq!(h.app.quit(), None);
    assert!(h.cancels.is_empty(), "Escape does not stop the batch");
    assert!(matches!(
        phase(&h),
        Phase::Running {
            cancelling: false,
            ..
        }
    ));
}

#[test]
fn cancel_export_and_quit_waits_for_the_batch_to_stop() {
    let out = TempDir::new("quit-stop");
    let mut h = Harness::fixtures();
    let batch = running_export(&mut h, out.path());
    h.send(Message::Closing);
    h.send(Message::StopExportAndQuit);
    assert_eq!(h.cancels, [batch]);
    assert_eq!(h.exits, 0, "encoders still hold temp files");
    assert_eq!(h.app.quit(), Some(Quit::StoppingExport));
    done(&mut h, batch, true);
    assert_eq!(h.exits, 1, "the batch has let go of its temps");
}

#[test]
fn stopping_for_quit_still_saves_changes_first() {
    let out = TempDir::new("quit-saves");
    let mut h = Harness::fixtures();
    let batch = running_export(&mut h, out.path());
    h.send(Message::Action(Action::Rate(3)));
    assert_eq!(h.app.saves().len(), 2);
    h.send(Message::Closing);
    assert_eq!(h.app.quit(), Some(Quit::Export));
    assert!(
        h.app.export_sheet().is_some(),
        "the sheet is not swept away"
    );
    h.send(Message::StopExportAndQuit);
    done(&mut h, batch, true);
    assert_eq!(h.exits, 0);
    assert_eq!(h.app.quit(), Some(Quit::Saving));
    h.flush_writes();
    assert_eq!(h.exits, 1);
}

#[test]
fn quitting_after_stop_was_pressed_only_waits() {
    let out = TempDir::new("quit-stopped");
    let mut h = Harness::fixtures();
    let batch = running_export(&mut h, out.path());
    h.key("Escape");
    assert_eq!(h.cancels, [batch]);
    h.send(Message::Closing);
    assert_eq!(h.app.quit(), Some(Quit::StoppingExport));
    assert_eq!(h.exits, 0);
    done(&mut h, batch, true);
    assert_eq!(h.exits, 1);
}

#[test]
fn a_batch_that_finishes_under_the_question_quits_unless_something_failed() {
    let out = TempDir::new("quit-finish");
    let mut h = Harness::fixtures();
    let batch = running_export(&mut h, out.path());
    h.send(Message::Closing);
    done(&mut h, batch, false);
    assert_eq!(h.exits, 1, "nothing is left to ask about");

    let mut h = Harness::fixtures();
    let batch = running_export(&mut h, out.path());
    h.send(Message::Exported {
        batch,
        result: Err(sheet(&h).targets[1].failure("the disk is full")),
    });
    h.send(Message::Closing);
    done(&mut h, batch, false);
    assert_eq!(h.exits, 0, "the failure stays on screen");
    assert_eq!(h.app.quit(), None);
    assert!(matches!(phase(&h), Phase::Finished { .. }));
}

#[test]
fn a_batch_cancelled_by_closing_its_folder_still_holds_the_quit_until_it_stops() {
    let out = TempDir::new("quit-folder");
    let mut h = Harness::fixtures();
    let batch = running_export(&mut h, out.path());
    h.app.dialog = None;
    h.send(Message::RemoveFolder(0));
    h.send(Message::Closing);
    assert_eq!(h.exits, 0);
    done(&mut h, batch, true);
    assert_eq!(h.exits, 1);
}

#[test]
fn quit_anyway_does_nothing_while_an_export_holds_the_quit() {
    let out = TempDir::new("quit-anyway");
    let mut h = Harness::fixtures();
    running_export(&mut h, out.path());
    h.send(Message::Closing);
    h.key("cmd+d");
    assert_eq!(h.exits, 0);
    h.send(Message::StopExportAndQuit);
    h.send(Message::QuitAnyway);
    assert_eq!(h.exits, 0);
}

#[test]
fn unreadable_edits_prevent_export_and_report_the_photo() {
    let mut h = Harness::generated(&["a.jpg"]);
    let sidecar = h.app.library.asset(h.id("a.jpg")).unwrap().sidecar_path();
    fs::write(&sidecar,r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crema="https://crema.photo/ns/1.0/" crema:Version="99" crema:Edits="bad TOML"/></rdf:RDF>"#).unwrap();
    h = Harness::open(h.dir);
    assert!(h.app.saves().edits_locked(h.id("a.jpg")).is_some());
    let out = TempDir::new("export");
    open_over(&mut h, &[0], out.path());
    h.key("Enter");
    h.run_exports();
    assert!(
        names_in(out.path()).is_empty(),
        "exported {:?} with locked edits, phase {:?}",
        names_in(out.path()),
        phase(&h)
    );
}

#[test]
fn the_export_sheet_refuses_a_replaced_photo() {
    let mut h = Harness::generated(&["a.jpg"]);
    let out = TempDir::new("export-changed");
    open_over(&mut h, &[0], out.path());
    h.key("Enter");
    assert_eq!(h.exports.len(), 1);
    image::RgbImage::new(72, 48)
        .save(h.dir.path().join("a.jpg"))
        .unwrap();
    h.run_exports();
    assert!(names_in(out.path()).is_empty(), "{:?}", phase(&h));
}

#[test]
fn a_batch_reports_changed_and_unreadable_photos_and_keeps_good_edits() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg", "d.jpg"]);
    let broken = h.app.library.asset(h.id("b.jpg")).unwrap().sidecar_path();
    let newer = h.app.library.asset(h.id("c.jpg")).unwrap().sidecar_path();
    fs::write(&broken, "<rdf:RDF><open></rdf:RDF>").unwrap();
    let text = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:crema="https://crema.photo/ns/1.0/" crema:Version="99" crema:Edits="bad TOML"/></rdf:RDF>"#;
    fs::write(&newer, text).unwrap();
    h = Harness::open(h.dir);
    assert!(h.app.unknown_metadata.contains(&h.id("b.jpg")));
    let out = TempDir::new("export-mixed");
    h.click(3, Mods::NONE);
    h.key("4");
    open_over(&mut h, &[0, 1, 2, 3], out.path());
    edit(&mut h, FormEdit::Pattern("{n}-{rating}-{name}".into()));
    h.key("Enter");
    image::RgbImage::new(72, 48).save(h.path("a.jpg")).unwrap();
    h.run_exports();
    let Phase::Finished {
        progress,
        cancelled: false,
    } = phase(&h)
    else {
        panic!("unexpected phase {:?}", phase(&h));
    };
    assert_eq!((progress.total, progress.done()), (4, 4));
    assert_eq!(progress.failed.len(), 3);
    for name in ["a.jpg", "b.jpg", "c.jpg"] {
        assert!(
            progress
                .failed
                .iter()
                .any(|failure| failure.reason.contains(name)),
            "{progress:?}"
        );
    }
    assert_eq!(names_in(out.path()), ["4-4-d.jpg"]);
    assert_eq!(
        fs::read_to_string(broken).unwrap(),
        "<rdf:RDF><open></rdf:RDF>"
    );
    assert_eq!(fs::read_to_string(newer).unwrap(), text);
}

#[test]
fn keeping_descriptive_metadata_reads_the_document_in_the_worker() {
    let mut h = Harness::generated(&["photo.jpg"]);
    let out = TempDir::new("export-late-metadata");
    let sidecar = h
        .app
        .library
        .asset(h.id("photo.jpg"))
        .unwrap()
        .sidecar_path();
    open_over(&mut h, &[0], out.path());
    h.key("Enter");
    fs::write(sidecar, r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:creator><rdf:Seq><rdf:li>Dan</rdf:li></rdf:Seq></dc:creator></rdf:Description></rdf:RDF>"#).unwrap();
    h.run_exports();
    let packet = crema_io::embedded_xmp(&out.path().join("photo.jpg"))
        .unwrap()
        .unwrap();
    assert_eq!(xmp::descriptive(&packet).creators, ["Dan"]);
}

#[test]
fn omitting_gps_keeps_the_rating_and_is_remembered_for_the_next_export() {
    let mut h = Harness::generated(&["a.jpg"]);
    let out = h.dir.path().join("out");
    h.click(0, Mods::NONE);
    h.key("4");
    h.flush_writes();
    open_over(&mut h, &[0], &out);
    edit(&mut h, FormEdit::Metadata(MetadataPolicy::WithoutGps));
    h.key("Enter");
    let (_, items, settings) = &h.exports[0];
    assert_eq!(settings.metadata, MetadataPolicy::WithoutGps);
    assert_eq!(items[0].metadata.as_ref().unwrap().rating.stars(), 4);
    assert_eq!(
        h.saved.last().unwrap().export.metadata,
        MetadataPolicy::WithoutGps
    );
    h.run_exports();
    h.key("Escape");
    h.key("cmd+e");
    assert_eq!(sheet(&h).form.metadata, MetadataPolicy::WithoutGps);
}

fn choose_folder(h: &mut Harness) -> u64 {
    let effects = h.app.update(Message::PickExportFolder);
    let [Effect::PickExportFolder(ticket)] = effects.as_slice() else {
        panic!("Expected one folder window");
    };
    *ticket
}

#[test]
fn a_chosen_export_folder_keeps_its_exact_name_and_stays_out_of_the_library() {
    let mut h = Harness::generated(&["photo.jpg"]);
    let temp = TempDir::new("destination");
    let other = temp.path().join("Photos");
    let out = temp.path().join("Photos ");
    fs::create_dir(&other).unwrap();
    fs::create_dir(&out).unwrap();
    open_over(&mut h, &[0], &other);
    let roots = h.app.config.roots.clone();
    let ticket = choose_folder(&mut h);
    assert!(h.app.update(Message::PickExportFolder).is_empty());
    h.key("Enter");
    assert!(h.exports.is_empty());
    h.send(Message::ExportFolderPicked {
        ticket,
        result: Ok(Some(out.clone())),
    });
    assert_eq!(sheet(&h).form.validate().unwrap().folder, Some(out.clone()));
    h.key("Enter");
    h.run_exports();
    assert_eq!(names_in(&out).len(), 1);
    assert!(names_in(&other).is_empty());
    assert_eq!(h.app.config.roots, roots);
    assert_eq!(h.app.config.export.folder, Some(out));
    assert_eq!(h.names(), ["photo.jpg"]);
}

#[test]
fn cancelling_or_answering_a_closed_folder_window_cannot_redirect_an_export() {
    let mut h = Harness::generated(&["a.jpg"]);
    let old = TempDir::new("old");
    let out = TempDir::new("new");
    open_over(&mut h, &[0], old.path());
    let closed = choose_folder(&mut h);
    h.key("Escape");
    open_over(&mut h, &[0], out.path());
    let current = choose_folder(&mut h);
    h.send(Message::ExportFolderPicked {
        ticket: closed,
        result: Ok(Some(old.path().to_owned())),
    });
    assert_eq!(sheet(&h).form.folder, out.path().display().to_string());
    h.send(Message::ExportFolderPicked {
        ticket: current,
        result: Ok(None),
    });
    assert_eq!(sheet(&h).form.folder, out.path().display().to_string());
    let ticket = choose_folder(&mut h);
    edit(&mut h, FormEdit::Folder(out.path().display().to_string()));
    h.send(Message::ExportFolderPicked {
        ticket,
        result: Ok(Some(old.path().to_owned())),
    });
    h.key("Enter");
    h.run_exports();
    assert!(names_in(old.path()).is_empty());
    assert_eq!(names_in(out.path()).len(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn a_folder_name_that_cannot_be_shown_never_sends_files_to_a_similar_name() {
    use std::os::unix::ffi::OsStringExt;
    let mut h = Harness::generated(&["a.jpg"]);
    let temp = TempDir::new("folder-encoding");
    let path = temp.path().join(std::ffi::OsString::from_vec(vec![0xff]));
    let lossy = PathBuf::from(path.to_string_lossy().into_owned());
    fs::create_dir(&path).unwrap();
    fs::create_dir(&lossy).unwrap();
    open_over(&mut h, &[0], &lossy);
    let ticket = choose_folder(&mut h);
    h.send(Message::ExportFolderPicked {
        ticket,
        result: Ok(Some(path)),
    });
    h.key("Enter");
    assert!(h.exports.is_empty());
    assert!(names_in(&lossy).is_empty());
    assert!(matches!(
        sheet(&h).destination,
        crate::export::Destination::Failed(_)
    ));
    edit(&mut h, FormEdit::Folder(temp.path().display().to_string()));
    h.key("Enter");
    assert_eq!(h.exports.len(), 1);
}

#[test]
fn a_long_report_pages_through_every_failure_without_starting_another_export() {
    use super::screen::Screen;

    let mut h = Harness::generated(&[
        "a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg", "f.jpg", "g.jpg", "h.jpg", "i.jpg", "j.jpg",
    ]);
    let out = h.dir.path().join("blocked");
    fs::write(&out, b"untouched").unwrap();
    h.key("cmd+a");
    h.key("cmd+e");
    edit(&mut h, FormEdit::Folder(out.display().to_string()));
    h.key("Enter");
    h.run_exports();
    let Phase::Finished { progress, .. } = phase(&h) else {
        panic!()
    };
    assert_eq!(progress.failed.len(), 10);
    let first = progress.failed[0].reason.clone();
    let last = progress.failed[9].reason.clone();
    let mut screen = Screen::new(h.app);
    let labels = screen.texts();
    assert!(labels.contains(&"Export Failed".into()));
    assert!(labels.contains(&first) && !labels.contains(&last));
    assert!(labels.contains(&"1 to 8 of 10".into()));
    assert!(!labels.iter().any(|label| label.starts_with("Show in ")));
    screen.click("Next");
    let labels = screen.texts();
    assert!(labels.contains(&last) && !labels.contains(&first));
    assert!(labels.contains(&"9 to 10 of 10".into()));
    screen.click("Previous");
    assert!(screen.texts().contains(&first));
    screen.click("Last");
    assert!(screen.texts().contains(&last));
    screen.click("First");
    assert!(screen.texts().contains(&first));
    h.app = screen.into_app();
    h.key("Enter");
    assert!(h.app.export_sheet().is_none());
    assert!(h.exports.is_empty() && h.reveals.is_empty());
    assert_eq!(fs::read(out).unwrap(), b"untouched");
}

#[test]
fn only_the_finished_batch_can_show_its_written_files_on_request() {
    use crate::export::ReportAction;
    let mut h = Harness::generated(&["one.jpg", "two.jpg"]);
    let out = h.dir.path().join("out");
    open_over(&mut h, &[0, 1], &out);
    edit(&mut h, FormEdit::After(AfterExport::Nothing));
    h.key("Enter");
    let batch = h.exports[0].0;
    let show = |batch| Message::ExportReport {
        batch,
        action: ReportAction::Reveal,
    };
    h.send(show(batch));
    h.run_exports();
    h.send(show(batch + 1));
    assert!(h.reveals.is_empty());
    h.send(show(batch));
    assert_eq!(h.reveals, [vec![out.join("one.jpg"), out.join("two.jpg")]]);
    h.key("Enter");
    h.send(show(batch));
    assert_eq!(h.reveals.len(), 1);
    assert_eq!(names_in(&out), ["one.jpg", "two.jpg"]);
}

#[test]
fn a_page_of_scan_warnings_stays_in_range_as_files_are_repaired() {
    use super::screen::Screen;
    let mut h = Harness::generated(&[
        "a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg", "f.jpg", "g.jpg", "h.jpg", "i.jpg", "j.jpg",
    ]);
    for name in 'a'..='j' {
        fs::write(h.path(&format!("{name}.jpg.xmp")), b"broken <").unwrap();
    }
    h.send(Message::Refresh);
    h.send(Message::ShowScanWarnings);
    let mut screen = Screen::new(h.app);
    assert!(screen.texts().contains(&"1 to 8 of 10".into()));
    screen.click("Next");
    assert!(screen.texts().contains(&"9 to 10 of 10".into()));
    h.app = screen.into_app();
    for name in 'a'..='i' {
        fs::remove_file(h.path(&format!("{name}.jpg.xmp"))).unwrap();
    }
    h.send(Message::WindowFocused);
    let mut screen = Screen::new(h.app);
    let labels = screen.texts();
    assert!(labels.contains(&"j.jpg.xmp".into()), "{labels:?}");
    assert!(!labels.contains(&"Previous".into()));
}

#[test]
fn a_numbered_export_uses_each_photos_own_folder_and_keeps_the_number_on_retry() {
    use super::screen::Screen;
    let mut h = Harness::generated(&["North/a.jpg", "South/b.jpg"]);
    let bad = h.path("South/b.jpg.xmp");
    fs::write(&bad, b"broken <").unwrap();
    h = Harness::open(h.dir);
    let out = TempDir::new("numbered-prints");
    open_over(&mut h, &[0, 1], out.path());
    let pattern = "{folder}-{n:04}-{name}";
    edit(&mut h, FormEdit::Pattern(pattern.into()));
    let mut screen = Screen::new(h.app);
    assert!(
        screen
            .texts()
            .iter()
            .any(|s| s.ends_with("/North-0001-a.jpg"))
    );
    h.app = screen.into_app();
    h.key("Enter");
    h.run_exports();
    assert_eq!(names_in(out.path()), ["North-0001-a.jpg"]);
    assert_eq!(h.app.config.export.name_pattern.to_string(), pattern);
    fs::remove_file(bad).unwrap();
    h.send(Message::WindowFocused);
    let mut screen = Screen::new(h.app);
    screen.click("Review Failed");
    assert!(
        screen
            .texts()
            .iter()
            .any(|s| s.ends_with("/South-0002-b.jpg"))
    );
    h.app = screen.into_app();
    h.key("Enter");
    h.run_exports();
    assert_eq!(
        names_in(out.path()),
        ["North-0001-a.jpg", "South-0002-b.jpg"]
    );
}

#[test]
fn reviewing_failures_keeps_their_numbers_and_never_repeats_successful_exports() {
    use super::screen::Screen;
    let mut h = Harness::generated(&[
        "a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg", "f.jpg", "g.jpg", "h.jpg", "i.jpg", "j.jpg",
    ]);
    let broken = h.path("c.jpg.xmp");
    fs::write(&broken, b"broken <").unwrap();
    h = Harness::open(h.dir);
    let out = TempDir::new("retry");
    h.key("cmd+a");
    h.key("cmd+e");
    edit(&mut h, FormEdit::Folder(out.path().display().to_string()));
    edit(&mut h, FormEdit::Pattern("{n}-{name}".into()));
    h.key("Enter");
    let batch = h.exports[0].0;
    let review = |batch| Message::ExportReport {
        batch,
        action: crate::export::ReportAction::ReviewFailed,
    };
    h.send(review(batch));
    assert!(matches!(phase(&h), Phase::Running { .. }));
    h.run_exports();
    let first = names_in(out.path());
    assert_eq!(first.len(), 9);
    assert!(!first.contains(&"03-c.jpg".into()));
    let a = fs::read(out.path().join("01-a.jpg")).unwrap();
    let existing = out.path().join("03-c.jpg");
    fs::write(&existing, b"other work").unwrap();
    h.send(review(batch + 1));
    assert!(matches!(phase(&h), Phase::Finished { .. }));
    fs::remove_file(broken).unwrap();
    h.send(Message::WindowFocused);
    let mut screen = Screen::new(h.app);
    assert!(screen.texts().contains(&"Some Exports Failed".into()));
    screen.click("Review Failed");
    let labels = screen.texts();
    assert!(labels.contains(&"Export 1 Photo".into()), "{labels:?}");
    assert!(
        labels.iter().any(|line| line.ends_with("/03-c.jpg")),
        "{labels:?}"
    );
    h.app = screen.into_app();
    assert!(h.exports.is_empty());
    assert_eq!(h.app.selection.len(), 10);
    h.key("Enter");
    assert_eq!(h.exports[0].1.len(), 1);
    h.run_exports();
    let Phase::Finished { progress, .. } = phase(&h) else {
        panic!()
    };
    assert_eq!(progress.written, [out.path().join("03-c-1.jpg")]);
    assert!(progress.failed.is_empty());
    assert_eq!(names_in(out.path()).len(), 11);
    assert_eq!(fs::read(existing).unwrap(), b"other work");
    assert_eq!(fs::read(out.path().join("01-a.jpg")).unwrap(), a);
    h.send(review(batch));
    assert!(matches!(phase(&h), Phase::Finished { .. }));
}

#[test]
fn a_replacement_never_takes_the_place_of_a_failed_photo_in_a_retry() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    let out = TempDir::new("retry-replaced");
    let blocked = out.path().join("blocked");
    fs::write(&blocked, b"keep").unwrap();
    open_over(&mut h, &[0, 1], &blocked);
    h.key("Enter");
    let batch = h.exports[0].0;
    h.run_exports();
    let before = h.app.library.file(h.id("a.jpg"));
    image::RgbImage::new(100, 90).save(h.path("a.jpg")).unwrap();
    h.send(Message::WindowFocused);
    assert_ne!(before, h.app.library.file(h.id("a.jpg")));
    h.send(Message::ExportReport {
        batch,
        action: crate::export::ReportAction::ReviewFailed,
    });
    edit(&mut h, FormEdit::Folder(out.path().display().to_string()));
    h.key("Enter");
    h.run_exports();
    let Phase::Finished { progress, .. } = phase(&h) else {
        panic!()
    };
    assert_eq!(progress.total, 2);
    assert_eq!(progress.failed.len(), 1);
    assert!(
        progress.failed[0]
            .reason
            .starts_with("a.jpg: the photo changed")
    );
    assert_eq!(names_in(out.path()), ["b.jpg", "blocked"]);
    assert_eq!(fs::read(blocked).unwrap(), b"keep");
}

#[test]
fn reviewing_a_cancelled_batch_omits_successes_and_photos_it_never_reached() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    fs::write(h.path("b.jpg.xmp"), b"broken <").unwrap();
    h = Harness::open(h.dir);
    let out = TempDir::new("retry-cancelled");
    open_over(&mut h, &[0, 1, 2], out.path());
    h.key("Enter");
    let (batch, items, settings) = h.exports.pop().unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let cancelled = crema_library::export_batch(&items, &settings, &cancel, |_, result| {
        h.send(Message::Exported {
            batch,
            result: Ok(result.unwrap()),
        });
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    assert!(cancelled);
    done(&mut h, batch, cancelled);
    h.send(Message::ExportReport {
        batch,
        action: crate::export::ReportAction::ReviewFailed,
    });
    assert_eq!(sheet(&h).targets.len(), 1);
    assert_eq!(sheet(&h).targets[0].id, h.id("b.jpg"));
    h.key("Escape");
    assert!(h.exports.is_empty());
    assert_eq!(names_in(out.path()), ["a.jpg"]);
}

#[test]
fn a_long_export_name_keeps_the_previewed_number_even_when_the_name_is_taken() {
    use super::screen::Screen;
    let folder = "海".repeat(84);
    let mut h = Harness::generated(&[&format!("{folder}/one.jpg"), &format!("{folder}/two.jpg")]);
    let out = TempDir::new("long-numbered-exports");
    open_over(&mut h, &[0, 1], out.path());
    edit(&mut h, FormEdit::Pattern("{folder}-{n:04}".into()));
    let mut screen = Screen::new(h.app);
    let preview = screen
        .texts()
        .into_iter()
        .find(|s| s.starts_with("First file: "))
        .unwrap();
    assert!(preview.ends_with("-0001.jpg"), "{preview}");
    let first = PathBuf::from(preview.strip_prefix("First file: ").unwrap());
    assert_eq!(first.parent(), Some(out.path()));
    fs::write(&first, b"earlier file").unwrap();
    h.app = screen.into_app();
    h.key("Enter");
    h.run_exports();
    let prefix = first
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_suffix("-0001.jpg")
        .unwrap();
    let names = names_in(out.path());
    assert_eq!(
        names,
        [
            format!("{prefix}-0001-1.jpg"),
            format!("{prefix}-0001.jpg"),
            format!("{prefix}-0002.jpg")
        ]
    );
    assert_eq!(fs::read(&first).unwrap(), b"earlier file");
    for name in [&names[0], &names[2]] {
        assert!(image::open(out.path().join(name)).is_ok());
    }
}
