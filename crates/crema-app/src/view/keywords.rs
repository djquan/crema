//! The viewer's Keywords panel, the Add / Remove Keywords sheet, and the grid's keyword
//! filter.

use crema_core::KeywordPath;
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Row, Space, button, column, container, pick_list, row, scrollable, text, text_input,
};
use iced::{Alignment, Element, Fill};

use crate::app::{App, KEYWORD_FIELD, KeywordEdit, KeywordSheet, Message};
use crate::keymap::Action;
use crate::style;

fn edit(edit: KeywordEdit) -> Message {
    Message::Keyword(edit)
}

impl App {
    pub(super) fn keywords_panel(&self) -> Element<'_, Message> {
        let keywords = self
            .keyword_focus()
            .and_then(|id| self.library.meta(id))
            .map(|meta| &meta.keywords);
        let chips: Element<'_, Message> = match keywords {
            Some(keywords) if !keywords.is_empty() => Row::with_children(
                keywords
                    .iter()
                    .map(|path| chip(path, edit(KeywordEdit::Remove(path.clone())))),
            )
            .spacing(4)
            .wrap()
            .vertical_spacing(4)
            .into(),
            _ => muted("No keywords"),
        };
        let targets = self.keyword_targets().len();
        let scope = if targets > 1 {
            format!("Adding and removing for {targets} selected")
        } else {
            String::new()
        };
        let footer = row![
            small("Copy", Some(Message::Action(Action::CopyKeywords))),
            small(
                "Paste",
                self.keyword_clipboard
                    .as_ref()
                    .map(|_| Message::Action(Action::PasteKeywords)),
            ),
            Space::new().width(Fill),
            small("Add / Remove…", Some(Message::Action(Action::EditKeywords))),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        column![
            scrollable(
                column![
                    chips,
                    self.add_field(),
                    text(scope).size(11).color(style::MUTED),
                ]
                .spacing(10)
                .padding([4, 6])
            )
            .height(Fill),
            footer,
        ]
        .spacing(8)
        .into()
    }

    pub(super) fn keyword_card<'a>(&'a self, sheet: &'a KeywordSheet) -> Element<'a, Message> {
        let count = sheet.ids.len();
        let noun = if count == 1 { "Photo" } else { "Photos" };
        let have = |path: &KeywordPath| {
            sheet
                .ids
                .iter()
                .filter(|&&id| {
                    self.library
                        .meta(id)
                        .is_some_and(|m| m.keywords.contains(path))
                })
                .count()
        };
        let rows: Element<'_, Message> = if sheet.listed.is_empty() {
            muted("No keywords yet")
        } else {
            Column::with_children(sheet.listed.iter().map(|path| {
                let n = have(path);
                row![
                    text(path.to_string())
                        .size(12)
                        .width(Fill)
                        .wrapping(Wrapping::WordOrGlyph),
                    text(format!("{n} of {count}")).size(11).color(if n == 0 {
                        style::MUTED
                    } else {
                        style::TEXT
                    }),
                    small(
                        "Add",
                        (n < count).then(|| edit(KeywordEdit::Add(path.clone())))
                    ),
                    small(
                        "Remove",
                        (n > 0).then(|| edit(KeywordEdit::Remove(path.clone())))
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .into()
            }))
            .spacing(6)
            .into()
        };
        container(
            column![
                text(format!("Keywords for {count} {noun}")).size(15),
                self.add_field(),
                scrollable(container(rows).padding(iced::Padding::ZERO.right(10)))
                    .height(iced::Length::Shrink),
                text(
                    "Changes are saved as you make them. Cancel puts every photo's keywords back."
                )
                .size(11)
                .color(style::MUTED),
                row![
                    Space::new().width(Fill),
                    button(text("Cancel").size(13))
                        .on_press(Message::Action(Action::Cancel))
                        .padding([5, 14])
                        .style(style::secondary),
                    button(text("Done").size(13))
                        .on_press(Message::Action(Action::Confirm))
                        .padding([5, 14])
                        .style(style::secondary),
                ]
                .spacing(8),
            ]
            .spacing(12),
        )
        .padding(20)
        .width(460)
        .max_height(560)
        .style(style::dialog)
        .into()
    }

    /// "Add:" with completions from the library below it, and why the text is refused when
    /// it cannot be a keyword.
    fn add_field(&self) -> Element<'_, Message> {
        let entry = self.keyword_entry();
        let field = row![
            text("Add:").size(12).color(style::MUTED),
            text_input("New Keyword", entry)
                .id(KEYWORD_FIELD)
                .on_input(|t| edit(KeywordEdit::Type(t)))
                .on_submit(edit(KeywordEdit::Submit))
                .size(12)
                .padding([4, 8])
                .style(style::search),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let mut lines: Vec<Element<'_, Message>> = vec![field.into()];
        if let Err(error @ crema_core::KeywordError::Forbidden(_)) = KeywordPath::parse(entry) {
            lines.push(text(error.to_string()).size(11).color(style::REJECT).into());
        }
        lines.extend(self.keyword_suggestions().into_iter().map(|path| {
            button(text(path.to_string()).size(12))
                .on_press(edit(KeywordEdit::Add(path.clone())))
                .width(Fill)
                .padding([3, 8])
                .style(style::flat)
                .into()
        }));
        Column::with_children(lines).spacing(4).into()
    }

    /// The filter bar's keyword picker and a removable pill per keyword it filters by.
    pub(super) fn keyword_filter(&self) -> Element<'_, Message> {
        let active = &self.config.last_query.keywords;
        let choices: Vec<Choice> = self
            .library
            .keywords()
            .iter()
            .filter(|path| !active.contains(*path))
            .cloned()
            .map(Choice)
            .collect();
        let mut items: Vec<Element<'_, Message>> = active
            .iter()
            .map(|path| chip(path, edit(KeywordEdit::Unfilter(path.clone()))))
            .collect();
        if !choices.is_empty() {
            items.push(
                pick_list(choices, None::<Choice>, |c| edit(KeywordEdit::Filter(c.0)))
                    .placeholder("Keyword")
                    .text_size(12)
                    .padding([3, 8])
                    .into(),
            );
        }
        Row::with_children(items)
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
    }
}

/// A keyword in the filter's pick list.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Choice(KeywordPath);

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

fn chip<'a>(path: &KeywordPath, remove: Message) -> Element<'a, Message> {
    container(
        row![
            text(path.to_string()).size(12),
            button(text("×").size(12).color(style::MUTED))
                .on_press(remove)
                .padding([0, 2])
                .style(style::flat),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding(iced::Padding::new(2.0).left(9.0).right(4.0))
    .style(style::chip)
    .into()
}

fn small<'a>(label: &str, message: Option<Message>) -> Element<'a, Message> {
    button(text(label.to_owned()).size(11))
        .on_press_maybe(message)
        .padding([2, 8])
        .style(style::secondary_small)
        .into()
}

fn muted<'a>(label: &str) -> Element<'a, Message> {
    text(label.to_owned()).size(12).color(style::MUTED).into()
}
