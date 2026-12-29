//! Commands shared by keyboard shortcuts, menus and buttons.

use super::undoing::Tag;
use crema_core::{Rating, SortKey};

use super::{
    App, CropEdit, Dialog, Effect, FilterItem, MaskEdit, Message, Severity, SortChoice, SpotEdit,
};
use crate::grid;
use crate::keymap::Action;
use crate::mask::Tip;
use crate::viewer::{Panel, Viewer};

impl App {
    pub(super) fn act(&mut self, action: Action) -> Vec<Effect> {
        if action == Action::Cancel {
            self.album_drag = None;
            self.album_pointer = None;
        }
        if !matches!(
            action,
            Action::Confirm | Action::Cancel | Action::ChooseAlbum
        ) {
            self.dismiss_photo_context();
        }
        match action {
            Action::Rate(stars) => match Rating::new(stars) {
                Some(rating) => self.tag(Tag::Rating(rating)),
                None => Vec::new(),
            },
            Action::SetFlag(flag) => self.tag(Tag::Flag(flag)),
            Action::FlagAndAdvance(flag) => self.flag_and_advance(flag),
            Action::Move(step) => self.step(step, false),
            Action::Extend(step) => self.step(step, true),
            Action::SelectAll => {
                self.selection.select_all(self.library.shown());
                Vec::new()
            }
            Action::InvertSelection => {
                self.selection.invert(self.library.shown());
                self.reveal_focus()
            }
            Action::DeselectAll => {
                self.selection.clear();
                Vec::new()
            }
            Action::ChooseAlbum => self.choose_album(),
            Action::FocusSearch => vec![Effect::Focus(crate::view::SEARCH)],
            Action::NextFilter => {
                let next = FilterItem::next_quick(&self.config.last_query);
                (self.config.last_query.rating, self.config.last_query.flag) = next.criteria();
                self.tell(Severity::Info, format!("Filter: {next}"));
                self.query_changed()
            }
            Action::Open => match self.selection.focus() {
                Some(id) => self.open_viewer(id),
                None => Vec::new(),
            },
            Action::Close => {
                if let Some(effects) = self.back_to_everyone() {
                    return effects;
                }
                if self.bursts_page() {
                    return self.close_bursts();
                }
                if self.culling.from_bursts && self.viewer().is_some() {
                    let mut effects = self.release_viewer();
                    effects.extend(self.return_to_bursts());
                    return effects;
                }
                let mut effects = self.close_viewer();
                effects.extend(self.reveal_focus());
                effects.extend(self.refresh_thumbs());
                effects
            }
            Action::ShowBursts => self.show_bursts(),
            Action::NextBurst => self.burst_jump(1),
            Action::PreviousBurst => self.burst_jump(-1),
            Action::AcceptSuggestion => self.accept_suggestion(),
            Action::Trash => {
                let ids = self.targets();
                if !ids.is_empty() {
                    self.dialog = Some(Dialog::Trash(ids));
                }
                Vec::new()
            }
            Action::Confirm => match self.dialog.take() {
                Some(Dialog::Trash(ids)) => self.begin_trash(ids),
                Some(Dialog::Export(sheet)) => self.confirm_export(sheet),
                Some(Dialog::Keywords(sheet)) => self.close_keyword_sheet(*sheet, true),
                Some(Dialog::FilterKeywords(filter)) => {
                    if filter.chosen == self.config.last_query.keywords {
                        return Vec::new();
                    }
                    self.config.last_query.keywords = filter.chosen;
                    self.query_changed()
                }
                Some(Dialog::PasteSpecial(sheet)) => self.confirm_paste_special(*sheet),
                Some(Dialog::Presets(sheet)) => self.confirm_presets(*sheet),
                Some(Dialog::Unsaved) => self.retry_now(),
                Some(Dialog::SettingsUnsaved) => self.exit(),
                Some(Dialog::Album(sheet)) => self.confirm_album(*sheet),
                Some(Dialog::FolderSettings { root, subfolders }) => self
                    .config
                    .roots
                    .iter()
                    .position(|r| r.path == root)
                    .map_or_else(Vec::new, |index| self.set_subfolders(index, subfolders)),
                Some(Dialog::DeleteAlbum(id)) => self.delete_album(id),
                Some(Dialog::PhotoContext { .. }) => self.act(Action::Open),
                Some(Dialog::AddToAlbum { query }) => {
                    let matches = self.matching_manual_albums(&query);
                    let id = (matches.len() == 1).then(|| matches[0].id);
                    self.dialog = Some(Dialog::AddToAlbum { query });
                    id.map_or_else(Vec::new, |id| self.add_to_album(id))
                }
                Some(Dialog::Recovered) => {
                    self.dialog = Some(Dialog::Recovered);
                    Vec::new()
                }
                Some(Dialog::Help | Dialog::Settings | Dialog::ScanWarnings(_)) | None => {
                    Vec::new()
                }
            },
            Action::Cancel => match self.dialog.take() {
                Some(Dialog::Export(sheet)) => self.cancel_export(sheet),
                Some(Dialog::Keywords(sheet)) => self.close_keyword_sheet(*sheet, false),
                Some(Dialog::Presets(sheet)) => self.cancel_presets(*sheet),
                Some(Dialog::Unsaved | Dialog::SettingsUnsaved) => self.stay(),
                Some(
                    Dialog::Trash(_)
                    | Dialog::FilterKeywords(_)
                    | Dialog::PasteSpecial(_)
                    | Dialog::Help
                    | Dialog::Settings
                    | Dialog::ScanWarnings(_)
                    | Dialog::Recovered
                    | Dialog::Album(_)
                    | Dialog::FolderSettings { .. }
                    | Dialog::AddToAlbum { .. }
                    | Dialog::PhotoContext { .. }
                    | Dialog::DeleteAlbum(_),
                ) => Vec::new(),
                None if self.quit_card() => self.stay(),
                None => Vec::new(),
            },
            Action::Export => self.open_export(),
            Action::FocusKeywords => self.focus_keywords(),
            Action::EditKeywords => self.open_keyword_sheet(),
            Action::CopyKeywords => {
                self.copy_keywords();
                Vec::new()
            }
            Action::PasteKeywords => self.paste_keywords(),
            Action::Quit => self.handle(Message::Closing),
            Action::QuitAnyway => self.quit_anyway(),
            Action::Help => {
                match self.dialog {
                    None => self.dialog = Some(Dialog::Help),
                    Some(Dialog::Help) => self.dialog = None,
                    Some(_) => {}
                }
                Vec::new()
            }
            Action::Larger => {
                self.set_thumb_size(self.config.thumbnail_size.saturating_add(grid::THUMB_STEP))
            }
            Action::Smaller => {
                self.set_thumb_size(self.config.thumbnail_size.saturating_sub(grid::THUMB_STEP))
            }
            Action::Auto => self.update_viewer(Message::Auto),
            Action::Undo => self.undo(),
            Action::UndoChange => self.undo_change(),
            Action::Redo => self.redo(),
            Action::CopyEdits => {
                self.copy_edits();
                Vec::new()
            }
            Action::PasteEdits => self.paste_edits(),
            Action::PasteSpecial => self.open_paste_special(),
            Action::Presets => self.open_presets(),
            Action::PasteRecent => self.paste_recent(),
            Action::ShowOriginal => self.update_viewer(Message::Before(true)),
            Action::Zoom(to) if self.compare().is_some() => self.compare_zoom(to),
            Action::Zoom(to) => self.update_viewer(Message::Zoom(to)),
            Action::ToggleCompare => self.toggle_compare(),
            Action::LeaveCompare => self.toggle_compare(),
            Action::ToggleSidebar => self.update(Message::ToggleSidebar),
            Action::ToggleSide => self.update_viewer(Message::ToggleSide),
            Action::ClearFilter => self.clear_filter(),
            Action::NextSort => {
                let next = match self.config.last_query.sort {
                    SortKey::Name => SortKey::Captured,
                    SortKey::Captured => SortKey::Modified,
                    SortKey::Modified => SortKey::Rating,
                    SortKey::Rating => SortKey::Name,
                };
                self.update(Message::Sort(SortChoice(next)))
            }
            Action::ReverseSort => self.update(Message::ToggleDirection),
            Action::SwapCompare => self.swap_compare(),
            Action::SelectLeft => self.select_left(),
            Action::SyncPan => self.toggle_sync(),
            Action::SwitchPane => self.switch_pane(),
            Action::ToggleClipping => self.update_viewer(Message::ToggleClipping),
            Action::OpenCrop => self.start_crop(),
            Action::FinishCrop => self.finish_crop(),
            Action::OpenMasks => self.update_mask(MaskEdit::Panel(true)),
            Action::CloseMasks => self.update_mask(MaskEdit::Panel(false)),
            Action::DeleteMask => match self.viewer().and_then(Viewer::selected_mask) {
                Some((index, _)) => self.update_mask(MaskEdit::Remove(index)),
                None => Vec::new(),
            },
            Action::ShowMask => match self.viewer() {
                Some(viewer) => self.update_mask(MaskEdit::Show(!viewer.show_mask)),
                None => Vec::new(),
            },
            Action::ToggleEraser | Action::ResizeBrush { .. } => match self.viewer() {
                Some(viewer) => {
                    let tip = match action {
                        Action::ResizeBrush { larger } => viewer.tip.resized(larger),
                        _ => Tip {
                            erase: !viewer.tip.erase,
                            ..viewer.tip
                        },
                    };
                    self.update_mask(MaskEdit::Tip(tip))
                }
                None => Vec::new(),
            },
            Action::OpenSpots => self.update_spot(SpotEdit::Panel(true)),
            Action::CloseSpots => self.update_spot(SpotEdit::Panel(false)),
            Action::DeleteSpot => match self.viewer().and_then(Viewer::selected_spot) {
                Some((index, _)) => self.update_spot(SpotEdit::Remove(index)),
                None => Vec::new(),
            },
            Action::ShowSpots => match self.viewer() {
                Some(viewer) => self.update_spot(SpotEdit::Circles(!viewer.spot_tip.circles)),
                None => Vec::new(),
            },
            Action::ResizeSpot { larger } => self.step_spot_size(larger),
            Action::CancelCrop => self.cancel_crop(),
            Action::Rotate { clockwise } => self.rotate(clockwise),
            Action::SwapAspect => self.update_viewer(Message::Crop(CropEdit::Swap)),
            Action::ToggleInfo => {
                let panel = match self.viewer().map(|v| v.panel) {
                    Some(Panel::Info) => Panel::Edit,
                    _ => Panel::Info,
                };
                self.update_viewer(Message::Panel(panel))
            }
        }
    }
}
