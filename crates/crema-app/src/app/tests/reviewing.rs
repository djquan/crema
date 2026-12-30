use super::*;

#[test]
fn sorting_by_rating_follows_the_focused_photo_through_undo_and_external_changes() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.send(Message::Sort(SortChoice(SortKey::Rating)));
    h.click(0, Mods::NONE);
    h.key("3");
    assert_eq!(h.names(), ["b.jpg", "c.jpg", "a.jpg"]);
    assert_eq!(h.selected(), ["a.jpg"]);
    h.key("shift+o");
    assert_eq!(h.names(), ["a.jpg", "b.jpg", "c.jpg"]);
    h.click(2, Mods::NONE);
    h.key("5");
    assert_eq!(h.names(), ["c.jpg", "a.jpg", "b.jpg"]);
    assert_eq!(h.focused().as_deref(), Some("c.jpg"));
    h.key("cmd+z");
    assert_eq!(h.names(), ["a.jpg", "b.jpg", "c.jpg"]);
    assert_eq!(h.focused().as_deref(), Some("c.jpg"));
    h.flush_writes();

    let b = h.app.library.asset(h.id("b.jpg")).unwrap();
    xmp::write(
        b,
        &SidecarChange {
            rating: Rating::new(4),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    h.send(Message::WindowFocused);
    assert_eq!(h.names(), ["b.jpg", "a.jpg", "c.jpg"]);
    assert_eq!(h.focused().as_deref(), Some("c.jpg"));
    let saved = &h.saved.last().unwrap().last_query;
    assert_eq!(
        (saved.sort, saved.dir),
        (SortKey::Rating, Direction::Descending)
    );
}

#[test]
fn inverting_a_filtered_grid_marks_only_the_rest_of_the_results() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"]);
    h.click(0, Mods::NONE);
    h.key("p");
    h.click(1, Mods::NONE);
    h.key("x");
    h.click(2, Mods::NONE);
    h.key("3");
    h.send(Message::FilterFlag(RuleFlag::Unflagged));
    assert_eq!(h.names(), ["c.jpg", "d.jpg", "e.jpg"]);
    h.key("cmd+i");
    assert_eq!(h.selected(), ["d.jpg", "e.jpg"]);
    assert_eq!(h.focused().as_deref(), Some("d.jpg"));
    h.key("p");
    assert_eq!(h.names(), ["c.jpg"]);
    h.flush_writes();
    assert_eq!(h.meta("b.jpg").flag, Flag::Rejected);
    assert_eq!(h.meta("c.jpg").rating.stars(), 3);
    for name in ["a.jpg", "d.jpg", "e.jpg"] {
        assert_eq!(
            xmp::read(h.app.library.asset(h.id(name)).unwrap())
                .unwrap()
                .flag,
            Flag::Picked
        );
    }
    h.key("cmd+z");
    assert_eq!(h.names(), ["c.jpg", "d.jpg", "e.jpg"]);
    h.key("cmd+a");
    h.key("cmd+i");
    assert!(h.selected().is_empty());
    assert_eq!(h.app.selection.cursor(), None);
    h.key("cmd+i");
    assert_eq!(h.selected(), ["c.jpg", "d.jpg", "e.jpg"]);
    h.key("shift+Right");
    assert_eq!(h.selected(), ["c.jpg", "d.jpg"]);
}

#[test]
fn the_viewer_keeps_showing_the_same_photo_when_its_rating_moves_it() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.send(Message::Sort(SortChoice(SortKey::Rating)));
    h.view("a.jpg");
    h.key("5");
    assert_eq!(h.names(), ["b.jpg", "c.jpg", "a.jpg"]);
    assert_eq!(h.viewing().as_deref(), Some("a.jpg"));
    h.key("Left");
    assert_eq!(h.viewing().as_deref(), Some("c.jpg"));
}

#[test]
fn flag_and_advance_reaches_the_last_photo_without_wrapping_and_undo_stays_in_order() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.key("Home");
    h.key("shift+p");
    assert_eq!(h.focused().as_deref(), Some("b.jpg"));
    h.key("shift+x");
    assert_eq!(h.focused().as_deref(), Some("c.jpg"));
    h.key("p");
    h.key("shift+u");
    assert_eq!(h.focused().as_deref(), Some("c.jpg"));
    h.flush_writes();
    for (name, expected) in [
        ("a.jpg", Flag::Picked),
        ("b.jpg", Flag::Rejected),
        ("c.jpg", Flag::None),
    ] {
        let asset = h.app.library.asset(h.id(name)).unwrap();
        assert_eq!(xmp::read(asset).unwrap().flag, expected);
    }
    h.key("cmd+z");
    assert_eq!(h.meta("c.jpg").flag, Flag::Picked);
    h.key("cmd+z");
    h.key("cmd+z");
    assert_eq!(h.meta("b.jpg").flag, Flag::None);
    assert_eq!(h.meta("a.jpg").flag, Flag::Picked);
}

#[test]
fn flag_and_advance_never_skips_a_photo_that_a_filter_brings_into_focus() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.send(Message::FilterFlag(RuleFlag::Unflagged));
    h.key("Home");
    h.key("shift+p");
    assert_eq!(h.focused().as_deref(), Some("b.jpg"));
    h.view("b.jpg");
    h.key("shift+x");
    assert_eq!(h.viewing().as_deref(), Some("c.jpg"));
    h.key("shift+p");
    assert!(h.names().is_empty());
    assert!(matches!(h.app.route, Route::Grid));
    assert_eq!(h.meta("b.jpg").flag, Flag::Rejected);
    assert_eq!(h.meta("c.jpg").flag, Flag::Picked);
}

#[test]
fn advancing_in_the_viewer_moves_past_an_existing_mark_without_writing_it_again() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.view("a.jpg");
    h.key("p");
    h.flush_writes();
    h.key("shift+p");
    assert_eq!(h.viewing().as_deref(), Some("b.jpg"));
    assert!(h.writes.is_empty());
    h.key("shift+x");
    assert_eq!(h.viewing().as_deref(), Some("c.jpg"));
    assert_eq!(h.meta("b.jpg").flag, Flag::Rejected);
}

#[test]
fn flag_and_advance_spares_a_batch_and_leaves_text_and_tools_alone() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("cmd+a");
    h.key("shift+x");
    assert_eq!(h.selected(), ["a.jpg", "b.jpg"]);
    assert!(h.writes.is_empty());
    h.key("Home");
    h.send(Message::TextFocus(true));
    h.key("shift+p");
    h.send(Message::TextFocus(false));
    assert_eq!(h.focused().as_deref(), Some("a.jpg"));
    h.view("a.jpg");
    h.key("c");
    h.key("shift+x");
    assert!(h.viewer().crop.is_some());
    assert_eq!(h.viewing().as_deref(), Some("a.jpg"));
    assert!(h.writes.is_empty());
    assert_eq!(h.meta("a.jpg").flag, Flag::None);
}

#[test]
fn rating_and_advancing_follows_the_old_order_even_when_the_photo_moves() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.send(Message::Sort(SortChoice(SortKey::Rating)));
    h.key("Home");
    h.key("shift+4");
    assert_eq!(h.names(), ["b.jpg", "c.jpg", "a.jpg"]);
    assert_eq!(h.selected(), ["b.jpg"]);
    h.key("cmd+z");
    assert_eq!(h.meta("a.jpg").rating.stars(), 0);
    h.view("b.jpg");
    h.key("shift+5");
    assert_eq!(h.names(), ["a.jpg", "c.jpg", "b.jpg"]);
    assert_eq!(h.viewing().as_deref(), Some("c.jpg"));
    h.key("Right");
    h.key("shift+0");
    assert_eq!(h.names(), ["a.jpg", "b.jpg", "c.jpg"]);
    assert_eq!(h.viewing().as_deref(), Some("b.jpg"), "no wrap at the end");
    h.key("shift+3");
    assert_eq!(h.viewing().as_deref(), Some("c.jpg"));
    h.flush_writes();
    let b = h.app.library.asset(h.id("b.jpg")).unwrap();
    assert_eq!(xmp::read(b).unwrap().rating.stars(), 3);
}

#[test]
fn a_rating_that_removes_the_photo_from_the_results_advances_once() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.send(Message::FilterRating(RuleRating::Unrated));
    h.key("Home");
    h.key("shift+1");
    assert_eq!(h.focused().as_deref(), Some("b.jpg"));
    h.view("b.jpg");
    h.key("shift+2");
    assert_eq!(h.viewing().as_deref(), Some("c.jpg"));
    h.key("shift+3");
    assert!(h.names().is_empty());
    assert!(matches!(h.app.route, Route::Grid));
    h.flush_writes();
    for (name, stars) in [("a.jpg", 1), ("b.jpg", 2), ("c.jpg", 3)] {
        let asset = h.app.library.asset(h.id(name)).unwrap();
        assert_eq!(xmp::read(asset).unwrap().rating.stars(), stars);
    }
}

#[test]
fn shifted_ratings_spare_a_batch_and_move_past_an_unchanged_rating_without_a_write() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("cmd+a");
    h.key("shift+2");
    assert_eq!(h.selected(), ["a.jpg", "b.jpg"]);
    h.key("Home");
    h.key("shift+0");
    assert_eq!(h.focused().as_deref(), Some("b.jpg"));
    assert!(h.writes.is_empty());
}
