//! The Bursts page: each burst a card of larger tiles, the suggested frame named.

use crema_core::cull::Verdict;
use iced::widget::{Column, Row, Space, button, center, column, container, row, scrollable, text};
use iced::{Alignment, Element, Fill};

use crate::app::{App, Message, Pass, Tone, caption, not_measured, thousands, verdict_words};
use crate::grid::{GAP, PADDING};
use crate::shelf::{BLOCK_GAP, CAPTION_H, HEADER_H, Shelf};
use crate::style;
use crate::widget::scrolled_to;

use super::{GRID, photos};

impl App {
    pub(super) fn bursts_view(&self) -> Element<'_, Message> {
        if self.culling.groups.is_empty() {
            return self.no_bursts();
        }
        let shelf = self.shelf();
        let seen = self.burst_range();
        let built = seen.start.saturating_sub(1)..(seen.end + 1).min(shelf.groups());
        let first = built.start;
        let above = if first < shelf.groups() {
            shelf.top(first)
        } else {
            0.0
        };
        let below = (shelf.height() - shelf.top(built.end.min(shelf.groups()))).max(0.0);
        let mut children: Vec<Element<'_, Message>> = vec![Space::new().height(above).into()];
        for group in built.clone() {
            children.push(self.burst_card(group, &shelf));
        }
        children.push(Space::new().height(below).into());
        let page = scrollable(Column::with_children(children).width(Fill))
            .id(GRID)
            .on_scroll(|viewport| Message::Scrolled {
                offset_y: viewport.absolute_offset().y,
                viewport: viewport.bounds().size(),
            })
            .width(Fill)
            .height(Fill);
        container(scrolled_to(page, GRID, self.scroll_y, shelf.layout))
            .style(style::fill(style::GRID_BG))
            .into()
    }

    fn burst_card<'a>(&'a self, index: usize, shelf: &Shelf) -> Element<'a, Message> {
        let group = &self.culling.groups[index];
        let layout = &shelf.layout;
        let mut header = row![
            text(format!(
                "Burst {} · {}",
                index + 1,
                photos(group.frames.len())
            ))
            .size(13),
            text(verdict_words(&group.ranking))
                .size(12)
                .color(style::MUTED),
            Space::new().width(Fill),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        if let Verdict::Suggest(best) = group.ranking.verdict {
            header = header.push(
                button(text("Pick Suggested, Reject Unmarked").size(12))
                    .on_press(Message::PickSuggested(group.frames[best]))
                    .padding([4, 10])
                    .style(style::secondary),
            );
        }
        let mut body = Column::new().spacing(GAP);
        let mut cells: Vec<Element<'a, Message>> = group
            .frames
            .iter()
            .enumerate()
            .map(|(at, &id)| {
                let words = caption(group.ranking.marks[at], group.ranking.basis);
                column![self.cell(id, layout), caption_line(words)]
                    .width(layout.cell_w)
                    .into()
            })
            .collect();
        while !cells.is_empty() {
            let rest = cells.split_off(layout.columns.min(cells.len()));
            body = body.push(
                Row::with_children(std::mem::replace(&mut cells, rest))
                    .spacing(GAP)
                    .height(layout.row_h - GAP),
            );
        }
        let height = HEADER_H + shelf.rows(index) as f32 * layout.row_h - GAP + BLOCK_GAP;
        container(column![container(header).height(HEADER_H), body].padding([0.0, PADDING]))
            .height(height)
            .into()
    }

    /// What the page says when it has no burst to show.
    fn no_bursts(&self) -> Element<'_, Message> {
        let failed = match &self.culling.pass {
            Pass::Measuring(at) | Pass::Done(at) | Pass::Failed(at, _) if at.failed > 0 => {
                format!(
                    " {}: no preview to read, or damaged.",
                    not_measured(at.failed)
                )
            }
            _ => String::new(),
        };
        let (title, hint) = match &self.culling.pass {
            Pass::Failed(at, reason) => (
                "Bursts could not be measured",
                format!(
                    "Measuring stopped at {} of {}: {reason}.",
                    thousands(at.done),
                    photos(at.total)
                ),
            ),
            Pass::Measuring(at) => (
                "Looking for bursts",
                format!(
                    "Measured {} of {} so far. Bursts show up here as they are found.",
                    thousands(at.done),
                    photos(at.total)
                ),
            ),
            Pass::Done(_) | Pass::Idle if !self.scan_done() => (
                "Looking for bursts",
                "Photos are still coming in. Bursts show up here as they are found.".to_owned(),
            ),
            Pass::Done(_) | Pass::Idle => (
                "No bursts found",
                "Photos shot close together and alike make a burst. None here were.".to_owned(),
            ),
        };
        let hint = hint + &failed;
        center(
            column![
                text(title).size(15),
                text(hint).size(12).color(style::MUTED),
            ]
            .spacing(6)
            .align_x(Alignment::Center),
        )
        .style(style::fill(style::GRID_BG))
        .into()
    }
}

fn caption_line(words: Option<(&'static str, Tone)>) -> Element<'static, Message> {
    let line = match words {
        Some((words, tone)) => text(words).size(11).color(match tone {
            Tone::Good => style::GREEN,
            Tone::Bad => style::REJECT,
            Tone::Plain => style::MUTED,
        }),
        None => text(""),
    };
    container(line).center_x(Fill).height(CAPTION_H).into()
}
