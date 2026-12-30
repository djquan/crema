use super::*;
use crate::crop::Preset;
use crate::panel::{HslPart, Knob, Section};
use crate::viewer::{Placement, Pointer, Quality, Side, Source, Zoom, ZoomTo};
use crema_core::{CropRect, CurvePoint, WhiteBalance};

const JPEG: &str = "IMG_4002.JPG";

fn mean(frame: &Frame) -> f64 {
    let Handle::Rgba { pixels, .. } = &frame.image else {
        panic!("an RGBA frame");
    };
    pixels.iter().map(|&v| f64::from(v)).sum::<f64>() / pixels.len() as f64
}

fn on_screen(h: &Harness) -> &Frame {
    h.viewer().frame.as_ref().expect("a frame on screen")
}

fn exposure(h: &Harness) -> f32 {
    h.viewer().history().current().tone.params.exposure_ev
}

fn written_edits(h: &Harness) -> Vec<(String, EditParams)> {
    h.writes
        .iter()
        .filter_map(|e| match e {
            Effect::Write { id, change, .. } => {
                change.edits.clone().map(|edits| (name(&h.app, *id), edits))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_picture_that_does_not_decode_draws_its_panel_disabled() {
    let mut h = Harness::fixtures();
    fs::write(h.path("IMG_3324.HEIC"), b"not a HEIC").unwrap();
    h.send(Message::CellOpened(h.id("IMG_3324.HEIC")));
    h.load();
    let Source::Failed(reason) = &h.viewer().source else {
        panic!("{:?}", h.viewer().source);
    };
    assert!(reason.contains("IMG_3324.HEIC"), "the stage says why");
    assert!(
        h.app.edit_block(h.viewer()).is_some(),
        "the panel draws disabled"
    );
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.key("]");
    h.key("c");
    assert_eq!(h.viewer().history().current(), &EditParams::default());
    assert!(h.viewer().crop.is_none());
    assert!(h.writes.is_empty(), "nothing is written for it");
}

#[test]
fn a_render_goes_on_screen_only_once_the_renderer_holds_it() {
    let mut h = Harness::fixtures();
    h.send(Message::ScaleFactor(2.0));
    h.view(JPEG);
    let before = on_screen(&h).generation;
    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    let job = h.renders.pop().expect("a render for the zoom");
    let frame = job.run();
    assert!(
        !frame.draws_at_once(),
        "a retina render uploads in the background"
    );
    let effects = h.app.update(Message::Rendered {
        session: job.session,
        generation: job.generation,
        result: Ok(frame),
    });
    assert_eq!(
        on_screen(&h).generation,
        before,
        "the last picture stays up while the new one uploads"
    );
    assert!(!h.viewer().settled(), "nothing new is drawn yet");
    let [Effect::Present { frame, .. }] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    assert_eq!(frame.generation, job.generation);
    h.perform(effects);
    assert_eq!(on_screen(&h).generation, job.generation);
    assert!(h.viewer().settled());
}

#[test]
fn a_render_the_renderer_draws_at_once_goes_on_screen_at_once() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    let job = h.renders.pop().expect("a render for the zoom");
    let frame = job.run();
    assert!(frame.draws_at_once(), "{}x{}", frame.width, frame.height);
    let effects = h.app.update(Message::Rendered {
        session: job.session,
        generation: job.generation,
        result: Ok(frame),
    });
    assert!(
        effects.is_empty(),
        "no allocation queues it behind other uploads: {effects:?}"
    );
    assert_eq!(on_screen(&h).generation, job.generation);
    assert!(h.viewer().settled());
}

#[test]
fn an_older_render_uploaded_late_never_covers_a_newer_one() {
    let mut h = Harness::fixtures();
    h.send(Message::ScaleFactor(2.0));
    h.view(JPEG);
    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    h.send(Message::Zoom(ZoomTo::Fit));
    let newer = h.renders.pop().unwrap();
    let older = h.renders.pop().unwrap();
    let present = |h: &mut Harness, job: &RenderJob| {
        h.app.update(Message::Rendered {
            session: job.session,
            generation: job.generation,
            result: Ok(job.run()),
        })
    };
    let late = present(&mut h, &older);
    let early = present(&mut h, &newer);
    assert!(
        !late.is_empty() && !early.is_empty(),
        "both wait on an upload"
    );
    h.perform(early);
    h.perform(late);
    assert_eq!(on_screen(&h).generation, newer.generation);
    assert!(h.viewer().settled());
}

#[test]
fn opening_shows_the_thumbnail_at_once_then_the_decoded_render() {
    let mut h = Harness::fixtures();
    let id = h.id(JPEG);
    h.send(Message::Thumb {
        ticket: h.ticket(id),
        id,
        result: Ok(picture(9)),
    });
    h.send(Message::CellOpened(id));
    let frame = on_screen(&h);
    assert_eq!(frame.placement, Placement::Fit, "the thumbnail stands in");
    assert_eq!((frame.generation, frame.width), (0, 1));
    assert!(matches!(h.viewer().source, Source::Loading));
    assert_eq!(h.opens.len(), 1);
    assert_eq!(h.opens[0].1, h.path(JPEG));
    assert!(h.renders.is_empty(), "nothing to render before the decode");

    h.load();
    assert!(matches!(h.viewer().source, Source::Ready(_)));
    assert_eq!(h.renders.len(), 1);
    assert_eq!(h.renders[0].quality, Quality::Full);
    assert_eq!(
        h.renders[0].edits,
        EditParams::default(),
        "the sidecar has no edits"
    );
    h.render_all();
    let frame = on_screen(&h);
    assert_eq!(frame.generation, 1);
    assert_eq!(frame.quality, Quality::Full);
    let (w, h_) = h.app.viewport();
    assert!(
        frame.width as f32 <= w && frame.height as f32 <= h_,
        "fit: {}x{} inside {w}x{h_}",
        frame.width,
        frame.height
    );
    assert!(frame.width as f32 >= w - 1.0 || frame.height as f32 >= h_ - 1.0);
    let histogram = frame.histogram.as_ref().unwrap();
    assert_eq!(
        histogram.channels[0].iter().sum::<u32>(),
        frame.width * frame.height
    );
    assert!(h.viewer().settled());
    let info = h.viewer().info.clone().unwrap().unwrap();
    assert_eq!(info.exif.dimensions, Some((4032, 3024)));
}

#[test]
fn arrows_open_the_neighbor_and_drop_what_the_last_one_asked_for() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id(JPEG)));
    let first = h.viewer().session;
    h.key("Right");
    assert_eq!(h.viewing().as_deref(), Some("IMG_4095.DNG"));
    assert_ne!(h.viewer().session, first);
    let (old, path, lens) = h.opens.remove(0);
    assert_eq!(old, first);
    h.send(Message::Decoded {
        session: old,
        result: opened(&path, disk::HELD_PIXELS, lens),
    });
    assert!(
        matches!(h.viewer().source, Source::Loading),
        "the JPEG's decode does not land on the DNG"
    );
    assert!(h.renders.is_empty());
    h.key("Left");
    assert_eq!(h.viewing().as_deref(), Some(JPEG));
    h.key("Escape");
    assert_eq!(h.viewing(), None);
    assert_eq!(h.focused().as_deref(), Some(JPEG));
}

fn render_error(job: &RenderJob) -> Message {
    Message::Rendered {
        session: job.session,
        generation: job.generation,
        result: Err("the render crashed".into()),
    }
}

#[test]
fn a_late_render_failure_cannot_cover_a_newer_edit_or_its_notice() {
    let mut h = Harness::generated(&[JPEG]);
    h.view(JPEG);
    h.send(Message::Slide(Knob::Exposure, 0.5));
    let old = h.renders.pop().unwrap();
    h.send(Message::SlideReleased);
    h.app.tell(Severity::Info, "Latest edit");
    h.send(render_error(&old));
    assert_eq!(h.app.notice_words(), Some("Latest edit"));
    h.render_all();
    assert!(h.app.settled());
    h.send(render_error(&old));
    assert_eq!(h.app.notice_words(), Some("Latest edit"));
    assert!(h.app.settled());
}

#[test]
fn a_failed_render_keeps_the_last_frame_and_a_new_edit_can_replace_it() {
    use crate::script::{Op, Script, Step};

    let mut h = Harness::generated(&[JPEG]);
    h.view(JPEG);
    let shown = on_screen(&h).generation;
    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    let failed = h.renders.pop().unwrap();
    h.send(render_error(&failed));
    assert_eq!(on_screen(&h).generation, shown);
    assert!(!h.app.settled());
    let mut script = Script::new(vec![Step::WaitRender], PathBuf::new());
    let ops = script.tick(&h.app, std::time::Instant::now(), Duration::ZERO);
    assert!(
        matches!(&ops[..], [Op::Fail(why)] if why.contains(JPEG) && why.contains("render crashed"))
    );
    assert!(h.app.notice_words().unwrap().contains(JPEG));

    h.send(Message::Slide(Knob::Exposure, 0.5));
    h.send(Message::SlideReleased);
    h.render_all();
    assert!(h.app.settled());
    assert!(on_screen(&h).generation > failed.generation);
    let mut script = Script::new(vec![Step::WaitRender], PathBuf::new());
    assert!(
        script
            .tick(&h.app, std::time::Instant::now(), Duration::ZERO)
            .is_empty()
    );
}

#[test]
fn a_detail_returning_after_zooming_out_cannot_disturb_the_fitted_picture() {
    let dir = TempDir::new("late-detail");
    image::RgbImage::from_pixel(2400, 1600, image::Rgb([80, 90, 100]))
        .save(dir.path().join(JPEG))
        .unwrap();
    let mut h = Harness::open(dir);
    h.hold = 3_100_000;
    h.view(JPEG);
    let effects = h.app.update(Message::Zoom(ZoomTo::Scale(1.0)));
    let (session, path, ask, lens) = effects
        .into_iter()
        .find_map(|e| match e {
            Effect::Detail {
                session,
                path,
                ask,
                lens,
            } => Some((session, path, ask, lens)),
            _ => None,
        })
        .expect("full size needs detail");
    h.send(Message::Zoom(ZoomTo::Fit));
    h.render_all();
    assert!(h.app.settled());
    h.app.tell(Severity::Info, "Fit");
    let read = DetailReader::default().read(&path, ask, lens).map(Arc::new);
    assert!(read.is_ok());
    h.send(Message::Detailed {
        session,
        ask,
        lens,
        result: read,
    });
    assert!(
        h.renders.is_empty(),
        "the old detail cannot cause another render"
    );
    fs::remove_file(&path).unwrap();
    let read = DetailReader::default().read(&path, ask, lens).map(Arc::new);
    assert!(read.is_err());
    h.send(Message::Detailed {
        session,
        ask,
        lens,
        result: read,
    });
    assert_eq!(h.app.notice_words(), Some("Fit"));
    assert!(h.viewer().detail.is_none());
    assert!(h.app.settled());
}

#[test]
fn a_slider_drag_renders_drafts_one_at_a_time_and_records_one_entry() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    let before = mean(on_screen(&h));
    for ev in [0.2, 0.4, 0.6, 0.8, 1.0] {
        h.send(Message::Slide(Knob::Exposure, ev));
    }
    assert_eq!(h.renders.len(), 5, "every move asks for a draft");
    assert!(h.renders.iter().all(|j| j.quality == Quality::Draft));
    assert_eq!(h.renders[4].edits.tone.params.exposure_ev, 1.0);
    assert!(h.writes.is_empty(), "nothing is saved mid-drag");
    let newest = h.viewer().renders.latest();
    let ran = h.render_all();
    assert_eq!(
        ran,
        [newest],
        "the worker runs only the newest waiting move"
    );
    assert_eq!(on_screen(&h).generation, newest);
    assert_eq!(on_screen(&h).quality, Quality::Draft);

    h.send(Message::SlideReleased);
    assert_eq!(h.renders.len(), 1);
    assert_eq!(h.renders[0].quality, Quality::Full);
    assert_eq!(h.renders[0].edits.tone.params.exposure_ev, 1.0);
    h.render_all();
    assert!(h.viewer().settled());
    assert!(
        mean(on_screen(&h)) > before + 20.0,
        "+1 EV is brighter: {before} -> {}",
        mean(on_screen(&h))
    );
    assert_eq!(h.meta(JPEG).edits.tone.params.exposure_ev, 1.0);
    assert!(h.meta(JPEG).edits.tone.enabled);
    assert_eq!(written_edits(&h).len(), 1);

    h.key("cmd+z");
    assert_eq!(exposure(&h), 0.0, "one undo takes back the whole drag");
    assert!(!h.viewer().history().can_undo());
    assert_eq!(h.meta(JPEG).edits, EditParams::default());
    h.key("shift+cmd+z");
    assert_eq!(exposure(&h), 1.0, "redo");
    assert_eq!(written_edits(&h).len(), 3, "undo and redo are saved too");
}

#[test]
fn a_stale_render_is_dropped() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::Slide(Knob::Exposure, 1.0));
    let old = h.renders.remove(0);
    h.send(Message::Slide(Knob::Exposure, 2.0));
    let newer = h.renders.remove(0);
    assert_eq!(newer.generation, old.generation + 1);
    let old_frame = old.run();
    h.send(Message::Rendered {
        session: newer.session,
        generation: newer.generation,
        result: Ok(newer.run()),
    });
    assert_eq!(on_screen(&h).generation, newer.generation);
    h.send(Message::Rendered {
        session: old.session,
        generation: old.generation,
        result: Ok(old_frame),
    });
    assert_eq!(
        on_screen(&h).generation,
        newer.generation,
        "an older generation never replaces a newer frame"
    );
}

#[test]
fn holding_backslash_shows_the_original() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Exposure, 2.0));
    h.render_all();
    let edited = mean(on_screen(&h));
    h.key("\\");
    assert!(h.viewer().before);
    assert_eq!(h.renders[0].edits, EditParams::default());
    h.render_all();
    let original = mean(on_screen(&h));
    assert!(original < edited - 20.0, "{original} vs {edited}");
    h.send(Message::KeyReleased(KeySpec::Char('x')));
    assert!(h.viewer().before, "only the held key's release ends it");
    h.send(Message::KeyReleased(KeySpec::Char('\\')));
    assert!(!h.viewer().before);
    assert_eq!(h.renders[0].edits.tone.params.exposure_ev, 2.0);
    h.render_all();
    assert!((mean(on_screen(&h)) - edited).abs() < 0.5);
    assert_eq!(
        h.meta(JPEG).edits.tone.params.exposure_ev,
        2.0,
        "looking at the original changes no edit"
    );
}

#[test]
fn a_commit_saves_the_edits_and_redoes_the_thumbnail() {
    let mut h = Harness::fixtures();
    let id = h.id(JPEG);
    h.send(Message::Thumb {
        ticket: h.ticket(id),
        id,
        result: Ok(picture(1)),
    });
    h.view(JPEG);
    let thumbs_before = h.thumbs.len();
    h.send(Message::SetKnob(Knob::Exposure, 1.5));

    let Some(Thumb::Pending { ticket, stale, .. }) = h.app.thumbs.get(&id).cloned() else {
        panic!("the edited thumbnail is asked for again");
    };
    assert!(
        stale.is_some(),
        "the old picture shows until the new one comes"
    );
    let Some(Effect::Thumbs { requests, .. }) = h.thumbs[thumbs_before..].last() else {
        panic!("a thumbnail request");
    };
    let request = requests
        .iter()
        .find(|r| r.id == id)
        .expect("for the edited asset");
    assert_eq!(request.ticket, ticket);
    assert_eq!(request.edits.tone.params.exposure_ev, 1.5);

    h.send(Message::Thumb {
        ticket: ticket - 1,
        id,
        result: Ok(picture(2)),
    });
    assert!(
        matches!(h.app.thumbs.get(&id), Some(Thumb::Pending { .. })),
        "a thumbnail of the old edits that finishes late is dropped"
    );
    h.send(Message::Thumb {
        ticket,
        id,
        result: Ok(picture(3)),
    });
    assert!(matches!(h.app.thumbs.get(&id), Some(Thumb::Ready(_))));

    h.flush_writes();
    let asset = h.app.library.asset(id).unwrap().clone();
    let saved = xmp::read(&asset).unwrap().edits.unwrap();
    assert_eq!(saved.tone.params.exposure_ev, 1.5);
    assert!(saved.tone.enabled);
}

#[test]
fn paste_applies_to_the_whole_selection_and_keeps_each_crop() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Exposure, 0.7));
    h.send(Message::SetKnob(Knob::Hsl(5, HslPart::Saturation), -0.4));
    h.key("shift+cmd+c");
    h.key("Escape");
    let dng = h.id("IMG_4103.DNG");
    let crop = Some(CropRect {
        x: 0.1,
        y: 0.1,
        width: 0.5,
        height: 0.5,
    });
    {
        let meta = h.app.library.meta_mut(dng).unwrap();
        meta.edits.geometry.enabled = true;
        meta.edits.geometry.params.crop = crop;
    }
    h.writes.clear();
    h.key("cmd+a");
    h.key("shift+cmd+v");
    let copied = h.meta(JPEG).edits.clone();
    for name in FIXTURES {
        let edits = &h.meta(name).edits;
        assert_eq!(edits.tone, copied.tone, "{name}");
        assert_eq!(edits.hsl, copied.hsl, "{name}");
    }
    assert_eq!(h.meta("IMG_4103.DNG").edits.geometry.params.crop, crop);
    let written: Vec<String> = written_edits(&h).into_iter().map(|(n, _)| n).collect();
    assert_eq!(written.len(), 6, "all but the source changed: {written:?}");
    assert!(!written.contains(&JPEG.to_string()));
}

#[test]
fn paste_in_the_viewer_is_one_undoable_entry() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Contrast, 0.5));
    h.key("shift+cmd+c");
    h.key("Right");
    h.load();
    h.render_all();
    h.key("shift+cmd+v");
    assert_eq!(h.viewer().history().current().enhance.params.contrast, 0.5);
    h.key("cmd+z");
    assert_eq!(h.viewer().history().current(), &EditParams::default());
    assert_eq!(h.meta("IMG_4095.DNG").edits, EditParams::default());
}

#[test]
fn sections_toggle_reset_and_reset_all() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.send(Message::Nudge(Knob::Contrast, 1));
    h.send(Message::Nudge(Knob::Contrast, 1));
    assert!((h.viewer().history().current().enhance.params.contrast - 0.02).abs() < 1e-6);
    h.send(Message::ToggleSection(Section::Tone));
    assert!(!h.viewer().history().current().tone.enabled);
    assert_eq!(
        h.viewer().history().current().tone.params.exposure_ev,
        1.0,
        "unchecking keeps the values"
    );
    assert!(
        !h.viewer().shown_edits().tone.enabled,
        "the picture drops it"
    );
    h.send(Message::ResetSection(Section::Enhance));
    assert_eq!(
        h.viewer().history().current().enhance,
        EditParams::default().enhance
    );
    h.send(Message::ResetAll);
    assert_eq!(h.viewer().history().current(), &EditParams::default());
    assert_eq!(h.meta(JPEG).edits, EditParams::default());
    for _ in 0..5 {
        h.key("cmd+z");
    }
    assert_eq!(h.viewer().history().current().tone.params.exposure_ev, 1.0);
}

#[test]
fn a_curve_drag_is_one_entry_and_a_right_click_removes_a_point() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::CurvePressed([0.5, 0.5]));
    h.send(Message::CurveMoved([0.5, 0.6]));
    h.send(Message::CurveMoved([0.45, 0.7]));
    assert!(h.writes.is_empty());
    h.send(Message::CurveReleased);
    let points = h
        .viewer()
        .history()
        .current()
        .curves
        .params
        .rgb
        .points
        .clone();
    assert_eq!(points.len(), 3);
    assert_eq!(points[1], CurvePoint { x: 0.45, y: 0.7 });
    assert!(h.viewer().history().current().curves.enabled);
    assert_eq!(written_edits(&h).len(), 1);
    h.send(Message::CurvePressed([0.452, 0.69]));
    h.send(Message::CurveMoved([0.3, 0.2]));
    h.send(Message::CurveReleased);
    assert_eq!(
        h.viewer()
            .history()
            .current()
            .curves
            .params
            .rgb
            .points
            .len(),
        3,
        "pressing near a point grabs it instead of adding one"
    );
    h.send(Message::CurveRemove([0.3, 0.2]));
    assert_eq!(
        h.viewer()
            .history()
            .current()
            .curves
            .params
            .rgb
            .points
            .len(),
        2
    );
    h.send(Message::CurveRemove([0.0, 0.0]));
    assert_eq!(
        h.viewer()
            .history()
            .current()
            .curves
            .params
            .rgb
            .points
            .len(),
        2,
        "the end points stay"
    );
    h.key("cmd+z");
    h.key("cmd+z");
    assert_eq!(
        h.viewer().history().current().curves.params.rgb.points[1].x,
        0.45
    );
}

#[test]
fn the_eyedropper_neutralizes_the_clicked_spot_and_auto_the_whole_picture() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::Pick(Picker::WhiteBalance));
    assert_eq!(h.viewer().picker, Some(Picker::WhiteBalance));
    let (w, hh) = h.app.viewport_logical();
    h.send(Message::Pointer(Pointer::Pressed(w / 2.0, hh / 2.0)));
    assert_eq!(h.viewer().picker, None, "one click per pick");
    let wb = h.viewer().history().current().white_balance.clone();
    assert!(wb.enabled);
    assert_ne!(wb.params, WhiteBalance::default());
    h.send(Message::SetKnob(Knob::Temperature, 3000.0));
    h.send(Message::AutoWhiteBalance);
    let auto = h.viewer().history().current().white_balance.params;
    assert_ne!(auto.temperature_k, 3000.0);
    assert_eq!(written_edits(&h).len(), 3);
}

#[test]
fn zooming_renders_only_the_window_on_screen_from_the_full_image() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    let job = h.renders.last().unwrap().clone();
    assert_eq!(job.plan.level, 0);
    let (w, hh) = h.app.viewport();
    assert_eq!(
        (job.plan.window.width, job.plan.window.height),
        (w.floor() as u32, hh.floor() as u32)
    );
    h.render_all();
    let start = job.plan.window;
    h.send(Message::Pointer(Pointer::Pressed(100.0, 100.0)));
    h.send(Message::Pointer(Pointer::Moved(60.0, 90.0)));
    let moved = h.renders.last().unwrap().clone();
    assert_eq!(moved.quality, Quality::Draft, "panning renders drafts");
    h.send(Message::Pointer(Pointer::Released));
    h.render_all();
    let Placement::At { x, y, .. } = on_screen(&h).placement else {
        panic!("a placed frame");
    };
    assert_eq!((x, y), (start.x + 40, start.y + 10));
    h.send(Message::Zoom(ZoomTo::Fit));
    assert_eq!(h.viewer().zoom, Zoom::Fit);
    h.send(Message::Pointer(Pointer::Wheel(3.0, 10.0, 10.0)));
    assert!(matches!(h.viewer().zoom, Zoom::Scale { .. }));
}

#[test]
fn a_picture_over_the_hold_zooms_in_from_a_full_resolution_detail() {
    let mut whole = Harness::fixtures();
    whole.view(JPEG);
    whole.send(Message::Zoom(ZoomTo::Scale(1.0)));
    whole.render_all();
    assert!(
        whole.details.is_empty(),
        "a picture held whole asks for none"
    );
    let want = on_screen(&whole).clone();

    let mut h = Harness::fixtures();
    h.hold = 3_100_000;
    h.view(JPEG);
    let pyramid = h.viewer().pyramid().unwrap().clone();
    assert!(pyramid.is_shrunk());
    assert_eq!(pyramid.size(), whole.viewer().pyramid().unwrap().size());
    assert_eq!(h.viewer().full(), whole.viewer().full());
    assert!(h.details.is_empty(), "fit needs no detail");

    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    assert_eq!(h.details.len(), 1, "1:1 asks for one detail");
    let rect = h.details[0].rect;
    h.render_all();
    assert!(h.viewer().settled());
    let shown = on_screen(&h);
    assert_eq!(shown.placement, want.placement);
    let pixels = |frame: &Frame| match &frame.image {
        Handle::Rgba { pixels, .. } => pixels.clone(),
        _ => panic!("an RGBA frame"),
    };
    assert!(
        pixels(shown) == pixels(&want),
        "1:1 shows the full-resolution pixels, not the shrunk ones"
    );
    let window = h.viewer().view(h.app.viewport()).unwrap().window;
    assert!(rect.width > window.width && rect.height > window.height);
    assert!(
        u64::from(rect.width) * u64::from(rect.height)
            < u64::from(pyramid.size().0) * u64::from(pyramid.size().1) / 2,
        "the detail is a part, not the picture: {rect:?}"
    );

    h.send(Message::Pointer(Pointer::Pressed(100.0, 100.0)));
    h.send(Message::Pointer(Pointer::Moved(60.0, 90.0)));
    h.send(Message::Pointer(Pointer::Released));
    h.render_all();
    assert_eq!(h.details.len(), 1, "a short pan stays inside the detail");
    assert!(h.viewer().settled());

    h.send(Message::Zoom(ZoomTo::Fit));
    h.render_all();
    assert!(h.viewer().detail.is_none(), "fit lets the detail go");
    assert!(h.viewer().settled());
}

#[test]
fn a_preview_landing_after_the_decode_is_ignored() {
    let mut h = Harness::fixtures();
    h.view("DSC00294.ARW");
    let session = h.viewer().session;
    let shown = on_screen(&h).clone();
    let preview = disk::preview(&h.path("DSC00294.ARW")).expect("an ARW has a preview");
    h.send(Message::Previewed { session, preview });
    h.render_all();
    assert_eq!(on_screen(&h).generation, shown.generation);
    assert_eq!(on_screen(&h).placement, shown.placement);
    assert!(h.viewer().settled());
}

#[test]
fn clipping_marks_and_the_info_panel_toggle() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    let pixels = |h: &Harness| {
        let Handle::Rgba { pixels, .. } = &on_screen(h).image else {
            panic!("an RGBA picture");
        };
        pixels.clone()
    };
    let red = |p: &[u8]| p[0] > 180 && p[1] < 100 && p[2] < 100;
    let plain = pixels(&h);
    assert!(!h.viewer().clipping);
    h.key("j");
    assert!(h.viewer().clipping);
    h.render_all();
    let marked = pixels(&h);
    assert_eq!(marked.len(), plain.len());
    let before = marked.chunks(4).filter(|p| red(p)).count();
    h.send(Message::SetKnob(Knob::Exposure, 5.0));
    h.render_all();
    let blown = pixels(&h);
    let count = blown.chunks(4).filter(|p| red(p)).count();
    let frame = on_screen(&h);
    assert!(
        count > before && count > (frame.width * frame.height / 4) as usize,
        "+5 EV paints much of the picture red: {before} -> {count}"
    );
    h.key("j");
    h.render_all();
    let unmarked = pixels(&h);
    assert!(
        unmarked.chunks(4).filter(|p| red(p)).count() < count / 4,
        "the marks go when clipping is off"
    );
    h.key("i");
    assert_eq!(h.viewer().panel, Panel::Info);
    h.key("i");
    assert_eq!(h.viewer().panel, Panel::Edit);
}

#[test]
fn the_panel_tab_and_open_sections_stay_while_moving_through_pictures() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::Panel(Panel::Info));
    h.send(Message::Expand(Section::Hsl));
    let expanded = h.viewer().expanded;
    let first = h.viewing();
    h.key("Right");
    assert_ne!(h.viewing(), first, "moved on");
    assert_eq!(h.viewer().panel, Panel::Info);
    assert_eq!(h.viewer().expanded, expanded);
    h.key("Left");
    assert_eq!(h.viewer().panel, Panel::Info);
    h.send(Message::Action(Action::Close));
    h.view(JPEG);
    assert_eq!(h.viewer().panel, Panel::Info, "and back in from the grid");
}

#[test]
fn a_pair_shows_its_jpeg_unedited_and_read_only() {
    let mut h = Harness::fixtures();
    h.send(Message::CellOpened(h.id("P8050110.ORF")));
    assert_eq!(h.opens.last().unwrap().1, h.path("P8050110.ORF"));
    h.send(Message::SetKnob(Knob::Exposure, 1.0));
    h.send(Message::ToggleSide);
    assert_eq!(h.viewer().side, Side::Jpeg);
    assert_eq!(h.opens.last().unwrap().1, h.path("P8050110.JPG"));
    assert_eq!(h.viewer().shown_edits(), EditParams::default());
    h.send(Message::SetKnob(Knob::Exposure, 3.0));
    h.send(Message::Slide(Knob::Exposure, 3.0));
    assert_eq!(
        h.meta("P8050110.ORF").edits.tone.params.exposure_ev,
        1.0,
        "the JPEG side edits nothing"
    );
    h.send(Message::ToggleSide);
    assert_eq!(h.viewer().side, Side::Raw);
    assert_eq!(h.viewer().history().current().tone.params.exposure_ev, 1.0);
}

#[test]
fn edits_another_app_wrote_reach_the_viewer_unless_mid_drag() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    let asset = h.app.library.asset(h.id(JPEG)).unwrap().clone();
    let mut theirs = EditParams::default();
    theirs.vignette.enabled = true;
    theirs.vignette.params.amount = -0.5;
    xmp::write(
        &asset,
        &SidecarChange {
            edits: Some(theirs.clone()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    h.send(Message::Slide(Knob::Exposure, 0.5));
    h.send(Message::WindowFocused);
    assert_eq!(exposure(&h), 0.5, "a drag in progress is left alone");
    assert_eq!(h.meta(JPEG).edits, theirs);
    h.send(Message::SlideReleased);
    h.flush_writes();

    theirs.vignette.params.amount = -0.9;
    xmp::write(
        &asset,
        &SidecarChange {
            edits: Some(theirs.clone()),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    // The test writes twice within the file system's mtime resolution.
    let later = SystemTime::now() + Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(asset.sidecar_path())
        .unwrap()
        .set_modified(later)
        .unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.viewer().history().current(), &theirs);
    assert!(matches!(
        h.app.thumbs.get(&h.id(JPEG)),
        Some(Thumb::Pending { .. })
    ));
    h.key("cmd+z");
    assert_eq!(exposure(&h), 0.5, "their edit is one undoable entry");
}

#[test]
fn edits_aspect_and_rotation_shape_the_frame() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    let full = h.viewer().full().unwrap();
    h.key("c");
    h.send(Message::Crop(CropEdit::Preset(Preset::Ratio(3, 2))));
    h.key("Enter");
    let cropped = h.viewer().full().unwrap();
    assert_eq!(
        cropped,
        (full.1 * 2 / 3, full.1),
        "3:2 on a portrait picture is 2:3: {full:?} -> {cropped:?}"
    );
    h.key("]");
    let turned = h.viewer().full().unwrap();
    assert_eq!(
        turned,
        (cropped.1, cropped.0),
        "a turn keeps the crop and swaps its sides"
    );
    h.send(Message::SetKnob(Knob::Straighten, 5.0));
    let straight = h.viewer().full().unwrap();
    assert!(straight.0 < turned.0 && straight.1 < turned.1);
    let ratio = |s: (u32, u32)| f64::from(s.0) / f64::from(s.1);
    assert!(
        (ratio(straight) - ratio(turned)).abs() < 1e-2,
        "the crop shrinks about its center, keeping its shape"
    );
}

#[test]
fn leaving_mid_drag_records_the_drag() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::Slide(Knob::Shadows, 0.3));
    h.key("Escape");
    assert_eq!(h.meta(JPEG).edits.tone.params.shadows, 0.3);
    assert_eq!(written_edits(&h).len(), 1);
}

#[test]
fn aiming_at_the_picture_without_moving_it_keeps_the_existing_frame() {
    let mut h = Harness::generated(&["plain.jpg"]);
    h.view("plain.jpg");
    let generation = on_screen(&h).generation;
    h.key("cmd+0");
    for event in [
        Pointer::Pressed(40., 30.),
        Pointer::Moved(48., 33.),
        Pointer::Released,
    ] {
        h.send(Message::Pointer(event));
    }
    assert!(h.renders.is_empty());
    assert!(h.viewer().panning.is_none());
    assert_eq!(generation, on_screen(&h).generation);
    assert!(h.app.settled());
}
