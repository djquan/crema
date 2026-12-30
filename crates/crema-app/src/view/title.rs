//! Single-line titles fitted to the space left by toolbar buttons and photo badges.

use std::borrow::Cow;

use iced::advanced::widget::{Operation, Tree, text, tree};
use iced::advanced::{Layout, Widget, layout, mouse, renderer};
use iced::{Element, Length, Pixels, Rectangle, Renderer, Size, Theme};

use crate::app::Message;
use crate::style;

#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Place {
    #[default]
    Toolbar,
    Sequence {
        differing_digit: usize,
    },
    Caption,
    Tile,
}

pub(super) fn numbered(name: &str) -> Option<(&str, &str, &str)> {
    let (stem, ext) = name.rsplit_once('.')?;
    let prefix = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = &stem[prefix.len()..];
    (!number.is_empty()).then_some((prefix, number, ext))
}

/// A shared camera prefix and extension can leave two identical abbreviated names.
pub(super) fn pair(left: &str, right: &str) -> Place {
    if let (Some((a, x, ext)), Some((b, y, other))) = (numbered(left), numbered(right))
        && a == b
        && ext == other
        && x.len() == y.len()
        && let Some(differing_digit) = x.bytes().zip(y.bytes()).position(|(l, r)| l != r)
    {
        Place::Sequence { differing_digit }
    } else {
        Place::Toolbar
    }
}

fn frame_excerpt(number: &str, digit: usize, keep: usize) -> String {
    if keep == 0 {
        return String::new();
    }
    let start = digit.saturating_sub(keep / 2).min(number.len() - keep);
    let end = start + keep;
    let prefix = if start == 0 { "" } else { "…" };
    let suffix = if end == number.len() { "" } else { "…" };
    format!("{prefix}{}{suffix}", &number[start..end])
}

pub(super) fn label(mut words: Cow<'_, str>, place: Place) -> Element<'_, Message> {
    if words.contains(['\r', '\n']) {
        words = Cow::Owned(words.replace(['\r', '\n'], " "));
    }
    Element::new(Title { words, place })
}

struct Title<'a> {
    words: Cow<'a, str>,
    place: Place,
}

#[derive(Default)]
struct State {
    words: String,
    place: Place,
    width: f32,
    paragraph: text::State<<Renderer as iced::advanced::text::Renderer>::Paragraph>,
}

impl Title<'_> {
    fn fit(&self, state: &mut State, renderer: &Renderer, width: f32) {
        if state.width == width && state.place == self.place && state.words == self.words {
            return;
        }
        state.width = width;
        state.place = self.place;
        self.words.as_ref().clone_into(&mut state.words);
        let size = match self.place {
            Place::Toolbar | Place::Sequence { .. } => 13.,
            Place::Caption => 12.,
            Place::Tile => 11.,
        };
        let format = text::Format {
            size: Some(Pixels(size)),
            wrapping: text::Wrapping::None,
            ..text::Format::default()
        };
        let mut fits = |candidate: &str| {
            text::layout(
                &mut state.paragraph,
                renderer,
                &layout::Limits::NONE,
                candidate,
                format,
            );
            state.paragraph.min_width() <= width
        };
        if fits(&self.words) {
            return;
        }
        let frame = if let Place::Sequence { differing_digit } = self.place
            && let Some((_, number, _)) = numbered(&self.words)
        {
            if fits(number) {
                return;
            }
            let digits = number.trim_start_matches('0');
            if digits != number && fits(if digits.is_empty() { "0" } else { digits }) {
                return;
            }
            Some((number, differing_digit))
        } else {
            None
        };
        let shorten = |keep| match frame {
            Some((number, digit)) => frame_excerpt(number, digit, keep),
            None => super::fit(&self.words, keep),
        };
        let mut low = 0;
        let mut high = frame
            .map_or_else(|| self.words.chars().count(), |(n, _)| n.len())
            .saturating_sub(1);
        while low < high {
            let mid = (low + high).div_ceil(2);
            if fits(&shorten(mid)) {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        fits(&shorten(low));
    }
}

impl Widget<Message, Theme, Renderer> for Title<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        let width = if self.place == Place::Tile {
            Length::Shrink
        } else {
            Length::Fill
        };
        Size::new(width, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        self.fit(state, renderer, limits.max().width);
        layout::Node::new(limits.resolve(
            self.size().width,
            Length::Shrink,
            state.paragraph.min_bounds(),
        ))
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_ref::<State>();
        operation.text(None, layout.bounds(), state.paragraph.content());
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        text::draw(
            renderer,
            style,
            layout.bounds(),
            state.paragraph.raw(),
            text::Style {
                color: (self.place == Place::Tile).then_some(style::LABEL),
            },
            viewport,
        );
    }
}
