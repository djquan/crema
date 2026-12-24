//! Noise reduction in the viewer: the picture is cleaned once and beside the UI, and shows
//! what an export holds.

use super::*;
use crate::viewer::{Cleaned, ZoomTo};
use crema_pipeline::{NoiseProfile, OutputSpec, clean, render};

const RAW: &str = "DSC00294.ARW";
const JPEG: &str = "IMG_4002.JPG";

impl Harness {
    /// Takes the noise out of what the viewer asked for, for real.
    fn clean(&mut self) {
        for (session, source) in std::mem::take(&mut self.cleans) {
            let cleaned = Pyramid::shrunk(clean(source.top()), source.size());
            self.send(Message::Cleaned {
                session,
                source,
                result: Ok(Arc::new(cleaned)),
            });
        }
    }
}

fn pixels(h: &Harness) -> Vec<u8> {
    match &h.viewer().frame.as_ref().unwrap().image {
        Handle::Rgba { pixels, .. } => pixels.to_vec(),
        _ => panic!("an RGBA frame"),
    }
}

fn worst(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

#[test]
fn switching_noise_reduction_on_cleans_the_picture_once_while_it_stays_up() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    assert!(h.cleans.is_empty(), "nothing asked for it");
    let noisy = pixels(&h);

    h.send(Message::ToggleSection(Section::Noise));
    assert_eq!(h.cleans.len(), 1);
    assert_eq!(h.viewer().cleaned.line(), "Finding the noise…");
    h.render_all();
    assert!(pixels(&h) == noisy, "the picture stays as it was meanwhile");
    assert!(!h.viewer().settled());

    h.clean();
    h.render_all();
    assert!(h.viewer().settled());
    assert_eq!(h.viewer().cleaned.line(), "");
    assert!(pixels(&h) != noisy);

    for value in [0.1, 0.7, 1.0] {
        h.send(Message::Slide(Knob::Grain, value));
        h.send(Message::Slide(Knob::ColorSpeckle, value));
    }
    h.send(Message::SlideReleased);
    h.key("cmd+z");
    assert!(h.cleans.is_empty(), "the sliders only blend");
}

#[test]
fn moving_a_slider_switches_it_on() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Grain, 0.3));
    assert_eq!(h.cleans.len(), 1);
    let noise = h.meta(JPEG).edits.noise.clone();
    assert!(noise.enabled);
    assert_eq!((noise.params.grain, noise.params.color), (0.3, 1.0));
}

#[test]
fn both_sliders_at_nothing_ask_for_no_cleaning() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::ColorSpeckle, 0.0));
    h.cleans.clear();
    let mut h = Harness::open(h.dir);
    h.app.library.meta_mut(h.id(JPEG)).unwrap().edits = {
        let mut edits = EditParams::default();
        Knob::Grain.set(&mut edits, 0.0);
        Knob::ColorSpeckle.set(&mut edits, 0.0);
        edits
    };
    h.view(JPEG);
    assert!(h.cleans.is_empty());
}

#[test]
fn the_picture_at_full_size_is_what_an_export_holds() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::SetKnob(Knob::Grain, 0.8));
    h.send(Message::SetKnob(Knob::Exposure, 0.4));
    h.clean();
    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    h.render_all();
    let window = h.viewer().view(h.app.viewport()).unwrap().window;
    let source = h.viewer().pyramid().unwrap().top();
    let whole = render(source, &h.meta(JPEG).edits, OutputSpec::Full);
    let across = whole.width as usize * 4;
    let want: Vec<u8> = (window.y..window.y + window.height)
        .flat_map(|y| {
            let start = y as usize * across + window.x as usize * 4;
            whole.rgba8[start..start + window.width as usize * 4].to_vec()
        })
        .collect();
    assert!(pixels(&h) == want);
}

#[test]
fn a_picture_too_big_to_hold_shows_the_same_at_full_size_as_one_held_whole() {
    let zoomed = |hold: u64| {
        let mut h = Harness::fixtures();
        h.hold = hold;
        h.view(JPEG);
        h.send(Message::ToggleSection(Section::Noise));
        h.send(Message::SetKnob(Knob::Grain, 1.0));
        h.clean();
        h.send(Message::Zoom(ZoomTo::Scale(1.0)));
        h.render_all();
        assert!(h.viewer().settled());
        h
    };
    let whole = zoomed(disk::HELD_PIXELS);
    assert!(whole.details.is_empty());
    let parts = zoomed(3_100_000);
    assert_eq!(parts.details.len(), 1);
    let size = parts.viewer().source_size().unwrap();
    assert_eq!(parts.details[0].noise, Some(NoiseProfile::sample(size)));
    assert!(parts.viewer().detail.as_ref().unwrap().cleaned.is_some());
    let off = worst(&pixels(&whole), &pixels(&parts));
    assert!(off <= 1, "off by {off}");
}

#[test]
fn a_detail_on_screen_stays_until_its_clean_one_is_read() {
    let mut h = Harness::fixtures();
    h.hold = 3_100_000;
    h.view(JPEG);
    h.send(Message::Zoom(ZoomTo::Scale(1.0)));
    h.render_all();
    assert_eq!(h.details.len(), 1);
    assert_eq!(h.details[0].noise, None);

    let effects = h.app.update(Message::ToggleSection(Section::Noise));
    let asked = effects.iter().find_map(|effect| match effect {
        Effect::Detail { ask, .. } => Some(*ask),
        _ => None,
    });
    assert!(asked.expect("a clean part").noise.is_some());
    let job = effects.iter().find_map(|effect| match effect {
        Effect::Render(job) => Some(job),
        _ => None,
    });
    assert!(
        job.unwrap().detail.is_some(),
        "the sharp part is still shown"
    );
    h.perform(effects);
    h.clean();
    h.render_all();
    assert!(h.viewer().settled());
    assert_eq!(h.details.len(), 2, "and asked for once");
}

#[test]
fn a_clean_picture_made_from_the_decode_before_the_lens_switch_is_dropped() {
    let mut h = Harness::fixtures();
    h.hold = 1_500_000;
    h.view(RAW);
    h.send(Message::ToggleSection(Section::Noise));
    let old = std::mem::take(&mut h.cleans);
    h.send(Message::ToggleSection(Section::Lens));
    h.load();
    assert_eq!(h.cleans.len(), 1, "the new decode is cleaned");
    let new = std::mem::replace(&mut h.cleans, old);
    h.clean();
    assert!(
        matches!(h.viewer().cleaned, Cleaned::Asked),
        "the old one is not of this picture"
    );
    h.cleans = new;
    h.clean();
    assert!(matches!(h.viewer().cleaned, Cleaned::Ready(_)));
    assert!(h.cleans.is_empty());
}

#[test]
fn switching_it_off_and_on_again_does_not_clean_twice() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::ToggleSection(Section::Noise));
    h.send(Message::ToggleSection(Section::Noise));
    h.clean();
    h.render_all();
    assert!(h.viewer().settled());
    h.send(Message::ToggleSection(Section::Noise));
    assert!(h.cleans.is_empty());
    h.render_all();
    assert!(h.viewer().settled());
}

#[test]
fn a_cleaning_that_failed_says_so_and_is_tried_again_when_switched_on_again() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::ToggleSection(Section::Noise));
    let (session, source) = h.cleans.pop().unwrap();
    h.send(Message::Cleaned {
        session,
        source,
        result: Err("reducing the noise crashed".into()),
    });
    h.render_all();
    assert!(h.viewer().settled());
    assert_eq!(
        h.viewer().cleaned.line(),
        "The noise could not be reduced here."
    );
    h.send(Message::SetKnob(Knob::Grain, 0.4));
    assert!(h.cleans.is_empty(), "not over and over");
    h.send(Message::ToggleSection(Section::Noise));
    h.send(Message::ToggleSection(Section::Noise));
    assert_eq!(h.cleans.len(), 1);
}

#[test]
fn a_photo_with_noise_reduction_is_cleaned_as_soon_as_it_opens() {
    let mut h = Harness::fixtures();
    h.view(JPEG);
    h.send(Message::ToggleSection(Section::Noise));
    h.clean();
    h.key("escape");
    h.send(Message::CellOpened(h.id(JPEG)));
    assert!(h.cleans.is_empty(), "nothing is decoded yet");
    h.load();
    assert_eq!(h.cleans.len(), 1);
}
