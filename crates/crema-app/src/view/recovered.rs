//! The card for changes an earlier session could not save.

use iced::widget::text::Wrapping;
use iced::widget::{Column, Row, Space, button, column, row, text};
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
        let mut details = Column::new().spacing(12);
        if !lines.is_empty() {
            details = details.push(quiet(if usable > 0 {
                "Crema did not get to save these, and the photos were changed since. Use puts \
                 the recovered change in place of what the photo has now. Discard keeps the \
                 photo as it is."
            } else {
                "Crema did not get to save these. It does so on its own once it can."
            }));
        }
        if let Some(path) = self.recovering().unread() {
            details = details.push(quiet(format!(
                "Part of what was not saved last time cannot be read. It is kept in {}",
                path.display()
            )));
        }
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
        if !listed.is_empty() {
            details = details.push(Column::with_children(listed).spacing(10));
        }
        self.save_notice(
            560.0,
            "Recovered changes".to_owned(),
            details,
            Row::with_children(buttons),
        )
    }
}

fn quiet<'a>(words: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    text(words)
        .size(12)
        .wrapping(Wrapping::WordOrGlyph)
        .color(style::MUTED)
        .into()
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
            text(format!("{}: {}", name.to_string_lossy(), line.what))
                .size(12)
                .wrapping(Wrapping::WordOrGlyph),
            text(line.why)
                .size(11)
                .wrapping(Wrapping::WordOrGlyph)
                .color(style::MUTED),
            text(folder.display().to_string())
                .size(11)
                .wrapping(Wrapping::WordOrGlyph)
                .color(style::MUTED),
        ]
        .width(Fill),
        buttons.push(discard),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}
