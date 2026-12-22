use crema_core::{Asset, AssetId, Direction, Flag};
use crema_library::{ActiveSource, AlbumKind};
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Row, Space, button, center, checkbox, column, container, image, mouse_area, opaque,
    pick_list, pin, row, scrollable, slider, stack, text, text_input, tooltip,
};
use iced::{Alignment, Color, ContentFit, Element, Fill, Point, Rectangle, Size};

use crate::app::{
    App, Dialog, EmptyGrid, FILTER_BAR_H, FilterItem, Message, PasteSheet, Quit, Route, SIDEBAR_W,
    STATUS_H, SortChoice, TOOLBAR_H, Thumb,
};
use crate::grid::{self, GAP, LABEL, Layout, PADDING};
use crate::keymap::Action;
use crate::panel::Section;
use crate::style;
use crate::viewer::Side;
use crate::widget::{album_pointer, album_target, context_press, scrolled_to, watch_text_focus};

mod compare;
mod editor;
mod keywords;
mod organization;
use organization::organization_tip;
mod sheet;

/// The grid's scrollable, which `Effect::ScrollTo` moves.
pub const GRID: &str = "grid";
pub const HELP: &str = "help";
pub const SEARCH: &str = "search";
pub const ALBUM_SEARCH: &str = "album-search";
pub const ALBUM_NAME: &str = "album-name";

/// Average advance of an 11 px label character, for shortening names that would not fit.
const LABEL_CHAR_W: f32 = 6.3;

impl App {
    pub fn view(&self) -> Element<'_, Message> {
        let content = match &self.route {
            Route::Grid => column![self.filter_bar(), self.grid()].into(),
            Route::Viewer(viewer) => self.viewer_page(viewer),
            Route::Compare(compare) => self.compare_page(compare),
        };
        let main = column![self.toolbar(), content, self.status_bar()].width(Fill);
        let body: Element<'_, Message> = if self.sidebar {
            row![self.sidebar(), divider(), main].into()
        } else {
            main.into()
        };
        let page: Element<'_, Message> = match &self.dialog {
            Some(dialog) => stack![body, self.dialog(dialog)].into(),
            None if self.quit_card() => stack![body, self.saving_card()].into(),
            None if self.trash_progress().is_some() => {
                let mut card_body =
                    column![text(self.trash_progress().unwrap()).size(15)].spacing(12);
                if self.can_cancel_trash() {
                    card_body = card_body.push(
                        button(text("Cancel").size(13)).on_press(Message::Action(Action::Cancel)),
                    );
                }
                let card = container(card_body)
                    .padding(20)
                    .width(420)
                    .style(style::dialog);
                stack![body, opaque(center(card).style(style::backdrop))].into()
            }
            None => stack![body].into(),
        };
        album_pointer(
            context_press(
                watch_text_focus(page, Message::TextFocus),
                |message| match message {
                    Message::CellContextCandidate(id) => Some(*id),
                    _ => None,
                },
                |asset, at| Message::PhotoContext { asset, at },
            ),
            Message::AlbumPointer,
            |message| match message {
                Message::AlbumTargetCandidate(id) => Some(*id),
                _ => None,
            },
            self.dragging_to_album(),
            self.album_drag_target()
                .is_some_and(|id| self.album_drop_allowed(id)),
        )
        .into()
    }

    fn sidebar(&self) -> Element<'_, Message> {
        let header = row![
            text("My Folders").size(12).color(style::MUTED),
            Space::new().width(Fill),
            button(text("+ Add").size(12))
                .on_press_maybe((!self.picking_folder).then_some(Message::PickFolder))
                .style(style::flat)
                .padding([4, 6]),
        ]
        .align_y(Alignment::Center)
        .padding([0, 6]);
        let folders = self.config.roots.iter().enumerate().map(|(index, root)| {
            let name = root.path.file_name().map_or_else(
                || root.path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let label = row![
                text("▭").size(12).color(style::ACCENT).width(12),
                container(
                    text(clipped(&name, 110.0))
                        .size(13)
                        .wrapping(Wrapping::None)
                )
                .width(Fill)
                .clip(true),
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            let entry = tooltip(
                button(label)
                    .on_press(Message::SelectFolder(index))
                    .width(Fill)
                    .height(28)
                    .padding([4, 7])
                    .style(style::folder(self.folder_index() == Some(index))),
                organization_tip(root.path.display().to_string()),
                tooltip::Position::Right,
            );
            let settings = tooltip(
                button(text("…").size(13))
                    .on_press_maybe(
                        (!self.picking_folder && self.album_drag.is_none())
                            .then(|| Message::OpenFolderSettings(root.path.clone())),
                    )
                    .width(28)
                    .height(28)
                    .padding([4, 6])
                    .style(style::flat),
                organization_tip(format!("Settings for {name}")),
                tooltip::Position::Right,
            );
            row![entry, settings]
                .spacing(2)
                .align_y(Alignment::Center)
                .into()
        });
        let albums = self.config.organization.albums.iter().map(|album| {
            let smart = matches!(album.kind, AlbumKind::Smart { .. });
            let open = self.source == Some(ActiveSource::Album(album.id));
            let target = self.dragging_to_album() && self.album_drag_target() == Some(album.id);
            let mut label = row![
                text(if smart { "◇" } else { "▣" })
                    .size(12)
                    .color(style::MUTED)
                    .width(12),
                container(
                    text(clipped(&album.name, if smart { 75.0 } else { 110.0 }))
                        .size(13)
                        .wrapping(Wrapping::None)
                )
                .width(Fill)
                .clip(true),
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            if smart {
                label = label.push(text("Smart").size(10).color(style::MUTED).width(28));
            }
            let entry = tooltip(
                button(label)
                    .on_press_maybe(
                        (!self.dragging_to_album())
                            .then_some(Message::SelectSource(ActiveSource::Album(album.id))),
                    )
                    .style(style::folder(
                        open || (target && self.album_drop_allowed(album.id)),
                    ))
                    .width(Fill)
                    .height(28)
                    .padding([4, 7]),
                organization_tip(album.name.clone()),
                tooltip::Position::Right,
            );
            let edit = tooltip(
                button(text("…").size(13))
                    .on_press_maybe(
                        (!self.dragging_to_album()).then_some(Message::EditAlbum(album.id)),
                    )
                    .style(style::flat)
                    .width(28)
                    .height(28)
                    .padding([4, 6]),
                organization_tip(format!("Edit {}", album.name)),
                tooltip::Position::Right,
            );
            album_target(
                row![entry, edit].spacing(2),
                Message::AlbumTargetCandidate(album.id),
            )
            .into()
        });
        let protected = self.config.organization.protected();
        let collections = column![
            button(text("All Photos").size(13))
                .on_press(Message::SelectSource(ActiveSource::AllPhotos))
                .width(Fill)
                .style(style::folder(self.source == Some(ActiveSource::AllPhotos)))
                .padding([5, 8]),
            header,
            Column::with_children(folders).spacing(2),
            container(text("Albums").size(12).color(style::MUTED)).padding([4, 6]),
            row![
                button(text("+ Album").size(12))
                    .on_press_maybe((!protected).then_some(Message::NewAlbum {
                        smart: false,
                        from_selection: false
                    }))
                    .style(style::flat)
                    .padding([4, 6]),
                button(text("+ Smart").size(12))
                    .on_press_maybe((!protected).then_some(Message::NewAlbum {
                        smart: true,
                        from_selection: false
                    }))
                    .style(style::flat)
                    .padding([4, 6]),
            ]
            .spacing(4),
            Column::with_children(albums).spacing(2),
        ]
        .spacing(6)
        .padding(iced::Padding::default().right(12));
        let mut footer = column![
            button(text("Refresh").size(12))
                .on_press(Message::Refresh)
                .style(style::flat),
        ]
        .spacing(8);
        if self.settings_error.is_some() {
            footer = footer.push(
                button(text("Retry Saving Albums").size(11))
                    .on_press(Message::RetrySettings)
                    .style(style::secondary),
            );
        }
        if self.selection.len() > 0
            && self
                .source
                .as_ref()
                .and_then(|s| match s {
                    ActiveSource::Album(id) => self.config.organization.album(*id),
                    _ => None,
                })
                .is_some_and(|a| matches!(a.kind, AlbumKind::Manual { .. }))
        {
            footer = footer.push(
                button(text("Remove from Album").size(11))
                    .on_press_maybe(
                        (!protected && self.album_drag.is_none())
                            .then_some(Message::RemoveFromAlbum),
                    )
                    .style(style::flat),
            );
        }
        if let Some(removed) = &self.removed_album_members
            && let Some(album) = self.config.organization.album(removed.album)
        {
            footer = footer.push(tooltip(
                button(text("Undo Remove from Album").size(11))
                    .on_press_maybe(
                        (!protected && self.album_drag.is_none() && self.dialog.is_none())
                            .then_some(Message::UndoAlbumRemoval),
                    )
                    .style(style::flat),
                text(format!("Restore removed photos to {}", album.name)).size(11),
                tooltip::Position::Top,
            ));
        }
        container(column![scrollable(collections).height(Fill), footer].spacing(10))
            .width(SIDEBAR_W)
            .height(Fill)
            .padding([12, 8])
            .style(style::fill(style::CHROME))
            .into()
    }

    pub(crate) fn title(&self) -> String {
        let folder = self.source.as_ref().and_then(|source| match source {
            ActiveSource::AllPhotos => Some("All Photos".into()),
            ActiveSource::Folder(path) => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            ActiveSource::Album(id) => self.config.organization.album(*id).map(|a| a.name.clone()),
        });
        match &self.route {
            Route::Grid => folder.unwrap_or_else(|| "Crema".into()),
            Route::Viewer(viewer) => match (self.library.asset(viewer.asset), viewer.side) {
                (Some(Asset::Pair { jpeg, .. }), Side::Jpeg) => {
                    jpeg.name().to_string_lossy().into_owned()
                }
                (Some(asset), _) => asset.primary().name().to_string_lossy().into_owned(),
                (None, _) => String::new(),
            },
            Route::Compare(compare) => {
                let name = |id| {
                    self.library
                        .asset(id)
                        .map(|a| a.primary().name().to_string_lossy().into_owned())
                        .unwrap_or_default()
                };
                format!(
                    "{}  |  {}",
                    name(compare.left.asset),
                    name(compare.right.asset)
                )
            }
        }
    }

    /// The asset pinned on compare's left side.
    pub(crate) fn pinned(&self) -> Option<AssetId> {
        self.compare().map(|c| c.left.asset)
    }

    fn toolbar(&self) -> Element<'_, Message> {
        let query = &self.config.last_query;
        let back: Element<'_, Message> = match &self.route {
            Route::Grid => Space::new().width(0).into(),
            Route::Viewer(_) | Route::Compare(_) => tool("‹ Grid", Message::Action(Action::Close)),
        };
        let arrow = match query.dir {
            Direction::Ascending => "↑",
            Direction::Descending => "↓",
        };
        let size = slider(
            grid::MIN_THUMB as f32..=grid::MAX_THUMB as f32,
            self.config.thumbnail_size as f32,
            |v| Message::ThumbSize(v.round() as u32),
        )
        .step(16.0_f32)
        .width(110);
        let sizes: Element<'_, Message> = match &self.route {
            Route::Grid => row![
                tool("−", Message::Action(Action::Smaller)),
                size,
                tool("+", Message::Action(Action::Larger)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
            Route::Viewer(_) | Route::Compare(_) => Space::new().width(0).into(),
        };
        container(
            row![
                tool("◧", Message::ToggleSidebar),
                back,
                tooltip(
                    container(text(self.title()).size(13).wrapping(Wrapping::None))
                        .width(Fill)
                        .clip(true),
                    organization_tip(self.title()),
                    tooltip::Position::Bottom,
                ),
                text("Sort").size(12).color(style::MUTED),
                pick_list(
                    &SortChoice::ALL[..],
                    Some(SortChoice(query.sort)),
                    Message::Sort
                )
                .text_size(12)
                .padding([3, 8]),
                tool(arrow, Message::ToggleDirection),
                sizes,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .height(TOOLBAR_H)
        .width(Fill)
        .padding([0, 10])
        .align_y(Alignment::Center)
        .style(style::fill(style::CHROME))
        .into()
    }

    fn filter_bar(&self) -> Element<'_, Message> {
        let query = &self.config.last_query;
        let current = FilterItem::of(query);
        let shows_all = current == Some(FilterItem::UnratedOrBetter)
            && query.keywords.is_empty()
            && query.name_contains.is_empty();
        let clear: Element<'_, Message> = if shows_all {
            Space::new().width(0).into()
        } else {
            tool("Clear Filter", Message::ClearFilter)
        };
        container(
            row![
                Space::new().width(Fill),
                clear,
                self.keyword_filter(),
                pick_list(&FilterItem::ALL[..], current, Message::Filter)
                    .placeholder("Quick Filter")
                    .text_size(12)
                    .padding([3, 8]),
                text_input("File Name", &query.name_contains)
                    .id(SEARCH)
                    .on_input(Message::Search)
                    .size(12)
                    .padding([4, 8])
                    .width(170)
                    .style(style::search),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .height(FILTER_BAR_H)
        .width(Fill)
        .padding([0, 10])
        .align_y(Alignment::Center)
        .style(style::fill(style::FILTER_BAR))
        .into()
    }

    /// Only the visible rows and one screen around them are built; `Space`s above and below
    /// stand in for the rest, so the scrollable still spans the whole folder.
    fn grid(&self) -> Element<'_, Message> {
        if let Some(empty) = self.empty_grid() {
            return empty_grid(empty);
        }
        let layout = self.layout();
        let shown = self.library.shown();
        let count = shown.len();
        let rows = layout.rows(count);
        let visible = layout.visible_rows(self.scroll_y, self.grid_size.height, count);
        let margin = visible.len().max(1);
        let built = visible.start.saturating_sub(margin)..(visible.end + margin).min(rows);

        let above = layout.row_top(built.start);
        let below = (rows - built.end) as f32 * layout.row_h + PADDING - GAP;
        let mut children: Vec<Element<'_, Message>> = Vec::with_capacity(built.len() + 2);
        children.push(Space::new().height(above).into());
        for r in built.clone() {
            let start = r * layout.columns;
            let cells = shown[start..(start + layout.columns).min(count)]
                .iter()
                .map(|&id| self.cell(id, &layout));
            children.push(
                Row::with_children(cells)
                    .spacing(GAP)
                    .height(layout.row_h)
                    .padding([0.0, PADDING])
                    .into(),
            );
        }
        children.push(Space::new().height(below.max(0.0)).into());

        let cells = scrollable(Column::with_children(children).width(Fill))
            .id(GRID)
            .on_scroll(|viewport| Message::Scrolled {
                offset_y: viewport.absolute_offset().y,
                viewport: viewport.bounds().size(),
            })
            .width(Fill)
            .height(Fill);
        container(scrolled_to(cells, GRID, self.scroll_y, layout))
            .style(style::fill(style::GRID_BG))
            .into()
    }

    fn cell(&self, id: AssetId, layout: &Layout) -> Element<'_, Message> {
        let Some(asset) = self.library.asset(id) else {
            return Space::new().width(layout.cell_w).into();
        };
        let meta = self.library.meta(id);
        let selected = self.selection.contains(id);
        let picture: Element<'_, Message> = match self.thumbs.get(&id) {
            Some(Thumb::Ready(thumb)) => image(thumb.handle.clone())
                .content_fit(ContentFit::Contain)
                .width(Fill)
                .height(Fill)
                .into(),
            Some(Thumb::Failed { reason, .. }) => tooltip(
                center(
                    column![
                        text(format_label(asset)).size(14).color(style::MUTED),
                        text("No preview").size(10).color(style::MUTED),
                    ]
                    .spacing(4)
                    .align_x(Alignment::Center),
                ),
                container(text(reason.clone()).size(11))
                    .padding(6)
                    .style(style::tooltip),
                tooltip::Position::FollowCursor,
            )
            .into(),
            Some(Thumb::Pending {
                stale: Some(thumb), ..
            }) => image(thumb.handle.clone())
                .content_fit(ContentFit::Contain)
                .width(Fill)
                .height(Fill)
                .into(),
            Some(Thumb::Pending { .. }) | None => Space::new().into(),
        };

        let mut left: Vec<Element<'_, Message>> = Vec::new();
        if matches!(asset, Asset::Pair { .. }) {
            left.push(badge("R+J", style::BADGE_TEXT));
        }
        if self.pinned() == Some(id) {
            left.push(pin_badge());
        }
        if meta.is_some_and(|m| m.edits.enabled().contains(&true)) {
            left.push(badge("✎", style::BADGE_TEXT));
        }
        match meta.map(|m| m.flag) {
            Some(Flag::Picked) => left.push(badge("⚑", style::PICK)),
            Some(Flag::Rejected) => left.push(badge("✕", style::REJECT)),
            _ => {}
        }
        if let Some(reason) = self.warned.get(&id) {
            left.push(
                tooltip(
                    badge("!", style::REJECT),
                    container(text(format!("Not read in full: {reason}")).size(11))
                        .padding(6)
                        .max_width(420)
                        .style(style::tooltip),
                    tooltip::Position::FollowCursor,
                )
                .into(),
            );
        }
        if let Some(reason) = self.saves().edits_locked(id) {
            left.push(
                tooltip(
                    badge("Edits locked", style::BADGE_TEXT),
                    container(text(reason.to_owned()).size(11))
                        .padding(6)
                        .style(style::tooltip),
                    tooltip::Position::FollowCursor,
                )
                .into(),
            );
        }
        if let Some(reason) = self.saves().failure(id) {
            left.push(
                tooltip(
                    badge("Unsaved", style::REJECT),
                    container(text(reason.to_owned()).size(11))
                        .padding(6)
                        .style(style::tooltip),
                    tooltip::Position::FollowCursor,
                )
                .into(),
            );
        }
        let stars = meta.map_or(0, |m| m.rating.stars());
        let rating: Element<'_, Message> = if stars > 0 {
            badge(&format!("{stars}★"), style::BADGE_TEXT)
        } else {
            Space::new().into()
        };
        let badges = row![
            Row::with_children(left).spacing(3),
            Space::new().width(Fill),
            rating
        ]
        .padding(7);

        let fits = ((layout.cell_w - 12.0) / LABEL_CHAR_W).max(4.0) as usize;
        let name = text(fit(&asset.primary().name().to_string_lossy(), fits))
            .size(11)
            .color(style::LABEL)
            .wrapping(Wrapping::None);
        let tile = container(column![
            stack![
                container(picture)
                    .padding(5)
                    .width(Fill)
                    .height(layout.tile_h),
                badges,
            ],
            container(name).center_x(Fill).height(LABEL).clip(true),
        ])
        .width(layout.cell_w)
        .height(layout.tile_h + LABEL)
        .style(style::tile(selected));
        mouse_area(tile)
            .on_press(Message::CellPressed(id))
            .on_double_click(Message::CellOpened(id))
            .on_right_press(Message::CellContextCandidate(id))
            .into()
    }

    fn status_bar(&self) -> Element<'_, Message> {
        let activity = if let Some(words) = self.album_drag_words() {
            words
        } else if let Some(Quit::Saving) = self.quit() {
            format!("Saving {}…", changes(self.writes_pending()))
        } else if self.scanning {
            format!("Scanning… {}", crate::app::thousands(self.library.total()))
        } else {
            String::new()
        };
        let warned = activity.is_empty() && !self.scan_warnings.is_empty();
        let status = self.status();
        let room = status_side_width(self.main_width(), &status);
        let notice =
            |words: String, color: Color, press: Option<Message>| -> Element<'_, Message> {
                tooltip(
                    button(
                        text(clipped(&words, room))
                            .size(11)
                            .color(color)
                            .wrapping(Wrapping::None),
                    )
                    .on_press_maybe(press)
                    .padding([2, 6])
                    .style(style::flat),
                    container(text(words).size(11))
                        .padding(6)
                        .max_width(520)
                        .style(style::tooltip),
                    tooltip::Position::Top,
                )
                .into()
            };
        let right: Element<'_, Message> = match (self.unsaved_notice(), &self.notice) {
            (Some(unsaved), _) => notice(unsaved, style::REJECT, Some(Message::ShowUnsaved)),
            (None, Some(said)) => notice(
                said.words.clone(),
                style::severity(said.severity),
                Some(Message::DismissNotice),
            ),
            (None, None) => match self.unavailable_notice() {
                Some(words) => notice(words, style::REJECT, None),
                None => Space::new().into(),
            },
        };
        container(
            row![
                container(if warned {
                    scan_warnings_button(self.scan_warnings.len())
                } else {
                    text(activity).size(11).color(style::MUTED).into()
                })
                .width(Fill)
                .clip(true),
                text(status).size(11).color(style::TEXT),
                container(
                    row![right, tool("🗑", Message::Action(Action::Trash))]
                        .spacing(6)
                        .align_y(Alignment::Center)
                )
                .width(Fill)
                .align_x(Alignment::End)
                .clip(true),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        )
        .height(STATUS_H)
        .width(Fill)
        .padding([0, 10])
        .align_y(Alignment::Center)
        .style(style::fill(style::STATUS_BAR))
        .into()
    }

    fn photo_context_menu(&self, at: Point) -> Element<'_, Message> {
        let bounds = photo_context_bounds(at, self.window);
        let cancel = Message::Action(Action::Cancel);
        let backdrop = opaque(
            mouse_area(Space::new().width(Fill).height(Fill))
                .on_press(cancel.clone())
                .on_right_press(cancel.clone())
                .on_scroll(move |_| Message::Action(Action::Cancel)),
        );
        let shortcut = crate::keymap::chord(
            crate::keymap::KeySpec::Char('a'),
            crate::keymap::Mods::ALT_COMMAND,
        );
        let menu = container(
            button(
                row![
                    text("Add to Album…").size(13),
                    Space::new().width(Fill),
                    text(shortcut).size(11).color(style::MUTED)
                ]
                .align_y(Alignment::Center)
                .spacing(16),
            )
            .on_press_maybe(
                (!self.config.organization.protected())
                    .then_some(Message::Action(Action::ChooseAlbum)),
            )
            .width(Fill)
            .padding([7, 8])
            .style(style::flat),
        )
        .width(bounds.width)
        .height(bounds.height)
        .padding(4)
        .clip(true)
        .style(style::tooltip);
        let menu = opaque(
            mouse_area(menu)
                .on_right_press(cancel)
                .on_scroll(|_| Message::Action(Action::Cancel)),
        );
        stack![backdrop, pin(menu).position(bounds.position())].into()
    }

    fn dialog<'a>(&'a self, dialog: &'a Dialog) -> Element<'a, Message> {
        let card = match dialog {
            Dialog::PhotoContext { at } => return self.photo_context_menu(*at),
            Dialog::Trash(ids) => self.trash_card(ids),
            Dialog::Export(sheet) => self.export_card(sheet),
            Dialog::Keywords(sheet) => self.keyword_card(sheet),
            Dialog::PasteSpecial(sheet) => self.paste_card(sheet),
            Dialog::Help => self.help_card(),
            Dialog::Unsaved => self.unsaved_card(),
            Dialog::SettingsUnsaved => self.settings_unsaved_card(),
            Dialog::ScanWarnings => self.scan_warnings_card(),
            Dialog::Album(sheet) => return self.organization_overlay(self.album_card(sheet)),
            Dialog::AddToAlbum { query } => {
                return self.organization_overlay(self.add_to_album_card(query));
            }
            Dialog::FolderSettings { root, subfolders } => {
                return self.organization_overlay(self.folder_card(root, *subfolders));
            }
            Dialog::DeleteAlbum(id) => {
                return self.organization_overlay(self.delete_album_card(*id));
            }
        };
        // A card taller than a small window scrolls instead of running off its bottom.
        opaque(
            center(scrollable(card).height(iced::Shrink))
                .padding(16)
                .style(style::backdrop),
        )
    }
}

impl App {
    /// Paste Special: a checkbox per section of the copied edits.
    fn paste_card<'a>(&'a self, sheet: &'a PasteSheet) -> Element<'a, Message> {
        let count = self.selection.len();
        let noun = if count == 1 { "Photo" } else { "Photos" };
        let boxes = Section::ALL.map(|section| {
            checkbox(sheet.sections[section as usize])
                .label(section.title())
                .on_toggle(move |_| Message::PasteSection(section))
                .size(13)
                .text_size(12)
                .into()
        });
        let note: Element<'a, Message> = match sheet.note {
            Some(note) => text(note).size(11).color(style::MUTED).into(),
            None => Space::new().height(0).into(),
        };
        container(
            column![
                text(format!(
                    "Paste Edits onto {} {noun}",
                    crate::app::thousands(count)
                ))
                .size(15),
                Column::with_children(boxes).spacing(6),
                note,
                row![
                    Space::new().width(Fill),
                    button(text("Cancel").size(13))
                        .on_press(Message::Action(Action::Cancel))
                        .padding([5, 14])
                        .style(style::secondary),
                    button(text("Paste").size(13))
                        .on_press(Message::Action(Action::Confirm))
                        .padding([5, 14])
                        .style(style::secondary),
                ]
                .spacing(8),
            ]
            .spacing(12),
        )
        .padding(20)
        .width(360)
        .style(style::dialog)
        .into()
    }

    /// While quitting: what the window waits for, and the ways not to. An export stopping
    /// is deleting its unfinished files, so it cannot be left.
    fn saving_card(&self) -> Element<'_, Message> {
        let (doing, until) = match self.quit() {
            Some(Quit::StoppingExport) => (
                "Stopping the export…".to_owned(),
                "Crema closes once the files in progress are cleaned up.",
            ),
            Some(Quit::Settings) => (
                "Saving albums and settings…".to_owned(),
                "Crema closes once they are saved.",
            ),
            _ => (
                format!("Saving {}…", changes(self.writes_pending())),
                "Crema closes once they are in their sidecars.",
            ),
        };
        let mut buttons = row![Space::new().width(Fill)].spacing(8);
        if self.quit() != Some(Quit::StoppingExport) {
            buttons = buttons.push(quit_anyway_button());
        }
        buttons = buttons.push(plain_button("Don't Quit", Message::Action(Action::Cancel)));
        let card = container(
            column![
                text(doing).size(15),
                text(until).size(12).color(style::MUTED),
                buttons,
            ]
            .spacing(8),
        )
        .padding(20)
        .width(380)
        .style(style::dialog);
        opaque(center(card).style(style::backdrop))
    }

    fn trash_card(&self, ids: &[AssetId]) -> Element<'_, Message> {
        const LISTED: usize = 5;
        let names: Vec<String> = ids
            .iter()
            .filter_map(|&id| self.library.asset(id))
            .map(|asset| asset.primary().name().to_string_lossy().into_owned())
            .collect();
        let mut card = Column::new().spacing(12);
        match names.as_slice() {
            [name] => card = card.push(text(format!("Move {name} to the Trash?")).size(15)),
            _ => {
                let count = crate::app::thousands(names.len());
                let mut list = names[..names.len().min(LISTED)].join("\n");
                if names.len() > LISTED {
                    let more = crate::app::thousands(names.len() - LISTED);
                    list += &format!("\nand {more} more");
                }
                card = card
                    .push(text(format!("Move {count} items to the Trash?")).size(15))
                    .push(text(list).size(12));
            }
        }
        card = card
            .push(
                text("RAW+JPEG pairs go together, with their sidecars.")
                    .size(12)
                    .color(style::MUTED),
            )
            .push(
                row![
                    Space::new().width(Fill),
                    plain_button("Cancel", Message::Action(Action::Cancel)),
                    button(text("Move to Trash").size(13))
                        .on_press(Message::Action(Action::Confirm))
                        .padding([5, 14])
                        .style(style::danger),
                ]
                .spacing(8),
            );
        container(card)
            .padding(20)
            .width(380)
            .style(style::dialog)
            .into()
    }

    fn settings_unsaved_card(&self) -> Element<'_, Message> {
        let reason = self.settings_error.clone().unwrap_or_default();
        container(
            column![
                text("Albums and settings could not be saved").size(15),
                text("Quitting now loses what changed in them since they last saved.")
                    .size(12)
                    .color(style::MUTED),
                text(reason).size(11).color(style::MUTED),
                row![
                    Space::new().width(Fill),
                    quit_anyway_button(),
                    plain_button("Don't Quit", Message::Action(Action::Cancel)),
                    plain_button("Retry", Message::Action(Action::Confirm)),
                ]
                .spacing(8),
            ]
            .spacing(12),
        )
        .padding(20)
        .width(460)
        .style(style::dialog)
        .into()
    }

    /// The changes that could not be saved, each file with its reason.
    fn unsaved_card(&self) -> Element<'_, Message> {
        const LISTED: usize = 8;
        let mut failed: Vec<_> = self
            .saves()
            .failed()
            .map(|u| {
                (
                    u.asset.primary().name().to_string_lossy().into_owned(),
                    u.failure.clone().unwrap_or_default(),
                )
            })
            .collect();
        failed.sort();
        let quitting = self.quit().is_some();
        let headline = format!("{} could not be saved", changes(failed.len()));
        let mut rows: Vec<Element<'_, Message>> = failed
            .iter()
            .take(LISTED)
            .map(|(name, reason)| {
                column![
                    text(name.clone()).size(12),
                    text(reason.clone()).size(11).color(style::MUTED),
                ]
                .into()
            })
            .collect();
        if failed.len() > LISTED {
            rows.push(
                text(format!(
                    "and {} more",
                    crate::app::thousands(failed.len() - LISTED)
                ))
                .size(11)
                .color(style::MUTED)
                .into(),
            );
        }
        let explain = if quitting {
            "Quitting now loses them. Their ratings, flags, keywords, and edits are only in memory."
        } else {
            "Crema keeps retrying. Until then they are only in memory."
        };
        let mut buttons: Vec<Element<'_, Message>> = vec![Space::new().width(Fill).into()];
        if quitting {
            buttons.push(quit_anyway_button());
        }
        let close = if quitting { "Don't Quit" } else { "Close" };
        buttons.push(plain_button(close, Message::Action(Action::Cancel)));
        buttons.push(plain_button("Retry", Message::Retry));
        container(
            column![
                text(headline).size(15),
                text(explain).size(12).color(style::MUTED),
                scrollable(Column::with_children(rows).spacing(6)).height(iced::Shrink),
                Row::with_children(buttons).spacing(8),
            ]
            .spacing(12),
        )
        .padding(20)
        .width(440)
        .max_height(520)
        .style(style::dialog)
        .into()
    }
}

/// `1 change`, `3 changes`.
fn changes(count: usize) -> String {
    let noun = if count == 1 { "change" } else { "changes" };
    format!("{} {noun}", crate::app::thousands(count))
}

fn quit_anyway_button<'a>() -> Element<'a, Message> {
    button(text("Quit Anyway").size(13))
        .on_press(Message::QuitAnyway)
        .padding([5, 14])
        .style(style::danger)
        .into()
}

fn plain_button<'a>(label: &'a str, press: Message) -> Element<'a, Message> {
    button(text(label).size(13))
        .on_press(press)
        .padding([5, 14])
        .style(style::secondary)
        .into()
}

fn photo_context_bounds(at: Point, window: Size) -> Rectangle {
    let margin_x = 4.0_f32.min(window.width.max(0.0) / 2.0);
    let margin_y = 4.0_f32.min(window.height.max(0.0) / 2.0);
    let width = 280.0_f32.min((window.width - 2.0 * margin_x).max(0.0));
    let height = 44.0_f32.min((window.height - 2.0 * margin_y).max(0.0));
    Rectangle {
        x: at
            .x
            .clamp(margin_x, (window.width - width - margin_x).max(margin_x)),
        y: at
            .y
            .clamp(margin_y, (window.height - height - margin_y).max(margin_y)),
        width,
        height,
    }
}

/// What the grid says when it has nothing to show, and what to do about it.
fn empty_grid<'a>(empty: EmptyGrid) -> Element<'a, Message> {
    let (title, hint) = match empty {
        EmptyGrid::FirstRun => (
            "Add a folder to get started",
            "Click Add beside My Folders to choose a folder.",
        ),
        EmptyGrid::EmptyManualAlbum => (
            "This album is empty",
            "Choose photos in All Photos or a folder, then drag them onto this album. Right-click photos for more album options.",
        ),
        EmptyGrid::EmptySmartAlbum => (
            "No photos match these rules",
            "Edit the smart album rules or check the grid filters.",
        ),
        EmptyGrid::Unavailable => (
            "Some photos are unavailable",
            "Open scan warnings to see the paths. Reconnect the folder and refresh.",
        ),
        EmptyGrid::EmptyFolder => (
            "No pictures in this folder",
            "Crema shows RAW, JPEG, PNG, TIFF, and HEIC files.",
        ),
        EmptyGrid::Filtered => (
            "No pictures match",
            "Nothing here passes the filter and the file name search.",
        ),
    };
    let mut body = column![
        text(title).size(15),
        text(hint).size(12).color(style::MUTED),
    ]
    .spacing(6)
    .align_x(Alignment::Center);
    if empty == EmptyGrid::Filtered {
        body = body.push(
            button(text("Clear Filter").size(12))
                .on_press(Message::ClearFilter)
                .padding([4, 12])
                .style(style::secondary),
        );
    }
    center(body).style(style::fill(style::GRID_BG)).into()
}

fn divider<'a>() -> Element<'a, Message> {
    container(Space::new().width(1).height(Fill))
        .style(style::fill(style::DIVIDER))
        .into()
}

fn tool<'a>(label: &str, message: Message) -> Element<'a, Message> {
    button(text(label.to_owned()).size(13))
        .on_press(message)
        .padding([3, 8])
        .style(style::flat)
        .into()
}

/// The mark of compare's pinned picture.
fn pin_badge<'a>() -> Element<'a, Message> {
    container(text("✓ Compare").size(10).color(style::BADGE_TEXT))
        .padding([1, 4])
        .style(style::badge(style::COMPARE))
        .into()
}

fn badge<'a>(label: &str, color: Color) -> Element<'a, Message> {
    container(text(label.to_owned()).size(10).color(color))
        .padding([1, 4])
        .style(style::badge(style::BADGE))
        .into()
}

/// What a cell with no thumbnail says: its format, as `HEIC`.
pub(crate) fn format_label(asset: &Asset) -> String {
    asset
        .primary()
        .path()
        .extension()
        .map(|e| e.to_string_lossy().to_uppercase())
        .unwrap_or_default()
}

/// `name` shortened to `max` characters with an ellipsis in the middle, so both the start
/// (what the search matches) and the extension stay visible.
fn fit(name: &str, max: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max {
        return name.to_owned();
    }
    let keep = max.saturating_sub(1);
    let tail = keep / 2;
    let head = keep - tail;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}

/// The status bar's count of scan warnings, which lists them when pressed.
fn scan_warnings_button<'a>(count: usize) -> Element<'a, Message> {
    let words = match count {
        1 => "1 scan warning".to_owned(),
        n => format!("{} scan warnings", crate::app::thousands(n)),
    };
    button(text(words).size(11).color(style::REJECT))
        .on_press(Message::ShowScanWarnings)
        .padding([2, 6])
        .style(style::flat)
        .into()
}

/// Logical pixels an average character of the status bar's 11 pt text takes.
const STATUS_CHAR_W: f32 = 6.2;
/// The trash button, the bar's padding and gaps, and the notice's own padding.
const STATUS_CHROME_W: f32 = 62.0;

/// What the notice on the status bar's right has to itself, in a bar `width` wide around
/// the centered `status`.
fn status_side_width(width: f32, status: &str) -> f32 {
    let center = status.chars().count() as f32 * STATUS_CHAR_W;
    ((width - center) / 2.0 - STATUS_CHROME_W).max(0.0)
}

/// `words` cut with an ellipsis to fit `room` logical pixels of status bar text. The whole
/// text stays in the notice's tooltip.
fn clipped(words: &str, room: f32) -> String {
    let fits = (room / STATUS_CHAR_W) as usize;
    if words.chars().count() <= fits {
        return words.to_owned();
    }
    let kept: String = words.chars().take(fits.saturating_sub(1)).collect();
    format!("{}…", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use super::{clipped, fit, photo_context_bounds, status_side_width};

    #[test]
    fn long_names_keep_their_start_and_extension() {
        assert_eq!(fit("DSC00012.ARW", 20), "DSC00012.ARW");
        assert_eq!(fit("DSC00012.ARW", 12), "DSC00012.ARW");
        assert_eq!(
            fit("142FF6AC-9905-441F-87A0-35D16AFAF.HEIC", 21),
            "142FF6AC-9…6AFAF.HEIC"
        );
        assert_eq!(fit("abcdefgh", 5).chars().count(), 5);
        assert_eq!(fit("abcdefgh", 1), "…");
    }

    #[test]
    fn a_notice_is_cut_to_the_room_it_has_and_only_then() {
        assert_eq!(clipped("Select two", 200.0), "Select two");
        let cut = clipped("Select two or more pictures to compare", 62.0);
        assert_eq!(cut, "Select tw…");
        assert_eq!(clipped("Select", 0.0), "…");
    }

    #[test]
    fn a_640_pixel_window_leaves_the_notice_room_beside_the_status() {
        let status = "Item 3 of 1,507; 1 Selected; Sort: Name ↑";
        let room = status_side_width(640.0, status);
        assert!(room > 60.0 && room < 200.0, "{room}");
        assert!(status_side_width(100.0, status) == 0.0);
    }
    #[test]
    fn the_photo_context_menu_fits_at_window_edges_and_in_tiny_windows() {
        for window in [
            iced::Size::new(800.0, 600.0),
            iced::Size::new(100.0, 25.0),
            iced::Size::new(1.0, 1.0),
        ] {
            for at in [
                iced::Point::ORIGIN,
                iced::Point::new(window.width, window.height),
            ] {
                let bounds = photo_context_bounds(at, window);
                assert!(bounds.x >= 0.0 && bounds.y >= 0.0);
                assert!(bounds.x + bounds.width <= window.width);
                assert!(bounds.y + bounds.height <= window.height);
            }
        }
    }
}
