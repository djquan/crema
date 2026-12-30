use iced::Size;

use super::super::{
    Copied, EditChoice, Message,
    tests::{big_library, picture, ticket},
};
use super::*;
use crate::keymap::Action;

fn thumbs_effect(effects: &[Effect]) -> Option<(Range<usize>, Vec<usize>)> {
    effects.iter().find_map(|e| match e {
        Effect::Thumbs {
            visible, requests, ..
        } => Some((visible.clone(), requests.iter().map(|r| r.index).collect())),
        _ => None,
    })
}

#[test]
fn scrolling_asks_for_the_visible_rows_and_one_screen_around_them() {
    let mut app = big_library(3456);
    let layout = app.layout();
    let viewport = app.grid_size;
    assert_eq!(layout.columns, 5);
    let rows_visible = layout.visible_rows(0.0, viewport.height, 3456);
    assert_eq!(rows_visible.start, 0);

    let y = layout.row_top(100);
    let effects = app.update(Message::Scrolled {
        offset_y: y,
        viewport,
    });
    let (visible, requested) = thumbs_effect(&effects).expect("a scroll asks for thumbnails");
    let rows = layout.visible_rows(y, viewport.height, 3456);
    assert_eq!(rows.start, 100);
    assert_eq!(visible, rows.start * 5..rows.end * 5);
    let margin = visible.len();
    let want: Vec<usize> = (visible.start - margin..visible.end + margin).collect();
    let mut requested_sorted = requested.clone();
    requested_sorted.sort_unstable();
    assert_eq!(requested_sorted, want);

    let again = app.update(Message::Scrolled {
        offset_y: y,
        viewport,
    });
    assert!(
        thumbs_effect(&again).is_none(),
        "the same viewport asks for nothing new"
    );

    let near = app.update(Message::Scrolled {
        offset_y: y + layout.row_h,
        viewport,
    });
    let (_, more) = thumbs_effect(&near).unwrap();
    assert_eq!(more.len(), 5, "one row further needs one new row");
}

fn scroll_to_row(app: &mut App, row: usize) {
    let viewport = app.grid_size;
    let offset_y = app.layout().row_top(row);
    app.update(Message::Scrolled { offset_y, viewport });
}

fn pending(app: &App) -> Vec<(AssetId, u64)> {
    app.thumbs
        .tiles
        .iter()
        .filter_map(|(&id, tile)| match tile.thumb {
            Thumb::Pending { ticket, .. } => Some((id, ticket)),
            _ => None,
        })
        .collect()
}

fn deliver_pending(app: &mut App) {
    for (id, ticket) in pending(app) {
        app.update(Message::Thumb {
            ticket,
            id,
            result: Ok(picture(0)),
        });
    }
}

fn ready(app: &App) -> usize {
    app.thumbs
        .tiles
        .values()
        .filter(|tile| matches!(tile.thumb, Thumb::Ready(_)))
        .count()
}

#[test]
fn a_list_that_shrinks_under_the_scroll_brings_the_grid_back_and_asks_for_its_rows() {
    let mut app = big_library(3456);
    deliver_pending(&mut app);
    scroll_to_row(&mut app, 600);
    deliver_pending(&mut app);
    app.update(Message::Action(Action::DeselectAll));
    let effects = app.update(Message::Search("IMG_020".into()));
    assert_eq!(app.library.shown().len(), 100);
    let end = app.layout().content_height(100) - app.grid_size.height;
    assert_eq!(app.scroll_y, end.max(0.0));
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::ScrollTo(y) if *y == app.scroll_y)),
        "the scrollable is told, since it sends nothing when it clamps itself"
    );
    assert!(!app.grid_range().is_empty());
    let (visible, requested) = thumbs_effect(&effects).expect("the new rows are asked for");
    assert_eq!(visible, app.grid_range());
    assert!(!requested.is_empty());
}

#[test]
fn a_wider_grid_past_the_new_end_comes_back_too() {
    let mut app = big_library(300);
    let end = app.layout().content_height(300) - app.grid_size.height;
    app.update(Message::ScrollTo(end));
    assert_eq!(app.scroll_y, end);
    let effects = app.update(Message::WindowResized(Size::new(2400.0, 860.0)));
    let end = (app.layout().content_height(300) - app.grid_size.height).max(0.0);
    assert_eq!(app.scroll_y, end);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::ScrollTo(y) if *y == end))
    );
    assert!(!app.grid_range().is_empty());
}

#[test]
fn a_list_that_fits_keeps_the_scroll_where_it_is() {
    let mut app = big_library(3456);
    scroll_to_row(&mut app, 100);
    let y = app.scroll_y;
    let effects = app.update(Message::Search("IMG_0".into()));
    assert_eq!(app.scroll_y, y);
    assert!(!effects.iter().any(|e| matches!(e, Effect::ScrollTo(_))));
}

#[test]
fn closing_a_folder_discards_cached_tiles_and_ignores_late_replies() {
    let mut app = big_library(3456);
    let first = app.library.shown()[0];
    let old = ticket(&app, first);
    scroll_to_row(&mut app, 600);
    deliver_pending(&mut app);
    assert!(ready(&app) > 0);
    assert!(app.thumbs.abandoned.contains_key(&first));
    app.update(Message::RemoveFolder(0));
    assert!(app.thumbs.tiles.is_empty());
    assert!(app.thumbs.abandoned.is_empty());
    app.update(Message::Thumb {
        id: first,
        ticket: old,
        result: Ok(picture(0)),
    });
    assert!(app.thumbs.get(&first).is_none());
}

#[test]
fn thumbnails_scrolled_past_stay_for_the_way_back() {
    let mut app = big_library(3456);
    deliver_pending(&mut app);
    let first = app.library.shown()[0];
    scroll_to_row(&mut app, 400);
    assert!(
        matches!(app.thumbs.get(&first), Some(Thumb::Ready(_))),
        "400 rows away, and nothing has crowded it out"
    );
    scroll_to_row(&mut app, 0);
    assert!(matches!(app.thumbs.get(&first), Some(Thumb::Ready(_))));
}

#[test]
fn a_fast_scroll_forgets_requests_that_never_started() {
    let mut app = big_library(12_000);
    let first = app.library.shown()[0];
    let old = ticket(&app, first);
    for row in (20..2300).step_by(20) {
        scroll_to_row(&mut app, row);
    }
    app.update(Message::Thumb {
        ticket: old,
        id: first,
        result: Ok(picture(0)),
    });
    assert!(
        app.thumbs.get(&first).is_none(),
        "a distant tile displaced a recent one"
    );
    assert!(app.thumbs.abandoned.len() <= THUMBS_HELD);
    scroll_to_row(&mut app, 0);
    assert_ne!(ticket(&app, first), old);
    deliver_pending(&mut app);
    assert!(app.visible_thumbs_settled());
}

#[test]
fn failed_thumbnails_do_not_keep_every_assets_edits_in_memory() {
    let mut app = big_library(3456);
    for row in (0..680).step_by(10) {
        scroll_to_row(&mut app, row);
        for (id, ticket) in pending(&app) {
            app.update(Message::Thumb {
                id,
                ticket,
                result: Err("unreadable".into()),
            });
        }
        assert!(app.visible_thumbs_settled());
        assert!(
            app.thumbs.tiles.len() <= THUMBS_HELD,
            "row {row}: {}",
            app.thumbs.tiles.len()
        );
    }
}

#[test]
fn the_held_thumbnails_are_bounded_and_the_oldest_go_never_the_visible() {
    let mut app = big_library(3456);
    let rows = app.grid_range().len() / 5;
    let mut row = 0;
    while (row + 1) * 5 < 3456 {
        scroll_to_row(&mut app, row);
        assert!(ready(&app) <= THUMBS_HELD, "{} at row {row}", ready(&app));
        deliver_pending(&mut app);
        assert!(ready(&app) <= THUMBS_HELD, "after delivery at row {row}");
        for index in app.grid_range() {
            let id = app.library.shown()[index];
            assert!(
                matches!(app.thumbs.get(&id), Some(Thumb::Ready(_))),
                "visible {index} at row {row}"
            );
        }
        row += rows;
    }
    let first = app.library.shown()[0];
    assert!(app.thumbs.get(&first).is_none(), "the oldest went first");
}

#[test]
fn a_thumbnail_finishing_after_the_grid_moved_on_is_kept() {
    let mut app = big_library(3456);
    let first = app.library.shown()[0];
    let late = ticket(&app, first);
    scroll_to_row(&mut app, 400);
    assert!(app.thumbs.get(&first).is_none(), "no longer waited for");
    app.update(Message::Thumb {
        ticket: late,
        id: first,
        result: Ok(picture(0)),
    });
    assert!(matches!(app.thumbs.get(&first), Some(Thumb::Ready(_))));
}

#[test]
fn a_thumbnail_of_edits_since_replaced_is_not_kept() {
    let mut app = big_library(3456);
    let first = app.library.shown()[0];
    let late = ticket(&app, first);
    scroll_to_row(&mut app, 400);
    app.thumbs.invalidate(first);
    app.update(Message::Thumb {
        ticket: late,
        id: first,
        result: Ok(picture(0)),
    });
    assert!(app.thumbs.get(&first).is_none());
}

fn selection_with_copied_edits() -> App {
    let mut app = big_library(250);
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = 1.75;
    app.clipboard = Some(Copied { edits, raw: false });
    app.update(Message::Action(Action::SelectAll));
    app
}

#[test]
fn a_paste_undo_and_redo_each_replace_visible_thumbnails_in_one_batch() {
    let mut app = selection_with_copied_edits();
    let wanted = pending(&app).len();
    let first = app.library.shown()[0];
    deliver_pending(&mut app);
    let old = app.thumbs.picture(&first).unwrap().handle.id();
    let mut late = None;
    for (action, active) in [
        (Action::PasteEdits, true),
        (Action::UndoChange, false),
        (Action::RedoChange, true),
    ] {
        let effects = app.update(Message::Action(action));
        let mut groups = effects.iter().filter_map(|e| match e {
            Effect::Thumbs { requests, .. } => Some(requests),
            _ => None,
        });
        let requests = groups.next().unwrap();
        assert!(groups.next().is_none(), "one batch for {action:?}");
        assert_eq!(requests.len(), wanted);
        for request in requests {
            assert_eq!(request.edits.tone.enabled, active);
            assert_eq!(app.library.position(request.id), Some(request.index));
            assert_eq!(ticket(&app, request.id), request.ticket);
        }
        let latest = ticket(&app, first);
        if let Some(ticket) = late.replace(latest) {
            app.update(Message::Thumb {
                ticket,
                id: first,
                result: Ok(picture(87)),
            });
        }
        assert_eq!(app.thumbs.picture(&first).unwrap().handle.id(), old);
    }
    deliver_pending(&mut app);
    assert_ne!(app.thumbs.picture(&first).unwrap().handle.id(), old);
}

#[test]
fn a_filtered_paste_requests_no_thumbnails_for_photos_it_hides() {
    let mut app = selection_with_copied_edits();
    app.update(Message::FilterEdits(EditChoice(Some(false))));
    let first = app.library.shown()[0];
    let late = ticket(&app, first);
    let effects = app.update(Message::Action(Action::PasteEdits));
    assert!(app.library.shown().is_empty());
    assert!(effects.iter().all(|effect| !matches!(effect,
        Effect::Thumbs { requests, .. } if !requests.is_empty()
    )));
    app.update(Message::Thumb {
        ticket: late,
        id: first,
        result: Ok(picture(30)),
    });
    assert!(app.thumbs.get(&first).is_none());
    let effects = app.update(Message::Action(Action::UndoChange));
    let (visible, requested) = thumbs_effect(&effects).unwrap();
    assert_eq!(visible, app.grid_range());
    assert!(requested.contains(&0));
    assert_ne!(ticket(&app, first), late);
}
