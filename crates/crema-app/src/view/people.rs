//! The People page and what the sidebar shows of it.

use crema_library::{Being, Known, Person, Species, Spot, Stranger};
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Row, Space, button, center, column, container, image, row, scrollable, text,
    text_input, tooltip,
};
use iced::{Alignment, ContentFit, Element, Fill};

use crate::app::{
    App, Ask, Message, Naming, PeoplePage, Who, cover, faces_shown, species_name, stranger_faces,
    thousands,
};
use crate::style;

use super::{photos, small_button, tip};

const FACE: f32 = 88.0;
const CARD_W: f32 = 116.0;
const STRANGER_FACE: f32 = 64.0;
/// How many named ones the sidebar lists.
const LISTED: usize = 12;

fn ask(ask: Ask) -> Message {
    Message::Recognize(ask)
}

fn being_word(being: Being) -> &'static str {
    match being {
        Being::Person => "Person",
        Being::Cat => "Cat",
        Being::Dog => "Dog",
    }
}

fn heading<'a>(words: &'a str, hint: &'a str) -> Element<'a, Message> {
    column![
        text(words).size(15),
        text(hint).size(12).color(style::MUTED),
    ]
    .spacing(3)
    .into()
}

impl App {
    /// The sidebar's rows for the page, everyone named, and the animals seen.
    pub(super) fn people_rows(&self) -> Option<Element<'_, Message>> {
        if !self.config.recognition.any() {
            return None;
        }
        let page = button(text("People & Pets").size(13))
            .on_press(ask(Ask::OpenPage))
            .width(Fill)
            .style(style::folder(self.people_page().is_some()))
            .padding([5, 8]);
        let named = self.recognition.people.all().iter();
        let named = named.map(|person| Who::Person(person.id));
        let species = self.recognition.species().map(Who::Species);
        let entries = named
            .filter(|&who| self.recognition.photo_count(who) > 0)
            .take(LISTED)
            .chain(species)
            .map(|who| {
                let name = self.who_name(who);
                let here = self.people_page().is_none() && self.recognition.who == Some(who);
                let count = thousands(self.recognition.photo_count(who));
                let label = row![
                    container(text(name.clone()).size(13).wrapping(Wrapping::None))
                        .width(Fill)
                        .clip(true),
                    text(count).size(11).color(style::MUTED),
                ]
                .spacing(6)
                .align_y(Alignment::Center);
                tooltip(
                    button(label)
                        .on_press(ask(Ask::Show(Some(who))))
                        .width(Fill)
                        .height(28)
                        .padding([4, 8])
                        .style(style::folder(here)),
                    tip(format!("Show the photos of {name}")),
                    tooltip::Position::Right,
                )
                .into()
            });
        Some(
            column![page, Column::with_children(entries).spacing(2)]
                .spacing(6)
                .into(),
        )
    }

    pub(super) fn people_view<'a>(&'a self, page: &'a PeoplePage) -> Element<'a, Message> {
        let open = page.open.and_then(|id| {
            Some((
                self.recognition.people.get(id)?,
                self.recognition.known(id)?,
            ))
        });
        let mut body = Column::new().spacing(22).padding(24).width(Fill);
        if let Some(reason) = &self.recognition.locked {
            body = body.push(
                text(format!("Names cannot be changed: {reason}"))
                    .size(12)
                    .color(style::REJECT),
            );
        }
        let body = match open {
            Some((person, known)) => self.person_sections(body, page, person, known),
            None => self.everyone_sections(body, page),
        };
        container(scrollable(body).width(Fill).height(Fill))
            .width(Fill)
            .height(Fill)
            .style(style::fill(style::GRID_BG))
            .into()
    }

    fn everyone_sections<'a>(
        &'a self,
        mut body: Column<'a, Message>,
        page: &'a PeoplePage,
    ) -> Column<'a, Message> {
        let recognition = &self.recognition;
        let mut state = row![].spacing(10).align_y(Alignment::Center);
        if let Some(words) = self.recognition_words() {
            state = state.push(text(words).size(12).color(style::MUTED));
        }
        if !recognition
            .missing(self.config.recognition.files())
            .is_empty()
        {
            state = state.push(small_button("Settings…", Some(ask(Ask::OpenSettings))));
        }
        body = body.push(state);

        let known = &recognition.cast.known;
        if !known.is_empty() {
            let cards = known.iter().filter_map(|known| {
                let person = recognition.people.get(known.id)?;
                Some(self.person_card(person, known))
            });
            body = body.push(heading("Named", "Click one to check their photos."));
            body = body.push(Row::with_children(cards).spacing(12).wrap());
        }
        let strangers = recognition.strangers_shown();
        if !strangers.is_empty() {
            body = body.push(heading(
                "Who Is This?",
                "Type a name and press Enter. A name already given adds these photos to it.",
            ));
            let cards = strangers.iter().map(|s| self.stranger_card(page, s));
            body = body.push(Row::with_children(cards).spacing(12).wrap());
            let more = recognition.cast.strangers.len() - strangers.len();
            if more > 0 {
                body = body.push(
                    text(format!(
                        "{} more follow as you name these.",
                        thousands(more)
                    ))
                    .size(12)
                    .color(style::MUTED),
                );
            }
        }
        let species: Vec<Species> = recognition.species().collect();
        if !species.is_empty() {
            let buttons = species.iter().map(|&species| {
                let who = Who::Species(species);
                let words = format!(
                    "{}  {}",
                    species_name(species),
                    thousands(recognition.photo_count(who))
                );
                small_button(&words, Some(ask(Ask::Show(Some(who)))))
            });
            body = body.push(heading("Animals", "Every photo with one in it."));
            body = body.push(Row::with_children(buttons).spacing(8).wrap());
        }
        if known.is_empty() && strangers.is_empty() && !recognition.is_looking() {
            let missing = !recognition
                .missing(self.config.recognition.files())
                .is_empty();
            if !missing {
                body = body.push(heading(
                    "Nobody to name yet",
                    "Someone shows up here once they are in two photos or more.",
                ));
            }
        }
        body
    }

    fn face(&self, spot: &Spot, size: f32) -> Element<'_, Message> {
        match self.recognition.face(spot) {
            Some(handle) => image(handle.clone())
                .content_fit(ContentFit::Cover)
                .width(size)
                .height(size)
                .into(),
            None => container(Space::new())
                .width(size)
                .height(size)
                .style(style::fill(style::TILE))
                .into(),
        }
    }

    fn person_card<'a>(&'a self, person: &'a Person, known: &'a Known) -> Element<'a, Message> {
        let picture = match cover(known) {
            Some(spot) => self.face(spot, FACE),
            None => container(center(text("No photos").size(11).color(style::MUTED)))
                .width(FACE)
                .height(FACE)
                .style(style::fill(style::TILE))
                .into(),
        };
        let to_check = self.recognition.to_check(person.id);
        let (words, color) = if to_check > 0 {
            (format!("{} to check", thousands(to_check)), style::PICK)
        } else {
            let count = self.recognition.photo_count(Who::Person(person.id));
            (photos(count), style::MUTED)
        };
        let name = container(text(&person.name).size(13).wrapping(Wrapping::None))
            .max_width(CARD_W - 12.0)
            .clip(true);
        button(
            column![picture, name, text(words).size(11).color(color)]
                .spacing(4)
                .width(Fill)
                .align_x(Alignment::Center),
        )
        .on_press(ask(Ask::OpenPerson(person.id)))
        .width(CARD_W)
        .padding(6)
        .style(style::flat)
        .into()
    }

    fn stranger_card<'a>(
        &'a self,
        page: &'a PeoplePage,
        stranger: &'a Stranger,
    ) -> Element<'a, Message> {
        let faces = stranger_faces(stranger);
        // A name being typed belongs to the group its face is in.
        let typed = page.draft.as_ref().and_then(|(named, name)| match named {
            Naming::Stranger(spot) if stranger.spots.contains(spot) => Some((*named, name)),
            _ => None,
        });
        let (named, name) = match typed {
            Some((named, name)) => (named, name.as_str()),
            None => (Naming::Stranger(stranger.spots[0]), ""),
        };
        let seen = format!(
            "{}, seen {} times",
            being_word(stranger.being),
            thousands(stranger.spots.len())
        );
        container(
            column![
                Row::with_children(faces.iter().map(|spot| self.face(spot, STRANGER_FACE)))
                    .spacing(4),
                text(seen).size(11).color(style::MUTED),
                self.name_field("Name", named, name),
            ]
            .spacing(8),
        )
        .width(STRANGER_FACE * 3.0 + 8.0 + 24.0)
        .padding(12)
        .style(style::dialog)
        .into()
    }

    fn name_field<'a>(
        &'a self,
        placeholder: &'a str,
        named: Naming,
        name: &'a str,
    ) -> Element<'a, Message> {
        let mut field = text_input(placeholder, name)
            .size(13)
            .padding([5, 8])
            .style(style::search);
        if self.recognition.locked.is_none() {
            field = field
                .on_input(move |name| ask(Ask::Draft(named, name)))
                .on_submit(ask(Ask::Submit(named)));
        }
        field.into()
    }

    fn person_sections<'a>(
        &'a self,
        body: Column<'a, Message>,
        page: &'a PeoplePage,
        person: &'a Person,
        known: &'a Known,
    ) -> Column<'a, Message> {
        let id = person.id;
        let who = Who::Person(id);
        let named = Naming::Person(id);
        let name = match &page.draft {
            Some((draft, name)) if *draft == named => name.as_str(),
            _ => "",
        };
        let count = self.recognition.photo_count(who);
        let show = (count > 0).then(|| ask(Ask::Show(Some(who))));
        let changeable = self.recognition.locked.is_none();
        let forget = if page.forgetting {
            "Forget This Name for Good"
        } else {
            "Forget This Name…"
        };
        let head = row![
            text(&person.name).size(20),
            text(photos(count)).size(12).color(style::MUTED),
            button(text("Show Photos").size(12))
                .on_press_maybe(show)
                .padding([4, 10])
                .style(style::primary),
            Space::new().width(Fill),
            container(self.name_field("Rename", named, name)).width(160),
            button(text(forget).size(12))
                .on_press_maybe(changeable.then(|| ask(Ask::Forget(id))))
                .padding([4, 10])
                .style(if page.forgetting {
                    style::danger
                } else {
                    style::secondary
                }),
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        let mut body = body.push(head);
        let (confirmed, alike) = faces_shown(known);
        if !alike.is_empty() {
            let hint = if person.being == Being::Person {
                "These count as them until you say otherwise. Confirming some helps find the rest."
            } else {
                "Pets of one breed look alike to Crema, so these count only once you confirm them."
            };
            let all = format!("Confirm These {}", alike.len());
            let confirm = changeable.then(|| ask(Ask::Confirm(id, alike.to_vec())));
            body = body.push(
                row![
                    heading("Looks Like Them", hint),
                    Space::new().width(Fill),
                    small_button(&all, confirm),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            );
            let tiles = alike.iter().map(|&spot| {
                let yes = changeable.then(|| ask(Ask::Confirm(id, vec![spot])));
                let no = changeable.then(|| ask(Ask::Refuse(id, spot)));
                self.face_tile(spot, vec![small_button("Yes", yes), small_button("No", no)])
            });
            body = body.push(Row::with_children(tiles).spacing(12).wrap());
        }
        if !confirmed.is_empty() {
            body = body.push(heading("Confirmed", "Faces you said are them."));
            let tiles = confirmed.iter().map(|&spot| {
                let no = changeable.then(|| ask(Ask::Refuse(id, spot)));
                self.face_tile(spot, vec![small_button("Not Them", no)])
            });
            body = body.push(Row::with_children(tiles).spacing(12).wrap());
        }
        let more = known.confirmed.len() + known.alike.len() - confirmed.len() - alike.len();
        if more > 0 {
            body = body.push(
                text(format!("{} more are not shown.", thousands(more)))
                    .size(12)
                    .color(style::MUTED),
            );
        }
        body
    }

    fn face_tile<'a>(
        &'a self,
        spot: Spot,
        buttons: Vec<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        column![
            self.face(&spot, FACE),
            Row::with_children(buttons).spacing(4),
        ]
        .spacing(4)
        .width(FACE + 8.0)
        .align_x(Alignment::Center)
        .into()
    }
}
