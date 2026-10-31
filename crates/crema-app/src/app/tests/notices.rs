//! The status bar's notices: how serious each is, and how long it stays.

use super::*;

fn severity(h: &Harness) -> Severity {
    h.app.notice.as_ref().expect("a notice").severity
}

/// Fires the only timer set, as its delay running out would.
fn expire(h: &mut Harness) -> Duration {
    let (serial, after) = h.notice_timers.pop().expect("a timer");
    h.send(Message::NoticeExpired(serial));
    after
}

#[test]
fn a_confirmation_is_info_and_goes_away_on_its_own() {
    let mut h = Harness::fixtures();
    h.key("f");
    assert!(h.app.notice_words().unwrap().starts_with("Filter: "));
    assert_eq!(severity(&h), Severity::Info);
    assert_eq!(h.notice_timers.len(), 1);
    assert_eq!(expire(&mut h), Duration::from_secs(4));
    assert_eq!(h.app.notice, None);
}

#[test]
fn a_newer_notice_outlives_the_timer_of_the_one_it_replaced() {
    let mut h = Harness::fixtures();
    h.key("f");
    let (old, _) = h.notice_timers[0];
    h.key("f");
    assert_eq!(h.notice_timers.len(), 2, "each notice has its own timer");
    let words = h.app.notice_words().map(str::to_owned);
    h.send(Message::NoticeExpired(old));
    assert_eq!(h.app.notice_words().map(str::to_owned), words);
    expire(&mut h);
    assert_eq!(h.app.notice, None);
}

#[test]
fn a_refused_paste_is_a_warning_that_goes_away_more_slowly() {
    let mut h = saving::scanned_with("IMG_4002.JPG", saving::NEWER_EDITS);
    h.send(Message::CellPressed(h.id("IMG_4095.DNG")));
    h.key("shift+cmd+c");
    h.send(Message::CellPressed(h.id("IMG_4002.JPG")));
    h.key("shift+cmd+v");
    assert_eq!(severity(&h), Severity::Warning);
    assert_eq!(expire(&mut h), Duration::from_secs(10));
    assert_eq!(h.app.notice, None);
}

#[test]
fn a_failure_is_an_error_and_stays_until_dismissed() {
    let mut h = Harness::fixtures();
    h.send(Message::Failed("the folder scan crashed".into()));
    assert_eq!(severity(&h), Severity::Error);
    assert!(h.notice_timers.is_empty(), "nothing takes it away");
    h.send(Message::DismissNotice);
    assert_eq!(h.app.notice, None);
}

#[test]
fn an_uncached_thumbnail_warns() {
    let mut h = Harness::fixtures();
    h.send(Message::NotCached("the disk is full".into()));
    assert_eq!(severity(&h), Severity::Warning);
    assert_eq!(
        h.app.notice_words(),
        Some("Thumbnails are not being cached: the disk is full")
    );
}

#[test]
fn a_timer_for_a_dismissed_notice_does_nothing() {
    let mut h = Harness::fixtures();
    h.key("f");
    h.send(Message::DismissNotice);
    h.send(Message::Failed("later".into()));
    expire(&mut h);
    assert_eq!(h.app.notice_words(), Some("later"));
}
