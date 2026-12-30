use super::*;

fn saved(h: &Harness, name: &str) -> (u8, Flag) {
    let fields = xmp::read(h.app.library.asset(h.id(name)).unwrap()).unwrap();
    (fields.rating.stars(), fields.flag)
}

#[test]
fn undo_restores_different_ratings_as_one_step_even_before_a_batch_lands() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.click(0, Mods::NONE);
    h.key("1");
    h.click(1, Mods::NONE);
    h.key("3");
    h.key("p");
    h.flush_writes();
    h.key("cmd+a");
    h.key("5");
    h.key("5");
    h.key("cmd+z");
    assert_eq!(h.app.notice_words(), Some("Rating undone on 3 pictures"));
    h.flush_writes();
    assert_eq!(saved(&h, "a.jpg"), (1, Flag::None));
    assert_eq!(saved(&h, "b.jpg"), (3, Flag::Picked));
    assert_eq!(saved(&h, "c.jpg"), (0, Flag::None));
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(saved(&h, "b.jpg"), (3, Flag::None));
}

#[test]
fn undo_brings_back_the_whole_filtered_selection_and_leaves_later_ratings_alone() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.key("cmd+a");
    h.key("p");
    h.send(Message::FilterFlag(RuleFlag::Picked));
    h.key("x");
    assert!(h.names().is_empty());
    h.flush_writes();
    h.key("cmd+z");
    assert_eq!(h.names(), ["a.jpg", "b.jpg", "c.jpg"]);
    h.flush_writes();
    h.view("b.jpg");
    h.key("4");
    h.key("x");
    h.key("Escape");
    h.flush_writes();
    h.key("cmd+z");
    assert_eq!(
        h.app.notice_words(),
        Some("Flag undone on 2 pictures; 1 edited since left alone")
    );
    h.flush_writes();
    assert_eq!(saved(&h, "a.jpg"), (0, Flag::None));
    assert_eq!(saved(&h, "b.jpg"), (4, Flag::Rejected));
    assert_eq!(saved(&h, "c.jpg"), (0, Flag::None));
}

#[test]
fn undo_leaves_a_rating_that_another_editor_changed_and_the_keywords_it_added() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("cmd+a");
    h.key("3");
    h.flush_writes();
    let a = h.app.library.asset(h.id("a.jpg")).unwrap();
    let keyword = KeywordPath::parse("Travel").unwrap();
    xmp::write(
        a,
        &SidecarChange {
            rating: Rating::new(4),
            keywords: xmp::KeywordChange {
                add: [keyword.clone()].into(),
                ..Default::default()
            },
            ..SidecarChange::default()
        },
    )
    .unwrap();
    h.rescan();
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(saved(&h, "a.jpg"), (4, Flag::None));
    assert_eq!(saved(&h, "b.jpg"), (0, Flag::None));
    let a = h.app.library.asset(h.id("a.jpg")).unwrap();
    assert!(xmp::read(a).unwrap().keywords.contains(&keyword));
}

#[test]
fn marking_the_last_visible_photo_in_the_viewer_does_not_add_a_grid_step() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.send(Message::FilterRating(RuleRating::Unrated));
    h.view("a.jpg");
    h.key("2");
    assert!(matches!(h.app.route, Route::Grid));
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(saved(&h, "a.jpg"), (2, Flag::None));
    assert_eq!(h.app.notice_words(), Some("Nothing to undo"));
}

#[test]
fn a_long_session_keeps_the_latest_thousand_grid_steps_whole() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("cmd+a");
    for i in 0..1_001 {
        h.key(if i % 2 == 0 { "1" } else { "2" });
    }
    assert_eq!(h.app.changes.len(), 1_000);
    h.key("cmd+z");
    h.flush_writes();
    for name in ["a.jpg", "b.jpg"] {
        assert_eq!(saved(&h, name), (2, Flag::None));
    }
}

#[test]
fn redo_restores_batches_in_order_even_before_their_writes_have_finished() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.key("Home");
    h.key("2");
    h.key("cmd+a");
    h.key("4");
    h.key("p");
    h.key("cmd+z");
    h.key("cmd+z");
    assert_eq!(h.meta("a.jpg").rating.stars(), 2);
    assert_eq!(h.meta("b.jpg").rating.stars(), 0);
    h.key("Home");
    h.key("shift+cmd+z");
    assert_eq!(h.app.notice_words(), Some("Rating redone on 2 pictures"));
    assert_eq!(h.meta("b.jpg").flag, Flag::None);
    h.key("cmd+y");
    h.flush_writes();
    for name in ["a.jpg", "b.jpg"] {
        assert_eq!(saved(&h, name), (4, Flag::Picked));
    }
    h.key("cmd+z");
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(saved(&h, "a.jpg"), (2, Flag::None));
    assert_eq!(saved(&h, "b.jpg"), (0, Flag::None));
}

#[test]
fn only_an_actual_new_change_discards_the_redo_steps() {
    let mut h = Harness::generated(&["a.jpg"]);
    h.key("Home");
    h.key("3");
    h.key("cmd+z");
    h.key("0");
    h.key("cmd+y");
    assert_eq!(h.meta("a.jpg").rating.stars(), 3);
    h.key("cmd+z");
    h.key("p");
    h.key("cmd+y");
    assert_eq!(h.app.notice_words(), Some("Nothing to redo"));
    h.flush_writes();
    assert_eq!(saved(&h, "a.jpg"), (0, Flag::Picked));
}

#[test]
fn redo_and_the_next_undo_affect_only_the_ratings_the_previous_step_changed() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg", "c.jpg"]);
    h.key("cmd+a");
    h.key("4");
    h.flush_writes();
    let external = |h: &mut Harness, name, stars| {
        let asset = h.app.library.asset(h.id(name)).unwrap();
        xmp::write(
            asset,
            &SidecarChange {
                rating: Rating::new(stars),
                ..SidecarChange::default()
            },
        )
        .unwrap();
        h.rescan();
    };
    external(&mut h, "a.jpg", 2);
    h.key("cmd+z");
    h.flush_writes();
    external(&mut h, "a.jpg", 0);
    external(&mut h, "b.jpg", 3);
    h.key("cmd+y");
    assert_eq!(
        h.app.notice_words(),
        Some("Rating redone on 1 picture; 1 edited since left alone")
    );
    h.flush_writes();
    assert_eq!(saved(&h, "a.jpg").0, 0);
    assert_eq!(saved(&h, "b.jpg").0, 3);
    assert_eq!(saved(&h, "c.jpg").0, 4);
    external(&mut h, "b.jpg", 4);
    h.key("cmd+z");
    h.flush_writes();
    assert_eq!(saved(&h, "b.jpg").0, 4);
    assert_eq!(saved(&h, "c.jpg").0, 0);
}

#[test]
fn redo_removes_a_photo_from_the_filtered_grid_and_undo_brings_it_back() {
    let mut h = Harness::generated(&["a.jpg", "b.jpg"]);
    h.send(Message::FilterRating(RuleRating::Unrated));
    h.key("Home");
    h.key("shift+5");
    h.key("cmd+z");
    h.key("cmd+y");
    assert_eq!(h.names(), ["b.jpg"]);
    assert_eq!(h.selected(), ["b.jpg"]);
    h.key("cmd+z");
    assert_eq!(h.names(), ["a.jpg", "b.jpg"]);
}
