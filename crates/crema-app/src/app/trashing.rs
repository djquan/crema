use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use crema_core::{Asset, AssetId};
use crema_io::FileStamp;

use super::pasting::pictures;
use super::{App, Effect, Message, Severity, thousands};
use crate::disk::TrashResults;

/// A photo on its way to the Trash.
#[derive(Clone, Debug)]
pub struct Doomed {
    pub id: AssetId,
    pub asset: Asset,
    /// The photo as the window showed it. Another one that has its name by now stays.
    pub file: FileStamp,
    pub companion: Option<FileStamp>,
}

pub(super) struct Trashing {
    assets: Vec<Doomed>,
    phase: Phase,
    /// Why a change to one of them could not be saved.
    refused: Option<String>,
    pub quit_after: bool,
}

enum Phase {
    Saving,
    Moving,
}

impl App {
    /// Starts the move, leaving what is on screen there. Nothing may write a sidecar once
    /// its photo is on the way, so whatever would still edit one ends here.
    pub(super) fn begin_trash(&mut self, ids: Vec<AssetId>) -> Vec<Effect> {
        let mut effects = self.end_drag();
        effects.extend(self.finish_crop());
        self.drop_asked();
        for viewer in self.sessions_mut() {
            viewer.cancel_analysis();
        }
        let assets = ids
            .into_iter()
            .filter_map(|id| {
                let asset = self.library.asset(id)?.clone();
                let file = self.library.file(id)?;
                let companion = self.library.companion(id);
                Some(Doomed {
                    id,
                    asset,
                    file,
                    companion,
                })
            })
            .collect();
        self.trashing = Some(Trashing {
            assets,
            phase: Phase::Saving,
            refused: None,
            quit_after: false,
        });
        effects.push(Effect::FlushWrites);
        effects
    }

    pub(super) fn trashed(&mut self, results: TrashResults) -> Vec<Effect> {
        let quit_after = self.trashing.take().is_some_and(|trash| trash.quit_after);
        let mut gone = Vec::new();
        let mut failures = Vec::new();
        let mut stayed = BTreeSet::new();
        for (id, result) in results {
            match result {
                Ok(()) => gone.push(id),
                Err(failure) => {
                    stayed.insert(id);
                    failures.push(failure);
                }
            }
        }
        self.saves.forget(&gone);
        self.forget_changes(&gone);
        self.forget_recovered(&gone);
        self.drop_photos(&gone);
        if let Some(first) = failures.first() {
            let words = match failures.len() {
                1 => format!("Not moved to the Trash: {}", first.reason),
                n => format!(
                    "{} items not moved to the Trash: {}",
                    thousands(n),
                    first.reason
                ),
            };
            self.tell(Severity::Error, words);
        }
        let mut effects = match self.source.clone() {
            Some(source) if failures.iter().any(|f| f.rescan) => self.open_source(source),
            _ => self.requery(),
        };
        effects.extend(self.recheck_photos(stayed));
        effects.extend(self.look_for_moves());
        // Leaving the viewer of a trashed picture keeps its history.
        self.histories.forget(&gone);
        if quit_after && failures.is_empty() {
            effects.extend(self.request_quit());
        }
        effects
    }

    pub(super) fn continue_trash(&mut self) -> Vec<Effect> {
        let Some(trash) = &self.trashing else {
            return Vec::new();
        };
        if matches!(trash.phase, Phase::Moving) {
            return Vec::new();
        }
        let failed = || {
            let mut ids = trash.assets.iter().map(|photo| photo.id);
            ids.find_map(|id| self.saves.failure(id).map(str::to_owned))
        };
        if let Some(reason) = trash.refused.clone().or_else(failed) {
            let quit_after = trash.quit_after;
            self.trashing = None;
            self.tell(
                Severity::Error,
                format!("Not moved to the Trash because changes could not be saved: {reason}"),
            );
            return if quit_after {
                self.request_quit()
            } else {
                self.look_for_moves()
            };
        }
        if trash
            .assets
            .iter()
            .any(|photo| self.saves.contains(photo.id))
        {
            return Vec::new();
        }
        let trash = self.trashing.as_mut().unwrap();
        trash.phase = Phase::Moving;
        let assets = trash.assets.clone();
        let files = assets.iter().flat_map(|photo| photo.asset.files());
        let paths: Vec<_> = files.map(|file| file.path().to_path_buf()).collect();
        let mut effects = self.decline(&paths);
        effects.push(Effect::Trash(assets));
        effects
    }

    /// Has the move given up because a change to `photo` cannot be saved, for `why`.
    pub(super) fn refuse_trash(&mut self, photo: &Path, why: &str) {
        if let Some(trash) = &mut self.trashing
            && matches!(trash.phase, Phase::Saving)
            && trash
                .assets
                .iter()
                .any(|doomed| doomed.asset.files().any(|file| file.path() == photo))
        {
            trash.refused = Some(why.to_owned());
        }
    }

    /// Leaves the photos `gone` out of a move that has not begun, as others have their names.
    pub(super) fn spare(&mut self, gone: &HashSet<AssetId>) {
        let Some(trash) = &mut self.trashing else {
            return;
        };
        if !matches!(trash.phase, Phase::Saving) {
            return;
        }
        let of = trash.assets.len();
        trash.assets.retain(|photo| !gone.contains(&photo.id));
        let spared = of - trash.assets.len();
        if spared > 0 {
            self.tell(
                Severity::Warning,
                format!(
                    "Not moved to the Trash: {} changed on disk meanwhile",
                    pictures(spared)
                ),
            );
        }
    }

    pub(crate) fn can_cancel_trash(&self) -> bool {
        self.trashing
            .as_ref()
            .is_some_and(|trash| matches!(trash.phase, Phase::Saving))
    }

    pub(super) fn cancel_trash(&mut self) -> Vec<Effect> {
        if !self.can_cancel_trash() {
            return Vec::new();
        }
        self.trashing = None;
        self.look_for_moves()
    }

    pub(crate) fn trash_progress(&self) -> Option<&'static str> {
        self.trashing.as_ref().map(|trash| match trash.phase {
            Phase::Saving => "Saving changes before moving to the Trash…",
            Phase::Moving => "Moving photos to the Trash…",
        })
    }
}

/// While moving photos, worker replies can finish existing work. Anything that
/// could start a new sidecar write was cancelled when the move began.
pub(super) fn background(message: &Message) -> bool {
    match message {
        Message::Scanned { .. }
        | Message::ScanFailed { .. }
        | Message::SettingsSaved(..)
        | Message::ExitFailed(..)
        | Message::FolderPicked(..)
        | Message::ExportFolderPicked { .. }
        | Message::ScanFinished { .. }
        | Message::Thumb { .. }
        | Message::Written(..)
        | Message::NotCached(..)
        | Message::RetryWrites(..)
        | Message::CheckCopies { .. }
        | Message::Reread { .. }
        | Message::Trashed(..)
        | Message::Failed(..)
        | Message::WindowResized(..)
        | Message::WindowFocused
        | Message::RootsChecked { .. }
        | Message::WindowUnfocused
        | Message::FolderProbed { .. }
        | Message::NoticeExpired(..)
        | Message::Heard(..)
        | Message::Culled(..)
        | Message::Journal(..)
        | Message::KeptChecked(..)
        | Message::LooksTimed
        | Message::Relocated(..)
        | Message::ScaleFactor(..)
        | Message::Previewed { .. }
        | Message::Decoded { .. }
        | Message::Info { .. }
        | Message::Detailed { .. }
        | Message::Cleaned { .. }
        | Message::Rendered { .. }
        | Message::Presented { .. }
        | Message::Exported { .. }
        | Message::ExportDone { .. }
        | Message::WindowMoved(..)
        | Message::Closing => true,
        Message::RetrySettings
        | Message::SelectSource(..)
        | Message::Refresh
        | Message::NewAlbum { .. }
        | Message::EditAlbum(..)
        | Message::AlbumEdit(..)
        | Message::DeleteAlbum(..)
        | Message::ChooseAlbum
        | Message::AlbumSearch(..)
        | Message::AddToAlbum(..)
        | Message::RemoveFromAlbum
        | Message::UndoAlbumChange
        | Message::PickFolder
        | Message::PickExportFolder
        | Message::OpenFolderSettings(..)
        | Message::FolderSettingsSubfolders(..)
        | Message::RemoveFolderSetting
        | Message::Retry
        | Message::ShowUnsaved
        | Message::QuitAnyway
        | Message::KeepExporting
        | Message::StopExportAndQuit
        | Message::Key(..)
        | Message::Modifiers(..)
        | Message::TextFocus(..)
        | Message::Action(..)
        | Message::CellPressed(..)
        | Message::CellContextCandidate(..)
        | Message::PhotoContext { .. }
        | Message::AlbumPointer(..)
        | Message::AlbumTargetCandidate(..)
        | Message::CellOpened(..)
        | Message::EditScrolled(_)
        | Message::Scrolled { .. }
        | Message::ScrollTo(..)
        | Message::Sort(..)
        | Message::ToggleDirection
        | Message::FilterRating(..)
        | Message::FilterFlag(..)
        | Message::FilterEdits(..)
        | Message::FileType(..)
        | Message::ClearFilter
        | Message::Search(..)
        | Message::Keyword(..)
        | Message::PasteSection(..)
        | Message::Preset(..)
        | Message::ThumbSize(..)
        | Message::SelectFolder(..)
        | Message::ToggleSubfolders(..)
        | Message::RemoveFolder(..)
        | Message::FolderInput(..)
        | Message::AddFolder
        | Message::ToggleSidebar
        | Message::DismissNotice
        | Message::ShowScanWarnings
        | Message::ScanWarningPage(_)
        | Message::ExportReport { .. }
        | Message::Recognize(..)
        | Message::ShowRecovered
        | Message::Recovered(..)
        | Message::PickSuggested(..)
        | Message::PickChecked { .. }
        | Message::ScrollHelp(..)
        | Message::KeyReleased(..)
        | Message::FilmPressed(..)
        | Message::Sampled { .. }
        | Message::Slide(..)
        | Message::SlideReleased
        | Message::SetKnob(..)
        | Message::Nudge(..)
        | Message::ToggleSection(..)
        | Message::ResetSection(..)
        | Message::ResetAll
        | Message::Expand(..)
        | Message::Crop(..)
        | Message::Mask(..)
        | Message::Spot(..)
        | Message::AreaFound { .. }
        | Message::AutoWhiteBalance
        | Message::Auto
        | Message::AutoAdjusted { .. }
        | Message::Pick(..)
        | Message::HslBand(..)
        | Message::CurveChannel(..)
        | Message::CurvePressed(..)
        | Message::CurveMoved(..)
        | Message::CurveReleased
        | Message::CurveRemove(..)
        | Message::HistogramChannel(..)
        | Message::Panel(..)
        | Message::ToggleClipping
        | Message::ToggleSide
        | Message::Zoom(..)
        | Message::Pointer(..)
        | Message::PanePointer(..)
        | Message::Before(..)
        | Message::ExportForm(..)
        | Message::ExportPreset(..) => false,
    }
}
