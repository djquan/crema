use std::collections::HashSet;
use std::path::Path;

use crema_core::{Asset, AssetId};
use crema_io::FileStamp;

use super::pasting::pictures;
use super::{App, Effect, Message, Severity};

/// A photo on its way to the Trash.
#[derive(Clone, Debug)]
pub struct Doomed {
    pub id: AssetId,
    pub asset: Asset,
    /// The photo as the window showed it. Another one that has its name by now stays.
    pub file: FileStamp,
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
            viewer.auto_request = None;
        }
        let assets = ids
            .into_iter()
            .filter_map(|id| {
                let asset = self.library.asset(id)?.clone();
                let file = self.library.file(id)?;
                Some(Doomed { id, asset, file })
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

pub(super) fn background(message: &Message) -> bool {
    matches!(
        message,
        Message::Scanned { .. }
            | Message::ScanFailed { .. }
            | Message::ScanFinished { .. }
            | Message::SettingsSaved(_)
            | Message::FolderPicked(_)
            | Message::FolderProbed { .. }
            | Message::Thumb { .. }
            | Message::Written(_)
            | Message::NotCached(_)
            | Message::RetryWrites(_)
            | Message::Reread { .. }
            | Message::Trashed(_)
            | Message::Failed(_)
            | Message::RootsChecked { .. }
            | Message::WindowResized(_)
            | Message::WindowMoved(_)
            | Message::WindowFocused
            | Message::WindowUnfocused
            | Message::ScaleFactor(_)
            | Message::Previewed { .. }
            | Message::Decoded { .. }
            | Message::Info { .. }
            | Message::Detailed { .. }
            | Message::Rendered { .. }
            | Message::Presented { .. }
            | Message::Exported { .. }
            | Message::ExportDone { .. }
            | Message::NoticeExpired(_)
            | Message::Heard(_)
            | Message::Culled(_)
            | Message::Journal(_)
            | Message::KeptChecked(_)
            | Message::LooksTimed
            | Message::Relocated(_)
            | Message::Closing
    )
}
