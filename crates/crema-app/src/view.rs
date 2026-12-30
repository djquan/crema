use std::borrow::Cow;
use std::path::Path;
use std::time::Duration;

use crema_core::{Asset, AssetId, Direction, Flag, SortKey};
use crema_library::{ActiveSource, AlbumKind};
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Row, Space, button, center, checkbox, column, container, image, mouse_area, opaque,
    pick_list, pin, row, scrollable, slider, stack, text, text_input, tooltip,
};
use iced::{Alignment, Color, ContentFit, Element, Fill, Point, Rectangle, Size, Theme};

use crate::app::recovering::Recorded;
use crate::app::{
    AlbumUndo, App, Ask, Dialog, EditChoice, EmptyGrid, Message, PasteSheet, Quit, Route, RuleFlag,
    RuleRating, SIDEBAR_W, STATUS_H, SortChoice, TOOLBAR_H, Thumb, TypeChoice,
};
use crate::grid::{self, GAP, LABEL, Layout, PADDING};
use crate::keymap::{self, Action};
use crate::panel::Section;
use crate::style;
use crate::viewer::Side;
use crate::widget::{
    album_pointer, album_target, photo_press, scrolled_to, virtual_rows, watch_text_focus,
};

mod compare;
mod cull;
mod editor;
mod keywords;
mod organization;
mod people;
mod presets;
mod recovered;
mod settings;
mod sheet;
mod title;

/// The grid's scrollable, which `Effect::ScrollTo` moves.
pub const GRID: &str = "grid";
pub const HELP: &str = "help";
pub const SEARCH: &str = "search";
pub const ALBUM_SEARCH: &str = "album-search";
pub const ALBUM_NAME: &str = "album-name";
pub const PRESET_NAME: &str = "preset-name";

fn tile_row(row: Row<'_, Message>, height: f32) -> Element<'_, Message> {
    // Iced draws a stack's overlays in separate layers. One clip per row lets the
    // software renderer repaint moving pictures, badges and labels together.
    stack![
        Space::new().width(Fill).height(height),
        row.spacing(GAP).height(height)
    ]
    .clip(true)
    .into()
}

impl App {
    pub fn view(&self) -> Element<'_, Message> {
        let content = match &self.route {
            Route::Grid => column![self.filter_bar(), self.grid()].into(),
            Route::Viewer(viewer) => self.viewer_page(viewer),
            Route::Compare(compare) => self.compare_page(compare),
            Route::People(page) => self.people_view(page),
            Route::Cull => self.bursts_view(),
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
                        button(text("Cancel").size(13))
                            .on_press(Message::Action(Action::Cancel))
                            .padding([5, 14])
                            .style(style::secondary),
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
            photo_press(
                watch_text_focus(page, Message::TextFocus),
                |message| match message {
                    Message::CellPressed(id) | Message::CellContextCandidate(id) => Some(*id),
                    _ => None,
                },
                |asset, at| Message::PhotoContext { asset, at },
                Message::CellOpened,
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
                text("▭").size(12).color(style::HIGHLIGHT).width(12),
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
                    .style(style::folder(
                        self.folder_index() == Some(index) && self.people_page().is_none(),
                    )),
                tip(root.path.display().to_string()),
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
                tip(format!("Settings for {name}")),
                tooltip::Position::Right,
            );
            row![entry, settings]
                .spacing(2)
                .align_y(Alignment::Center)
                .into()
        });
        let albums = self.config.organization.albums.iter().map(|album| {
            let smart = matches!(album.kind, AlbumKind::Smart { .. });
            let open =
                self.source == Some(ActiveSource::Album(album.id)) && self.people_page().is_none();
            let target = self.dragging_to_album() && self.album_drag_target() == Some(album.id);
            let mark = if open { style::TEXT } else { style::MUTED };
            let mut label = row![
                text(if smart { "◇" } else { "▣" })
                    .size(12)
                    .color(mark)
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
                label = label.push(text("Smart").size(10).color(mark).width(28));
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
                tip(album.name.clone()),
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
                tip(format!("Edit {}", album.name)),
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
                .style(style::folder(
                    self.source == Some(ActiveSource::AllPhotos)
                        && self.recognition.who.is_none()
                        && self.people_page().is_none(),
                ))
                .padding([5, 8]),
            self.people_rows(),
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
        let mut footer = column![row![
            button(text("Refresh").size(12))
                .on_press(Message::Refresh)
                .style(style::flat),
            Space::new().width(Fill),
            button(text("Settings").size(12))
                .on_press(Message::Recognize(Ask::OpenSettings))
                .style(style::flat),
        ],]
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
        let undo = self.album_undo().and_then(|undo| match undo {
            AlbumUndo::Removed(removed) => {
                self.config.organization.album(removed.album).map(|album| {
                    (
                        "Undo Remove from Album",
                        format!("Restore removed photos to {}", album.name),
                    )
                })
            }
            AlbumUndo::Repaired(repaired) => {
                let photos = repaired.photos();
                Some((
                    "Undo Album Repair",
                    format!(
                        "Put {photos} {} back where the albums had {}",
                        if photos == 1 { "photo" } else { "photos" },
                        if photos == 1 { "it" } else { "them" },
                    ),
                ))
            }
        });
        if let Some((label, tip)) = undo {
            footer = footer.push(tooltip(
                button(text(label).size(11))
                    .on_press_maybe(
                        (!protected && self.album_drag.is_none() && self.dialog.is_none())
                            .then_some(Message::UndoAlbumChange),
                    )
                    .style(style::flat),
                text(tip).size(11),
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
            Route::Grid => match self.recognition.who {
                Some(who) => self.who_name(who),
                None => folder.unwrap_or_else(|| "Crema".into()),
            },
            Route::People(_) => "People & Pets".into(),
            Route::Cull => "Bursts".into(),
            Route::Viewer(viewer) => match (self.library.asset(viewer.asset), viewer.side) {
                (Some(Asset::Pair { jpeg, .. }), Side::Jpeg) => {
                    jpeg.name().to_string_lossy().into_owned()
                }
                (Some(asset), _) => asset.primary().name().to_string_lossy().into_owned(),
                (None, _) => String::new(),
            },
            Route::Compare(compare) => format!(
                "{}  |  {}",
                self.photo_name(compare.left.asset),
                self.photo_name(compare.right.asset)
            ),
        }
    }

    fn photo_name(&self, id: AssetId) -> String {
        self.library
            .asset(id)
            .map(|a| a.primary().name().to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn toolbar_title(&self) -> Element<'static, Message> {
        use title::{Place::Toolbar, label};
        let below = tooltip::Position::Bottom;
        if let Some(compare) = self.compare() {
            let left = self.photo_name(compare.left.asset);
            let right = self.photo_name(compare.right.asset);
            let full = format!("{left}  |  {right}");
            let place = title::pair(&left, &right);
            let names = row![
                label(left.into(), place),
                text("|").size(12).color(style::MUTED),
                label(right.into(), place)
            ]
            .spacing(4)
            .align_y(Alignment::Center);
            tooltip(names, tip(full), below).into()
        } else {
            let title = self.title();
            tooltip(label(title.clone().into(), Toolbar), tip(title), below).into()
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
            Route::Viewer(_) | Route::Compare(_) | Route::Cull => {
                tool("‹ Grid", Action::Close, tooltip::Position::Bottom)
            }
            Route::People(page) => {
                let label = if page.open.is_some() {
                    "‹ Everyone"
                } else {
                    "‹ Grid"
                };
                tool(label, Action::Close, tooltip::Position::Bottom)
            }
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
        let below = tooltip::Position::Bottom;
        let room = Room::of(self.main_width());
        let cropping = self.viewer().is_some_and(|v| v.crop.is_some());
        let mut bar = row![
            tool("◧", Action::ToggleSidebar, below),
            back,
            self.toolbar_title(),
        ]
        .spacing(if self.compare().is_some() && room == Room::Little {
            4
        } else {
            8
        })
        .align_y(Alignment::Center);
        if self.people_page().is_some() {
            return toolbar_strip(bar.push(tool("?", Action::Help, below)));
        }
        if self.bursts_page() {
            bar = bar
                .push(action_button(
                    "Undo",
                    Action::UndoChange,
                    self.can_undo_here(),
                ))
                .push(action_button(
                    "Redo",
                    Action::RedoChange,
                    self.can_redo_here(),
                ));
            return toolbar_strip(bar.push(tool("?", Action::Help, below)));
        }
        if room >= Room::Some && self.compare().is_none() {
            let two = self.selection.len() > 1 && !cropping;
            bar = bar.push(action_button("Compare", Action::ToggleCompare, two));
        }
        let any = self.selection.len() > 0 && !cropping;
        bar = bar.push(action_button("Export…", Action::Export, any));
        if room >= Room::Some && matches!(self.route, Route::Grid) {
            bar = bar.push(action_button("Bursts", Action::ShowBursts, true));
        }
        if room == Room::Plenty {
            bar = bar.push(text("Sort").size(12).color(style::MUTED));
        }
        bar = bar
            .push(
                pick_list(
                    &SortChoice::ALL[..],
                    Some(SortChoice(query.sort)),
                    Message::Sort,
                )
                .text_size(12)
                .padding([3, 8]),
            )
            .push(tool(arrow, Action::ReverseSort, below));
        if matches!(self.route, Route::Grid) {
            bar = bar.push(tool("−", Action::Smaller, below));
            if room == Room::Plenty {
                bar = bar.push(size);
            }
            bar = bar.push(tool("+", Action::Larger, below));
        }
        toolbar_strip(bar.push(tool("?", Action::Help, below)))
    }

    fn filter_bar(&self) -> Element<'_, Message> {
        let query = &self.config.last_query;
        let shows_all = !query.filters_metadata()
            && query.file_type.is_none()
            && query.name_contains.is_empty()
            && self.recognition.who.is_none();
        let clear: Element<'_, Message> = if shows_all {
            Space::new().width(0).into()
        } else {
            tool(
                if self.split_filters() {
                    "Clear"
                } else {
                    "Clear Filter"
                },
                Action::ClearFilter,
                tooltip::Position::Bottom,
            )
        };
        let filters = row![
            self.recognition.who.map(|who| {
                let name = self.who_name(who);
                let room = if self.split_filters() {
                    self.main_width() - 450.0
                } else {
                    self.main_width() - 855.0
                };
                let words = format!("{}  ✕", clipped(&name, room));
                hinted(
                    small_button(&words, Some(Message::Recognize(Ask::Show(None)))),
                    format!("Photos of {name}"),
                    tooltip::Position::Bottom,
                )
            }),
            Space::new().width(Fill),
            clear,
            self.keyword_filter(),
            pick_list(
                EditChoice::ALL,
                query.edited.map(|value| EditChoice(Some(value))),
                Message::FilterEdits,
            )
            .placeholder("Edits")
            .text_size(12)
            .padding([3, 8]),
            pick_list(
                &TypeChoice::ALL[..],
                Some(TypeChoice(query.file_type)),
                Message::FileType
            )
            .text_size(12)
            .padding([3, 8]),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let ratings = pick_list(
            RuleRating::ALL,
            Some(RuleRating::from_filter(query.rating)),
            Message::FilterRating,
        )
        .text_size(12)
        .padding([3, 8]);
        let flags = pick_list(
            RuleFlag::ALL,
            Some(RuleFlag::from_flag(query.flag)),
            Message::FilterFlag,
        )
        .text_size(12)
        .padding([3, 8]);
        let search = text_input("File Name", &query.name_contains)
            .id(SEARCH)
            .on_input(Message::Search)
            .size(12)
            .padding([4, 8])
            .style(style::search);
        let bar: Element<'_, Message> = if self.split_filters() {
            column![
                filters,
                row![ratings, flags, search]
                    .spacing(8)
                    .align_y(Alignment::Center)
            ]
            .spacing(6)
            .into()
        } else {
            filters
                .push(ratings)
                .push(flags)
                .push(search.width(170))
                .into()
        };
        container(bar)
            .height(self.filter_bar_height())
            .width(Fill)
            .padding([0, 10])
            .align_y(Alignment::Center)
            .style(style::fill(style::FILTER_BAR))
            .into()
    }

    /// Build the visible rows and one screen on either side.
    fn grid(&self) -> Element<'_, Message> {
        if let Some(empty) = self.empty_grid() {
            return self.nothing_shown(empty);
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
        let tiles = built.clone().map(|r| {
            let start = r * layout.columns;
            let cells = shown[start..(start + layout.columns).min(count)]
                .iter()
                .map(|&id| self.cell(id, &layout));
            let row = Row::with_children(cells).padding([0.0, PADDING]);
            tile_row(row, layout.row_h)
        });
        let cells = scrollable(virtual_rows(built, tiles, above, below))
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

    /// What the grid says when it has nothing to show, and the buttons that help.
    fn nothing_shown(&self, empty: EmptyGrid) -> Element<'_, Message> {
        let (title, hint) = match empty {
            EmptyGrid::FirstRun => (
                "Add a folder to get started",
                "Crema shows the photos where they are and never changes an original.",
            ),
            EmptyGrid::EmptyManualAlbum => (
                "This album is empty",
                "Drag photos onto it, or right-click them and choose Add to Album.",
            ),
            EmptyGrid::EmptySmartAlbum => (
                "No photos match these rules",
                "Edit the rules, or refresh after adding photos.",
            ),
            EmptyGrid::Unavailable => (
                "Some photos are unavailable",
                "Reconnect the folder, then refresh.",
            ),
            EmptyGrid::EmptyFolder => (
                "No pictures in this folder",
                "Crema shows RAW, JPEG, PNG, TIFF, and HEIC files.",
            ),
            EmptyGrid::Filtered => {
                let hint = match self.config.organization.kind_for(self.source.as_ref()) {
                    Some(AlbumKind::Smart { rules }) => {
                        match (rules.edited, self.config.last_query.edited) {
                            (Some(true), Some(false)) => "This album only includes edited photos.",
                            (Some(false), Some(true)) => {
                                "This album only includes unedited photos."
                            }
                            _ => "Clear the grid filters to see every photo in this album.",
                        }
                    }
                    _ => "Try a different search or clear the filters.",
                };
                ("No pictures match", hint)
            }
        };
        let add = (!self.picking_folder).then_some(Message::PickFolder);
        let all = Message::SelectSource(ActiveSource::AllPhotos);
        let help = |words: &'static str, press: Option<Message>, look: ButtonLook| {
            button(text(words).size(12))
                .on_press_maybe(press)
                .padding([5, 14])
                .style(look)
        };
        let buttons = match empty {
            EmptyGrid::FirstRun => row![help("Add Folder…", add, style::primary)],
            EmptyGrid::EmptyManualAlbum => {
                row![help("Browse All Photos", Some(all), style::secondary)]
            }
            EmptyGrid::EmptySmartAlbum => {
                let edit = match self.source {
                    Some(ActiveSource::Album(id)) => Some(Message::EditAlbum(id)),
                    _ => None,
                };
                row![help("Edit Rules…", edit, style::secondary)]
            }
            EmptyGrid::Unavailable => row![
                help(
                    "Show Warnings",
                    Some(Message::ShowScanWarnings),
                    style::secondary
                ),
                help("Refresh", Some(Message::Refresh), style::secondary),
            ],
            EmptyGrid::EmptyFolder => {
                row![help("Refresh", Some(Message::Refresh), style::secondary)]
            }
            EmptyGrid::Filtered => row![help(
                "Clear Filter",
                Some(Message::ClearFilter),
                style::secondary
            )],
        };
        let body = column![
            text(title).size(15),
            text(hint).size(12).color(style::MUTED),
            Space::new().height(4),
            buttons.spacing(8),
        ]
        .spacing(6)
        .align_x(Alignment::Center);
        center(body).style(style::fill(style::GRID_BG)).into()
    }

    fn thumbnail(&self, id: AssetId) -> Option<Element<'static, Message>> {
        let thumb = self.thumbs.picture(&id)?;
        Some(
            image(thumb.handle.clone())
                .content_fit(ContentFit::Contain)
                .width(Fill)
                .height(Fill)
                .into(),
        )
    }

    fn cell(&self, id: AssetId, layout: &Layout) -> Element<'_, Message> {
        let Some(asset) = self.library.asset(id) else {
            return Space::new().width(layout.cell_w).into();
        };
        let meta = self.library.meta(id);
        let selected = self.selection.contains(id);
        let picture = if let Some(image) = self.thumbnail(id) {
            image
        } else if let Some(Thumb::Failed { reason, .. }) = self.thumbs.get(&id) {
            tooltip(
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
            .into()
        } else {
            Space::new().into()
        };

        let mut left: Vec<Element<'_, Message>> = Vec::new();
        if matches!(asset, Asset::Pair { .. }) {
            left.push(badge("R+J", Badge::Plain));
        }
        if self.pinned() == Some(id) {
            left.push(pin_badge());
        }
        if meta.is_some_and(|m| m.edits.any_enabled()) {
            left.push(badge("✎", Badge::Plain));
        }
        match meta.map(|m| m.flag) {
            Some(Flag::Picked) => left.push(badge("⚑", Badge::Picked)),
            Some(Flag::Rejected) => left.push(badge("✕", Badge::Bad)),
            _ => {}
        }
        if let Some(reason) = self.warned.get(&id) {
            left.push(
                tooltip(
                    badge("!", Badge::Bad),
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
                    badge("Edits locked", Badge::Plain),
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
                    badge("Unsaved", Badge::Bad),
                    container(text(reason.to_owned()).size(11))
                        .padding(6)
                        .style(style::tooltip),
                    tooltip::Position::FollowCursor,
                )
                .into(),
            );
        }
        let stars = meta.map_or(0, |m| m.rating.stars());
        let mut preview = stack![
            container(picture)
                .padding(5)
                .width(Fill)
                .height(layout.tile_h)
        ];
        // Each overlay creates a separate renderer layer, even an empty one.
        if !left.is_empty() || stars > 0 {
            let mut badges = row![
                Row::with_children(left).spacing(3),
                Space::new().width(Fill)
            ];
            if stars > 0 {
                badges = badges.push(badge(&format!("{stars}★"), Badge::Plain));
            }
            preview = preview.push(badges.padding(7));
        }

        if self.config.last_query.sort == SortKey::FileSize
            && let Some(meta) = meta
        {
            preview = preview.push(
                container(badge(&crate::viewer::file_size(meta.size), Badge::Plain))
                    .align_right(Fill)
                    .align_bottom(Fill)
                    .padding(7),
            );
        }

        let name = title::label(asset.primary().name().to_string_lossy(), title::Place::Tile);
        let tile = container(column![
            preview,
            container(name)
                .center_x(Fill)
                .padding([0, 6])
                .height(LABEL)
                .clip(true),
        ])
        .width(layout.cell_w)
        .height(layout.tile_h + LABEL)
        .style(style::tile(selected));
        mouse_area(tile)
            .on_press(Message::CellPressed(id))
            .on_right_press(Message::CellContextCandidate(id))
            .into()
    }

    fn short_status(&self) -> String {
        let selected = self.selection.len();
        if selected > 1 {
            return format!("{} selected", crate::app::thousands(selected));
        }
        let count = self.library.shown().len();
        match self
            .selection
            .focus()
            .and_then(|id| self.library.position(id))
        {
            Some(i) => format!(
                "{} of {}",
                crate::app::thousands(i + 1),
                crate::app::thousands(count)
            ),
            None => photos(count),
        }
    }

    fn status_activity(&self) -> String {
        if let Some(words) = self.album_drag_words() {
            words
        } else if self.recognition.deleting {
            settings::DELETING.to_owned()
        } else if let Some(Quit::Saving) = self.quit() {
            format!("Saving {}…", changes(self.writes_pending()))
        } else if !self.scan_done() {
            let scanning = format!("Scanning… {}", crate::app::thousands(self.library.total()));
            let words: Vec<String> = [scanning]
                .into_iter()
                .chain(self.measuring_words())
                .collect();
            words.join("; ")
        } else if let Some(words) = self.measuring_words() {
            words
        } else if self.recognition.is_looking() || self.recognition.download.is_some() {
            self.recognition_words().unwrap_or_default()
        } else {
            String::new()
        }
    }

    fn status_notice(&self) -> Option<(String, Color, Option<Message>)> {
        match (self.unsaved_notice(), &self.notice) {
            (Some(unsaved), _) => Some((unsaved, style::REJECT, Some(Message::ShowUnsaved))),
            (None, Some(said)) => Some((
                said.words.clone(),
                style::severity(said.severity),
                Some(Message::DismissNotice),
            )),
            (None, None) => match (self.recovered_notice(), self.unavailable_notice()) {
                (Some(words), _) => {
                    let color = style::severity(crate::app::Severity::Warning);
                    Some((words, color, Some(Message::ShowRecovered)))
                }
                (None, Some(words)) => Some((words, style::REJECT, None)),
                (None, None) => None,
            },
        }
    }

    fn status_bar(&self) -> Element<'_, Message> {
        let activity = self.status_activity();
        let warned = activity.is_empty() && !self.scan_warnings.is_empty();
        let left = warned || !activity.is_empty();
        let notice = self.status_notice();
        let compact = self.main_width() < 740.0 && (left || notice.is_some());
        let share = !compact || left;
        let status = if compact {
            self.short_status()
        } else {
            self.status()
        };
        let room = status_side_width(self.main_width(), &status, share);
        let status: Element<'_, Message> = if compact {
            tooltip(
                text(status).size(11),
                tip(self.status()),
                tooltip::Position::Top,
            )
            .into()
        } else {
            text(status).size(11).color(style::TEXT).into()
        };
        let right_width = if compact && notice.is_none() {
            iced::Shrink
        } else {
            Fill
        };
        let right: Element<'_, Message> = match notice {
            Some((words, color, press)) => tooltip(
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
            .into(),
            None => Space::new().width(0).into(),
        };
        container(
            row![
                container(if warned {
                    scan_warnings_button(self.scan_warnings.len())
                } else {
                    text(activity)
                        .size(11)
                        .wrapping(Wrapping::None)
                        .color(style::MUTED)
                        .into()
                })
                .width(if share { Fill } else { iced::Shrink })
                .clip(true),
                status,
                container(
                    row![right, tool("🗑", Action::Trash, tooltip::Position::Top)]
                        .spacing(6)
                        .align_y(Alignment::Center)
                )
                .width(right_width)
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

    /// What the photo menu offers, in groups, and whether each can be done now.
    fn photo_menu(&self) -> [Vec<(&'static str, Action, bool)>; 4] {
        let copied = self.clipboard.is_some();
        let albums = !self.config.organization.protected();
        [
            vec![
                ("Open", Action::Open, true),
                ("Compare", Action::ToggleCompare, self.selection.len() > 1),
            ],
            vec![
                ("Copy Edits", Action::CopyEdits, true),
                ("Paste Edits", Action::PasteEdits, copied),
                ("Paste Special…", Action::PasteSpecial, copied),
                ("Presets…", Action::Presets, true),
                ("Rotate Left", Action::Rotate { clockwise: false }, true),
                ("Rotate Right", Action::Rotate { clockwise: true }, true),
            ],
            vec![
                ("Add to Album…", Action::ChooseAlbum, albums),
                ("Keywords…", Action::EditKeywords, true),
                ("Export…", Action::Export, true),
            ],
            vec![("Move to Trash…", Action::Trash, true)],
        ]
    }

    fn photo_context_menu(&self, at: Point) -> Element<'_, Message> {
        let cancel = Message::Action(Action::Cancel);
        let backdrop = opaque(
            mouse_area(Space::new().width(Fill).height(Fill))
                .on_press(cancel.clone())
                .on_right_press(cancel.clone())
                .on_scroll(move |_| Message::Action(Action::Cancel)),
        );
        let groups = self.photo_menu();
        let bounds = photo_context_bounds(at, self.window, menu_height(&groups));
        let mut items = Column::new();
        for (index, group) in groups.into_iter().enumerate() {
            if index > 0 {
                items = items.push(
                    container(
                        container(Space::new().width(Fill).height(1))
                            .style(style::fill(style::MENU_RULE)),
                    )
                    .padding([4, 8]),
                );
            }
            for (words, action, enabled) in group {
                let keys = keymap::shortcut(action).unwrap_or_default();
                let keys_color = if enabled {
                    style::MUTED
                } else {
                    style::DISABLED
                };
                items = items.push(
                    button(
                        row![
                            text(words).size(13),
                            Space::new().width(Fill),
                            text(keys).size(11).color(keys_color)
                        ]
                        .align_y(Alignment::Center)
                        .spacing(16),
                    )
                    .on_press_maybe(enabled.then_some(Message::Action(action)))
                    .width(Fill)
                    .height(MENU_ITEM_H)
                    .padding([4, 8])
                    .style(style::flat),
                );
            }
        }
        let menu = container(items)
            .width(bounds.width)
            .height(bounds.height)
            .padding(MENU_PADDING)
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
            Dialog::FilterKeywords(filter) => self.keyword_filter_card(filter),
            Dialog::PasteSpecial(sheet) => self.paste_card(sheet),
            Dialog::Presets(sheet) => self.preset_card(sheet),
            Dialog::Help => self.help_card(),
            Dialog::Settings => self.settings_card(),
            Dialog::Unsaved => self.unsaved_card(),
            Dialog::SettingsUnsaved => self.settings_unsaved_card(),
            Dialog::ScanWarnings(page) => self.scan_warnings_card(*page),
            Dialog::Recovered => self.recovered_card(),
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
                        .style(style::primary),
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
            Some(Quit::Recording) => (
                format!("Keeping a record of {}…", changes(self.saves().len())),
                "Crema closes once it has one, and saves them the next time it starts.",
            ),
            Some(Quit::Settings) => (
                "Saving albums and settings…".to_owned(),
                "Crema closes once they are saved.",
            ),
            Some(Quit::Saving) if self.recognition.deleting => (
                settings::DELETING.to_owned(),
                "Crema closes once cleanup and saving finish.",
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

    /// Only the details scroll. The title and choices stay in view even for a long error.
    fn save_notice<'a>(
        &self,
        width: f32,
        title: String,
        details: Column<'a, Message>,
        choices: Row<'a, Message>,
    ) -> Element<'a, Message> {
        let height = (self.window.height - 32.0).clamp(160.0, 520.0);
        // Leave room for the title, buttons, gaps and card padding.
        let details = container(scrollable(details).height(iced::Shrink).spacing(4))
            .max_height(height - 112.0);
        container(column![text(title).size(15), details, choices.spacing(8)].spacing(12))
            .padding(20)
            .width(width)
            .style(style::dialog)
            .into()
    }

    fn settings_unsaved_card(&self) -> Element<'_, Message> {
        let reason = self.settings_error.clone().unwrap_or_default();
        self.save_notice(
            460.0,
            "Albums and settings could not be saved".to_owned(),
            column![
                text("Quitting now loses what changed in them since they last saved.")
                    .size(12)
                    .color(style::MUTED),
                text(reason)
                    .size(11)
                    .wrapping(Wrapping::WordOrGlyph)
                    .color(style::MUTED),
            ]
            .spacing(12),
            row![
                Space::new().width(Fill),
                quit_anyway_button(),
                plain_button("Don't Quit", Message::Action(Action::Cancel)),
                plain_button("Retry", Message::Action(Action::Confirm)),
            ],
        )
    }

    /// The changes that could not be saved, each file with its reason.
    fn unsaved_card(&self) -> Element<'_, Message> {
        const LISTED: usize = 8;
        let quitting = self.quit().is_some();
        let mut failed: Vec<_> = self.saves().failed().map(unsaved_label).collect();
        if quitting {
            if self.saves().pending() > 0 {
                failed.extend(
                    self.saves()
                        .pending_photos()
                        .map(|path| unsaved_label((path, "still being saved"))),
                );
            }
            failed.extend(self.recovering().at_risk().map(unsaved_label));
        }
        let count = failed.len();
        if count > LISTED {
            failed.select_nth_unstable(LISTED);
            failed.truncate(LISTED);
        }
        failed.sort_unstable();
        let headline = format!("{} not saved", changes(count));
        let mut rows: Vec<Element<'_, Message>> = failed
            .into_iter()
            .map(|(name, reason)| {
                column![
                    text(name).size(12).wrapping(Wrapping::WordOrGlyph),
                    text(reason)
                        .size(11)
                        .wrapping(Wrapping::WordOrGlyph)
                        .color(style::MUTED),
                ]
                .into()
            })
            .collect();
        if count > LISTED {
            rows.push(
                text(format!(
                    "and {} more",
                    crate::app::thousands(count - LISTED)
                ))
                .size(11)
                .color(style::MUTED)
                .into(),
            );
        }
        let explain = match (self.recovering().recorded(), quitting) {
            (Recorded::Yes, true) => {
                "Crema has a record of them, and tries again the next time it starts.".to_owned()
            }
            (Recorded::Yes, false) => "Crema keeps retrying, also after it was closed.".to_owned(),
            (Recorded::Pending, _) => "Crema is still writing down a record of them.".to_owned(),
            (Recorded::No(reason), true) => {
                format!("Quitting now loses them. Crema could not keep a record of them: {reason}.")
            }
            (Recorded::No(reason), false) => {
                format!("Crema keeps retrying. Until then they are only in memory: {reason}.")
            }
        };
        let mut buttons: Vec<Element<'_, Message>> = vec![Space::new().width(Fill).into()];
        if quitting {
            buttons.push(quit_anyway_button());
        }
        let close = if quitting { "Don't Quit" } else { "Close" };
        buttons.push(plain_button(close, Message::Action(Action::Cancel)));
        buttons.push(plain_button("Retry", Message::Retry));
        self.save_notice(
            440.0,
            headline,
            column![
                text(explain)
                    .size(12)
                    .wrapping(Wrapping::WordOrGlyph)
                    .color(style::MUTED),
                Column::with_children(rows).spacing(6),
            ]
            .spacing(12),
            Row::with_children(buttons),
        )
    }
}

fn unsaved_label<'a>((photo, reason): (&'a Path, &'a str)) -> (Cow<'a, str>, &'a str) {
    let name = photo.file_name().unwrap_or(photo.as_os_str());
    (name.to_string_lossy(), reason)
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

const MENU_ITEM_H: f32 = 28.0;
const MENU_RULE_H: f32 = 9.0;
const MENU_PADDING: f32 = 4.0;

fn menu_height<T>(groups: &[Vec<T>]) -> f32 {
    let items: usize = groups.iter().map(Vec::len).sum();
    let rules = groups.len().saturating_sub(1);
    items as f32 * MENU_ITEM_H + rules as f32 * MENU_RULE_H + 2.0 * MENU_PADDING
}

fn photo_context_bounds(at: Point, window: Size, height: f32) -> Rectangle {
    let margin_x = 4.0_f32.min(window.width.max(0.0) / 2.0);
    let margin_y = 4.0_f32.min(window.height.max(0.0) / 2.0);
    let width = 280.0_f32.min((window.width - 2.0 * margin_x).max(0.0));
    let height = height.min((window.height - 2.0 * margin_y).max(0.0));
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

fn divider<'a>() -> Element<'a, Message> {
    container(Space::new().width(1).height(Fill))
        .style(style::fill(style::DIVIDER))
        .into()
}

/// How much the toolbar can show beside the title.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Room {
    Little,
    Some,
    Plenty,
}

impl Room {
    fn of(width: f32) -> Room {
        if width >= 760.0 {
            Room::Plenty
        } else if width >= 520.0 {
            Room::Some
        } else {
            Room::Little
        }
    }
}

type ButtonLook = fn(&Theme, button::Status) -> button::Style;

/// A chromeless button for `action`, whose tooltip says what it does and its shortcut.
fn toolbar_strip<'a>(bar: Row<'a, Message>) -> Element<'a, Message> {
    container(bar)
        .height(TOOLBAR_H)
        .width(Fill)
        .padding([0, 10])
        .align_y(Alignment::Center)
        .style(style::fill(style::CHROME))
        .into()
}

fn tool<'a>(label: &str, action: Action, side: tooltip::Position) -> Element<'a, Message> {
    let button = button(text(label.to_owned()).size(13))
        .on_press(Message::Action(action))
        .padding([4, 8])
        .style(style::flat);
    hinted(button, keymap::tip(action), side)
}

/// A toolbar button with words on it.
fn action_button<'a>(label: &'a str, action: Action, enabled: bool) -> Element<'a, Message> {
    let button = button(text(label).size(12))
        .on_press_maybe(enabled.then_some(Message::Action(action)))
        .padding([4, 10])
        .style(style::secondary);
    hinted(button, keymap::tip(action), tooltip::Position::Bottom)
}

fn small_button<'a>(label: &str, message: Option<Message>) -> Element<'a, Message> {
    button(text(label.to_owned()).size(12))
        .on_press_maybe(message)
        .padding([4, 8])
        .style(style::secondary)
        .into()
}

/// `1 photo`, or `2,000 photos`.
fn photos(count: usize) -> String {
    match count {
        1 => "1 photo".into(),
        n => format!("{} photos", crate::app::thousands(n)),
    }
}

/// `content` with `words` beside it once the pointer has rested there.
fn hinted<'a>(
    content: impl Into<Element<'a, Message>>,
    words: String,
    side: tooltip::Position,
) -> Element<'a, Message> {
    tooltip(content, tip(words), side)
        .delay(Duration::from_millis(400))
        .gap(4)
        .into()
}

fn tip(words: String) -> Element<'static, Message> {
    container(text(words).size(11).wrapping(Wrapping::WordOrGlyph))
        .max_width(280)
        .max_height(160)
        .clip(true)
        .padding(8)
        .style(style::tooltip)
        .into()
}

/// The mark of compare's pinned picture.
fn pin_badge<'a>() -> Element<'a, Message> {
    container(text("✓ Compare").size(10).color(style::BADGE_TEXT))
        .padding([1, 4])
        .style(style::badge(style::COMPARE))
        .into()
}

#[derive(Clone, Copy)]
enum Badge {
    Plain,
    Picked,
    Bad,
}

fn badge<'a>(label: &str, kind: Badge) -> Element<'a, Message> {
    let (background, words) = match kind {
        Badge::Plain => (style::BADGE, style::BADGE_TEXT),
        Badge::Picked => (style::PICK, style::BADGE_TEXT),
        Badge::Bad => (style::DANGER, Color::WHITE),
    };
    container(text(label.to_owned()).size(10).color(words))
        .padding([1, 4])
        .style(style::badge(background))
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
    if max == 0 {
        return String::new();
    }
    if name.len() <= max || name.chars().nth(max).is_none() {
        return name.to_owned();
    }
    let keep = max.saturating_sub(1);
    // Leave at least the first letter, then favor the last four frame digits.
    let tail = title::numbered(name).map_or(keep / 2, |(_, number, extension)| {
        let frame = number.len().min(4) + 1 + extension.chars().count();
        (keep / 2).max(frame.min(keep.saturating_sub(1)))
    });
    let head = keep - tail;
    let left = name
        .char_indices()
        .nth(head)
        .map_or(name.len(), |(at, _)| at);
    let right = name
        .char_indices()
        .rev()
        .nth(tail)
        .map_or(0, |(at, c)| at + c.len_utf8());
    format!("{}…{}", &name[..left], &name[right..])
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

/// A narrow bar can give the notice all the space beside the count when the left is idle.
fn status_side_width(width: f32, status: &str, share: bool) -> f32 {
    let center = status.chars().count() as f32 * STATUS_CHAR_W;
    let sides = if share { 2.0 } else { 1.0 };
    ((width - center) / sides - STATUS_CHROME_W).max(0.0)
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
        assert_eq!(fit("DSC00012.ARW", 10), "D…0012.ARW");
        assert_eq!(fit("旅行と夏の海-05182.jpg", 11), "旅行…5182.jpg");
        assert_eq!(
            fit("142FF6AC-9905-441F-87A0-35D16AFAF.HEIC", 21),
            "142FF6AC-9…6AFAF.HEIC"
        );
        assert_eq!(fit("abcdefgh", 5).chars().count(), 5);
        assert_eq!(fit("abcdefgh", 1), "…");
        assert!(fit("abcdefgh", 0).is_empty());
        assert_eq!(fit("小鳥🌲.jpg", 7), "小鳥🌲.jpg");
        assert_eq!(fit("小鳥🌲森春.jpg", 7), "小鳥🌲…jpg");
        assert_eq!(fit("小鳥🌲.jpg", 2), "小…");
        assert_eq!(fit("小鳥森🌲", 3), "小…🌲");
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
        let room = status_side_width(640.0, status, true);
        assert!(room > 60.0 && room < 200.0, "{room}");
        assert!(status_side_width(100.0, status, true) == 0.0);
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
                let bounds = photo_context_bounds(at, window, 290.0);
                assert!(bounds.x >= 0.0 && bounds.y >= 0.0);
                assert!(bounds.x + bounds.width <= window.width);
                assert!(bounds.y + bounds.height <= window.height);
            }
        }
    }
}
