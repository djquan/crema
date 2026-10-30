use crema_core::{Asset, AssetId, Direction, Flag};
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Row, Space, button, center, checkbox, column, container, image, mouse_area, opaque,
    pick_list, row, scrollable, slider, stack, text, text_input, tooltip,
};
use iced::{Alignment, Color, ContentFit, Element, Fill};

use crate::app::{
    App, Dialog, EmptyGrid, FILTER_BAR_H, FilterItem, Message, PasteSheet, Quit, Route, SIDEBAR_W,
    STATUS_H, SortChoice, TOOLBAR_H, Thumb,
};
use crate::grid::{self, GAP, LABEL, Layout, PADDING};
use crate::keymap::Action;
use crate::panel::Section;
use crate::style;
use crate::viewer::Side;
use crate::widget::watch_text_focus;

mod compare;
mod editor;
mod keywords;
mod sheet;

/// The grid's scrollable, which `Effect::ScrollTo` moves.
pub const GRID: &str = "grid";
pub const HELP: &str = "help";
pub const SEARCH: &str = "search";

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
        let page = match (&self.dialog, self.quit()) {
            (Some(dialog), _) => stack![body, self.dialog(dialog)].into(),
            (None, Some(Quit::Saving | Quit::StoppingExport)) => {
                stack![body, self.saving_card()].into()
            }
            (None, _) => body,
        };
        watch_text_focus(page, Message::TextFocus).into()
    }

    fn sidebar(&self) -> Element<'_, Message> {
        let header = row![text("My Folders").size(13), Space::new().width(Fill),]
            .align_y(Alignment::Center)
            .padding([0, 6]);
        let folders = self.config.roots.iter().enumerate().map(|(index, root)| {
            let open = self.folder == Some(index);
            let name = root.path.file_name().map_or_else(
                || root.path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let label = row![
                text(if root.subfolders { "▾" } else { "▸" })
                    .size(11)
                    .color(style::MUTED),
                text("▭").size(12).color(style::ACCENT),
                text(name).size(13).wrapping(Wrapping::None),
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            let entry = button(label)
                .on_press(Message::SelectFolder(index))
                .width(Fill)
                .padding([4, 8])
                .style(style::folder(open));
            let remove = button(text("×").size(13).color(style::MUTED))
                .on_press(Message::RemoveFolder(index))
                .padding([2, 6])
                .style(style::flat);
            let subfolders = checkbox(root.subfolders)
                .label("Show Subfolders")
                .on_toggle(move |_| Message::ToggleSubfolders(index))
                .size(12)
                .text_size(11);
            column![
                row![entry, remove].align_y(Alignment::Center),
                container(subfolders).padding([2, 28]),
            ]
            .spacing(2)
            .into()
        });
        let add = text_input("Add folder path", &self.folder_input)
            .on_input(Message::FolderInput)
            .on_submit(Message::AddFolder)
            .size(12)
            .padding(6)
            .style(style::search);
        container(
            column![
                header,
                Column::with_children(folders).spacing(6),
                Space::new().height(Fill),
                add,
            ]
            .spacing(10),
        )
        .width(SIDEBAR_W)
        .height(Fill)
        .padding([12, 8])
        .style(style::fill(style::CHROME))
        .into()
    }

    pub(crate) fn title(&self) -> String {
        let folder = self
            .folder
            .and_then(|i| self.config.roots.get(i))
            .and_then(|root| root.path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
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
                text(self.title()).size(13),
                Space::new().width(Fill),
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
        let clear: Element<'_, Message> =
            if current == Some(FilterItem::UnratedOrBetter) && query.keywords.is_empty() {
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
                text_input("File Name", &query.name_prefix)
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

        container(
            scrollable(Column::with_children(children).width(Fill))
                .id(GRID)
                .on_scroll(|viewport| Message::Scrolled {
                    offset_y: viewport.absolute_offset().y,
                    viewport: viewport.bounds().size(),
                })
                .width(Fill)
                .height(Fill),
        )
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
                        text(if crate::app::develops(asset) {
                            "No preview"
                        } else {
                            "Not decoded; rate, flag, and keyword only"
                        })
                        .size(10)
                        .color(style::MUTED),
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
        match asset {
            Asset::Pair { .. } => left.push(badge("R+J", style::BADGE_TEXT)),
            _ if asset.primary().format().is_raw() => left.push(badge("R", style::BADGE_TEXT)),
            _ => {}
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
            .into()
    }

    fn status_bar(&self) -> Element<'_, Message> {
        let activity = if let Some(Quit::Saving) = self.quit() {
            format!("Saving {}…", changes(self.writes_pending()))
        } else if self.scanning {
            format!("Scanning… {}", crate::app::thousands(self.library.total()))
        } else {
            String::new()
        };
        let warned = activity.is_empty() && !self.scan_warnings.is_empty();
        let status = self.status();
        let room = status_side_width(self.main_width(), &status);
        let notice = |words: String, color: Color, press: Message| -> Element<'_, Message> {
            tooltip(
                button(
                    text(clipped(&words, room))
                        .size(11)
                        .color(color)
                        .wrapping(Wrapping::None),
                )
                .on_press(press)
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
            (Some(unsaved), _) => notice(unsaved, style::REJECT, Message::ShowUnsaved),
            (None, Some(said)) => notice(
                said.words.clone(),
                style::severity(said.severity),
                Message::DismissNotice,
            ),
            (None, None) => Space::new().into(),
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

    fn dialog<'a>(&'a self, dialog: &'a Dialog) -> Element<'a, Message> {
        let card = match dialog {
            Dialog::Trash(ids) => trash_card(ids),
            Dialog::Export(sheet) => self.export_card(sheet),
            Dialog::Keywords(sheet) => self.keyword_card(sheet),
            Dialog::PasteSpecial(sheet) => self.paste_card(sheet),
            Dialog::Help => self.help_card(),
            Dialog::Unsaved => self.unsaved_card(),
            Dialog::ScanWarnings => self.scan_warnings_card(),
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

    /// While quitting: what is still being written.
    fn saving_card(&self) -> Element<'_, Message> {
        let card = container(
            column![
                text(format!("Saving {}…", changes(self.writes_pending()))).size(15),
                text("Crema closes once they are in their sidecars.")
                    .size(12)
                    .color(style::MUTED),
            ]
            .spacing(8),
        )
        .padding(20)
        .width(380)
        .style(style::dialog);
        opaque(center(card).style(style::backdrop))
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
            buttons.push(
                button(text("Quit Anyway").size(13))
                    .on_press(Message::QuitAnyway)
                    .padding([5, 14])
                    .style(style::danger)
                    .into(),
            );
        }
        buttons.push(
            button(text(if quitting { "Don't Quit" } else { "Close" }).size(13))
                .on_press(Message::Action(Action::Cancel))
                .padding([5, 14])
                .style(style::secondary)
                .into(),
        );
        buttons.push(
            button(text("Retry").size(13))
                .on_press(Message::Retry)
                .padding([5, 14])
                .style(style::secondary)
                .into(),
        );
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

fn trash_card<'a>(ids: &[AssetId]) -> Element<'a, Message> {
    let noun = if ids.len() == 1 { "item" } else { "items" };
    let card = container(
        column![
            text(format!(
                "Move {} {noun} to the Trash?",
                crate::app::thousands(ids.len())
            ))
            .size(15),
            text("RAW+JPEG pairs go together, with their sidecars.")
                .size(12)
                .color(style::MUTED),
            row![
                Space::new().width(Fill),
                button(text("Cancel").size(13))
                    .on_press(Message::Action(Action::Cancel))
                    .padding([5, 14])
                    .style(style::secondary),
                button(text("Move to Trash").size(13))
                    .on_press(Message::Action(Action::Confirm))
                    .padding([5, 14])
                    .style(style::danger),
            ]
            .spacing(8),
        ]
        .spacing(12),
    )
    .padding(20)
    .width(380)
    .style(style::dialog);
    card.into()
}

/// What the grid says when it has nothing to show, and what to do about it.
fn empty_grid<'a>(empty: EmptyGrid) -> Element<'a, Message> {
    let (title, hint) = match empty {
        EmptyGrid::FirstRun => (
            "Add a folder to get started",
            "Type its path in the field at the bottom left, like ~/Pictures, then press Return.",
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
    use super::{clipped, fit, status_side_width};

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
}
