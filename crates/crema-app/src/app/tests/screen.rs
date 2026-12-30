//! The real view laid out and fed events as iced does it, without a window, for what only
//! the widgets know.

use iced::advanced::renderer::Headless;
use iced::advanced::widget::{Operation, Tree, operation};
use iced::advanced::{self, Shell, clipboard, layout, mouse};
use iced::{Element, Event, Font, Pixels, Rectangle, Theme, Vector};

use super::*;
use crate::view::GRID;

type Root<'a> = Element<'a, Message, Theme, iced::Renderer>;

fn software() -> iced::Renderer {
    iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
        Font::DEFAULT,
        Pixels(13.0),
        Some("tiny-skia"),
    ))
    .expect("the software renderer needs no display")
}

/// Drives `App::view` and `App::update` in turn, keeping the widget tree between them.
pub(super) struct Screen {
    app: App,
    tree: Tree,
    renderer: iced::Renderer,
}

impl Screen {
    pub(super) fn new(app: App) -> Screen {
        let renderer = software();
        let mut screen = Screen {
            app,
            tree: Tree::empty(),
            renderer,
        };
        screen.draw();
        screen
    }

    pub(super) fn into_app(self) -> App {
        self.app
    }

    /// Lays the view out and runs `work` on it.
    fn with<T>(
        &mut self,
        work: impl FnOnce(&mut Root<'_>, &mut Tree, advanced::Layout<'_>, &iced::Renderer) -> T,
    ) -> T {
        let mut root: Root<'_> = self.app.view();
        self.tree.diff(&root);
        let limits = layout::Limits::new(Size::ZERO, self.app.window);
        let node = root
            .as_widget_mut()
            .layout(&mut self.tree, &self.renderer, &limits);
        work(
            &mut root,
            &mut self.tree,
            advanced::Layout::new(&node),
            &self.renderer,
        )
    }

    /// Delivers `event` to the widgets and what they say to the app, whose scrolls reach
    /// the widgets.
    fn event(&mut self, event: Event, cursor: mouse::Cursor) -> Vec<Message> {
        let viewport = Rectangle::with_size(self.app.window);
        let mut messages = Vec::new();
        self.with(|root, tree, layout, renderer| {
            root.as_widget_mut().update(
                tree,
                &event,
                layout,
                cursor,
                renderer,
                &mut clipboard::Null,
                &mut Shell::new(&mut messages),
                &viewport,
            );
        });
        for message in messages.clone() {
            self.send(message);
        }
        messages
    }

    fn draw(&mut self) {
        let frame = iced::window::Event::RedrawRequested(iced::time::Instant::now());
        self.event(Event::Window(frame), mouse::Cursor::Unavailable);
    }

    fn send(&mut self, message: Message) {
        for effect in self.app.update(message) {
            if let Effect::ScrollTo(y) = effect {
                let offset = operation::scrollable::AbsoluteOffset {
                    x: None,
                    y: Some(y),
                };
                let mut scroll = operation::scrollable::scroll_to::<()>(GRID.into(), offset);
                self.with(|root, tree, layout, renderer| {
                    root.as_widget_mut()
                        .operate(tree, layout, renderer, &mut scroll);
                });
            }
        }
    }

    /// Draws every widget, as showing the window does.
    fn paint(&mut self) {
        let window = self.app.window;
        self.with(|root, tree, layout, _| {
            let mut renderer = software();
            root.as_widget().draw(
                tree,
                &mut renderer,
                &Theme::Dark,
                &advanced::renderer::Style::default(),
                layout,
                mouse::Cursor::Unavailable,
                &Rectangle::with_size(window),
            );
            let size = Size::new(window.width as u32, window.height as u32);
            let pixels = renderer.screenshot(size, 1.0, iced::Color::BLACK);
            assert!(pixels.iter().any(|v| *v > 0), "something was drawn");
        });
    }

    fn act(&mut self, action: Action) {
        self.send(Message::Action(action));
        self.draw();
    }

    /// How far down the grid on screen is scrolled.
    fn grid_offset(&mut self) -> f32 {
        self.offset(|id, _| id == Some(&GRID.into()))
    }

    fn offset(
        &mut self,
        at: impl Fn(Option<&advanced::widget::Id>, Rectangle) -> bool + Send,
    ) -> f32 {
        struct Offset<F>(F, Option<f32>);
        impl<F: Fn(Option<&advanced::widget::Id>, Rectangle) -> bool + Send> Operation for Offset<F> {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }
            fn scrollable(
                &mut self,
                id: Option<&advanced::widget::Id>,
                bounds: Rectangle,
                _content_bounds: Rectangle,
                translation: Vector,
                _state: &mut dyn operation::Scrollable,
            ) {
                if (self.0)(id, bounds) {
                    self.1 = Some(translation.y);
                }
            }
        }
        let mut offset = Offset(at, None);
        self.with(|root, tree, layout, renderer| {
            root.as_widget_mut()
                .operate(tree, layout, renderer, &mut offset);
        });
        offset.1.expect("the requested scrollable is on screen")
    }

    /// Presses the left button at `from`, moves to `to`, and lets go.
    fn drag(&mut self, from: Point, to: Point) {
        self.drag_with(mouse::Button::Left, from, to);
    }

    fn drag_with(&mut self, button: mouse::Button, from: Point, to: Point) {
        use mouse::Event as Mouse;
        for (event, at) in [
            (Mouse::CursorMoved { position: from }, from),
            (Mouse::ButtonPressed(button), from),
            (Mouse::CursorMoved { position: to }, to),
            (Mouse::ButtonReleased(button), to),
        ] {
            self.event(Event::Mouse(event), mouse::Cursor::Available(at));
        }
    }

    /// Every line of text laid out, in order.
    pub(super) fn texts(&mut self) -> Vec<String> {
        self.labels().into_iter().map(|(words, _)| words).collect()
    }

    /// Every line of text laid out and where it is, in order.
    fn labels(&mut self) -> Vec<(String, Rectangle)> {
        struct Labels(Vec<(String, Rectangle)>);
        impl Operation for Labels {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }
            fn text(&mut self, _id: Option<&advanced::widget::Id>, at: Rectangle, text: &str) {
                self.0
                    .extend(text.lines().map(|line| (line.to_owned(), at)));
            }
        }
        let mut labels = Labels(Vec::new());
        self.with(|root, tree, layout, renderer| {
            root.as_widget_mut()
                .operate(tree, layout, renderer, &mut labels);
        });
        labels.0
    }

    /// Where the last label reading `words` is, which is the one drawn on top.
    fn find(&mut self, words: &str) -> Rectangle {
        let labels = self.labels();
        labels
            .iter()
            .rfind(|(label, _)| label == words)
            .unwrap_or_else(|| panic!("no {words:?} on screen"))
            .1
    }

    /// Clicks the last label reading `words` and returns what its button said.
    pub(super) fn click(&mut self, words: &str) -> Vec<Message> {
        let at = self.find(words).center();
        let cursor = mouse::Cursor::Available(at);
        let button = mouse::Button::Left;
        let mut messages = self.event(
            Event::Mouse(mouse::Event::CursorMoved { position: at }),
            cursor,
        );
        messages.extend(self.event(Event::Mouse(mouse::Event::ButtonPressed(button)), cursor));
        messages.extend(self.event(Event::Mouse(mouse::Event::ButtonReleased(button)), cursor));
        messages.retain(|message| !matches!(message, Message::AlbumPointer(_)));
        messages
    }

    /// Checks that the grid on screen is where the app believes it is.
    fn assert_in_step(&mut self) {
        let (shown, believed) = (self.grid_offset(), self.app.scroll_y);
        assert!(
            (shown - believed).abs() <= 1.0,
            "on screen at {shown}, the app at {believed}"
        );
    }
}

/// A grid of 3,456 pictures scrolled to `row`, with the picture in it focused.
fn scrolled_to(row: usize) -> Screen {
    let mut screen = Screen::new(big_library(3456));
    let layout = screen.app.layout();
    let id = screen.app.library.shown()[row * layout.columns];
    screen.send(Message::CellPressed(id));
    screen.send(Message::ScrollTo(layout.row_top(row)));
    screen.draw();
    screen.assert_in_step();
    screen
}

#[test]
fn clicking_a_rating_in_a_scrolled_row_targets_its_photo() {
    let mut screen = scrolled_to(300);
    let rated = screen.app.selection.focus().unwrap();
    screen.act(Action::Rate(5));
    let next = screen.app.library.position(rated).unwrap() + 1;
    screen.send(Message::CellPressed(screen.app.library.shown()[next]));
    assert_ne!(screen.app.selection.focus(), Some(rated));

    let at = screen.find("5★").center() - Vector::new(0.0, screen.grid_offset());
    screen.drag_with(mouse::Button::Right, at, at);
    assert_eq!(screen.app.selection.focus(), Some(rated));
    assert_eq!(screen.app.dialog, Some(Dialog::PhotoContext { at }));
    screen.assert_in_step();
}

#[test]
fn the_grid_is_where_it_was_after_the_viewer_and_after_compare() {
    let mut screen = scrolled_to(300);
    let y = screen.app.scroll_y;
    assert!(y > 10_000.0);
    screen.act(Action::Open);
    assert!(screen.app.viewer().is_some());
    screen.act(Action::Close);
    assert!(screen.app.viewer().is_none());
    assert_eq!(screen.app.scroll_y, y);
    screen.assert_in_step();

    screen.send(Message::Key(
        KeySpec::Named(Named::ArrowRight),
        Mods {
            shift: true,
            ..Mods::NONE
        },
    ));
    screen.act(Action::ToggleCompare);
    assert!(screen.app.compare().is_some());
    screen.act(Action::ToggleCompare);
    assert!(screen.app.compare().is_none());
    assert_eq!(screen.app.scroll_y, y);
    screen.assert_in_step();
}

#[test]
fn hiding_the_sidebar_and_showing_it_again_keeps_the_pictures_in_view() {
    let mut screen = scrolled_to(300);
    let (columns, y) = (screen.app.layout().columns, screen.app.scroll_y);
    let first = screen.app.library.shown()[300 * columns];
    screen.act(Action::ToggleSidebar);
    assert_ne!(screen.app.layout().columns, columns);
    screen.assert_in_step();
    let at = screen.app.library.position(first).unwrap();
    assert!(screen.app.grid_range().contains(&at));
    screen.act(Action::ToggleSidebar);
    screen.assert_in_step();
    assert!((screen.app.scroll_y - y).abs() < 1.0);
}

#[test]
fn resizing_the_window_step_by_step_keeps_the_pictures_in_view() {
    let mut screen = scrolled_to(300);
    let y = screen.app.scroll_y;
    let first = screen.app.library.shown()[300 * screen.app.layout().columns];
    for width in (700..1280)
        .rev()
        .step_by(20)
        .chain((700..=1280).step_by(20))
    {
        let size = Size::new(width as f32, WINDOW.height);
        screen.send(Message::WindowResized(size));
        screen.draw();
        screen.assert_in_step();
        let at = screen.app.library.position(first).unwrap();
        assert!(screen.app.grid_range().contains(&at), "{width} wide");
    }
    let moved = (screen.app.scroll_y - y).abs();
    assert!(moved < screen.app.layout().row_h, "moved by {moved}");
}

#[test]
fn a_new_thumbnail_size_keeps_the_pictures_in_view_wherever_the_focus_is() {
    let mut screen = scrolled_to(300);
    let y = screen.app.layout().row_top(100);
    screen.send(Message::ScrollTo(y));
    screen.draw();
    let first = screen.app.library.shown()[100 * screen.app.layout().columns];
    screen.send(Message::ThumbSize(320));
    screen.draw();
    screen.assert_in_step();
    let at = screen.app.library.position(first).unwrap();
    assert!(screen.app.grid_range().contains(&at));
}

#[test]
fn the_trash_dialog_names_the_files() {
    let mut screen = Screen::new(big_library(20));
    screen.send(Message::CellPressed(screen.app.library.shown()[0]));
    screen.act(Action::Trash);
    let texts = screen.texts();
    assert!(texts.contains(&"Move IMG_00000.jpg to the Trash?".into()));
    screen.act(Action::Cancel);

    screen.act(Action::SelectAll);
    screen.act(Action::Trash);
    let texts = screen.texts();
    let at = texts
        .iter()
        .position(|t| t == "Move 20 items to the Trash?")
        .unwrap();
    assert_eq!(texts[at + 1], "IMG_00000.jpg");
    assert_eq!(texts[at + 5], "IMG_00004.jpg");
    assert_eq!(texts[at + 6], "and 15 more");
}

#[test]
fn an_unavailable_folder_does_not_hide_an_error() {
    let mut app = big_library(20);
    let generation = app.scan.generation;
    app.update(Message::RootsChecked {
        generation,
        folders: Ok(vec![("/big".into(), false)]),
        by: RootCheck::Focus,
    });
    let mut screen = Screen::new(app);
    assert!(screen.texts().contains(&"/big is unavailable".into()));
    screen.send(Message::Failed("the export crashed".into()));
    assert!(screen.texts().contains(&"the export crashed".into()));
}

#[test]
fn moving_the_pointer_over_the_window_asks_nothing_of_the_app() {
    let mut screen = Screen::new(big_library(200));
    for step in 0..60_u8 {
        let position = Point::new(20.0 * f32::from(step), 14.0 * f32::from(step));
        let moved = Event::Mouse(mouse::Event::CursorMoved { position });
        let messages = screen.event(moved, mouse::Cursor::Available(position));
        assert!(messages.is_empty(), "at {position:?}: {messages:?}");
    }
}

#[test]
fn a_search_shows_the_button_that_clears_it() {
    let mut screen = Screen::new(big_library(20));
    let clear = || "Clear Filter".to_string();
    assert!(!screen.texts().contains(&clear()));
    screen.send(Message::Search("0001".into()));
    assert!(screen.texts().contains(&clear()));
}

#[test]
fn shortcut_descriptions_stay_clear_of_the_scrollbar() {
    let mut screen = Screen::new(big_library(1));
    screen.act(Action::Help);
    for width in [640.0, 700.0, 960.0, 1280.0] {
        screen.send(Message::WindowResized(Size::new(width, 400.0)));
        screen.draw();
        let done = screen.find("Done");
        let labels = screen.labels();
        let body = labels
            .iter()
            .skip_while(|(label, _)| label != "Done")
            .skip(1);
        let mut descriptions = 0;
        for (label, bounds) in body {
            // The Done button has 14 px of padding and the scrollbar takes 10 px.
            assert!(
                bounds.x + bounds.width <= done.x + done.width + 4.0,
                "{label:?} reaches the scrollbar at width {width}: {bounds:?}"
            );
            descriptions += 1;
        }
        let rows: usize = keymap::help().iter().map(|s| s.rows.len()).sum();
        assert!(descriptions >= rows * 2);
    }
}

#[test]
fn the_export_preview_and_actions_stay_in_reach_on_short_windows() {
    use crate::export::FormEdit;

    let h = Harness::generated(&["travel.jpg"]);
    let mut screen = Screen::new(h.app);
    let first = screen.app.library.shown()[0];
    screen.send(Message::CellPressed(first));
    screen.click("Export…");
    for height in [400.0, 480.0, 640.0, 860.0] {
        let window = Size::new(640.0, height);
        screen.send(Message::WindowResized(window));
        screen.send(Message::ExportForm(FormEdit::Folder("/prints".into())));
        screen.draw();
        let visible = Rectangle::with_size(window);
        for words in ["Cancel", "Export 1 Photo"] {
            let bounds = screen.find(words);
            assert!(
                bounds.is_within(&visible),
                "{words} at {bounds:?} outside {window:?}"
            );
        }
        let preview = screen
            .labels()
            .into_iter()
            .find(|(s, _)| s.starts_with("First file: /prints/"))
            .unwrap()
            .1;
        assert!(
            preview.height > 0.0 && preview.is_within(&visible),
            "{preview:?}"
        );
        screen.send(Message::ExportForm(FormEdit::Folder(String::new())));
        screen.draw();
        assert!(
            screen
                .find("Choose a destination folder")
                .is_within(&visible)
        );
        assert!(screen.click("Export 1 Photo").is_empty());
        assert!(matches!(screen.app.dialog, Some(Dialog::Export(_))));
    }
    screen.send(Message::WindowResized(Size::new(640.0, 400.0)));
    screen.send(Message::ExportForm(FormEdit::Folder(format!(
        "/{}",
        "long/".repeat(250)
    ))));
    screen.draw();
    screen.click("Cancel");
    assert!(screen.app.dialog.is_none());
}

#[test]
fn the_toolbar_fits_the_smallest_window_and_keeps_its_way_into_export_and_help() {
    let mut screen = Screen::new(big_library(20));
    for width in (640..=1280).step_by(40) {
        screen.send(Message::WindowResized(Size::new(width as f32, 400.0)));
        screen.draw();
        for words in ["Export…", "?"] {
            let at = screen.find(words);
            assert!(at.width > 0.0, "{words} at {width}");
            assert!(at.x + at.width <= width as f32, "{words} at {width}");
        }
    }
    screen.click("?");
    assert_eq!(screen.app.dialog, Some(Dialog::Help));
    screen.act(Action::Help);

    screen.click("Export…");
    assert!(screen.app.dialog.is_none(), "nothing is selected");
    let first = screen.app.library.shown()[0];
    screen.send(Message::CellPressed(first));
    screen.click("Export…");
    assert!(matches!(screen.app.dialog, Some(Dialog::Export(_))));
}

#[test]
fn compare_keeps_done_and_both_ratings_visible_beside_long_names() {
    let h = Harness::generated(&[
        "001 - A long name that should leave room for the rating and flag on the left.jpg",
        "002 - A long name that should leave room for the rating and flag on the right.jpg",
    ]);
    let mut screen = Screen::new(h.app);
    screen.act(Action::SelectAll);
    screen.act(Action::ToggleCompare);
    screen.act(Action::Rate(3));
    screen.act(Action::SetFlag(Flag::Picked));
    for width in [640.0, 700.0, 760.0, 800.0, 860.0, 861.0, 1024.0, 1280.0] {
        screen.send(Message::WindowResized(Size::new(width, 400.0)));
        screen.draw();
        let done = screen.find("Done");
        assert!(
            done.width > 24.0 && done.x + done.width <= width - 10.0,
            "{width}: {done:?}"
        );
        let split = width - screen.app.main_width() / 2.0;
        let left = screen.find("☆☆☆☆☆");
        let right = screen.find("★★★☆☆");
        let flag = screen.find("⚑");
        assert!(
            left.width > 30.0 && left.x + left.width <= split,
            "{width}: {left:?}"
        );
        assert!(
            right.width > 30.0 && right.x >= split && right.x + right.width <= flag.x,
            "{width}: {right:?} {flag:?}"
        );
        assert!(
            flag.width > 0.0 && flag.x + flag.width <= width,
            "{width}: {flag:?}"
        );
    }
    screen.send(Message::WindowResized(Size::new(640.0, 400.0)));
    screen.draw();
    let right = screen.app.compare().unwrap().right.asset;
    screen.click("⇄ Swap");
    assert_eq!(screen.app.compare().unwrap().left.asset, right);
    screen.click("Done");
    assert!(screen.app.compare().is_none());
}

#[test]
fn the_compare_button_waits_for_two_pictures() {
    let mut screen = Screen::new(big_library(20));
    screen.send(Message::CellPressed(screen.app.library.shown()[0]));
    screen.click("Compare");
    assert!(screen.app.compare().is_none());
    screen.act(Action::SelectAll);
    screen.click("Compare");
    assert!(screen.app.compare().is_some());
}

#[test]
fn the_photo_menu_shows_every_item_inside_the_window_and_runs_the_one_clicked() {
    let mut screen = Screen::new(big_library(20));
    let smallest = Size::new(640.0, 400.0);
    screen.send(Message::WindowResized(smallest));
    let asset = screen.app.library.shown()[0];
    let corner = Point::new(smallest.width, smallest.height);
    screen.send(Message::PhotoContext { asset, at: corner });
    screen.draw();
    for words in [
        "Open",
        "Paste Special…",
        "Rotate Left",
        "Rotate Right",
        "Move to Trash…",
    ] {
        let at = screen.find(words);
        assert!(
            at.y >= 0.0 && at.y + at.height <= smallest.height,
            "{words} at {at:?}"
        );
    }
    screen.click("Paste Edits");
    let menu = Dialog::PhotoContext { at: corner };
    assert_eq!(screen.app.dialog, Some(menu), "nothing was copied");
    screen.click("Rotate Left");
    assert!(screen.app.dialog.is_none());
    assert_eq!(
        screen
            .app
            .library
            .meta(asset)
            .unwrap()
            .edits
            .geometry
            .params
            .rotation,
        crema_core::Rotation::Deg270
    );
    screen.send(Message::PhotoContext { asset, at: corner });
    screen.draw();
    screen.click("Export…");
    assert!(matches!(screen.app.dialog, Some(Dialog::Export(_))));
}

#[test]
fn an_empty_grid_offers_the_button_that_fills_it() {
    let (app, _) = App::new(Config::default(), Vec::new(), WINDOW);
    let mut screen = Screen::new(app);
    let sent = screen.click("Add Folder…");
    assert!(matches!(sent.as_slice(), [Message::PickFolder]), "{sent:?}");
    assert!(screen.app.picking_folder);
    assert!(
        screen.click("Add Folder…").is_empty(),
        "one window at a time"
    );

    let mut screen = Screen::new(big_library(20));
    screen.send(Message::Search("no such name".into()));
    assert!(screen.app.library.shown().is_empty());
    let below = screen.find("No pictures match").y;
    let button = screen.find("Clear Filter");
    assert!(button.y > below, "the button is under the words");
    screen.click("Clear Filter");
    assert_eq!(screen.app.library.shown().len(), 20);
}

/// Where the stage's top-left corner is in the window.
fn stage_corner(app: &App) -> Vector {
    let sidebar = app.window.width - app.main_width();
    Vector::new(sidebar + RAIL_W, TOOLBAR_H)
}

#[test]
fn the_focused_keyword_field_stays_in_view_among_many_tags_and_suggestions() {
    let mut h = Harness::generated(&["one.jpg", "two.jpg"]);
    for (index, prefix) in [(0, "Summer"), (1, "Winter")] {
        h.click(index, Mods::NONE);
        for i in 0..38 {
            let path = KeywordPath::parse(&format!("{prefix} > Evening walk {i}")).unwrap();
            h.send(Message::Keyword(KeywordEdit::Add(path)));
        }
    }
    h.send(Message::WindowResized(Size::new(640.0, 400.0)));
    h.view("one.jpg");
    h.key("cmd+k");
    let mut screen = Screen::new(h.app);
    let check = |screen: &mut Screen| {
        let field = screen.find("Add:");
        assert!(
            field.y > screen.find("Keywords").y
                && field.y + field.height < screen.find("Add / Remove…").y,
            "{field:?}"
        );
    };
    check(&mut screen);
    screen.send(Message::Keyword(KeywordEdit::Type("win".into())));
    assert_eq!(screen.app.keyword_suggestions().len(), 8);
    check(&mut screen);
    let first = screen.find("Winter > Evening walk 0");
    assert!(
        first.y > screen.find("Add:").y && first.y + first.height < screen.find("Add / Remove…").y,
        "{first:?}"
    );
    screen.act(Action::EditKeywords);
    screen.send(Message::Keyword(KeywordEdit::Type("win".into())));
    let done = screen.find("Done");
    assert!(
        done.height > 0.0 && done.y + done.height < screen.app.window.height,
        "{done:?}"
    );
    screen.click("Done");
    assert!(screen.app.dialog.is_none());
}

#[test]
fn a_long_keyword_without_spaces_leaves_its_remove_button_in_reach() {
    let mut h = Harness::generated(&["one.jpg"]);
    h.send(Message::WindowResized(Size::new(640.0, 400.0)));
    h.view("one.jpg");
    h.key("cmd+k");
    let path = KeywordPath::parse(&"VeryLongWord".repeat(9)).unwrap();
    h.send(Message::Keyword(KeywordEdit::Add(path.clone())));
    let mut screen = Screen::new(h.app);
    let remove = screen.find("×");
    assert!(
        remove.width > 0.0 && remove.x + remove.width < screen.app.window.width - 8.0,
        "{remove:?}"
    );
    let messages = screen.click("×");
    assert!(
        messages
            .iter()
            .any(|m| matches!(m, Message::Keyword(KeywordEdit::Remove(key)) if *key == path))
    );
}

#[test]
fn opening_crop_from_a_scrolled_editor_starts_at_the_presets_and_keeps_the_edit_position() {
    let mut h = Harness::generated(&["one.jpg"]);
    h.send(Message::WindowResized(Size::new(640.0, 400.0)));
    h.view("one.jpg");
    let mut screen = Screen::new(h.app);
    let point = Point::new(452.0, 136.0);
    let offset = |s: &mut Screen| s.offset(|_, bounds| bounds.contains(point));
    let scroll = |s: &mut Screen| {
        s.event(
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Lines { x: 0.0, y: -50.0 },
            }),
            mouse::Cursor::Available(point),
        );
        s.draw();
    };
    scroll(&mut screen);
    let before = offset(&mut screen);
    assert!(before > 0.0);
    screen.act(Action::OpenCrop);
    assert_eq!(offset(&mut screen), 0.0);
    let turn = screen.find("⟳");
    assert!(
        turn.x + turn.width <= screen.app.window.width - 18.0,
        "{turn:?}"
    );
    assert!(
        screen
            .click("⟳")
            .iter()
            .any(|m| matches!(m, Message::Action(Action::Rotate { clockwise: true })))
    );
    scroll(&mut screen);
    assert!(offset(&mut screen) > 0.0);
    screen.act(Action::CancelCrop);
    assert_eq!(offset(&mut screen), before);
}

#[test]
fn returning_from_crop_does_not_restore_a_pressed_reset_button() {
    let mut h = Harness::generated(&["one.jpg"]);
    h.view("one.jpg");
    let mut screen = Screen::new(h.app);
    let reset = mouse::Cursor::Available(screen.find("Reset").center());
    let button = mouse::Button::Left;
    let release = Event::Mouse(mouse::Event::ButtonReleased(button));
    screen.event(Event::Mouse(mouse::Event::ButtonPressed(button)), reset);
    screen.act(Action::OpenCrop);
    screen.event(release.clone(), mouse::Cursor::Unavailable);
    screen.act(Action::CancelCrop);
    screen.event(
        Event::Mouse(mouse::Event::ButtonPressed(button)),
        mouse::Cursor::Unavailable,
    );
    let messages = screen.event(release, reset);
    assert!(!messages.iter().any(|m| matches!(m, Message::ResetAll)));
}

#[test]
fn a_mouse_drags_the_crop_through_what_is_drawn_over_the_picture() {
    let mut h = Harness::fixtures();
    h.view("IMG_4002.JPG");
    h.key("c");
    let mut screen = Screen::new(h.app);
    let (app, corner) = (&screen.app, stage_corner(&screen.app));
    let viewer = app.viewer().unwrap();
    let before = viewer.crop.as_ref().unwrap().rect();
    let mapping = viewer
        .crop_mapping(app.viewport(), app.scale_factor)
        .unwrap();
    let (x, y) = mapping.on_screen((before.x + before.width, before.y + before.height));
    screen.drag(
        Point::new(x - 1.0, y - 1.0) + corner,
        Point::new(x - 101.0, y - 81.0) + corner,
    );
    let after = screen.app.viewer().unwrap().crop.as_ref().unwrap().rect();
    assert!(
        after.width < before.width && after.height < before.height,
        "{before:?} is still {after:?}"
    );
}

#[test]
fn a_mouse_moves_a_masks_handle_and_paints() {
    use crate::mask::{Grip, Kind, handles};
    use crema_core::MaskShape;

    let mut h = Harness::fixtures();
    h.view("IMG_4002.JPG");
    h.key("m");
    h.send(Message::Mask(MaskEdit::Add(Kind::Linear)));
    let mut screen = Screen::new(h.app);
    let corner = stage_corner(&screen.app);
    let grip = |app: &App| {
        let viewer = app.viewer().unwrap();
        let on = viewer.screen(app.viewport(), app.scale_factor).unwrap();
        let (_, mask) = viewer.selected_mask().unwrap();
        let (grip, (x, y)) = handles(&mask.shape, &on)[0];
        assert_eq!(grip, Grip::Full);
        Point::new(x, y)
    };
    let from = grip(&screen.app);
    let to = from + Vector::new(30.0, -25.0);
    screen.drag(from + corner, to + corner);
    assert!(
        grip(&screen.app).distance(to) < 0.1,
        "the dot is at the mouse"
    );

    screen.click("+ Brush");
    screen.drag(from + corner, to + corner);
    let list = &screen
        .app
        .viewer()
        .unwrap()
        .history()
        .current()
        .masks
        .params
        .list;
    let MaskShape::Brush(brush) = &list[1].shape else {
        panic!("the button adds a brush");
    };
    assert_eq!(brush.strokes.len(), 1);
}

#[test]
fn a_mask_no_picture_could_have_is_listed_and_drawn_around() {
    for mask in masking::damaged() {
        let mut h = masking::stored(vec![mask]);
        h.key("m");
        let mut screen = Screen::new(h.app);
        assert!(screen.texts().iter().any(|t| t.ends_with(" 1")));
        screen.paint();
    }
}

#[test]
fn the_subject_button_leads_to_the_switch_that_offers_its_download() {
    let mut h = Harness::fixtures();
    h.view("IMG_4002.JPG");
    h.key("m");
    let mut screen = Screen::new(h.app);
    let drawn = ["+ Linear", "+ Radial", "+ Brush"].map(|kind| screen.find(kind).y);
    let found = ["+ Subject", "+ Sky"].map(|kind| screen.find(kind).y);
    assert!(drawn.iter().all(|y| *y == drawn[0]) && found[0] == found[1]);
    assert!(found[0] > drawn[0], "found ones stand under the drawn ones");
    screen.click("+ Subject");
    assert_eq!(screen.app.dialog, Some(Dialog::Settings));
    let words = screen.texts();
    assert!(!words.iter().any(|w| w == "Download"), "{words:?}");
    screen.send(Message::Recognize(Ask::Subjects(true)));
    let words = screen.texts();
    assert!(words.iter().any(|w| w == "115 MB to download"), "{words:?}");
    assert!(
        words.iter().any(|w| w.contains("BiRefNet lite, MIT")),
        "{words:?}"
    );
    assert!(words.iter().any(|w| w == "Download"), "{words:?}");
}

#[test]
fn the_mask_panel_says_what_is_off_or_unused() {
    let mask = masking::damaged().remove(0);
    let mut h = masking::stored(vec![mask; 300]);
    h.key("m");
    h.send(Message::ToggleSection(Section::Masks));
    let words = Screen::new(h.app).texts().join("\n");
    assert!(words.contains("Radial 16"), "{words}");
    assert!(!words.contains("Radial 17"), "{words}");
    assert!(words.contains("284 more past the 16"), "{words}");
    assert!(words.contains("Masks are switched off here"), "{words}");
}

/// Twelve big-library photos with three bursts found among them, the page open.
fn bursts_page(photos: usize, bursts: Vec<crema_library::Burst>) -> Screen {
    let mut app = big_library(photos);
    app.update(Message::Action(Action::ShowBursts));
    let turn = app.culling.turn;
    app.update(Message::Culled(culler::Heard::Bursts { turn, bursts }));
    Screen::new(app)
}

fn many_bursts(count: usize) -> Vec<crema_library::Burst> {
    use crema_core::cull::Verdict;
    (0..count)
        .map(|at| culling::burst(&[at * 3, at * 3 + 1, at * 3 + 2], Verdict::Suggest(1)))
        .collect()
}

fn flag_of(screen: &Screen, name: &str) -> Flag {
    let id = screen
        .app
        .library
        .shown()
        .iter()
        .copied()
        .find(|&id| screen.app.library.asset(id).unwrap().primary().name() == name)
        .unwrap();
    screen.app.library.meta(id).unwrap().flag
}

#[test]
fn clicking_a_frame_of_a_burst_moves_the_keyboard_to_it_and_clicking_twice_opens_it() {
    let mut screen = bursts_page(12, many_bursts(2));
    let sent = screen.click("IMG_00004.jpg");
    assert!(
        sent.iter().any(|m| matches!(m, Message::CellPressed(_))),
        "{sent:?}"
    );
    let focus = screen.app.selection.focus().unwrap();
    assert_eq!(
        screen.app.library.asset(focus).unwrap().primary().name(),
        "IMG_00004.jpg"
    );
    screen.click("IMG_00004.jpg");
    assert!(
        screen.app.viewer().is_some(),
        "a second click in a moment opens the picture"
    );
}

#[test]
fn the_button_of_a_burst_picks_its_suggested_frame_and_the_toolbar_takes_it_back() {
    let mut screen = bursts_page(12, many_bursts(2));
    let sent = screen.click("Pick Suggested, Reject Unmarked");
    let [Message::PickSuggested(_)] = sent[..] else {
        panic!("{sent:?}");
    };
    // No file is behind this library, so the word that the disk takes the pick is given here.
    screen.send(Message::PickChecked {
        ticket: screen.app.next_pick_ticket,
        result: Ok(()),
    });
    screen.draw();
    assert_eq!(flag_of(&screen, "IMG_00004.jpg"), Flag::Picked);
    assert_eq!(flag_of(&screen, "IMG_00003.jpg"), Flag::Rejected);
    assert_eq!(flag_of(&screen, "IMG_00005.jpg"), Flag::Rejected);
    assert_eq!(
        flag_of(&screen, "IMG_00001.jpg"),
        Flag::None,
        "the other burst"
    );
    screen.click("Undo");
    assert_eq!(flag_of(&screen, "IMG_00004.jpg"), Flag::None);
    assert_eq!(flag_of(&screen, "IMG_00003.jpg"), Flag::None);
}

#[test]
fn the_toolbar_opens_the_page_from_the_grid_and_goes_back_to_it() {
    let mut screen = Screen::new(big_library(12));
    screen.click("Bursts");
    assert!(matches!(screen.app.route, Route::Cull));
    screen.draw();
    screen.click("‹ Grid");
    assert!(matches!(screen.app.route, Route::Grid));
}

#[test]
fn the_page_of_bursts_is_drawn_with_every_kind_of_caption() {
    let mut screen = bursts_page(12, many_bursts(3));
    screen.paint();
    let words = screen.texts().join("\n");
    assert!(words.contains("Suggested: sharpest"), "{words}");
    assert!(words.contains("Burst 3 · 3 photos"), "{words}");
    assert!(words.contains("Judged on the sharpest regions"), "{words}");
}

#[test]
fn the_page_never_says_there_are_no_bursts_while_photos_come_in() {
    let mut screen = bursts_page(12, Vec::new());
    let turn = screen.app.culling.turn;
    screen.app.scan.active = true;
    let over = |failed| {
        Message::Culled(culler::Heard::Measured {
            turn,
            result: Ok(crema_library::Progress {
                done: 12,
                total: 12,
                failed,
            }),
        })
    };
    screen.send(over(2));
    screen.draw();
    let words = screen.texts().join("\n");
    assert!(words.contains("Looking for bursts"), "{words}");
    assert!(!words.contains("No bursts found"), "{words}");
    assert!(!screen.app.bursts_settled());
    let generation = screen.app.scan.generation;
    screen.send(Message::ScanFinished {
        generation,
        at: SystemTime::now(),
    });
    screen.draw();
    let words = screen.texts().join("\n");
    assert!(words.contains("No bursts found"), "{words}");
    assert!(words.contains("2 photos could not be measured"), "{words}");
    assert!(screen.app.bursts_settled());
}

#[test]
fn the_status_bar_says_beside_the_bursts_that_a_photo_could_not_be_measured() {
    let mut screen = bursts_page(12, many_bursts(2));
    let turn = screen.app.culling.turn;
    screen.send(Message::Culled(culler::Heard::Measured {
        turn,
        result: Ok(crema_library::Progress {
            done: 12,
            total: 12,
            failed: 1,
        }),
    }));
    screen.draw();
    let words = screen.texts().join("\n");
    assert!(words.contains("Burst 2 · 3 photos"), "{words}");
    assert!(words.contains("1 photo could not be measured"), "{words}");
}

#[test]
fn each_caption_is_under_the_frame_it_is_about() {
    use crema_core::cull::{Mark, Skip, Verdict};
    let mut found = culling::burst(&[0, 1, 2, 3], Verdict::Suggest(1));
    found.ranking.marks = vec![
        Mark::Soft,
        Mark::Sharpest,
        Mark::Left(Skip::TooSmall),
        Mark::Left(Skip::NoEdges),
    ];
    let mut screen = bursts_page(12, vec![found]);
    screen.draw();
    let labels = screen.labels();
    let at = |words: &str| {
        let found = labels.iter().find(|(label, _)| label == words);
        found.unwrap_or_else(|| panic!("no {words:?}")).1
    };
    for (name, caption) in [
        ("IMG_00000.jpg", "Soft: less detail"),
        ("IMG_00001.jpg", "Suggested: sharpest"),
        ("IMG_00002.jpg", "Preview too small to judge"),
        ("IMG_00003.jpg", "Nothing sharp enough to judge"),
    ] {
        let (name, caption) = (at(name), at(caption));
        assert!(
            (name.center_x() - caption.center_x()).abs() < 2.0 && caption.y > name.y,
            "{name:?} {caption:?}"
        );
    }
}

#[test]
fn the_page_says_what_it_is_doing_while_nothing_is_found_yet() {
    let mut screen = bursts_page(12, Vec::new());
    assert!(screen.texts().iter().any(|t| t == "Looking for bursts"));
    let turn = screen.app.culling.turn;
    screen.send(Message::Culled(culler::Heard::Measured {
        turn,
        result: Ok(crema_library::Progress {
            done: 12,
            total: 12,
            failed: 0,
        }),
    }));
    screen.draw();
    assert!(screen.texts().iter().any(|t| t == "No bursts found"));
}

#[test]
fn walking_down_the_bursts_keeps_the_frame_on_screen_and_the_page_in_step() {
    let mut screen = bursts_page(300, many_bursts(100));
    let height = screen.app.grid_size.height;
    for _ in 0..40 {
        screen.act(Action::NextBurst);
        screen.assert_in_step();
        let focus = screen.app.selection.focus().unwrap();
        let name = screen
            .app
            .library
            .asset(focus)
            .unwrap()
            .primary()
            .name()
            .to_string_lossy()
            .into_owned();
        let at = screen.find(&name).y - screen.app.scroll_y;
        assert!(
            at > 0.0 && at < height,
            "{name} is {at} down a page {height} high"
        );
    }
    assert!(screen.app.scroll_y > 1000.0);
    for _ in 0..40 {
        screen.act(Action::PreviousBurst);
    }
    screen.assert_in_step();
    assert_eq!(screen.app.scroll_y, 0.0);
}

#[test]
fn the_middle_button_moves_a_zoomed_picture_under_the_spot_tool() {
    let mut h = Harness::fixtures();
    h.view("IMG_4002.JPG");
    h.key("s");
    h.key("cmd+1");
    let mut screen = Screen::new(h.app);
    let corner = stage_corner(&screen.app);
    let window = |app: &App| app.viewer().unwrap().view(app.viewport()).unwrap().window;
    let (before, from) = (window(&screen.app), Point::new(300.0, 250.0));
    let to = from - Vector::new(120.0, 70.0);
    screen.drag_with(mouse::Button::Middle, from + corner, to + corner);
    let after = window(&screen.app);
    let k = screen.app.scale_factor;
    let moved = [after.x - before.x, after.y - before.y].map(|v| v as f32 / k);
    assert!(
        (moved[0] - 120.0).abs() < 2.0 && (moved[1] - 70.0).abs() < 2.0,
        "{moved:?}"
    );
    screen.drag_with(mouse::Button::Right, from + corner, to + corner);
    assert_eq!(window(&screen.app), after);
    let spots = |app: &App| {
        app.viewer()
            .unwrap()
            .history()
            .current()
            .spots
            .params
            .list
            .len()
    };
    assert_eq!(spots(&screen.app), 0);
    screen.drag(from + corner, from + corner);
    assert_eq!(spots(&screen.app), 1, "the left button still places one");
}

#[test]
fn a_mouse_places_a_spot_and_drags_its_source() {
    let mut h = Harness::fixtures();
    h.view("IMG_4002.JPG");
    h.key("s");
    let mut screen = Screen::new(h.app);
    let corner = stage_corner(&screen.app);
    let (width, height) = screen.app.viewport_logical();
    let at = Point::new(width * 0.4, height * 0.45);
    screen.drag(at + corner, at + corner);
    let circles = |app: &App| {
        let viewer = app.viewer().unwrap();
        let on = viewer.screen(app.viewport(), app.scale_factor).unwrap();
        let (_, spot) = viewer.selected_spot().expect("the spot is selected");
        crate::spot::circles(spot, &on).unwrap()
    };
    let placed = circles(&screen.app);
    let point = |(x, y): (f32, f32)| Point::new(x, y);
    assert!(point(placed.place).distance(at) < 0.1);
    let source = point(placed.source.expect("Crema has chosen one"));
    let to = source + Vector::new(24.0, 18.0);
    screen.drag(source + corner, to + corner);
    let moved = circles(&screen.app);
    assert!(point(moved.source.unwrap()).distance(to) < 0.1);
    assert!(point(moved.place).distance(at) < 0.1);
    screen.paint();
    screen.click("Delete Spot");
    assert!(screen.app.viewer().unwrap().selected_spot().is_none());
    assert!(screen.texts().iter().any(|t| t == "None"));
}

#[test]
fn spots_no_render_uses_are_counted_and_drawn_around() {
    let list = spotting::damaged().into_iter().cycle().take(230).collect();
    let mut h = spotting::stored(list);
    h.key("s");
    h.send(Message::ToggleSection(Section::Spots));
    let mut screen = Screen::new(h.app);
    let words = screen.texts().join("\n");
    assert!(words.contains("230 spots"), "{words}");
    assert!(words.contains("30 more past the 200"), "{words}");
    assert!(words.contains("Spots are switched off here"), "{words}");
    screen.paint();
}

#[test]
fn a_look_is_saved_and_applied_with_the_mouse() {
    let mut h = Harness::fixtures();
    h.view("P8020007.ORF");
    h.send(Message::SetKnob(Knob::Exposure, 0.5));
    h.send(Message::SlideReleased);
    let mut screen = Screen::new(h.app);
    screen.click("Presets…");
    screen.click("Save Current Edits…");
    screen.send(Message::Preset(PresetEdit::Name("Mine".into())));
    screen.click("Save");
    assert!(screen.texts().iter().any(|t| t == "Mine"));
    screen.send(Message::Action(Action::Cancel));
    screen.send(Message::ResetAll);
    screen.click("Presets…");
    screen.click("Mine");
    assert_eq!(screen.app.dialog, None);
    let viewer = screen.app.viewer().unwrap();
    assert_eq!(viewer.history().current().tone.params.exposure_ev, 0.5);
    screen.click("Presets…");
    screen.click("Delete");
    screen.paint();
    screen.click("Delete");
    assert!(screen.app.config.presets.is_empty());
}

#[test]
fn filters_stay_within_the_window_and_clear_at_the_smallest_grid_size() {
    let mut screen = Screen::new(big_library(20));
    screen.app.sidebar = true;
    for width in [640.0, 920.0, 921.0, 1010.0, 1011.0, 1110.0, 1111.0, 1280.0] {
        screen.send(Message::WindowResized(Size::new(width, 400.0)));
        screen.send(Message::FileType(TypeChoice(Some(
            crema_core::PhotoType::Jpeg,
        ))));
        screen.send(Message::FilterFlag(RuleFlag::Unflagged));
        screen.send(Message::FilterEdits(EditChoice(Some(false))));
        screen.send(Message::Search("0001".into()));
        screen.draw();
        let clear = if width < 1111.0 {
            "Clear"
        } else {
            "Clear Filter"
        };
        let button = screen.find(clear);
        assert!(button.x >= SIDEBAR_W && button.x + button.width <= width);
        assert!(
            button.y >= TOOLBAR_H
                && button.y + button.height <= TOOLBAR_H + screen.app.filter_bar_height()
        );
        screen.click(clear);
        assert_eq!(screen.app.config.last_query.file_type, None);
        assert_eq!(screen.app.config.last_query.edited, None);
        assert_eq!(screen.app.config.last_query.flag, None);
        assert_eq!(screen.app.library.shown().len(), 20);
    }
}

#[test]
fn a_short_window_keeps_the_grid_confirmation_and_the_trash_button_readable() {
    let h = Harness::generated(&["a.jpg", "b.jpg"]);
    let mut screen = Screen::new(h.app);
    screen.send(Message::WindowResized(Size::new(640.0, 400.0)));
    if !screen.app.sidebar {
        screen.act(Action::ToggleSidebar);
    }
    screen.act(Action::SelectAll);
    screen.act(Action::Rate(4));
    screen.act(Action::UndoChange);
    screen.act(Action::RedoChange);
    let message = "Rating redone on 2 pictures";
    let notice = screen.find(message);
    let trash = screen.find("🗑");
    assert!(
        notice.width > 120.0 && notice.x + notice.width < trash.x,
        "{notice:?} {trash:?}"
    );
    assert!(trash.width > 0.0 && trash.x + trash.width <= 640.0);
    assert!(matches!(
        screen.click(message).as_slice(),
        [Message::DismissNotice]
    ));
}

#[test]
fn a_short_window_fits_a_full_burst_row_with_its_header_and_caption() {
    let mut screen = bursts_page(12, many_bursts(2));
    screen.send(Message::WindowResized(Size::new(640.0, 400.0)));
    if !screen.app.sidebar {
        screen.act(Action::ToggleSidebar);
    }
    screen.draw();
    let shelf = screen.app.shelf();
    let frame = screen.app.culling.groups[0].frames[0];
    let name = screen
        .app
        .library
        .asset(frame)
        .unwrap()
        .primary()
        .name()
        .to_string_lossy()
        .into_owned();
    let label = screen.find(&name);
    assert!(
        label.y + label.height + crate::shelf::CAPTION_H <= 400.0 - STATUS_H,
        "{label:?}"
    );
    assert_eq!(shelf.reveal(0, 0, 0.0, screen.app.grid_size.height), None);
    let action = screen.find("Pick Suggested, Reject Unmarked");
    assert!(
        action.width > 150.0 && action.x + action.width <= 640.0,
        "{action:?}"
    );
    assert!(action.height <= crate::shelf::HEADER_H - 8.0, "{action:?}");
}

#[test]
fn the_grid_explains_an_edit_filter_that_conflicts_with_the_smart_album() {
    let mut h = Harness::generated(&["one.jpg"]);
    h.send(Message::FilterEdits(EditChoice(Some(false))));
    h.send(Message::NewAlbum {
        smart: true,
        from_selection: false,
    });
    h.send(Message::AlbumEdit(AlbumEdit::Name("To edit".into())));
    h.send(Message::Action(Action::Confirm));
    h.send(Message::FilterEdits(EditChoice(Some(true))));
    let mut screen = Screen::new(h.app);
    screen.find("This album only includes unedited photos.");
    screen.click("Clear Filter");
    assert_eq!(screen.app.library.shown().len(), 1);
}

#[test]
fn resizing_the_toolbar_keeps_a_readable_name_and_restores_the_full_title() {
    const NAME: &str = "WWWWWWW-Été-海-2026.jpg";
    let mut h = Harness::generated(&[NAME, "narrow.jpg"]);
    h.view(NAME);
    h.app.sidebar = true;
    let mut screen = Screen::new(h.app);
    for width in [640., 1800., 640., 1800.] {
        screen.send(Message::WindowResized(Size::new(width, 440.)));
        screen.draw();
        let (words, bounds) = screen
            .labels()
            .into_iter()
            .find(|(s, at)| at.y < TOOLBAR_H && s.starts_with('W'))
            .expect("the toolbar shows the start of the photo name");
        assert_eq!(screen.app.title(), NAME);
        assert!(bounds.x + bounds.width <= screen.find("Export…").x);
        if width == 640. {
            assert!(words.contains('…') && words.ends_with('g'), "{words:?}");
        } else {
            assert_eq!(words, NAME);
        }
    }
}

#[test]
fn compare_labels_fit_the_letters_after_the_rating_and_flag_take_their_space() {
    const WIDE: &str = "WWWWWWWWWWWWWWWWWWWW.jpg";
    const NARROW: &str = "iiiiiiiiiiiiiiiiiiii.jpg";
    let h = Harness::generated(&[WIDE, NARROW]);
    let mut screen = Screen::new(h.app);
    screen.app.sidebar = true;
    screen.send(Message::WindowResized(Size::new(826., 500.)));
    screen.act(Action::SelectAll);
    screen.act(Action::ToggleCompare);
    screen.act(Action::SetFlag(Flag::Picked));
    for _ in 0..2 {
        screen.draw();
        let captions = screen
            .labels()
            .into_iter()
            .filter(|(_, at)| {
                (TOOLBAR_H + COMPARE_BAR_H..TOOLBAR_H + COMPARE_BAR_H + CAPTION_H).contains(&at.y)
            })
            .map(|(line, _)| line)
            .collect::<Vec<_>>();
        assert!(captions.iter().any(|s| s == NARROW), "{captions:?}");
        assert!(
            captions
                .iter()
                .any(|s| s.starts_with("WW") && s.contains('…') && s.ends_with(".jpg")),
            "{captions:?}"
        );
        screen.act(Action::SwapCompare);
    }
}

#[test]
fn scrolling_both_ways_keeps_each_name_and_click_with_its_picture() {
    let mut screen = scrolled_to(300);
    let layout = screen.app.layout();
    for row in [301, 302, 301, 100, 0, 1, 300, 299] {
        screen.send(Message::ScrollTo(layout.row_top(row)));
        screen.draw();
        screen.assert_in_step();
        let index = row * layout.columns;
        let label = screen.find(&format!("IMG_{index:05}.jpg"));
        let at = label.center() - Vector::new(0., screen.grid_offset());
        screen.drag_with(mouse::Button::Left, at, at);
        assert_eq!(
            screen.app.selection.focus(),
            Some(screen.app.library.shown()[index])
        );
        assert!(screen.app.viewer().is_none());
    }
}

#[test]
fn narrow_tiles_keep_the_extension_and_compare_keeps_both_names() {
    const A: &str = "AWWWWWWWWWWWWWWWWWWWWWWWWWWWWW-2026.jpg";
    const B: &str = "BWWWWWWWWWWWWWWWWWWWWWWWWWWWWW-2026.jpg";
    let mut h = Harness::generated(&[A, B]);
    h.app.sidebar = true;
    let mut screen = Screen::new(h.app);
    screen.send(Message::WindowResized(Size::new(640., 400.)));
    screen.draw();
    let labels = screen.labels();
    for start in ['A', 'B'] {
        let (name, bounds) = labels
            .iter()
            .find(|(s, _)| s.starts_with(start) && s.ends_with(".jpg"))
            .unwrap();
        assert!(name.contains('…'), "{name}");
        assert!(bounds.width <= screen.app.layout().cell_w - 12.);
    }
    screen.act(Action::SelectAll);
    screen.act(Action::ToggleCompare);
    let titles = screen
        .labels()
        .into_iter()
        .filter(|(_, at)| at.y < TOOLBAR_H)
        .map(|(s, _)| s)
        .collect::<Vec<_>>();
    for start in ['A', 'B'] {
        assert!(
            titles
                .iter()
                .any(|s| s.starts_with(start) && s.contains('…')),
            "{titles:?}"
        );
    }
    assert!(titles.iter().any(|s| s == "|"));
}

#[test]
fn compare_keeps_frame_numbers_distinct_after_resizing_and_swapping() {
    for (a, b, first, second) in [
        ("frame-000.jpg", "frame-001.jpg", "000", "001"),
        ("DSC_4081.JPG", "DSC_4082.JPG", "4081", "4082"),
        ("IMG_002547.jpg", "IMG_003547.jpg", "2547", "3547"),
        (
            "旅行と夏の海-05182.jpg",
            "旅行と夏の海-05183.jpg",
            "5182",
            "5183",
        ),
        ("IMG_11131111.jpg", "IMG_11141111.jpg", "3", "4"),
    ] {
        let mut h = Harness::generated(&[a, b]);
        h.app.sidebar = true;
        let mut screen = Screen::new(h.app);
        screen.act(Action::SelectAll);
        screen.act(Action::ToggleCompare);
        for width in [640., 760., 1800., 640.] {
            screen.send(Message::WindowResized(Size::new(width, 440.)));
            for _ in 0..2 {
                screen.draw();
                let divider = screen.find("|");
                let names = screen.labels();
                let (mut l, mut r) = if width == 1800. {
                    (a, b)
                } else {
                    (first, second)
                };
                if screen.app.title().starts_with(b) {
                    std::mem::swap(&mut l, &mut r);
                }
                assert!(
                    names.iter().any(|(s, at)| at.y < TOOLBAR_H
                        && s.contains(l)
                        && at.x + at.width <= divider.x),
                    "{width} {l} {names:?}"
                );
                assert!(
                    names.iter().any(|(s, at)| at.y < TOOLBAR_H
                        && s.contains(r)
                        && at.x >= divider.x + divider.width),
                    "{width} {r} {names:?}"
                );
                screen.act(Action::SwapCompare);
            }
        }
    }
}
