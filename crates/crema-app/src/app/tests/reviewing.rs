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
    h.send(Message::Filter(FilterItem::Unflagged));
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
