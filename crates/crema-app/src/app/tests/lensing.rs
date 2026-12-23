//! The lens switch: what the viewer decodes with, and that the picture stays up while the
//! other decode runs.

use super::*;
use crate::viewer::Source;
use crema_core::LinearImage;
use crema_pipeline::Window;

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
        h.viewer().lens.line(true),
        "Corrected: distortion, dark corners, and color fringing."
    );
    assert!(
        h.viewer().lens.line(false).starts_with("Not applied."),
        "{}",
        h.viewer().lens.line(false)
    );
}

#[test]
fn a_file_without_lens_data_says_so_and_is_not_decoded_again_for_the_switch() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    assert_eq!(
        h.viewer().lens.line(true),
        "This file carries no lens data."
    );
    assert_eq!(
        h.viewer().lens.line(false),
        "This file carries no lens data."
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
    assert!(!h.meta(RAW).edits.lens.enabled);

    h.load();
    assert_eq!(shown_lens(&h), Some(LensCorrection::Off));
    h.render_all();
    assert!(h.viewer().settled());
    assert!(h.opens.is_empty(), "nothing asks a third time");
    assert!(h.viewer().lens.line(false).starts_with("Not applied."));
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
    let session = h.viewer().session;
    let rect = Window {
        x: 10,
        y: 10,
        width: 40,
        height: 40,
    };
    h.send(Message::ToggleSection(Section::Lens));
    h.load();
    assert_eq!(shown_lens(&h), Some(LensCorrection::Off));
    h.send(Message::Detailed {
        session,
        rect,
        lens: LensCorrection::On,
        result: Ok(LinearImage::new(40, 40, vec![[1.0; 3]; 1600]).unwrap()),
    });
    assert!(h.viewer().detail.is_none());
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
            asked: None,
        }
        .line(true)
    };
    assert_eq!(line(true, false, false), "Corrected: distortion.");
    assert_eq!(
        line(false, true, true),
        "Corrected: dark corners and color fringing."
    );
    assert_eq!(line(false, false, false), "This file carries no lens data.");
    assert_eq!(LensState::default().line(true), "");
}

#[test]
fn a_decode_that_fails_for_the_switch_keeps_the_picture_says_why_and_does_not_try_again() {
    let mut h = Harness::fixtures();
    small(&mut h);
    h.view(RAW);
    h.opens.clear();
    h.send(Message::ToggleSection(Section::Lens));
    let session = h.viewer().session;
    h.opens.clear();
    h.send(Message::Decoded {
        session,
        result: Err("the file went away".into()),
    });
    assert!(matches!(h.viewer().source, Source::Ready(_)));
    assert!(h.opens.is_empty(), "no endless retry");
    assert!(
        h.app
            .notice_words()
            .is_some_and(|words| words.contains("the file went away"))
    );
}
