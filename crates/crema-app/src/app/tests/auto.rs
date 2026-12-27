use super::*;
use crate::panel::Knob;
use crate::viewer::{Side, Source, ZoomTo};
use crema_core::{CropRect, Rotation};

fn photo(dir: &TempDir, name: &str) {
    let image = image::RgbImage::from_fn(128, 96, |x, y| {
        let value = 15 + ((x * 130 / 128 + y * 30 / 96) as u8);
        image::Rgb([value, value.saturating_add(8), value.saturating_sub(7)])
    });
    image.save(dir.path().join(name)).unwrap();
}

fn harness() -> Harness {
    let dir = TempDir::new("auto");
    photo(&dir, "first.jpg");
    photo(&dir, "second.jpg");
    let mut h = Harness::open(dir);
    h.view("first.jpg");
    h
}

fn edits(h: &Harness) -> EditParams {
    h.viewer().history().current().clone()
}

fn pixels(h: &Harness) -> Vec<u8> {
    let Handle::Rgba { pixels, .. } = &h.viewer().frame.as_ref().unwrap().image else {
        panic!("RGBA frame");
    };
    pixels.to_vec()
}

fn finish(h: &mut Harness) {
    h.run_auto();
    h.render_all();
    assert!(h.app.settled());
}

#[test]
fn auto_is_one_undo_step_preserves_other_edits_and_saves_on_reopen() {
    let mut h = harness();
    let effects = h.app.change(|e| {
        e.geometry.enabled = true;
        e.geometry.params.rotation = Rotation::Deg90;
        e.geometry.params.crop = Some(CropRect {
            x: 0.1,
            y: 0.1,
            width: 0.8,
            height: 0.8,
        });
        e.white_balance.enabled = true;
        e.white_balance.params.temperature_k = 6200.0;
        e.detail.enabled = true;
        e.detail.params.sharpen = 0.25;
        e.curves.enabled = true;
        e.hsl.enabled = true;
        e.levels.enabled = true;
    });
    h.perform(effects);
    h.render_all();
    h.flush_writes();
    let before = edits(&h);
    let before_pixels = pixels(&h);
    let original = fs::read(h.path("first.jpg")).unwrap();
    h.send(Message::Auto);
    assert!(!h.app.settled(), "analysis is part of render readiness");
    h.send(Message::Auto);
    assert_eq!(h.auto.len(), 1, "duplicate clicks queue nothing");
    finish(&mut h);
    let after = edits(&h);
    assert_ne!(after, before);
    assert_ne!(pixels(&h), before_pixels);
    assert!(after.tone.enabled && after.enhance.enabled);
    let mut unrelated = after.clone();
    unrelated.tone = before.tone.clone();
    unrelated.enhance = before.enhance.clone();
    assert_eq!(unrelated, before);
    h.key("cmd+z");
    assert_eq!(edits(&h), before);
    h.key("shift+cmd+z");
    assert_eq!(edits(&h), after);
    h.flush_writes();
    let asset = h.app.library.asset(h.viewer().asset).unwrap();
    assert_eq!(xmp::read(asset).unwrap().edits.unwrap(), after);
    h.send(Message::Auto);
    finish(&mut h);
    assert_eq!(edits(&h), after);
    assert!(h.writes.is_empty(), "repeating Auto writes nothing");
    h.key("cmd+z");
    assert_eq!(edits(&h), before, "repeated Auto adds no undo entry");
    h.key("shift+cmd+z");
    h.flush_writes();
    assert_eq!(fs::read(h.path("first.jpg")).unwrap(), original);
    let dir = h.dir;
    let mut reopened = Harness::open(dir);
    reopened.view("first.jpg");
    assert_eq!(edits(&reopened), after);
}

#[test]
fn auto_cannot_start_while_loading_cropping_viewing_original_or_read_only() {
    let mut h = harness();
    h.app.viewer_mut().unwrap().source = Source::Loading;
    h.send(Message::Auto);
    assert!(h.auto.is_empty());
    h.view("first.jpg");
    h.key("c");
    h.send(Message::Auto);
    assert!(h.auto.is_empty());
    h.key("Escape");
    h.send(Message::Before(true));
    h.send(Message::Auto);
    assert!(h.auto.is_empty());
    h.send(Message::Before(false));
    h.app.viewer_mut().unwrap().side = Side::Jpeg;
    h.send(Message::Auto);
    assert!(h.auto.is_empty());
    h.app.viewer_mut().unwrap().side = Side::Raw;
    let id = h.viewer().asset;
    h.app
        .saves
        .set_edits_lock(id, Some(&EditsLock::Newer("99".into())));
    h.send(Message::Auto);
    assert!(h.auto.is_empty());
    assert!(h.writes.is_empty());
}

#[test]
fn a_late_white_balance_sample_cannot_replace_a_newer_one_or_a_manual_edit() {
    let mut h = harness();
    let first = h.app.update(Message::AutoWhiteBalance);
    let second = h.app.update(Message::AutoWhiteBalance);
    h.perform(first);
    assert!(h.writes.is_empty());
    h.perform(second);
    assert!(edits(&h).white_balance.enabled);
    let old = h.app.update(Message::AutoWhiteBalance);
    h.send(Message::SetKnob(Knob::Exposure, 0.75));
    let before = edits(&h);
    let count = h.writes.len();
    h.perform(old);
    assert_eq!(h.writes.len(), count);
    assert_eq!(edits(&h), before);
}

#[test]
fn auto_ignores_results_after_manual_edits_even_when_undone() {
    for undo in [false, true] {
        let mut h = harness();
        h.send(Message::Auto);
        h.send(Message::SetKnob(Knob::Exposure, 0.75));
        if undo {
            h.key("cmd+z");
        }
        let manual = edits(&h);
        let writes = h.writes.len();
        finish(&mut h);
        assert_eq!(edits(&h), manual);
        assert_eq!(h.writes.len(), writes);
    }
}

#[test]
fn auto_ignores_results_after_a_slider_preview_and_crop_entry() {
    let mut h = harness();
    h.send(Message::Auto);
    h.send(Message::Slide(Knob::Exposure, 0.3));
    h.run_auto();
    assert_eq!(edits(&h).tone.params.exposure_ev, 0.3);
    assert!(h.writes.is_empty());
    h.send(Message::SlideReleased);
    h.send(Message::Auto);
    h.key("c");
    h.key("Escape");
    let before = edits(&h);
    let writes = h.writes.len();
    finish(&mut h);
    assert_eq!(edits(&h), before);
    assert_eq!(h.writes.len(), writes);
}

#[test]
fn auto_ignores_an_old_session_even_after_returning_to_the_same_photo() {
    let mut h = harness();
    h.send(Message::Auto);
    let old_session = h.viewer().session;
    h.view("second.jpg");
    finish(&mut h);
    assert_eq!(edits(&h), EditParams::default());
    h.view("first.jpg");
    assert_ne!(h.viewer().session, old_session);
    h.send(Message::Auto);
    let stale = h.auto.remove(0);
    h.view("second.jpg");
    h.view("first.jpg");
    h.send(Message::Auto);
    h.auto.insert(0, stale);
    finish(&mut h);
    assert!(edits(&h).tone.enabled);
    assert_eq!(h.writes.len(), 1);
}

#[test]
fn auto_stays_valid_across_zoom_and_checks_a_new_sidecar_lock_on_arrival() {
    let mut h = harness();
    h.send(Message::Auto);
    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    finish(&mut h);
    assert!(edits(&h).tone.enabled);
    h.flush_writes();
    h.send(Message::Auto);
    let id = h.viewer().asset;
    h.app
        .saves
        .set_edits_lock(id, Some(&EditsLock::Newer("99".into())));
    finish(&mut h);
    assert!(h.writes.is_empty());
    assert!(h.viewer().auto_request.is_none());
}

#[test]
fn auto_failure_names_the_photo_and_never_changes_or_saves_edits() {
    let dir = TempDir::new("auto-black");
    image::RgbImage::new(64, 64)
        .save(dir.path().join("black.png"))
        .unwrap();
    let mut h = Harness::open(dir);
    h.view("black.png");
    h.send(Message::Auto);
    finish(&mut h);
    assert_eq!(edits(&h), EditParams::default());
    assert!(h.writes.is_empty());
    let notice = h.app.notice.as_ref().unwrap();
    assert_eq!(notice.severity, Severity::Error);
    assert!(notice.words.contains("black.png"));
    assert!(notice.words.contains("no usable tonal range for Auto"));
}

#[test]
fn auto_shortcut_respects_text_focus_and_is_listed_in_help() {
    let mut h = harness();
    h.send(Message::TextFocus(true));
    h.key("cmd+u");
    assert!(h.auto.is_empty());
    h.send(Message::TextFocus(false));
    h.key("cmd+u");
    assert_eq!(h.auto.len(), 1);
    finish(&mut h);
    assert!(edits(&h).tone.enabled);
    assert!(
        keymap::KEYMAP
            .iter()
            .any(|binding| binding.action == Action::Auto)
    );
}

#[test]
fn auto_accepts_only_the_latest_request_in_the_same_session() {
    let mut h = harness();
    h.send(Message::Auto);
    let stale = h.auto.remove(0);
    h.send(Message::SetKnob(Knob::Exposure, 0.4));
    h.flush_writes();
    h.send(Message::Auto);
    let newer = h.auto.remove(0);
    let request = h.viewer().auto_request;
    h.auto.push(stale);
    h.run_auto();
    assert_eq!(h.viewer().auto_request, request);
    assert_eq!(edits(&h).tone.params.exposure_ev, 0.4);
    assert!(h.writes.is_empty());
    h.auto.push(newer);
    finish(&mut h);
    assert!(edits(&h).enhance.enabled);
    assert_eq!(h.writes.len(), 1);
}

#[test]
fn auto_exports_the_same_pixels_as_the_saved_edit() {
    use crate::export::Phase;
    use crema_io::{Dpi, ExportFormat, Tags};
    use crema_library::{AfterExport, ExportKind, MetadataPolicy};

    let mut h = harness();
    h.send(Message::Auto);
    finish(&mut h);
    h.flush_writes();
    let adjusted = edits(&h);
    let out = h.dir.path().join("export");
    h.key("cmd+e");
    for change in [
        FormEdit::Folder(out.display().to_string()),
        FormEdit::Kind(ExportKind::Tiff16),
        FormEdit::Resize(false),
        FormEdit::Bordered(false),
        FormEdit::Metadata(MetadataPolicy::Strip),
        FormEdit::Copyright(String::new()),
        FormEdit::Dpi(Dpi::new(300).unwrap()),
        FormEdit::After(AfterExport::Nothing),
    ] {
        h.send(Message::ExportForm(change));
    }
    h.key("Enter");
    assert_eq!(h.exports[0].1[0].edits, adjusted);
    h.run_exports();
    let Phase::Finished { progress, .. } = &h.app.export_sheet().unwrap().phase else {
        panic!("export finished");
    };
    assert!(progress.failed.is_empty());
    assert_eq!(progress.written.len(), 1);
    let actual = fs::read(&progress.written[0]).unwrap();
    let developed = crema_library::develop(&h.path("first.jpg"), &adjusted, None, None).unwrap();
    let expected = crema_io::encode(
        &developed,
        ExportFormat::Tiff16,
        &Tags {
            dpi: Dpi::new(300).unwrap(),
            copyright: None,
            kept: None,
        },
    )
    .unwrap();
    assert_eq!(actual, expected);
}

#[test]
fn auto_scripts_wait_for_analysis_and_the_resulting_full_render() {
    use crate::script::{Op, Script, Step};
    use std::time::Instant;

    for wait in [Step::WaitAuto, Step::WaitRender] {
        let mut h = harness();
        let now = Instant::now();
        let mut script = Script::new(
            vec![wait, Step::Shot(h.path("done.png"))],
            h.path("final.png"),
        );
        h.send(Message::Auto);
        for _ in 0..2 {
            assert!(script.tick(&h.app, now, Duration::ZERO).is_empty());
        }
        h.run_auto();
        assert!(!h.app.settled());
        for _ in 0..2 {
            assert!(script.tick(&h.app, now, Duration::ZERO).is_empty());
        }
        h.render_all();
        assert!(script.tick(&h.app, now, Duration::ZERO).is_empty());
        assert!(matches!(
            script.tick(&h.app, now, Duration::ZERO).as_slice(),
            [Op::Screenshot(_)]
        ));
    }
}

#[test]
fn auto_script_timeout_names_the_file_and_the_unfinished_work() {
    use crate::script::{Op, Script, Step};
    use std::time::Instant;

    let mut h = harness();
    h.send(Message::Auto);
    let mut script = Script::new(vec![Step::WaitAuto], h.path("done.png"));
    let now = Instant::now();
    assert!(script.tick(&h.app, now, Duration::ZERO).is_empty());
    let ops = script.tick(&h.app, now + Duration::from_secs(181), Duration::ZERO);
    let [Op::Fail(reason)] = ops.as_slice() else {
        panic!("timeout fails the script");
    };
    for fact in [
        "first.jpg",
        "source=ready",
        "renders=",
        "frame=Some",
        "auto=Some",
    ] {
        assert!(reason.contains(fact), "{reason}");
    }
    assert!(h.writes.is_empty());
}

#[test]
fn auto_can_analyze_a_three_pixel_photo_without_averaging_it_flat() {
    let dir = TempDir::new("auto-tiny");
    let image = image::RgbImage::from_fn(3, 1, |x, _| {
        image::Rgb([[20; 3], [100; 3], [190; 3]][x as usize])
    });
    image.save(dir.path().join("tiny.png")).unwrap();
    let mut h = Harness::open(dir);
    h.view("tiny.png");
    assert_eq!(
        h.viewer().pyramid().unwrap().levels().last().unwrap().width,
        1
    );
    h.send(Message::Auto);
    finish(&mut h);
    assert!(edits(&h).tone.enabled);
    assert!(h.app.notice.is_none());
    assert_eq!(h.writes.len(), 1);
}

#[test]
fn auto_keeps_texture_inside_a_tight_crop_when_smaller_proxies_are_flat() {
    let dir = TempDir::new("auto-tight-crop");
    let image = image::RgbImage::from_fn(1024, 1024, |x, y| {
        let value = if (512..528).contains(&x) && (512..528).contains(&y) {
            if (x + y) % 2 == 0 { 30 } else { 210 }
        } else {
            120
        };
        image::Rgb([value; 3])
    });
    image.save(dir.path().join("crop.png")).unwrap();
    let mut h = Harness::open(dir);
    h.view("crop.png");
    let effects = h.app.change(|e| {
        e.geometry.enabled = true;
        e.geometry.params.crop = Some(CropRect {
            x: 0.5,
            y: 0.5,
            width: 16.0 / 1024.0,
            height: 16.0 / 1024.0,
        });
    });
    h.perform(effects);
    h.flush_writes();
    let context = edits(&h);
    let source = h.viewer().pyramid().unwrap();
    assert!(crema_pipeline::auto_adjust(source.levels().last().unwrap(), &context).is_none());
    let expected =
        crema_pipeline::auto_adjust(source.top(), &context).expect("the crop has texture");
    assert_eq!(disk::auto_adjust(source, &context), Some(expected));
    h.send(Message::Auto);
    finish(&mut h);
    assert_eq!(edits(&h).tone.params, expected.tone);
    assert_eq!(edits(&h).enhance.params, expected.enhance);
    assert_eq!(edits(&h).geometry, context.geometry);
    assert!(h.app.notice.is_none());
}

#[test]
fn auto_is_cancelled_when_compare_keeps_the_same_viewer_session() {
    let mut h = harness();
    let first = h.id("first.jpg");
    let second = h.id("second.jpg");
    h.app.selection.select_only(second);
    h.app.selection.toggle(first);
    assert_eq!(h.app.selection.focus(), Some(first));
    let session = h.viewer().session;
    h.send(Message::Auto);
    h.key("k");
    assert_eq!(h.app.compare().unwrap().left.session, session);
    assert!(h.app.compare().unwrap().left.auto_request.is_none());
    h.run_auto();
    h.load();
    h.render_all();
    assert!(h.app.settled());
    assert!(h.writes.is_empty());
    h.send(Message::Action(Action::SelectLeft));
    h.render_all();
    assert_eq!(h.viewer().session, session);
    assert!(h.app.can_auto(h.viewer()));
    h.send(Message::Auto);
    finish(&mut h);
    assert!(edits(&h).tone.enabled);
    assert_eq!(h.writes.len(), 1);
}

#[test]
fn a_white_balance_sample_stays_cancelled_after_cancelling_trash() {
    let mut h = harness();
    h.key("4");
    assert_eq!(h.writes.len(), 1);
    let old = h.app.update(Message::AutoWhiteBalance);
    h.key("cmd+Backspace");
    h.key("Enter");
    assert!(h.app.can_cancel_trash());
    h.key("Escape");
    h.flush_writes();
    h.perform(old);
    h.render_all();
    assert_eq!(edits(&h), EditParams::default());
    assert!(h.app.settled());
    assert!(h.writes.is_empty());
}

#[test]
fn a_white_balance_sample_stays_cancelled_after_comparing() {
    let mut h = harness();
    let first = h.id("first.jpg");
    let second = h.id("second.jpg");
    h.app.selection.select_only(second);
    h.app.selection.toggle(first);
    let old = h.app.update(Message::AutoWhiteBalance);
    h.key("k");
    h.load();
    h.send(Message::Action(Action::SelectLeft));
    h.perform(old);
    h.render_all();
    assert_eq!(edits(&h), EditParams::default());
    assert!(h.app.settled());
    assert!(h.writes.is_empty());
}

#[test]
fn a_failed_white_balance_sample_leaves_the_viewer_ready_to_edit() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.view("a.jpg");
    let effects = h.app.update(Message::AutoWhiteBalance);
    let [
        Effect::SampleWhite {
            request, session, ..
        },
    ] = &effects[..]
    else {
        panic!("expected white balance analysis")
    };
    h.send(Message::Sampled {
        request: *request,
        session: *session,
        white_balance: Err("sampling white balance crashed: boom".into()),
    });
    assert_eq!(
        h.app.notice_words(),
        Some("sampling white balance crashed: boom")
    );
    assert!(h.viewer().settled(), "the sample is no longer pending");
    assert!(h.writes.is_empty());
    h.send(Message::AutoWhiteBalance);
    assert!(edits(&h).white_balance.enabled);
}
