//! The Presets sheet: the saved looks, and naming, renaming, and deleting one.

use iced::widget::text::Wrapping;
use iced::widget::{Column, Space, button, checkbox, column, container, row, text, text_input};
use iced::{Alignment, Element, Fill};

use super::PRESET_NAME;
use crate::app::{App, Message, PresetEdit, PresetSheet, thousands};
use crate::keymap::Action;
use crate::panel::Section;
use crate::style;

impl App {
    pub(super) fn preset_card<'a>(&'a self, sheet: &'a PresetSheet) -> Element<'a, Message> {
        let body = match sheet {
            PresetSheet::List => self.preset_list(),
            PresetSheet::Save {
                name,
                sections,
                error,
                ..
            } => {
                let boxes = Section::ALL.map(|section| {
                    checkbox(sections[section as usize])
                        .label(section.title())
                        .on_toggle(move |_| Message::Preset(PresetEdit::Section(section)))
                        .size(13)
                        .text_size(12)
                        .into()
                });
                let replaces = self.config.presets.get(name.trim()).is_some();
                let hint = match replaces {
                    true => "This replaces the preset that has this name.",
                    false => "The sections left out stay as they are in a picture.",
                };
                let act = if replaces { "Replace" } else { "Save" };
                column![
                    text("New Preset").size(15),
                    name_field(name),
                    Column::with_children(boxes).spacing(6),
                    note(hint),
                ]
                .extend(error.as_deref().map(wrong))
                .push(buttons(act, false))
            }
            PresetSheet::Rename { name, error, .. } => {
                column![text("Rename Preset").size(15), name_field(name)]
                    .extend(error.as_deref().map(wrong))
                    .push(buttons("Rename", false))
            }
            PresetSheet::Delete(name) => column![
                text("Delete Preset?").size(15),
                text(name.as_str()).size(13).wrapping(Wrapping::WordOrGlyph),
                note("Pictures it was applied to keep their edits. This cannot be undone."),
                buttons("Delete", true),
            ],
        };
        container(body.spacing(12))
            .padding(20)
            .width(380)
            .style(style::dialog)
            .into()
    }

    fn preset_list(&self) -> Column<'_, Message> {
        let count = self.selection.len();
        let noun = if count == 1 { "Photo" } else { "Photos" };
        let presets = &self.config.presets;
        let rows = presets.iter().map(|preset| {
            let act = |edit: fn(String) -> PresetEdit| Message::Preset(edit(preset.name.clone()));
            let apply = act(PresetEdit::Apply);
            row![
                button(
                    text(preset.name.as_str())
                        .size(13)
                        .wrapping(Wrapping::WordOrGlyph)
                )
                .on_press_maybe((count > 0).then_some(apply))
                .width(Fill)
                .padding([5, 8])
                .style(style::flat),
                small("Rename", Some(act(PresetEdit::Rename))),
                small("Delete", Some(act(PresetEdit::Delete))),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into()
        });
        let hint = match (presets.iter().next(), count) {
            (None, _) => "Save the edits of a picture under a name to use them on others.".into(),
            (Some(_), 0) => "Select photos to apply one.".into(),
            (Some(_), _) => format!(
                "Click one to apply it to {} {}.",
                thousands(count),
                noun.to_lowercase()
            ),
        };
        let mut body = column![
            text("Presets").size(15),
            note(hint),
            Column::with_children(rows).spacing(2),
        ];
        let unreadable = presets.unreadable();
        if unreadable > 0 {
            let (are, them) = match unreadable {
                1 => ("1 preset is", "It is"),
                _ => ("Some presets are", "They are"),
            };
            body = body.push(note(format!(
                "{are} damaged or from a newer Crema. {them} kept in the settings file."
            )));
        }
        let current = self.current_asset();
        let problem = current.and_then(|id| self.edit_source_problem(id));
        let can_save = current.is_some() && problem.is_none();
        if let Some(problem) = problem {
            body = body.push(note(format!("Cannot save edits from {problem}")));
        }
        body.push(
            row![
                small(
                    "Save Current Edits…",
                    can_save.then_some(Message::Preset(PresetEdit::New))
                ),
                Space::new().width(Fill),
                button(text("Done").size(13))
                    .on_press(Message::Action(Action::Cancel))
                    .padding([5, 14])
                    .style(style::secondary),
            ]
            .align_y(Alignment::Center),
        )
    }
}

fn small(words: &str, message: Option<Message>) -> Element<'_, Message> {
    button(text(words).size(12))
        .on_press_maybe(message)
        .padding([4, 8])
        .style(style::secondary)
        .into()
}

fn note<'a>(words: impl text::IntoFragment<'a>) -> Element<'a, Message> {
    text(words).size(11).color(style::MUTED).into()
}

fn wrong(words: &str) -> Element<'_, Message> {
    text(words).size(12).color(style::REJECT).into()
}

fn name_field(name: &str) -> Element<'_, Message> {
    text_input("Preset name", name)
        .id(PRESET_NAME)
        .on_input(|name| Message::Preset(PresetEdit::Name(name)))
        .on_submit(Message::Action(Action::Confirm))
        .size(13)
        .padding(8)
        .style(style::search)
        .into()
}

fn buttons(act: &str, danger: bool) -> Element<'_, Message> {
    let confirm = button(text(act).size(13))
        .on_press(Message::Action(Action::Confirm))
        .padding([5, 14]);
    row![
        Space::new().width(Fill),
        button(text("Cancel").size(13))
            .on_press(Message::Action(Action::Cancel))
            .padding([5, 14])
            .style(style::secondary),
        match danger {
            true => confirm.style(style::danger),
            false => confirm.style(style::primary),
        },
    ]
    .spacing(8)
    .into()
}
