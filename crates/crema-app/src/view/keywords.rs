//! The viewer's Keywords panel, the Add / Remove Keywords sheet, and the grid's keyword
//! filter.

use crema_core::KeywordPath;
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Row, Space, button, checkbox, column, container, row, scrollable, text, text_input,
};
use iced::{Alignment, Element, Fill};

use crate::app::{
    App, KEYWORD_FIELD, KeywordEdit, KeywordFilter, KeywordList, KeywordSheet, Message,
};
use crate::keymap::Action;
use crate::style;

use super::small_button;

fn edit(edit: KeywordEdit) -> Message {
    Message::Keyword(edit)
}

impl App {
    pub(super) fn keywords_panel(&self) -> Element<'_, Message> {
        let keywords = self
            .current_asset()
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
        let scope = (targets > 1).then(|| {
            text(format!("Adding and removing for {targets} selected"))
                .size(11)
                .color(style::MUTED)
        });
        let footer = row![
            small_button("Copy", Some(Message::Action(Action::CopyKeywords))),
            small_button(
                "Paste",
                self.keyword_clipboard
                    .as_ref()
                    .map(|_| Message::Action(Action::PasteKeywords)),
            ),
            Space::new().width(Fill),
            small_button("Add / Remove…", Some(Message::Action(Action::EditKeywords))),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        column![
            self.add_field(),
            scope,
            scrollable(container(chips).padding([4, 6]).width(Fill))
                .spacing(0)
                .height(Fill),
            footer,
        ]
        .spacing(8)
        .into()
    }

    pub(super) fn keyword_card<'a>(&'a self, sheet: &'a KeywordSheet) -> Element<'a, Message> {
        let count = sheet.ids.len();
        let noun = if count == 1 { "Photo" } else { "Photos" };
        let sets: Vec<_> = sheet
            .ids
            .iter()
            .filter_map(|&id| self.library.meta(id).map(|m| &m.keywords))
            .collect();
        let rows: Element<'_, Message> = if sheet.listed.all().is_empty() {
            muted("No keywords yet")
        } else {
            Column::with_children(sheet.listed.rows().map(|path| {
                let n = sets.iter().filter(|set| set.contains(path)).count();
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
                    small_button(
                        "Add",
                        (n < count).then(|| edit(KeywordEdit::Add(path.clone())))
                    ),
                    small_button(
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
                sheet
                    .listed
                    .needs_search()
                    .then(|| browse(&sheet.listed, false)),
                scrollable(rows).spacing(2).height(Fill),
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
                        .style(style::primary),
                ]
                .spacing(8),
            ]
            .spacing(12),
        )
        .padding(20)
        .width(460)
        .height((self.window.height - 32.0).min(560.0))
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
        let suggestions = self.keyword_suggestions();
        if !suggestions.is_empty() {
            let choices = Column::with_children(suggestions.into_iter().map(|path| {
                button(
                    text(path.to_string())
                        .size(12)
                        .wrapping(Wrapping::WordOrGlyph),
                )
                .on_press(edit(KeywordEdit::Add(path.clone())))
                .width(Fill)
                .padding([3, 8])
                .style(style::flat)
                .into()
            }))
            .spacing(4);
            let height = (self.window.height * 0.2).min(200.0);
            lines.push(
                container(scrollable(choices).spacing(2).height(iced::Shrink))
                    .max_height(height)
                    .into(),
            );
        }
        Column::with_children(lines).spacing(4).into()
    }

    /// Leave the full list out of grid layout until the user opens it.
    pub(super) fn keyword_filter(&self) -> Element<'_, Message> {
        let active = &self.config.last_query.keywords;
        if active.is_empty() && self.library.keywords().next().is_none() {
            return Space::new().width(0).into();
        }
        let label = if active.is_empty() {
            "Keywords…".to_owned()
        } else {
            format!("Keywords ({})", active.len())
        };
        let mut bar = Row::new().spacing(6).align_y(Alignment::Center);
        if self.main_width() >= 1040.0
            && self.recognition.who.is_none()
            && active.len() == 1
            && let Some(path) = active.first()
            && path.to_string().chars().count() <= 18
        {
            bar = bar.push(chip(path, edit(KeywordEdit::Unfilter(path.clone()))));
        }
        bar.push(small_button(&label, Some(edit(KeywordEdit::ChooseFilter))))
            .into()
    }

    pub(super) fn keyword_filter_card<'a>(
        &'a self,
        filter: &'a KeywordFilter,
    ) -> Element<'a, Message> {
        let rows = filter.list.rows().map(|path| {
            checkbox(filter.chosen.contains(path))
                .label(path.to_string())
                .on_toggle(move |_| edit(KeywordEdit::ToggleFilter(path.clone())))
                .text_size(13)
                .size(14)
                .width(Fill)
                .into()
        });
        let selected = filter.chosen.len();
        container(
            column![
                text("Filter by Keyword").size(15),
                muted("Match every checked keyword. Child keywords count too."),
                browse(&filter.list, true),
                scrollable(Column::with_children(rows).spacing(9))
                    .spacing(2)
                    .height(Fill),
                row![
                    muted(&format!("{selected} selected")),
                    small_button(
                        "Clear",
                        (selected > 0).then_some(edit(KeywordEdit::ClearKeywords))
                    ),
                    Space::new().width(Fill),
                    small_button("Cancel", Some(Message::Action(Action::Cancel))),
                    button(text("Apply").size(13))
                        .on_press(Message::Action(Action::Confirm))
                        .padding([5, 14])
                        .style(style::primary),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
            ]
            .spacing(12),
        )
        .padding(20)
        .width(460)
        .height((self.window.height - 32.0).min(560.0))
        .style(style::dialog)
        .into()
    }
}

fn browse(list: &KeywordList, focus: bool) -> Element<'_, Message> {
    let mut search = text_input("Find a keyword", &list.search)
        .on_input(|s| edit(KeywordEdit::Find(s)))
        .size(12)
        .padding([4, 8])
        .style(style::search);
    if focus {
        search = search.id(KEYWORD_FIELD);
    }
    let mut line = row![search, muted(&list.range())]
        .spacing(6)
        .align_y(Alignment::Center);
    if list.has_next() || list.has_previous() {
        line = line
            .push(small_button(
                "Previous",
                list.has_previous()
                    .then_some(edit(KeywordEdit::PreviousPage)),
            ))
            .push(small_button(
                "Next",
                list.has_next().then_some(edit(KeywordEdit::NextPage)),
            ));
    }
    line.into()
}

fn chip<'a>(path: &KeywordPath, remove: Message) -> Element<'a, Message> {
    container(
        row![
            container(
                text(path.to_string())
                    .size(12)
                    .wrapping(Wrapping::WordOrGlyph)
            )
            .max_width(224),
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

fn muted<'a>(label: &str) -> Element<'a, Message> {
    text(label.to_owned()).size(12).color(style::MUTED).into()
}
