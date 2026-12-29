//! Compare: a control bar, two sides each with a caption and a stage, and the filmstrip.

use crema_core::Flag;
use iced::widget::text::Wrapping;
use iced::widget::{Space, button, canvas, column, container, row, stack, text, toggler, tooltip};
use iced::{Alignment, Element, Fill, Rectangle};

use crate::app::{App, CAPTION_H, COMPARE_BAR_H, Message, PANE_GAP};
use crate::canvas::{Stage, Tool};
use crate::compare::{Compare, Pane};
use crate::keymap::Action;
use crate::style;
use crate::viewer::{Source, Viewer, Zoom};

impl App {
    pub(super) fn compare_page<'a>(&'a self, compare: &'a Compare) -> Element<'a, Message> {
        let action = |label: &'static str, action: Action| {
            button(text(label).size(12))
                .on_press(Message::Action(action))
                .padding([3, 10])
                .style(style::secondary)
        };
        let (select, swap, sync) = if self.main_width() < 560.0 {
            ("Select Left", "⇄ Swap", "Sync Pan")
        } else {
            (
                "Select Left Item",
                "⇄ Swap Left and Right",
                "Synchronize Pan",
            )
        };
        let bar = container(
            row![
                action(select, Action::SelectLeft),
                action(swap, Action::SwapCompare),
                Space::new().width(Fill),
                toggler(compare.sync)
                    .label(sync)
                    .on_toggle(|_| Message::Action(Action::SyncPan))
                    .size(16)
                    .text_size(12),
                action("Done", Action::ToggleCompare),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .height(COMPARE_BAR_H)
        .width(Fill)
        .padding([0, 10])
        .align_y(Alignment::Center)
        .style(style::fill(style::CHROME));
        let sides = row![
            self.side(compare, Pane::Left),
            Space::new().width(PANE_GAP),
            self.side(compare, Pane::Right),
        ]
        .height(Fill);
        column![bar, sides, self.filmstrip(&compare.right)].into()
    }

    fn side<'a>(&'a self, compare: &'a Compare, pane: Pane) -> Element<'a, Message> {
        let viewer = compare.pane(pane);
        let k = self.scale_factor;
        let logical = |r: Rectangle| Rectangle {
            x: r.x / k,
            y: r.y / k,
            width: r.width / k,
            height: r.height / k,
        };
        let frame = viewer.frame.as_ref();
        let image = frame.zip(viewer.frame_rect(self.pane_viewport()).map(logical));
        let stage = canvas(Stage {
            image: image.map(|(f, rect)| (&f.image, rect)),
            tool: Tool::Pan {
                zoomed: viewer.zoom != Zoom::Fit,
            },
            pane: Some(pane),
        })
        .width(Fill)
        .height(Fill);
        let note: Element<'_, Message> = match &viewer.source {
            Source::Failed(reason) => self.note(reason.clone()),
            Source::Loading => self.note("Decoding…".into()),
            Source::Ready(_) => Space::new().into(),
        };
        column![
            self.caption(viewer, pane == Pane::Left, compare.focus == pane),
            container(stack![stage, note])
                .width(Fill)
                .height(Fill)
                .clip(true)
                .style(style::fill(style::GRID_BG)),
        ]
        .width(Fill)
        .into()
    }

    /// The side's file name, its pinned mark, rating, and flag. The focused side's caption
    /// is lit: ratings and flags go to it.
    fn caption(&self, viewer: &Viewer, pinned: bool, focused: bool) -> Element<'_, Message> {
        let name = self
            .library
            .asset(viewer.asset)
            .map(|a| a.primary().name().to_string_lossy().into_owned())
            .unwrap_or_default();
        let meta = self.library.meta(viewer.asset);
        let stars = meta.map_or(0, |m| m.rating.stars());
        let mut parts: Vec<Element<'_, Message>> = Vec::new();
        let flag = meta.map_or(Flag::None, |m| m.flag);
        // The rating, padding and gaps use about 80 pixels even without badges.
        let mut room = self.pane_viewport_logical().0 - 80.0;
        if pinned {
            parts.push(super::pin_badge());
            room -= 70.0;
        }
        if flag != Flag::None {
            room -= 18.0;
        }
        let short = super::fit(&name, (room / 7.0).max(4.0) as usize);
        let label = container(text(short).size(12).wrapping(Wrapping::None))
            .width(Fill)
            .clip(true);
        parts.push(super::hinted(label, name, tooltip::Position::Bottom));
        parts.push(
            text(format!(
                "{}{}",
                "★".repeat(stars.into()),
                "☆".repeat(5 - usize::from(stars))
            ))
            .size(12)
            .color(if stars > 0 { style::PICK } else { style::MUTED })
            .into(),
        );
        match flag {
            Flag::Picked => parts.push(text("⚑").size(12).color(style::PICK).into()),
            Flag::Rejected => parts.push(text("✕").size(12).color(style::REJECT).into()),
            Flag::None => {}
        }
        container(
            iced::widget::Row::with_children(parts)
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .height(CAPTION_H)
        .width(Fill)
        .padding([0, 8])
        .align_y(Alignment::Center)
        .clip(true)
        .style(style::fill(if focused {
            style::FOCUSED
        } else {
            style::PANEL
        }))
        .into()
    }

    fn note(&self, note: String) -> Element<'_, Message> {
        container(
            container(text(note).size(11).color(style::BADGE_TEXT))
                .padding([2, 8])
                .style(style::badge(style::BADGE)),
        )
        .padding(10)
        .into()
    }
}
