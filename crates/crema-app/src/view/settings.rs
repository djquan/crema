//! The Settings sheet: recognition, and the models it needs.

use std::fmt;

use crema_library::{ModelFile, PeopleModel};
use iced::widget::{
    Space, button, checkbox, column, container, pick_list, progress_bar, row, text,
};
use iced::{Alignment, Element, Fill};

use crate::app::{App, Ask, Message, thousands};
use crate::keymap::Action;
use crate::style;
use crate::widget::clip_pick_list;

use super::small_button;

pub(super) const DELETING: &str = "Deleting models and recognition data…";

/// A model for people, as the menu lists it.
#[derive(Clone, Copy, PartialEq)]
struct Choice(PeopleModel);

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self.0 {
            PeopleModel::Small => "Small",
            PeopleModel::Large => "Large",
        };
        write!(f, "{name}, {}", megabytes(size(&self.0.files())))
    }
}

fn size(files: &[ModelFile]) -> u64 {
    files.iter().map(|file| file.bytes).sum()
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", (bytes as f64 / 1e6).round())
}

fn note<'a>(words: impl text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(words).size(12).color(style::MUTED)
}

impl App {
    /// What recognition is doing, for the status bar, the page, and the settings.
    pub(super) fn recognition_words(&self) -> Option<String> {
        let recognition = &self.recognition;
        if recognition.deleting {
            return Some(DELETING.into());
        }
        if let Some((here, total)) = recognition.download {
            return Some(format!(
                "Downloading models… {} of {}",
                megabytes(here),
                megabytes(total)
            ));
        }
        if !self.config.recognition.any() {
            return None;
        }
        if !recognition
            .missing(self.config.recognition.files())
            .is_empty()
        {
            return Some("The models are not downloaded yet.".into());
        }
        let looking = recognition.is_looking();
        match recognition.progress {
            Some(at) if looking => Some(format!(
                "Recognizing… {} of {}",
                thousands(at.done),
                thousands(at.total)
            )),
            None if looking => Some("Recognizing…".into()),
            Some(at) if at.failed > 0 => Some(format!(
                "Recognition finished. Crema could not read {}.",
                super::photos(at.failed)
            )),
            Some(_) => Some("Recognition complete.".into()),
            None => None,
        }
    }

    pub(super) fn settings_card(&self) -> Element<'_, Message> {
        let ask = Message::Recognize;
        let wanted = &self.config.recognition;
        let recognition = &self.recognition;
        let mut people = column![
            checkbox(wanted.people.is_some())
                .label("Recognize people")
                .on_toggle(move |on| ask(Ask::People(on.then_some(PeopleModel::Small))))
                .size(14)
                .text_size(13)
        ]
        .spacing(8);
        if let Some(model) = wanted.people {
            let about = match model {
                PeopleModel::Small => {
                    "Recommended. As accurate as Large in Crema's tests, and faster."
                }
                PeopleModel::Large => {
                    "Slower. Names fewer faces, and is wrong a little less often."
                }
            };
            people = people.push(
                row![
                    text("Model").size(12),
                    clip_pick_list(
                        pick_list(
                            PeopleModel::ALL.map(Choice),
                            Some(Choice(model)),
                            move |choice| ask(Ask::People(Some(choice.0))),
                        )
                        .text_size(12)
                        .padding([3, 8])
                    ),
                    note(about).width(Fill),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .padding(iced::Padding::default().left(24)),
            );
        }
        let mut pets = column![
            checkbox(wanted.pets)
                .label("Recognize cats and dogs")
                .on_toggle(move |on| ask(Ask::Pets(on)))
                .size(14)
                .text_size(13)
        ]
        .spacing(8);
        if wanted.pets {
            pets = pets.push(
                container(note(
                    "Confirm each pet match. Crema identifies birds, horses, and other \
                     animals by kind.",
                ))
                .padding(iced::Padding::default().left(24)),
            );
        }
        let mut subjects = column![
            checkbox(self.config.select_subject)
                .label("Select the subject for a mask")
                .on_toggle(move |on| ask(Ask::Subjects(on)))
                .size(14)
                .text_size(13)
        ]
        .spacing(8);
        if self.config.select_subject {
            subjects = subjects.push(
                container(note(
                    "Click + Subject in Masks. It takes a few seconds and up to 2 GB of memory.",
                ))
                .padding(iced::Padding::default().left(24)),
            );
        }
        let mut card = column![
            text("Settings").size(15),
            note(
                "Recognition and subject selection run on this computer. \
                 Crema downloads models from huggingface.co and never uploads your photos."
            ),
            people,
            pets,
            subjects,
        ]
        .spacing(16);

        let models = self.config.models();
        let missing = recognition.missing(models.clone());
        if !recognition.deleting && recognition.download.is_none() && !missing.is_empty() {
            card = card.push(
                row![
                    note(format!("{} to download", megabytes(size(&missing)))).width(Fill),
                    button(text("Download").size(13))
                        .on_press(ask(Ask::Download))
                        .padding([5, 14])
                        .style(style::primary),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            );
        } else if let Some(words) = self.recognition_words() {
            let mut state = row![note(words).width(Fill)]
                .spacing(10)
                .align_y(Alignment::Center);
            if recognition.download.is_some() {
                state = state.push(small_button("Cancel", Some(ask(Ask::CancelDownload))));
            }
            card = card.push(state);
        }
        if let Some((here, total)) = recognition.download {
            card = card.push(progress_bar(0.0..=total as f32, here as f32).girth(6));
        }
        let wrong = |reason| {
            row![text(reason).size(12).color(style::REJECT).width(Fill)]
                .spacing(10)
                .align_y(Alignment::Center)
        };
        if let Some(reason) = &recognition.not_downloaded {
            card = card.push(wrong(reason));
        }
        if let Some(reason) = &recognition.failed {
            let mut failed = wrong(reason);
            if missing.is_empty() && wanted.any() {
                failed = failed.push(small_button("Try Again", Some(ask(Ask::TryAgain))));
            }
            card = card.push(failed);
        }
        if !models.is_empty() {
            let credits: Vec<&str> = models.iter().map(|file| file.credit).collect();
            card = card.push(
                text(format!("Models: {}.", credits.join("; ")))
                    .size(11)
                    .color(style::MUTED),
            );
        }
        card = card.push(
            row![
                button(text("Delete Models and Data").size(12))
                    .on_press_maybe(recognition.has_data().then(|| ask(Ask::DeleteData)))
                    .padding([5, 10])
                    .style(style::secondary),
                note("Saved names are kept.").width(Fill),
                button(text("Done").size(13))
                    .on_press(Message::Action(Action::Cancel))
                    .padding([5, 14])
                    .style(style::primary),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
        container(card.push(Space::new().height(0)))
            .padding(20)
            .width(500)
            .style(style::dialog)
            .into()
    }
}
