use std::path::Path;

use crema_library::{AlbumId, AlbumKind};
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Space, button, center, checkbox, column, container, opaque, pick_list, row, scrollable,
    text, text_input, tooltip,
};
use iced::{Alignment, Element, Fill};

use crate::app::{
    AlbumEdit, AlbumSheet, App, EditChoice, Message, RuleFlag, RuleRating, TypeChoice,
};
use crate::keymap::Action;
use crate::style;
use crate::widget::clip_pick_list;

use super::{ALBUM_NAME, ALBUM_SEARCH, clipped, tip};

impl App {
    pub(super) fn organization_overlay<'a>(
        &'a self,
        card: Element<'a, Message>,
    ) -> Element<'a, Message> {
        opaque(center(card).padding(16).style(style::backdrop))
    }

    pub(super) fn folder_card<'a>(
        &'a self,
        root: &'a Path,
        subfolders: bool,
    ) -> Element<'a, Message> {
        container(
            column![
                text("Folder Settings").size(15),
                scrollable(column![
                    text(root.display().to_string()).wrapping(Wrapping::WordOrGlyph).size(12).color(style::MUTED),
                    checkbox(subfolders)
                        .label("Show Subfolders")
                        .on_toggle(Message::FolderSettingsSubfolders)
                        .size(14).text_size(13),
                    text("Removing this folder keeps photos on disk and preserves manual album membership.")
                        .size(12).color(style::MUTED),
                ].spacing(14).padding(iced::Padding::default().right(12))).height(Fill),
                button(text("Remove from My Folders").size(13))
                    .on_press(Message::RemoveFolderSetting)
                    .style(style::danger)
                    .padding([7, 10]),
                row![
                    Space::new().width(Fill),
                    button(text("Cancel").size(13))
                        .on_press(Message::Action(Action::Cancel))
                        .style(style::secondary).padding([7, 12]),
                    button(text("Save").size(13))
                        .on_press(Message::Action(Action::Confirm))
                        .style(style::primary)
                        .padding([7, 12]),
                ].spacing(8),
            ].spacing(14),
        )
        .width((self.window.width - 32.0).min(480.0))
        .height((self.window.height - 32.0).min(340.0))
        .padding(20)
        .style(style::dialog)
        .into()
    }

    pub(super) fn album_card<'a>(&'a self, sheet: &'a AlbumSheet) -> Element<'a, Message> {
        let smart = matches!(sheet.kind, AlbumKind::Smart { .. });
        let heading = match (sheet.id, smart) {
            (None, false) => "New Album",
            (None, true) => "New Smart Album",
            (Some(_), false) => "Edit Album",
            (Some(_), true) => "Edit Smart Album",
        };
        let primary = match (sheet.id, smart) {
            (Some(_), _) => "Save Changes",
            (None, false) => "Create Album",
            (None, true) => "Create Smart Album",
        };
        let mut body = column![
            text(heading).size(15),
            column![
                text("Name").size(12).color(style::MUTED),
                text_input("Album name", &sheet.name)
                    .id(ALBUM_NAME)
                    .on_input(|s| Message::AlbumEdit(AlbumEdit::Name(s)))
                    .on_submit(Message::Action(Action::Confirm))
                    .size(13)
                    .padding(8)
                    .style(style::search),
            ]
            .spacing(5),
        ]
        .spacing(14);
        match &sheet.kind {
            AlbumKind::Manual { members } => {
                body = body.push(
                    text(format!(
                        "{} {}. Adding photos to an album keeps files in place.",
                        members.len(),
                        if members.len() == 1 {
                            "photo"
                        } else {
                            "photos"
                        }
                    ))
                    .size(12)
                    .color(style::MUTED),
                );
            }
            AlbumKind::Smart { rules } => {
                let mut rules_body = column![
                    text("Match all rules across My Folders").size(13),
                    row![
                        text("Rating").size(13).width(90),
                        clip_pick_list(
                            pick_list(
                                RuleRating::ALL,
                                Some(RuleRating::from_filter(rules.rating)),
                                |r| { Message::AlbumEdit(AlbumEdit::Rating(r)) }
                            )
                            .text_size(13)
                            .padding(6)
                        ),
                    ]
                    .align_y(Alignment::Center),
                    row![
                        text("Flag").size(13).width(90),
                        clip_pick_list(
                            pick_list(RuleFlag::ALL, Some(RuleFlag::from_flag(rules.flag)), |f| {
                                Message::AlbumEdit(AlbumEdit::Flag(f))
                            })
                            .text_size(13)
                            .padding(6)
                        ),
                    ]
                    .align_y(Alignment::Center),
                    row![
                        text("Edits").size(13).width(90),
                        clip_pick_list(
                            pick_list(EditChoice::ALL, Some(EditChoice(rules.edited)), |choice| {
                                Message::AlbumEdit(AlbumEdit::Edits(choice))
                            })
                            .text_size(13)
                            .padding(6)
                        ),
                    ]
                    .align_y(Alignment::Center),
                    row![
                        text("File type").size(13).width(90),
                        clip_pick_list(
                            pick_list(
                                &TypeChoice::ALL[..],
                                Some(TypeChoice(rules.file_type)),
                                |choice| { Message::AlbumEdit(AlbumEdit::FileType(choice)) }
                            )
                            .text_size(13)
                            .padding(6)
                        ),
                    ]
                    .align_y(Alignment::Center),
                    column![
                        text("Filename starts with").size(12).color(style::MUTED),
                        text_input("Any filename", &rules.name_prefix)
                            .on_input(|s| Message::AlbumEdit(AlbumEdit::Prefix(s)))
                            .size(13)
                            .padding(8)
                            .style(style::search),
                    ]
                    .spacing(5),
                    text("Keywords. Use > for hierarchy.")
                        .size(12)
                        .color(style::MUTED),
                ]
                .spacing(12)
                .padding(iced::Padding::default().right(12));
                for (index, keyword) in sheet.keywords.iter().enumerate() {
                    rules_body = rules_body.push(
                        row![
                            text_input("Keyword", keyword)
                                .on_input(move |s| Message::AlbumEdit(AlbumEdit::Keywords(
                                    index, s
                                )))
                                .size(13)
                                .padding(8)
                                .style(style::search),
                            button(text("×").size(13))
                                .on_press(Message::AlbumEdit(AlbumEdit::RemoveKeyword(index)))
                                .style(style::flat)
                                .padding([7, 10]),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center),
                    );
                }
                rules_body = rules_body
                    .push(
                        button(text("Add Keyword Rule").size(13))
                            .on_press(Message::AlbumEdit(AlbumEdit::AddKeyword))
                            .style(style::secondary)
                            .padding([7, 10]),
                    )
                    .push(
                        text("Grid filters are temporary. These saved rules change only here.")
                            .size(12)
                            .color(style::MUTED),
                    );
                body = body.push(scrollable(rules_body).height(Fill));
            }
        }
        if let Some(error) = &sheet.error {
            body = body.push(text(error).size(12).color(style::REJECT));
        }
        let mut actions = row![].spacing(8).align_y(Alignment::Center);
        if let Some(id) = sheet.id {
            actions = actions.push(
                button(text("Delete Album…").size(13))
                    .on_press(Message::DeleteAlbum(id))
                    .style(style::flat)
                    .padding([7, 8]),
            );
        }
        actions = actions
            .push(Space::new().width(Fill))
            .push(
                button(text("Cancel").size(13))
                    .on_press(Message::Action(Action::Cancel))
                    .style(style::secondary)
                    .padding([7, 12]),
            )
            .push(
                button(text(primary).size(13))
                    .on_press_maybe(
                        (!sheet.name.trim().is_empty()).then_some(Message::Action(Action::Confirm)),
                    )
                    .style(style::primary)
                    .padding([7, 12]),
            );
        let card = container(body.push(actions))
            .width((self.window.width - 32.0).min(500.0))
            .padding(20)
            .style(style::dialog);
        if smart {
            card.height((self.window.height - 32.0).min(560.0)).into()
        } else {
            card.into()
        }
    }

    pub(super) fn add_to_album_card(&self, query: &str) -> Element<'_, Message> {
        let count = self.selection.len();
        let noun = if count == 1 { "Photo" } else { "Photos" };
        let matches = self.matching_manual_albums(query);
        let mut results = Column::new()
            .spacing(2)
            .padding(iced::Padding::default().right(12));
        if matches.is_empty() {
            results = results.push(text("No matching albums").size(13).color(style::MUTED));
        }
        for album in &matches {
            let AlbumKind::Manual { members } = &album.kind else {
                continue;
            };
            results = results.push(tooltip(
                button(
                    row![
                        container(
                            text(clipped(&album.name, 300.0))
                                .size(13)
                                .wrapping(Wrapping::None)
                        )
                        .width(Fill)
                        .clip(true),
                        text(format!(
                            "{} {}",
                            members.len(),
                            if members.len() == 1 {
                                "photo"
                            } else {
                                "photos"
                            }
                        ))
                        .size(11)
                        .color(style::MUTED)
                        .width(80)
                        .align_x(iced::alignment::Horizontal::Right),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .on_press(Message::AddToAlbum(album.id))
                .width(Fill)
                .padding([8, 8])
                .style(style::flat),
                tip(album.name.clone()),
                tooltip::Position::Top,
            ));
        }
        let mut header = column![
            text(format!("Add {count} {noun} to Album")).size(15),
            text_input("Search albums", query)
                .id(ALBUM_SEARCH)
                .on_input(Message::AlbumSearch)
                .on_submit(Message::Action(Action::Confirm))
                .size(13)
                .padding(8)
                .style(style::search),
        ]
        .spacing(12);
        if matches.len() == 1 {
            header = header.push(
                text("Press Enter to add to this album")
                    .size(12)
                    .color(style::MUTED),
            );
        }
        container(
            column![
                header,
                scrollable(results).height(Fill),
                row![
                    button(text("New Album from Selection…").size(13))
                        .on_press(Message::NewAlbum {
                            smart: false,
                            from_selection: true
                        })
                        .style(style::secondary)
                        .padding([7, 10]),
                    Space::new().width(Fill),
                    button(text("Cancel").size(13))
                        .on_press(Message::Action(Action::Cancel))
                        .style(style::secondary)
                        .padding([7, 12]),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(14),
        )
        .width((self.window.width - 32.0).min(500.0))
        .height((self.window.height - 32.0).min(520.0))
        .padding(20)
        .style(style::dialog)
        .into()
    }

    pub(super) fn delete_album_card(&self, id: AlbumId) -> Element<'_, Message> {
        let name = self
            .config
            .organization
            .album(id)
            .map_or("Album", |a| a.name.as_str());
        container(
            column![
                text("Delete Album?").size(15),
                scrollable(
                    column![
                        text(name).size(13).wrapping(Wrapping::WordOrGlyph),
                        text("Only the album is removed. Photos and sidecars stay where they are.")
                            .size(12)
                            .color(style::MUTED),
                    ]
                    .spacing(12)
                    .padding(iced::Padding::default().right(12))
                )
                .height(Fill),
                row![
                    Space::new().width(Fill),
                    button(text("Cancel").size(13))
                        .on_press(Message::Action(Action::Cancel))
                        .style(style::secondary)
                        .padding([7, 12]),
                    button(text("Delete Album").size(13))
                        .on_press(Message::Action(Action::Confirm))
                        .style(style::danger)
                        .padding([7, 12]),
                ]
                .spacing(8),
            ]
            .spacing(16),
        )
        .width((self.window.width - 32.0).min(440.0))
        .height((self.window.height - 32.0).min(280.0))
        .padding(20)
        .style(style::dialog)
        .into()
    }
}
