//! A wrapper that tells `App` what iced's own widgets keep to themselves, and sets what they
//! only take from outside.

use std::ops::Range;

use crema_core::AssetId;
use crema_library::AlbumId;
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::operation::{self, Focusable, scrollable::AbsoluteOffset};
use iced::advanced::widget::{Id, Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector};

use crate::grid;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlbumPointer {
    Press(Option<Point>),
    Move(Option<Point>, Option<AlbumId>),
    Release(Option<Point>, Option<AlbumId>),
    Cancel,
}

#[derive(Default)]
enum CursorHistory {
    #[default]
    Unknown,
    At(Point),
    Outside,
}

/// Whether the left button is down, as far as a widget has been told.
#[derive(Default)]
struct Held(bool);

impl Held {
    fn advance(&mut self, event: &Event) {
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => self.0 = true,
            Event::Mouse(
                mouse::Event::ButtonReleased(mouse::Button::Left) | mouse::Event::CursorLeft,
            )
            | Event::Window(iced::window::Event::Unfocused) => self.0 = false,
            _ => {}
        }
    }
}

/// What an `AlbumPointer` keeps between events.
#[derive(Default)]
struct PointerState {
    cursor: CursorHistory,
    held: Held,
}

impl CursorHistory {
    fn advance(&mut self, event: &Event, supplied: mouse::Cursor) -> mouse::Cursor {
        let Event::Mouse(event) = event else {
            match event {
                Event::Touch(_) | Event::Window(iced::window::Event::Focused) => {
                    *self = Self::Unknown
                }
                Event::Window(iced::window::Event::Unfocused) => *self = Self::Outside,
                _ => {}
            }
            return supplied;
        };
        match event {
            mouse::Event::CursorMoved { position } => *self = Self::At(*position),
            mouse::Event::CursorLeft => *self = Self::Outside,
            mouse::Event::CursorEntered => *self = Self::Unknown,
            _ => {}
        }
        match (&*self, supplied) {
            (Self::Outside, _) => mouse::Cursor::Unavailable,
            (Self::At(position), mouse::Cursor::Available(_)) => {
                mouse::Cursor::Available(*position)
            }
            (Self::At(position), mouse::Cursor::Levitating(_)) => {
                mouse::Cursor::Levitating(*position)
            }
            _ => supplied,
        }
    }
}

/// A grid must also be repositioned after a reflow.
#[derive(Clone, Copy, PartialEq)]
pub enum ScrollLayout {
    Grid(grid::Layout),
    Editor,
}

impl From<grid::Layout> for ScrollLayout {
    fn from(layout: grid::Layout) -> Self {
        Self::Grid(layout)
    }
}

#[derive(Default)]
struct PlacedFor(Option<ScrollLayout>);

/// Double clicks belong to the photo, even when scrolling reuses a tile.
#[derive(Default)]
struct PhotoClicks(Option<(AssetId, mouse::Click)>);

impl PhotoClicks {
    fn double(&mut self, asset: AssetId, at: Point) -> bool {
        let previous = self
            .0
            .filter(|(id, _)| *id == asset)
            .map(|(_, click)| click);
        let click = mouse::Click::new(at, mouse::Button::Left, previous);
        self.0 = Some((asset, click));
        click.kind() == mouse::click::Kind::Double
    }
}

struct FirstRow(usize);

impl FirstRow {
    /// Keep the measured labels and pointer state with their row as the window moves.
    fn align(&mut self, rows: &mut Vec<Tree>, next: &Range<usize>) {
        if next.start > self.0 {
            rows.drain(..(next.start - self.0).min(rows.len()));
        } else if self.0 >= next.end {
            rows.clear();
        } else if self.0 > next.start {
            rows.splice(0..0, (next.start..self.0).map(|_| Tree::empty()));
        }
        self.0 = next.start;
    }
}

/// What a `Watched` widget reports, or keeps in place.
enum Watch<Message> {
    ClipPickList,
    Rows(Range<usize>),
    /// iced's slider reports a change from the arrow keys or the wheel with `on_change`
    /// alone, never `on_release`, so such a change is followed by this message at once.
    ReleaseAfterKeys(Message),
    /// Whether a text field inside has the keyboard focus, each time that changes. iced
    /// passes on the keys a focused field does not use, such as Enter without `on_submit`
    /// or the up and down arrows, as if nothing had them.
    TextFocus(fn(bool) -> Message),
    /// Reports a pointer over it while the left button is held, and its release there.
    AlbumTarget(Message),
    PhotoPress {
        candidate: fn(&Message) -> Option<AssetId>,
        menu: fn(AssetId, Point) -> Message,
        open: fn(AssetId) -> Message,
    },
    /// Reports the left button's drags. Moves with the button up stay in the widget: every
    /// message has iced build the whole view again.
    AlbumPointer {
        on_event: fn(AlbumPointer) -> Message,
        target: fn(&Message) -> Option<AlbumId>,
        dragging: bool,
        accepted: bool,
    },
    /// iced starts a scrollable that enters the tree at the top, and keeps the offset of one
    /// whose cells were laid out anew. Either way this scrolls it to `y` before it is drawn.
    ScrolledTo {
        id: &'static str,
        y: f32,
        layout: ScrollLayout,
    },
}

pub struct Watched<'a, Message, Theme, Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    watch: Watch<Message>,
}

pub fn clip_pick_list<'a, Message, Theme, Renderer>(
    picker: impl Into<Element<'a, Message, Theme, Renderer>>,
) -> Watched<'a, Message, Theme, Renderer> {
    Watched {
        content: picker.into(),
        watch: Watch::ClipPickList,
    }
}

/// `slider` with every change made from the keyboard or the wheel released by `release`.
pub fn release_after_keys<'a, Message, Theme, Renderer>(
    slider: impl Into<Element<'a, Message, Theme, Renderer>>,
    release: Message,
) -> Watched<'a, Message, Theme, Renderer> {
    Watched {
        content: slider.into(),
        watch: Watch::ReleaseAfterKeys(release),
    }
}

/// `content`, reporting through `on_change` when a text field in it gains or loses the
/// keyboard focus, including by leaving the tree.
pub fn watch_text_focus<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
    on_change: fn(bool) -> Message,
) -> Watched<'a, Message, Theme, Renderer> {
    Watched {
        content: content.into(),
        watch: Watch::TextFocus(on_change),
    }
}

pub fn album_target<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
    candidate: Message,
) -> Watched<'a, Message, Theme, Renderer> {
    Watched {
        content: content.into(),
        watch: Watch::AlbumTarget(candidate),
    }
}

pub fn album_pointer<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
    on_event: fn(AlbumPointer) -> Message,
    target: fn(&Message) -> Option<AlbumId>,
    dragging: bool,
    accepted: bool,
) -> Watched<'a, Message, Theme, Renderer> {
    Watched {
        content: content.into(),
        watch: Watch::AlbumPointer {
            on_event,
            target,
            dragging,
            accepted,
        },
    }
}

pub fn photo_press<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
    candidate: fn(&Message) -> Option<AssetId>,
    menu: fn(AssetId, Point) -> Message,
    open: fn(AssetId) -> Message,
) -> Watched<'a, Message, Theme, Renderer> {
    Watched {
        content: content.into(),
        watch: Watch::PhotoPress {
            candidate,
            menu,
            open,
        },
    }
}

/// Only the rows near the viewport are built. Vertical padding stands in for the rest.
pub fn virtual_rows<'a, Message: Clone + 'a>(
    built: Range<usize>,
    rows: impl IntoIterator<Item = Element<'a, Message>>,
    above: f32,
    below: f32,
) -> Element<'a, Message> {
    let column = iced::widget::Column::with_children(rows)
        .width(iced::Fill)
        .padding(iced::Padding::default().top(above).bottom(below.max(0.0)));
    Watched {
        content: column.into(),
        watch: Watch::Rows(built),
    }
    .into()
}

/// The scrollable `id` in `content`, moved to `y` when it appears and whenever `layout` changes.
/// Otherwise it scrolls on its own.
pub fn scrolled_to<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
    id: &'static str,
    y: f32,
    layout: impl Into<ScrollLayout>,
) -> Watched<'a, Message, Theme, Renderer> {
    Watched {
        content: content.into(),
        watch: Watch::ScrolledTo {
            id,
            y,
            layout: layout.into(),
        },
    }
}

/// Finds whether any focusable widget has the focus.
struct AnyFocused(bool);

impl Operation for AnyFocused {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Focusable) {
        self.0 |= state.is_focused();
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for Watched<'_, Message, Theme, Renderer>
where
    Message: Clone,
    Renderer: renderer::Renderer,
{
    fn tag(&self) -> tree::Tag {
        match self.watch {
            Watch::PhotoPress { .. } => tree::Tag::of::<PhotoClicks>(),
            Watch::Rows(_) => tree::Tag::of::<FirstRow>(),
            Watch::AlbumPointer { .. } => tree::Tag::of::<PointerState>(),
            Watch::AlbumTarget(_) => tree::Tag::of::<Held>(),
            Watch::ScrolledTo { .. } => tree::Tag::of::<PlacedFor>(),
            _ => tree::Tag::of::<bool>(),
        }
    }

    fn state(&self) -> tree::State {
        match self.watch {
            Watch::PhotoPress { .. } => tree::State::new(PhotoClicks::default()),
            Watch::Rows(ref built) => tree::State::new(FirstRow(built.start)),
            Watch::AlbumPointer { .. } => tree::State::new(PointerState::default()),
            Watch::AlbumTarget(_) => tree::State::new(Held::default()),
            Watch::ScrolledTo { .. } => tree::State::new(PlacedFor::default()),
            _ => tree::State::new(false),
        }
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        if let Watch::Rows(built) = &self.watch {
            tree.state
                .downcast_mut::<FirstRow>()
                .align(&mut tree.children[0].children, built);
        }
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let content = self.content.as_widget_mut();
        let node = content.layout(&mut tree.children[0], renderer, limits);
        if let Watch::ScrolledTo { id, y, layout } = &self.watch {
            let placed = tree.state.downcast_mut::<PlacedFor>();
            if placed.0.replace(*layout) != Some(*layout) {
                let offset = AbsoluteOffset {
                    x: None,
                    y: Some(*y),
                };
                let mut scroll = operation::scrollable::scroll_to::<()>(Id::new(id), offset);
                content.operate(
                    &mut tree.children[0],
                    Layout::new(&node),
                    renderer,
                    &mut scroll,
                );
            }
        }
        node
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        // Iced supplies the final cursor position for every event in a batch.
        let cursor = if matches!(self.watch, Watch::AlbumPointer { .. }) {
            let state = tree.state.downcast_mut::<PointerState>();
            state.held.advance(event);
            state.cursor.advance(event, cursor)
        } else {
            cursor
        };
        let content = self.content.as_widget_mut();
        match &self.watch {
            Watch::ReleaseAfterKeys(release) => {
                let discrete = matches!(
                    event,
                    Event::Keyboard(_) | Event::Mouse(mouse::Event::WheelScrolled { .. })
                );
                if !discrete {
                    content.update(
                        &mut tree.children[0],
                        event,
                        layout,
                        cursor,
                        renderer,
                        clipboard,
                        shell,
                        viewport,
                    );
                    return;
                }
                let mut messages = Vec::new();
                let mut inner = Shell::new(&mut messages);
                content.update(
                    &mut tree.children[0],
                    event,
                    layout,
                    cursor,
                    renderer,
                    clipboard,
                    &mut inner,
                    viewport,
                );
                let changed = !inner.is_empty();
                shell.merge(inner, |message| message);
                if changed {
                    shell.publish(release.clone());
                }
            }
            Watch::PhotoPress {
                candidate,
                menu,
                open,
            } => {
                let clicks = tree.state.downcast_mut::<PhotoClicks>();
                let press = match event {
                    Event::Mouse(mouse::Event::ButtonPressed(button)) => Some(*button),
                    Event::Touch(iced::touch::Event::FingerPressed { .. }) => {
                        Some(mouse::Button::Left)
                    }
                    Event::Mouse(mouse::Event::CursorLeft | mouse::Event::WheelScrolled { .. })
                    | Event::Window(iced::window::Event::Unfocused)
                    | Event::Keyboard(iced::keyboard::Event::KeyPressed { .. }) => {
                        clicks.0 = None;
                        None
                    }
                    _ => None,
                };
                if let Some(button) = press {
                    let mut messages = Vec::new();
                    let mut inner = Shell::new(&mut messages);
                    content.update(
                        &mut tree.children[0],
                        event,
                        layout,
                        cursor,
                        renderer,
                        clipboard,
                        &mut inner,
                        viewport,
                    );
                    let asset = std::cell::Cell::new(None);
                    shell.merge(inner, |message| {
                        if let Some(id) = candidate(&message) {
                            asset.set(Some(id));
                        }
                        message
                    });
                    match (button, asset.get(), cursor.position()) {
                        (mouse::Button::Left, Some(asset), Some(at)) => {
                            if clicks.double(asset, at) {
                                shell.publish(open(asset));
                            }
                        }
                        (mouse::Button::Right, Some(asset), Some(at)) => {
                            clicks.0 = None;
                            shell.publish(menu(asset, at));
                        }
                        _ => clicks.0 = None,
                    }
                } else {
                    content.update(
                        &mut tree.children[0],
                        event,
                        layout,
                        cursor,
                        renderer,
                        clipboard,
                        shell,
                        viewport,
                    );
                }
            }
            Watch::ClipPickList | Watch::Rows(_) | Watch::ScrolledTo { .. } => content.update(
                &mut tree.children[0],
                event,
                layout,
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            ),
            Watch::AlbumTarget(candidate) => {
                content.update(
                    &mut tree.children[0],
                    event,
                    layout,
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
                let held = tree.state.downcast_mut::<Held>();
                held.advance(event);
                let reports = match event {
                    Event::Mouse(mouse::Event::CursorMoved { .. }) => held.0,
                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => true,
                    _ => false,
                };
                if reports
                    && let Some(visible) = layout.bounds().intersection(viewport)
                    && cursor.position().is_some_and(|p| visible.contains(p))
                {
                    shell.publish(candidate.clone());
                }
            }
            Watch::AlbumPointer {
                on_event, target, ..
            } => {
                if matches!(
                    event,
                    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                ) {
                    shell.publish(on_event(AlbumPointer::Press(cursor.position())));
                }
                let mut messages = Vec::new();
                let mut inner = Shell::new(&mut messages);
                content.update(
                    &mut tree.children[0],
                    event,
                    layout,
                    cursor,
                    renderer,
                    clipboard,
                    &mut inner,
                    viewport,
                );
                let hit = std::cell::Cell::new(None);
                shell.merge(inner, |message| {
                    if let Some(id) = target(&message) {
                        hit.set(Some(id));
                    }
                    message
                });
                let held = tree.state.downcast_ref::<PointerState>().held.0;
                let pointer = match event {
                    Event::Mouse(mouse::Event::CursorMoved { .. }) if held => {
                        Some(AlbumPointer::Move(cursor.position(), hit.get()))
                    }
                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                        Some(AlbumPointer::Release(cursor.position(), hit.get()))
                    }
                    Event::Mouse(mouse::Event::CursorLeft)
                    | Event::Window(iced::window::Event::Unfocused) => Some(AlbumPointer::Cancel),
                    _ => None,
                };
                if let Some(pointer) = pointer {
                    shell.publish(on_event(pointer));
                }
            }
            Watch::TextFocus(on_change) => {
                content.update(
                    &mut tree.children[0],
                    event,
                    layout,
                    cursor,
                    renderer,
                    clipboard,
                    shell,
                    viewport,
                );
                let mut any = AnyFocused(false);
                content.operate(&mut tree.children[0], layout, renderer, &mut any);
                let reported = tree.state.downcast_mut::<bool>();
                if any.0 != *reported {
                    *reported = any.0;
                    shell.publish(on_change(any.0));
                }
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        if let Watch::AlbumPointer {
            dragging: true,
            accepted,
            ..
        } = self.watch
        {
            return if accepted {
                mouse::Interaction::Copy
            } else {
                mouse::Interaction::NoDrop
            };
        }
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let draw = |renderer: &mut Renderer, viewport: &Rectangle| {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
        };
        if matches!(self.watch, Watch::ClipPickList) && !layout.bounds().is_within(viewport) {
            let bounds = layout.bounds();
            if let Some(visible) = bounds.intersection(viewport) {
                // Tiny-skia skips the glyph mask when the entire text viewport fits the
                // layer. The label occupies the full control even when only part is visible.
                renderer.with_layer(visible, |renderer| draw(renderer, &bounds));
            }
        } else {
            draw(renderer, viewport);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<Watched<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: Clone + 'a,
    Theme: 'a,
    Renderer: renderer::Renderer + 'a,
{
    fn from(watched: Watched<'a, Message, Theme, Renderer>) -> Self {
        Element::new(watched)
    }
}

#[cfg(test)]
mod tests {
    use iced::advanced::clipboard;
    use iced::keyboard::{self, Key, Location, Modifiers, key::Named};
    use iced::widget::{column, slider, text_input};
    use iced::{Point, Theme};

    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    enum Msg {
        Changed(f32),
        Released,
        Typed(String),
        Focus(bool),
        Pointer(AlbumPointer),
        Target(AlbumId),
        Pressed,
        Opened,
        Source,
        Submitted,
        Photo(AssetId),
        ContextCandidate(AssetId),
        Context(AssetId, Point),
        Dismissed,
    }

    type Root = Element<'static, Msg, Theme>;

    /// A widget laid out in a 200 by 40 box, taking events the way iced delivers them.
    struct Harness {
        root: Root,
        renderer: iced::Renderer,
        tree: Tree,
        node: layout::Node,
    }

    impl Harness {
        fn new(mut root: Root) -> Harness {
            let mut tree = Tree::new(&root);
            let limits = layout::Limits::new(Size::ZERO, Size::new(200.0, 40.0));
            let renderer = crate::testing::renderer();
            let node = root.as_widget_mut().layout(&mut tree, &renderer, &limits);
            Harness {
                root,
                renderer,
                tree,
                node,
            }
        }

        fn send(&mut self, event: Event, at: Point) -> Vec<Msg> {
            self.send_cursor(event, mouse::Cursor::Available(at))
        }

        fn send_cursor(&mut self, event: Event, cursor: mouse::Cursor) -> Vec<Msg> {
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            self.root.as_widget_mut().update(
                &mut self.tree,
                &event,
                Layout::new(&self.node),
                cursor,
                &self.renderer,
                &mut clipboard::Null,
                &mut shell,
                &Rectangle::with_size(Size::new(200.0, 40.0)),
            );
            messages
        }
    }

    #[test]
    fn a_scrolled_dropdown_keeps_its_label_and_arrow_inside_the_visible_rows() {
        use iced::advanced::Renderer as _;
        use iced::advanced::renderer::Headless;

        let choices = iced::widget::pick_list(["300 dpi", "72 dpi"], Some("300 dpi"), |_| {
            Msg::Changed(0.0)
        });
        let mut h = Harness::new(clip_pick_list(choices).into());
        let full = Rectangle::with_size(Size::new(200.0, 40.0));
        let mut draw = |viewport: Rectangle| {
            h.renderer.reset(full);
            h.renderer.with_layer(viewport, |renderer| {
                h.root.as_widget().draw(
                    &h.tree,
                    renderer,
                    &Theme::Dark,
                    &renderer::Style::default(),
                    Layout::new(&h.node),
                    mouse::Cursor::Unavailable,
                    &viewport,
                );
            });
            h.renderer
                .screenshot(Size::new(200, 40), 1.0, iced::Color::BLACK)
        };
        let all = draw(full);
        let split = 15 * 200 * 4;
        let top = draw(Rectangle {
            height: 15.0,
            ..full
        });
        let bottom = draw(Rectangle {
            y: 15.0,
            height: 25.0,
            ..full
        });
        // The rounded border blends slightly differently when clipped. Compare the lettering.
        let ink = |bytes: &[u8]| {
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[0] > 128)
                .collect::<Vec<_>>()
        };
        assert!(ink(&all[..split]).contains(&true) && ink(&all[split..]).contains(&true));
        assert!(ink(&all[..split]) == ink(&top[..split]));
        assert!(ink(&all[split..]) == ink(&bottom[split..]));
        for hidden in [&top[split..], &bottom[..split]] {
            assert!(
                hidden
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|pixel| *pixel == [0, 0, 0, 255])
            );
        }
    }

    fn key(named: Named) -> Event {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(named),
            modified_key: Key::Named(named),
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        })
    }

    fn press(at: Point, h: &mut Harness) -> Vec<Msg> {
        h.send(
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            at,
        )
    }

    fn field() -> Root {
        text_input("Search", "")
            .on_input(Msg::Typed)
            .width(200)
            .into()
    }

    /// A text field over an empty strip, watched.
    fn watched(field: Root) -> Root {
        watch_text_focus(
            column![field, iced::widget::Space::new().height(20)],
            Msg::Focus,
        )
        .into()
    }

    const FIELD: Point = Point::new(50.0, 5.0);
    const BELOW: Point = Point::new(50.0, 35.0);

    #[test]
    fn a_click_into_a_text_field_and_out_of_it_reports_the_focus() {
        let mut h = Harness::new(watched(field()));
        assert_eq!(press(BELOW, &mut h), [], "nothing focused, nothing to say");
        assert_eq!(press(FIELD, &mut h), [Msg::Focus(true)]);
        assert_eq!(press(FIELD, &mut h), [], "still focused");
        assert_eq!(press(BELOW, &mut h), [Msg::Focus(false)]);
    }

    #[test]
    fn escape_in_a_text_field_reports_the_focus_lost() {
        let mut h = Harness::new(watched(field()));
        press(FIELD, &mut h);
        assert_eq!(
            h.send(key(Named::Enter), FIELD),
            [],
            "Enter keeps the focus"
        );
        assert_eq!(h.send(key(Named::Escape), FIELD), [Msg::Focus(false)]);
    }

    #[test]
    fn a_focused_text_field_leaving_the_tree_reports_the_focus_lost() {
        let mut h = Harness::new(watched(field()));
        press(FIELD, &mut h);
        let mut without: Root = watched(iced::widget::Space::new().height(20).into());
        h.tree.diff(&without);
        let limits = layout::Limits::new(Size::ZERO, Size::new(200.0, 40.0));
        h.node = without
            .as_widget_mut()
            .layout(&mut h.tree, &h.renderer, &limits);
        h.root = without;
        let moved = Event::Mouse(mouse::Event::CursorMoved { position: BELOW });
        assert_eq!(h.send(moved, BELOW), [Msg::Focus(false)]);
    }

    fn released_slider() -> Harness {
        let track = slider(0.0..=1.0, 0.5_f32, Msg::Changed)
            .step(0.25_f32)
            .on_release(Msg::Released);
        Harness::new(release_after_keys(track, Msg::Released).into())
    }

    const OVER: Point = Point::new(100.0, 10.0);

    #[test]
    fn an_arrow_key_change_is_released_at_once() {
        let mut h = released_slider();
        assert_eq!(
            h.send(key(Named::ArrowUp), OVER),
            [Msg::Changed(0.75), Msg::Released]
        );
        assert_eq!(
            h.send(key(Named::ArrowDown), OVER),
            [Msg::Changed(0.5), Msg::Released]
        );
        assert_eq!(
            h.send(key(Named::ArrowUp), Point::new(500.0, 500.0)),
            [],
            "away from the slider the key is not the slider's"
        );
    }

    #[test]
    fn a_ctrl_wheel_change_is_released_at_once() {
        let mut h = released_slider();
        h.send(
            Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::CTRL)),
            OVER,
        );
        let wheel = Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 },
        });
        assert_eq!(h.send(wheel, OVER), [Msg::Changed(0.75), Msg::Released]);
    }

    #[test]
    fn a_pointer_drag_is_released_only_by_the_button() {
        let mut h = released_slider();
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        assert!(!h.send(press, OVER).contains(&Msg::Released));
        let moved = Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(150.0, 10.0),
        });
        let during = h.send(moved, Point::new(150.0, 10.0));
        assert!(!during.contains(&Msg::Released), "{during:?}");
        let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        assert_eq!(h.send(release, Point::new(150.0, 10.0)), [Msg::Released]);
    }
    fn drag_root(content: Root) -> Root {
        album_pointer(
            content,
            Msg::Pointer,
            |m| match m {
                Msg::Target(id) => Some(*id),
                _ => None,
            },
            false,
            false,
        )
        .into()
    }

    #[test]
    fn a_batched_drag_hits_the_source_before_the_destination() {
        let source = iced::widget::mouse_area(iced::widget::Space::new().width(100).height(40))
            .on_press(Msg::Pressed);
        let mut h = Harness::new(drag_root(
            iced::widget::row![target(7, 40.0), source].into(),
        ));
        let origin = Point::new(150.0, 20.0);
        let destination = Point::new(50.0, 20.0);
        let messages: Vec<_> = [
            mouse::Event::CursorMoved { position: origin },
            mouse::Event::ButtonPressed(mouse::Button::Left),
            mouse::Event::CursorMoved {
                position: destination,
            },
            mouse::Event::ButtonReleased(mouse::Button::Left),
        ]
        .into_iter()
        .flat_map(|event| h.send(Event::Mouse(event), destination))
        .collect();
        assert_eq!(
            messages,
            [
                Msg::Pointer(AlbumPointer::Press(Some(origin))),
                Msg::Pressed,
                Msg::Target(AlbumId(7)),
                Msg::Pointer(AlbumPointer::Move(Some(destination), Some(AlbumId(7)))),
                Msg::Target(AlbumId(7)),
                Msg::Pointer(AlbumPointer::Release(Some(destination), Some(AlbumId(7)))),
            ]
        );
    }

    #[test]
    fn moving_the_pointer_says_nothing_unless_the_left_button_is_held() {
        let mut h = Harness::new(drag_root(target(1, 40.0)));
        let moved = || Event::Mouse(mouse::Event::CursorMoved { position: FIELD });
        let during_a_drag = [
            Msg::Target(AlbumId(1)),
            Msg::Pointer(AlbumPointer::Move(Some(FIELD), Some(AlbumId(1)))),
        ];
        assert_eq!(h.send(moved(), FIELD), []);
        press(FIELD, &mut h);
        assert_eq!(h.send(moved(), FIELD), during_a_drag);
        release(FIELD, &mut h);
        assert_eq!(h.send(moved(), FIELD), []);
        press(FIELD, &mut h);
        h.send(Event::Window(iced::window::Event::Unfocused), FIELD);
        assert_eq!(h.send(moved(), FIELD), [], "the release went elsewhere");
    }

    #[test]
    fn batched_context_presses_use_the_source_position() {
        let (id, cell) = context_cell("source.jpg", 40.0);
        let mut h = Harness::new(drag_root(context_root(cell)));
        let source = Point::new(50.0, 20.0);
        let destination = Point::new(150.0, 20.0);
        h.send(
            Event::Mouse(mouse::Event::CursorMoved { position: source }),
            destination,
        );
        assert_eq!(
            h.send(
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
                destination
            ),
            [Msg::ContextCandidate(id), Msg::Context(id, source)]
        );
    }

    #[test]
    fn cursor_history_survives_a_view_rebuild_between_batches() {
        let source = || {
            drag_root(
                iced::widget::mouse_area(iced::widget::Space::new().width(100).height(40))
                    .on_press(Msg::Pressed)
                    .into(),
            )
        };
        let mut h = Harness::new(source());
        h.send(
            Event::Mouse(mouse::Event::CursorMoved { position: FIELD }),
            Point::new(150.0, 20.0),
        );
        h.root = source();
        h.tree.diff(&h.root);
        assert_eq!(
            press(Point::new(150.0, 20.0), &mut h),
            [Msg::Pointer(AlbumPointer::Press(Some(FIELD))), Msg::Pressed]
        );
    }

    #[test]
    fn a_touch_after_mouse_motion_uses_its_own_position() {
        let source = iced::widget::mouse_area(iced::widget::Space::new().width(100).height(40))
            .on_press(Msg::Pressed);
        let mut h = Harness::new(drag_root(
            iced::widget::row![iced::widget::Space::new().width(100).height(40), source,].into(),
        ));
        h.send(
            Event::Mouse(mouse::Event::CursorMoved { position: FIELD }),
            FIELD,
        );
        let touched = Point::new(150.0, 20.0);
        assert_eq!(
            h.send(
                Event::Touch(iced::touch::Event::FingerPressed {
                    id: iced::touch::Finger(1),
                    position: touched,
                }),
                touched
            ),
            [Msg::Pressed]
        );
        h.send(
            Event::Touch(iced::touch::Event::FingerLifted {
                id: iced::touch::Finger(1),
                position: touched,
            }),
            touched,
        );
        assert_eq!(
            press(touched, &mut h),
            [
                Msg::Pointer(AlbumPointer::Press(Some(touched))),
                Msg::Pressed
            ]
        );
    }

    #[test]
    fn chronological_positions_preserve_cursor_masking() {
        for supplied in [mouse::Cursor::Levitating(FIELD), mouse::Cursor::Unavailable] {
            let source = iced::widget::mouse_area(iced::widget::Space::new().width(100).height(40))
                .on_press(Msg::Pressed);
            let mut h = Harness::new(drag_root(
                iced::widget::row![source, target(1, 40.0)].into(),
            ));
            assert_eq!(
                h.send_cursor(
                    Event::Mouse(mouse::Event::CursorMoved { position: FIELD }),
                    supplied
                ),
                []
            );
            assert_eq!(
                h.send_cursor(
                    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                    supplied
                ),
                [Msg::Pointer(AlbumPointer::Press(None))]
            );
            assert_eq!(
                h.send_cursor(
                    Event::Mouse(mouse::Event::CursorMoved {
                        position: Point::new(150.0, 20.0)
                    }),
                    supplied
                ),
                [Msg::Pointer(AlbumPointer::Move(None, None))]
            );
            assert_eq!(
                h.send_cursor(
                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                    supplied
                ),
                [Msg::Pointer(AlbumPointer::Release(None, None))]
            );
        }
    }

    #[test]
    fn leaving_the_window_blocks_stale_batch_positions_until_reentry() {
        for loss in [
            Event::Mouse(mouse::Event::CursorLeft),
            Event::Window(iced::window::Event::Unfocused),
        ] {
            let mut h = Harness::new(drag_root(target(1, 40.0)));
            h.send(
                Event::Mouse(mouse::Event::CursorMoved { position: FIELD }),
                FIELD,
            );
            assert_eq!(h.send(loss, FIELD), [Msg::Pointer(AlbumPointer::Cancel)]);
            assert_eq!(
                release(FIELD, &mut h),
                [Msg::Pointer(AlbumPointer::Release(None, None))]
            );
            h.send(Event::Mouse(mouse::Event::CursorEntered), FIELD);
            assert!(release(FIELD, &mut h).contains(&Msg::Target(AlbumId(1))));
        }
    }

    fn target(id: u64, height: f32) -> Root {
        album_target(
            iced::widget::button(iced::widget::Space::new().height(height).width(100))
                .on_press(Msg::Source)
                .padding(0),
            Msg::Target(AlbumId(id)),
        )
        .into()
    }

    fn release(at: Point, h: &mut Harness) -> Vec<Msg> {
        h.send(
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            at,
        )
    }

    #[test]
    fn album_release_resolves_the_current_row_without_a_prior_move() {
        let mut h = Harness::new(drag_root(column![target(1, 20.0), target(2, 20.0)].into()));
        assert_eq!(
            release(Point::new(50.0, 30.0), &mut h),
            [
                Msg::Target(AlbumId(2)),
                Msg::Pointer(AlbumPointer::Release(
                    Some(Point::new(50.0, 30.0)),
                    Some(AlbumId(2))
                ))
            ]
        );
        assert_eq!(
            release(Point::new(250.0, 30.0), &mut h),
            [Msg::Pointer(AlbumPointer::Release(
                Some(Point::new(250.0, 30.0)),
                None
            ))]
        );
    }

    #[test]
    fn album_targets_use_the_scrollable_viewport_and_translated_cursor() {
        let content =
            iced::widget::scrollable(column![target(1, 30.0), target(2, 30.0), target(3, 30.0)])
                .height(30)
                .width(120);
        let mut h = Harness::new(drag_root(
            column![content, iced::widget::Space::new().height(10)].into(),
        ));
        assert!(
            !release(Point::new(50.0, 35.0), &mut h)
                .iter()
                .any(|m| matches!(m, Msg::Target(_))),
            "the footer cannot hit the clipped second row"
        );
        h.send(
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -35.0 },
            }),
            Point::new(50.0, 15.0),
        );
        assert!(release(Point::new(50.0, 5.0), &mut h).contains(&Msg::Target(AlbumId(2))));
        assert!(
            !release(Point::new(119.0, 15.0), &mut h)
                .iter()
                .any(|m| matches!(m, Msg::Target(_))),
            "the scrollbar does not accept drops"
        );
    }

    #[test]
    fn scrolled_album_rows_with_clipped_tooltip_labels_keep_the_whole_drop_target() {
        use iced::widget::{Column, Space, button, container, row, scrollable, text, tooltip};
        use iced::{Fill, Padding};

        let rows = (1..=35).map(|id| {
            let label = row![
                text("▣").size(12).width(12),
                container(text("W".repeat(48)).size(13).wrapping(text::Wrapping::None))
                    .width(Fill)
                    .clip(true),
            ]
            .spacing(6);
            let entry = tooltip(
                button(label).width(Fill).height(28).padding([4, 7]),
                container(text("W".repeat(48)))
                    .max_width(280)
                    .max_height(160)
                    .clip(true),
                tooltip::Position::Right,
            );
            let edit = tooltip(
                button(text("…")).width(28).height(28).padding([4, 6]),
                text("Edit album"),
                tooltip::Position::Right,
            );
            let target: Root =
                album_target(row![entry, edit].spacing(2), Msg::Target(AlbumId(id))).into();
            target
        });
        let navigation = scrollable(
            Column::with_children(rows)
                .spacing(2)
                .padding(Padding::default().right(12)),
        )
        .width(100)
        .height(40);
        let source =
            iced::widget::mouse_area(Space::new().width(100).height(40)).on_press(Msg::Pressed);
        let mut h = Harness::new(drag_root(row![navigation, source].into()));
        h.send(
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -2000.0 },
            }),
            Point::new(50.0, 20.0),
        );
        let origin = Point::new(150.0, 20.0);
        for destination in [Point::new(30.0, 20.0), Point::new(75.0, 20.0)] {
            h.send(
                Event::Mouse(mouse::Event::CursorMoved { position: origin }),
                origin,
            );
            assert_eq!(
                press(origin, &mut h),
                [
                    Msg::Pointer(AlbumPointer::Press(Some(origin))),
                    Msg::Pressed
                ]
            );
            let moved = h.send(
                Event::Mouse(mouse::Event::CursorMoved {
                    position: destination,
                }),
                destination,
            );
            assert!(moved.contains(&Msg::Pointer(AlbumPointer::Move(
                Some(destination),
                Some(AlbumId(35))
            ))));
            assert_eq!(
                release(destination, &mut h),
                [
                    Msg::Target(AlbumId(35)),
                    Msg::Pointer(AlbumPointer::Release(Some(destination), Some(AlbumId(35))))
                ]
            );
        }
    }

    #[test]
    fn the_pointer_position_precedes_cell_press_and_double_click() {
        let (id, cell) = context_cell("source.jpg", 40.);
        let root = context_root(cell);
        let mut h = Harness::new(drag_root(root));
        assert_eq!(
            press(FIELD, &mut h),
            [
                Msg::Pointer(AlbumPointer::Press(Some(FIELD))),
                Msg::Photo(id)
            ]
        );
        release(FIELD, &mut h);
        assert_eq!(
            press(FIELD, &mut h),
            [
                Msg::Pointer(AlbumPointer::Press(Some(FIELD))),
                Msg::Photo(id),
                Msg::Opened
            ]
        );
    }

    #[test]
    fn clicking_another_photo_interrupts_a_double_click() {
        let (_, a) = context_cell("a.jpg", 40.);
        let (_, b) = context_cell("b.jpg", 40.);
        let mut h = Harness::new(drag_root(context_root(iced::widget::row![a, b].into())));
        for at in [FIELD, Point::new(150., 5.), FIELD] {
            let messages = press(at, &mut h);
            assert!(messages.iter().any(|m| matches!(m, Msg::Photo(_))));
            assert!(!messages.contains(&Msg::Opened));
            release(at, &mut h);
        }
        assert!(press(FIELD, &mut h).contains(&Msg::Opened));
    }

    #[test]
    fn a_grid_origin_release_reaches_the_whole_album_row_without_opening_it() {
        let source = iced::widget::mouse_area(iced::widget::Space::new().width(100).height(40))
            .on_press(Msg::Pressed);
        let album_row = iced::widget::row![
            iced::widget::button(iced::widget::Space::new().width(65).height(40))
                .on_press(Msg::Source)
                .padding(0),
            iced::widget::button(iced::widget::Space::new().width(35).height(40))
                .on_press(Msg::Opened)
                .padding(0)
        ];
        let target = album_target(album_row, Msg::Target(AlbumId(7)));
        let mut h = Harness::new(drag_root(iced::widget::row![target, source].into()));
        press(Point::new(150.0, 20.0), &mut h);
        let messages = release(Point::new(90.0, 20.0), &mut h);
        assert_eq!(
            messages,
            [
                Msg::Target(AlbumId(7)),
                Msg::Pointer(AlbumPointer::Release(
                    Some(Point::new(90.0, 20.0)),
                    Some(AlbumId(7))
                ))
            ]
        );
    }

    #[test]
    fn pointer_wrapping_preserves_child_event_capture_and_redraw_requests() {
        let mut h = Harness::new(drag_root(target(1, 40.0)));
        h.send(
            Event::Window(iced::window::Event::RedrawRequested(
                iced::time::Instant::now(),
            )),
            Point::new(250.0, 20.0),
        );
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        h.root.as_widget_mut().update(
            &mut h.tree,
            &Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Layout::new(&h.node),
            mouse::Cursor::Available(FIELD),
            &h.renderer,
            &mut clipboard::Null,
            &mut shell,
            &Rectangle::with_size(Size::new(200.0, 40.0)),
        );
        assert_eq!(shell.event_status(), iced::event::Status::Captured);
        assert_eq!(
            shell.redraw_request(),
            iced::window::RedrawRequest::NextFrame
        );
    }
    #[test]
    fn cursor_loss_cannot_leave_a_release_target_behind() {
        let mut h = Harness::new(drag_root(target(1, 40.0)));
        h.send(
            Event::Mouse(mouse::Event::CursorMoved { position: FIELD }),
            FIELD,
        );
        assert_eq!(
            h.send_cursor(
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                mouse::Cursor::Unavailable
            ),
            [Msg::Pointer(AlbumPointer::Release(None, None))]
        );
        assert_eq!(
            h.send_cursor(
                Event::Mouse(mouse::Event::CursorLeft),
                mouse::Cursor::Unavailable
            ),
            [Msg::Pointer(AlbumPointer::Cancel)]
        );
    }
    #[test]
    fn a_focused_search_input_submits_enter_once_and_captures_it() {
        let field: Root = text_input("Search albums", "")
            .id("album-picker-test")
            .on_input(Msg::Typed)
            .on_submit(Msg::Submitted)
            .width(200)
            .into();
        let mut h = Harness::new(watched(field));
        press(FIELD, &mut h);
        let typed = Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Character("p".into()),
            modified_key: Key::Character("p".into()),
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: Location::Standard,
            modifiers: Modifiers::empty(),
            text: Some("p".into()),
            repeat: false,
        });
        assert_eq!(h.send(typed, FIELD), [Msg::Typed("p".into())]);
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        h.root.as_widget_mut().update(
            &mut h.tree,
            &key(Named::Enter),
            Layout::new(&h.node),
            mouse::Cursor::Available(FIELD),
            &h.renderer,
            &mut clipboard::Null,
            &mut shell,
            &Rectangle::with_size(Size::new(200.0, 40.0)),
        );
        assert_eq!(shell.event_status(), iced::event::Status::Captured);
        assert_eq!(messages, [Msg::Submitted]);
    }
    fn context_root(content: Root) -> Root {
        photo_press(
            content,
            |message| match message {
                Msg::ContextCandidate(id) | Msg::Photo(id) => Some(*id),
                _ => None,
            },
            Msg::Context,
            |_| Msg::Opened,
        )
        .into()
    }

    fn context_cell(name: &str, height: f32) -> (AssetId, Root) {
        let id = crema_core::group_into_assets([std::path::PathBuf::from(name)])[0].id();
        (
            id,
            iced::widget::mouse_area(iced::widget::Space::new().width(100).height(height))
                .on_press(Msg::Photo(id))
                .on_right_press(Msg::ContextCandidate(id))
                .into(),
        )
    }

    #[test]
    fn a_scrolled_right_press_resolves_one_context_at_the_window_point() {
        let (_, first) = context_cell("first.jpg", 30.0);
        let (second_id, second) = context_cell("second.jpg", 30.0);
        let (_, third) = context_cell("third.jpg", 30.0);
        let content = iced::widget::scrollable(column![first, second, third])
            .height(30)
            .width(120);
        let mut h = Harness::new(drag_root(context_root(
            column![content, iced::widget::Space::new().height(10)].into(),
        )));
        h.send(
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -35.0 },
            }),
            Point::new(50.0, 15.0),
        );
        let at = Point::new(50.0, 5.0);
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        h.root.as_widget_mut().update(
            &mut h.tree,
            &Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
            Layout::new(&h.node),
            mouse::Cursor::Available(at),
            &h.renderer,
            &mut clipboard::Null,
            &mut shell,
            &Rectangle::with_size(Size::new(200.0, 40.0)),
        );
        assert_eq!(shell.event_status(), iced::event::Status::Captured);
        assert_eq!(
            messages,
            [
                Msg::ContextCandidate(second_id),
                Msg::Context(second_id, at)
            ]
        );
        assert_eq!(
            h.send(
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
                Point::new(50.0, 35.0)
            ),
            []
        );
        assert_eq!(
            h.send_cursor(
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
                mouse::Cursor::Unavailable
            ),
            []
        );
    }

    fn context_layer(enabled: bool) -> Root {
        let backdrop = iced::widget::opaque(
            iced::widget::mouse_area(
                iced::widget::Space::new()
                    .width(iced::Fill)
                    .height(iced::Fill),
            )
            .on_press(Msg::Dismissed)
            .on_right_press(Msg::Dismissed)
            .on_scroll(|_| Msg::Dismissed),
        );
        let item = iced::widget::button(iced::widget::Space::new().width(70).height(12))
            .padding(0)
            .on_press_maybe(enabled.then_some(Msg::Submitted));
        let menu = iced::widget::opaque(
            iced::widget::mouse_area(
                iced::widget::container(item)
                    .width(80)
                    .height(20)
                    .padding(4),
            )
            .on_right_press(Msg::Dismissed)
            .on_scroll(|_| Msg::Dismissed),
        );
        iced::widget::stack![
            backdrop,
            iced::widget::pin(menu).position(Point::new(40.0, 10.0))
        ]
        .into()
    }

    #[test]
    fn context_dismissal_consumes_pointer_events_and_the_menu_activates_only_once() {
        let underlying = iced::widget::mouse_area(
            iced::widget::Space::new()
                .width(iced::Fill)
                .height(iced::Fill),
        )
        .on_press(Msg::Pressed)
        .on_right_press(Msg::Opened)
        .on_scroll(|_| Msg::Changed(1.0));
        let mut h = Harness::new(iced::widget::stack![underlying, context_layer(true)].into());
        assert_eq!(press(FIELD, &mut h), [Msg::Dismissed]);
        assert_eq!(release(FIELD, &mut h), []);
        assert_eq!(
            h.send(
                Event::Mouse(mouse::Event::WheelScrolled {
                    delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 }
                }),
                FIELD
            ),
            [Msg::Dismissed]
        );
        assert_eq!(
            h.send(
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
                FIELD
            ),
            [Msg::Dismissed]
        );
        let item = Point::new(55.0, 20.0);
        assert_eq!(press(item, &mut h), []);
        assert_eq!(release(item, &mut h), [Msg::Submitted]);
        assert_eq!(press(Point::new(41.0, 11.0), &mut h), []);
        assert_eq!(release(Point::new(41.0, 11.0), &mut h), []);
        assert_eq!(
            h.send(
                Event::Mouse(mouse::Event::WheelScrolled {
                    delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 }
                }),
                item
            ),
            [Msg::Dismissed]
        );
        let mut disabled = Harness::new(context_layer(false));
        assert_eq!(press(item, &mut disabled), []);
        assert_eq!(release(item, &mut disabled), []);
    }

    #[test]
    fn the_real_unfocus_operation_releases_enter_after_right_clicking_a_photo() {
        let (_, cell) = context_cell("photo.jpg", 20.0);
        let field: Root = text_input("File Name", "")
            .on_input(Msg::Typed)
            .on_submit(Msg::Submitted)
            .size(12)
            .padding(2)
            .width(200)
            .into();
        let mut h = Harness::new(context_root(watched(column![field, cell].into())));
        assert_eq!(press(FIELD, &mut h), [Msg::Focus(true)]);
        assert!(
            h.send(
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
                BELOW
            )
            .iter()
            .any(|m| matches!(m, Msg::Context(..)))
        );
        assert_eq!(
            h.send(key(Named::Enter), BELOW),
            [Msg::Submitted],
            "right press alone does not blur iced's input"
        );
        h.root.as_widget_mut().operate(
            &mut h.tree,
            Layout::new(&h.node),
            &h.renderer,
            &mut operation::focusable::unfocus::<()>(),
        );
        let mut messages = Vec::new();
        let mut shell = Shell::new(&mut messages);
        h.root.as_widget_mut().update(
            &mut h.tree,
            &key(Named::Enter),
            Layout::new(&h.node),
            mouse::Cursor::Available(BELOW),
            &h.renderer,
            &mut clipboard::Null,
            &mut shell,
            &Rectangle::with_size(Size::new(200.0, 40.0)),
        );
        assert_eq!(shell.event_status(), iced::event::Status::Ignored);
        assert_eq!(
            messages,
            [Msg::Focus(false)],
            "Enter is available to the context's dialog key binding"
        );
    }
    #[test]
    fn a_scrolled_body_keeps_its_viewport_when_a_stack_overlay_opens_and_closes() {
        struct Translation(Option<Vector>);
        impl Operation for Translation {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }
            fn scrollable(
                &mut self,
                _id: Option<&Id>,
                _bounds: Rectangle,
                _content: Rectangle,
                translation: Vector,
                _state: &mut dyn operation::Scrollable,
            ) {
                self.0 = Some(translation);
            }
        }
        fn page(overlay: bool) -> Root {
            let body: Root = iced::widget::row![
                iced::widget::Space::new().width(20),
                iced::widget::scrollable(column![
                    target(1, 30.0),
                    target(2, 30.0),
                    target(3, 30.0)
                ])
                .height(30)
                .width(120)
            ]
            .into();
            let page: Root = if overlay {
                iced::widget::stack![
                    body,
                    iced::widget::opaque(
                        iced::widget::Space::new()
                            .width(iced::Fill)
                            .height(iced::Fill)
                    )
                ]
                .into()
            } else {
                iced::widget::stack![body].into()
            };
            drag_root(watch_text_focus(page, Msg::Focus).into())
        }
        fn translation(h: &mut Harness) -> Vector {
            let mut read = Translation(None);
            h.root.as_widget_mut().operate(
                &mut h.tree,
                Layout::new(&h.node),
                &h.renderer,
                &mut read,
            );
            read.0.unwrap()
        }
        let mut h = Harness::new(page(false));
        h.send(
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -35.0 },
            }),
            Point::new(50.0, 15.0),
        );
        let scrolled = translation(&mut h);
        assert!(scrolled.y > 0.0);
        for open in [true, false] {
            let mut next = page(open);
            h.tree.diff(&next);
            h.node = next.as_widget_mut().layout(
                &mut h.tree,
                &h.renderer,
                &layout::Limits::new(Size::ZERO, Size::new(200.0, 40.0)),
            );
            h.root = next;
            assert_eq!(translation(&mut h), scrolled, "overlay open={open}");
        }
        assert!(release(Point::new(50.0, 5.0), &mut h).contains(&Msg::Target(AlbumId(2))));
    }
}
