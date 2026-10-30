//! A wrapper that tells `App` what iced's own widgets keep to themselves.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::operation::Focusable;
use iced::advanced::widget::{Id, Operation, Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse, overlay, renderer};
use iced::{Element, Event, Length, Rectangle, Size, Vector};

/// What a `Watched` widget reports.
enum Watch<Message> {
    /// iced's slider reports a change from the arrow keys or the wheel with `on_change`
    /// alone, never `on_release`, so such a change is followed by this message at once.
    ReleaseAfterKeys(Message),
    /// Whether a text field inside has the keyboard focus, each time that changes. iced
    /// passes on the keys a focused field does not use, such as Enter without `on_submit`
    /// or the up and down arrows, as if nothing had them.
    TextFocus(fn(bool) -> Message),
}

pub struct Watched<'a, Message, Theme, Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    watch: Watch<Message>,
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
    /// The text focus last reported.
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<bool>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(false)
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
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
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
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
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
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
    }

    type Root = Element<'static, Msg, Theme, ()>;

    /// A widget laid out in a 200 by 40 box, taking events the way iced delivers them.
    struct Harness {
        root: Root,
        tree: Tree,
        node: layout::Node,
    }

    impl Harness {
        fn new(mut root: Root) -> Harness {
            let mut tree = Tree::new(&root);
            let limits = layout::Limits::new(Size::ZERO, Size::new(200.0, 40.0));
            let node = root.as_widget_mut().layout(&mut tree, &(), &limits);
            Harness { root, tree, node }
        }

        fn send(&mut self, event: Event, at: Point) -> Vec<Msg> {
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            self.root.as_widget_mut().update(
                &mut self.tree,
                &event,
                Layout::new(&self.node),
                mouse::Cursor::Available(at),
                &(),
                &mut clipboard::Null,
                &mut shell,
                &Rectangle::with_size(Size::new(200.0, 40.0)),
            );
            messages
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
        h.node = without.as_widget_mut().layout(&mut h.tree, &(), &limits);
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
}
