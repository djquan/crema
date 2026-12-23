//! The card for changes an earlier session could not save.

use iced::widget::{Column, Row, Space, button, column, container, row, scrollable, text};
use iced::{Alignment, Element, Fill};

use super::plain_button;
use crate::app::recovering::{Choice, Row as Line};
use crate::app::{App, Message, thousands};
use crate::keymap::Action;
use crate::style;

/// The most lines drawn. The rest follow as these are settled.
const LISTED: usize = 200;

impl App {
    pub(super) fn recovered_card(&self) -> Element<'_, Message> {
        let lines = self.recovering().rows();
        let usable = lines.iter().filter(|line| line.usable).count();
        let explain = if usable > 0 {
            "Crema did not get to save these, and the photos were changed since. Use puts the \
             recovered change in place of what the photo has now. Discard keeps the photo as it is."
        } else {
            "Crema did not get to save these. It does so on its own when the photos are there."
        };
        let more = lines.len().saturating_sub(LISTED);
        let mut listed: Vec<Element<'_, Message>> =
            lines.into_iter().take(LISTED).map(line).collect();
        if more > 0 {
            let words = format!("and {} more", thousands(more));
            listed.push(text(words).size(11).color(style::MUTED).into());
        }
        let mut buttons: Vec<Element<'_, Message>> = vec![Space::new().width(Fill).into()];
        if usable > 1 {
            buttons.push(plain_button("Use All", Message::Recovered(Choice::UseAll)));
        }
        buttons.push(plain_button("Later", Message::Action(Action::Cancel)));
        container(
            column![
                text("Recovered changes").size(15),
                text(explain).size(12).color(style::MUTED),
                scrollable(Column::with_children(listed).spacing(10)).height(iced::Shrink),
                Row::with_children(buttons).spacing(8),
            ]
            .spacing(12),
        )
        .padding(20)
        .width(560)
        .max_height(520)
        .style(style::dialog)
        .into()
    }
}

fn line<'a>(line: Line) -> Element<'a, Message> {
    let name = line.photo.file_name().unwrap_or(line.photo.as_os_str());
    let folder = line.photo.parent().unwrap_or(&line.photo);
    let mut buttons = Row::new().spacing(6);
    if line.usable {
        buttons = buttons.push(plain_button(
            "Use",
            Message::Recovered(Choice::Use(line.id)),
        ));
    }
    let discard = button(text("Discard").size(13))
        .on_press(Message::Recovered(Choice::Discard(line.id)))
        .padding([5, 14])
        .style(style::danger);
    row![
        column![
            text(format!("{}: {}", name.to_string_lossy(), line.what)).size(12),
            text(line.why).size(11).color(style::MUTED),
            text(folder.display().to_string())
                .size(11)
                .color(style::MUTED),
        ]
        .width(Fill),
        buttons.push(discard),
    ]
    .spacing(10)
    .padding(iced::Padding::ZERO.right(12))
    .align_y(Alignment::Center)
    .into()
}
