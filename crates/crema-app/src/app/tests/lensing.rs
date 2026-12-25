//! The lens switch: what the viewer decodes with, and that the picture stays up while the
//! other decode runs.

use super::*;
use crate::viewer::Source;
use crate::viewer::ZoomTo;
use crema_core::LinearImage;

const RAW: &str = "DSC00294.ARW";
const JPEG: &str = "IMG_4002.JPG";

fn lenses(h: &Harness) -> Vec<LensCorrection> {
    h.opens.iter().map(|open| open.2).collect()
}

fn shown_lens(h: &Harness) -> Option<LensCorrection> {
    h.viewer().lens.applied
}

fn small(h: &mut Harness) {
    h.hold = 1_500_000;
}

#[test]
fn a_raw_opens_with_its_lens_correction_on_and_the_panel_says_what_that_fixes() {
    let mut h = Harness::fixtures();
    small(&mut h);
    h.send(Message::CellOpened(h.id(RAW)));
    assert_eq!(lenses(&h), [LensCorrection::On]);
    h.load();
    h.render_all();
    assert_eq!(shown_lens(&h), Some(LensCorrection::On));
    assert_eq!(
        h.viewer().lens.line(),
        "Corrected: distortion, dark corners, and color fringing."
    );
}

#[test]
fn a_file_without_lens_data_says_so_and_is_not_decoded_again_for_the_switch() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    assert_eq!(
        h.viewer().lens.line(),
        "This file carries no lens data Crema can use."
    );
    h.opens.clear();
    h.send(Message::ToggleSection(Section::Lens));
    assert!(h.opens.is_empty(), "the switch changes nothing in it");
    assert!(
        !h.meta(JPEG).edits.lens.enabled,
        "but is still the picture's edit"
    );
}

#[test]
fn switching_the_lens_decodes_again_while_the_picture_on_screen_stays() {
    let mut h = Harness::fixtures();
    small(&mut h);
    h.view(RAW);
    let before = h.viewer().frame.as_ref().unwrap().generation;
    h.opens.clear();

    h.send(Message::ToggleSection(Section::Lens));
    assert_eq!(
        lenses(&h),
        [LensCorrection::Off],
        "one decode, without the correction"
    );
    assert!(
        matches!(h.viewer().source, Source::Ready(_)),
        "the picture stays"
    );
    assert_eq!(h.viewer().frame.as_ref().unwrap().generation, before);
    assert_eq!(
        shown_lens(&h),
        Some(LensCorrection::On),
        "until the new one lands"
    );
    assert!(h.viewer().lens.line().starts_with("Corrected: "));
    assert!(!h.meta(RAW).edits.lens.enabled);

    h.load();
    assert_eq!(shown_lens(&h), Some(LensCorrection::Off));
    h.render_all();
    assert!(h.viewer().settled());
    assert!(h.opens.is_empty(), "nothing asks a third time");
    assert!(h.viewer().lens.line().starts_with("Not applied."));
}

#[test]
fn undo_and_redo_of_the_switch_decode_again_and_a_reset_brings_the_correction_back() {
    let mut h = Harness::fixtures();
    small(&mut h);
    h.view(RAW);
    h.opens.clear();
    h.send(Message::ToggleSection(Section::Lens));
    h.load();
    h.render_all();
    assert_eq!(shown_lens(&h), Some(LensCorrection::Off));

    h.key("cmd+z");
    assert_eq!(lenses(&h), [LensCorrection::On]);
    h.load();
    assert_eq!(shown_lens(&h), Some(LensCorrection::On));

    h.key("shift+cmd+z");
    assert_eq!(lenses(&h), [LensCorrection::Off]);
    h.load();
    assert_eq!(shown_lens(&h), Some(LensCorrection::Off));

    h.send(Message::ResetSection(Section::Lens));
    assert_eq!(lenses(&h), [LensCorrection::On]);
    assert!(h.meta(RAW).edits.lens.enabled);
    h.load();
    assert_eq!(shown_lens(&h), Some(LensCorrection::On));
}

#[test]
fn switching_back_before_the_decode_lands_leaves_the_picture_as_it_was() {
    let mut h = Harness::fixtures();
    small(&mut h);
    h.view(RAW);
    h.opens.clear();
    h.send(Message::ToggleSection(Section::Lens));
    h.send(Message::ToggleSection(Section::Lens));
    assert_eq!(
        lenses(&h),
        [LensCorrection::Off],
        "one decode is on its way"
    );
    h.load();
    assert_eq!(
        shown_lens(&h),
        Some(LensCorrection::On),
        "the stale decode is dropped"
    );
    assert!(
        h.opens.is_empty(),
        "and the picture already on screen is the one wanted"
    );
}

#[test]
fn a_detail_decoded_before_the_switch_never_lands_on_the_picture_after_it() {
    let mut h = Harness::fixtures();
    small(&mut h);
    h.view(RAW);
    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    h.render_all();
    let session = h.viewer().session;
    assert_eq!(h.viewer().lens.applied, Some(LensCorrection::On));
    assert!(
        h.viewer().detail.is_some(),
        "1:1 shows a full-resolution part"
    );

    h.send(Message::ToggleSection(Section::Lens));
    h.load();
    h.render_all();
    assert_eq!(shown_lens(&h), Some(LensCorrection::Off));
    let detail = h
        .viewer()
        .detail
        .clone()
        .expect("the part is decoded again");
    let (rect, shown) = (detail.rect, detail.image.pixels[0]);
    let plain = disk::decode_detail(&h.path(RAW), rect, LensCorrection::Off).unwrap();
    assert!(
        detail.image.pixels == plain.pixels,
        "the part shown is the picture without the correction, like the rest"
    );

    let image = LinearImage::new(
        rect.width,
        rect.height,
        vec![[7.0; 3]; rect.width as usize * rect.height as usize],
    );
    h.send(Message::Detailed {
        session,
        ask: DetailAsk { rect, noise: None },
        lens: LensCorrection::On,
        result: Ok(Arc::new(Detail {
            rect,
            image: image.unwrap(),
            cleaned: None,
        })),
    });
    assert_eq!(
        h.viewer().detail.as_ref().unwrap().image.pixels[0],
        shown,
        "the part made for the old setting is dropped"
    );
}

#[test]
fn a_picture_whose_edits_say_the_lens_is_off_opens_without_it() {
    let mut h = Harness::fixtures();
    small(&mut h);
    h.view(RAW);
    h.send(Message::ToggleSection(Section::Lens));
    h.load();
    h.key("Escape");
    h.opens.clear();
    h.send(Message::CellOpened(h.id(RAW)));
    assert_eq!(lenses(&h), [LensCorrection::Off]);
    h.load();
    assert_eq!(shown_lens(&h), Some(LensCorrection::Off));
}

#[test]
fn the_edited_badge_ignores_the_lens_until_it_is_switched_off() {
    let mut h = Harness::fixtures();
    assert!(!h.meta(RAW).edits.any_enabled());
    small(&mut h);
    h.view(RAW);
    h.send(Message::ToggleSection(Section::Lens));
    assert!(h.meta(RAW).edits.any_enabled());
}

#[test]
fn what_the_panel_says_is_in_words_for_one_two_and_three_parts() {
    use crema_io::Parts;
    let line = |distortion, dark_corners, fringing| {
        LensState {
            applied: Some(LensCorrection::On),
            parts: Some(Parts {
                distortion,
                dark_corners,
                fringing,
            }),
            ..LensState::default()
        }
        .line()
    };
    assert_eq!(line(true, false, false), "Corrected: distortion.");
    assert_eq!(
        line(false, true, true),
        "Corrected: dark corners and color fringing."
    );
    assert_eq!(
        line(false, false, false),
        "This file carries no lens data Crema can use."
    );
    assert_eq!(LensState::default().line(), "");
}

/// Move the folder while decoding. Renaming the RAW itself can change its file stamp
/// and turn a retry into a replacement.
fn failed_switch(h: &mut Harness) {
    small(h);
    h.view(RAW);
    let elsewhere = TempDir::new("lens-offline");
    let (here, away) = (h.dir.path().to_owned(), elsewhere.path().join("photos"));
    fs::rename(&here, &away).unwrap();
    h.send(Message::ToggleSection(Section::Lens));
    h.load();
    h.render_all();
    fs::rename(&away, &here).unwrap();
    assert!(h.app.notice_words().is_some());
}

#[test]
fn a_switch_whose_decode_fails_keeps_the_picture_and_says_what_it_shows() {
    let mut h = Harness::fixtures();
    failed_switch(&mut h);
    assert!(matches!(h.viewer().source, Source::Ready(_)));
    assert_eq!(shown_lens(&h), Some(LensCorrection::On));
    assert_eq!(
        h.viewer().lens.line(),
        "Corrected: distortion, dark corners, and color fringing. \
         The file could not be read again to change this."
    );
    assert!(!h.meta(RAW).edits.lens.enabled, "the edit is kept");
    assert!(h.viewer().settled());
    h.send(Message::SetKnob(Knob::Exposure, 0.3));
    assert!(h.opens.is_empty(), "no retry with every edit");

    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    h.render_all();
    let detail = h.viewer().detail.clone().expect("a part at full size");
    let like_the_rest = disk::decode_detail(&h.path(RAW), detail.rect, LensCorrection::On).unwrap();
    assert!(detail.image.pixels == like_the_rest.pixels);
}

#[test]
fn a_switch_whose_decode_failed_is_tried_again_when_the_window_is_focused() {
    let mut h = Harness::fixtures();
    failed_switch(&mut h);
    let session = h.viewer().session;
    h.send(Message::WindowFocused);
    assert_eq!(h.viewer().session, session);
    assert_eq!(lenses(&h), [LensCorrection::Off]);
    h.load();
    h.flush_writes();
    let asset = h.app.library.asset(h.id(RAW)).unwrap();
    assert!(!xmp::read(asset).unwrap().edits.unwrap().lens.enabled);
    assert_eq!(shown_lens(&h), Some(LensCorrection::Off));
    assert!(h.viewer().lens.line().starts_with("Not applied."));
    assert!(!h.viewer().lens.line().contains("could not"));
}

#[test]
fn a_switch_whose_decode_failed_is_tried_again_when_it_is_used_again() {
    let mut h = Harness::fixtures();
    failed_switch(&mut h);
    h.send(Message::ToggleSection(Section::Lens));
    assert!(h.opens.is_empty(), "the picture shown is the one wanted");
    assert!(!h.viewer().lens.line().contains("could not"));
    h.send(Message::ToggleSection(Section::Lens));
    assert_eq!(lenses(&h), [LensCorrection::Off]);
}

/// What `update` asks the decoder for, held back as one waiting request is.
fn held_back(h: &mut Harness, message: Message) -> Vec<Effect> {
    let effects = h.app.update(message);
    let (decodes, rest): (Vec<_>, Vec<_>) = effects
        .into_iter()
        .partition(|e| matches!(e, Effect::Open { .. } | Effect::Detail { .. }));
    for effect in rest {
        if let Effect::Render(job) = effect {
            h.renders.push(*job);
        }
    }
    decodes
}

#[test]
fn a_part_whose_place_in_line_the_switch_took_is_asked_for_again() {
    let mut h = Harness::fixtures();
    small(&mut h);
    h.view(RAW);
    let first = held_back(&mut h, Message::Zoom(ZoomTo::Scale(1.0)));
    assert!(matches!(first[..], [Effect::Detail { .. }]), "{first:?}");
    let switched = held_back(&mut h, Message::ToggleSection(Section::Lens));
    let [
        Effect::Open {
            session,
            path,
            lens,
            ..
        },
    ] = &switched[..]
    else {
        panic!("only the picture is asked for, not a part of the old one: {switched:?}");
    };
    let while_waiting = held_back(&mut h, Message::SetKnob(Knob::Exposure, 0.3));
    assert!(while_waiting.is_empty(), "{while_waiting:?}");
    let back = held_back(&mut h, Message::ToggleSection(Section::Lens));
    assert!(back.is_empty(), "one decode is on its way: {back:?}");

    let result = opened(path, h.hold, *lens);
    h.send(Message::Decoded {
        session: *session,
        result,
    });
    h.render_all();
    assert!(h.viewer().detail.is_some(), "1:1 is sharp again");
    assert!(h.viewer().settled());
}

#[test]
fn a_switch_pasted_onto_pictures_in_compare_changes_both_sides() {
    let mut h = Harness::fixtures();
    small(&mut h);
    let copy = h.path("other.ARW");
    fs::copy(h.path(RAW), &copy).unwrap();
    let dir = std::mem::replace(&mut h.dir, TempDir::new("spent"));
    let mut h = Harness::open(dir);
    small(&mut h);
    h.view(RAW);
    h.send(Message::ToggleSection(Section::Lens));
    h.key("shift+cmd+c");
    h.send(Message::ToggleSection(Section::Lens));
    h.key("Escape");
    h.opens.clear();
    h.send(Message::CellPressed(h.id(RAW)));
    h.send(Message::Modifiers(Mods::COMMAND));
    h.send(Message::CellPressed(h.id("other.ARW")));
    h.send(Message::Modifiers(Mods::NONE));
    h.key("k");
    h.load();
    h.render_all();
    let sides = |h: &Harness| {
        let compare = h.app.compare().expect("two pictures side by side");
        [&compare.left, &compare.right].map(|v| (v.lens.applied, v.settled()))
    };
    assert_eq!(sides(&h), [(Some(LensCorrection::On), true); 2]);
    h.key("alt+shift+cmd+v");
    h.send(Message::PasteSection(Section::Lens));
    h.key("Enter");
    assert_eq!(lenses(&h), [LensCorrection::Off; 2]);
    h.load();
    h.render_all();
    assert_eq!(sides(&h), [(Some(LensCorrection::Off), true); 2]);
}

#[test]
fn paste_leaves_each_pictures_lens_alone_and_paste_special_can_carry_it() {
    for off_in_the_copy in [true, false] {
        let mut h = Harness::fixtures();
        small(&mut h);
        let set = |h: &mut Harness, name: &str, off: bool| {
            h.view(name);
            h.send(Message::SetKnob(Knob::Exposure, 0.5));
            if off {
                h.send(Message::ToggleSection(Section::Lens));
            }
            h.load();
            h.key("Escape");
        };
        set(&mut h, JPEG, !off_in_the_copy);
        set(&mut h, RAW, off_in_the_copy);
        h.key("shift+cmd+c");
        h.send(Message::CellPressed(h.id(JPEG)));
        h.key("shift+cmd+v");
        assert_eq!(h.meta(JPEG).edits.lens.enabled, off_in_the_copy);

        h.key("alt+shift+cmd+v");
        let sheet = h.app.paste_sheet().unwrap();
        assert!(!sheet.sections[Section::Lens as usize], "starts unchecked");
        h.send(Message::PasteSection(Section::Lens));
        h.key("Enter");
        assert_eq!(h.meta(JPEG).edits.lens.enabled, !off_in_the_copy);
    }
}
