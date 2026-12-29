//! The export sheet half of `App::update`.

use super::{App, Dialog, Effect, Message, Quit};
use crate::export::{self, Destination, ExportSheet, FormEdit, Phase, Progress, ReportAction};
use crema_library::AfterExport;

impl App {
    pub fn export_sheet(&self) -> Option<&ExportSheet> {
        match &self.dialog {
            Some(Dialog::Export(sheet)) => Some(sheet),
            _ => None,
        }
    }

    fn export_sheet_mut(&mut self) -> Option<&mut ExportSheet> {
        match &mut self.dialog {
            Some(Dialog::Export(sheet)) => Some(sheet),
            _ => None,
        }
    }

    /// Opens the sheet over the selection.
    pub(super) fn open_export(&mut self) -> Vec<Effect> {
        if self.dialog.is_some() {
            return Vec::new();
        }
        let ids = self.selection.in_order(self.library.shown());
        if ids.is_empty() {
            return Vec::new();
        }
        let sheet = ExportSheet::new(ids, &self.config.export);
        self.dialog = Some(Dialog::Export(Box::new(sheet)));
        Vec::new()
    }

    /// Enter or the Export button: starts the batch from a valid form, or closes a finished
    /// sheet.
    pub(super) fn confirm_export(&mut self, mut sheet: Box<ExportSheet>) -> Vec<Effect> {
        match sheet.phase {
            Phase::Editing => {
                if sheet.destination != Destination::Ready {
                    self.dialog = Some(Dialog::Export(sheet));
                    return Vec::new();
                }
                let Ok(defaults) = sheet.form.validate() else {
                    self.dialog = Some(Dialog::Export(sheet));
                    return Vec::new();
                };
                let library = &self.library;
                let assets: Vec<_> = sheet
                    .ids
                    .iter()
                    .filter_map(|&id| {
                        Some((
                            library.asset(id)?,
                            library.meta(id)?,
                            library.file(id)?,
                            library.companion(id),
                        ))
                    })
                    .collect();
                let preset = sheet.preset.as_deref();
                let preset = preset.and_then(|name| self.config.presets.get(name));
                let mut items = export::items(assets.into_iter(), &defaults, preset);
                let total = items.len();
                let mut failed = Vec::new();
                items.retain(|item| {
                    let id = item.asset.id();
                    let reason = self.saves.edits_locked(id).or_else(|| {
                        self.unknown_metadata
                            .contains(&id)
                            .then_some("the saved edits could not be read")
                    });
                    if let Some(reason) = reason {
                        let name = item.asset.primary().name().to_string_lossy();
                        failed.push(format!("{name}: {reason}"));
                    }
                    reason.is_none()
                });
                self.next_export_ticket += 1;
                let batch = self.next_export_ticket;
                self.exporting.insert(batch);
                sheet.phase = Phase::Running {
                    progress: Progress {
                        batch,
                        total,
                        failed,
                        ..Progress::default()
                    },
                    cancelling: false,
                };
                let settings = export::settings(&defaults);
                self.config.export = defaults;
                self.dialog = Some(Dialog::Export(sheet));
                vec![
                    self.save(),
                    Effect::Export {
                        batch,
                        items,
                        settings,
                    },
                ]
            }
            Phase::Running { .. } => {
                self.dialog = Some(Dialog::Export(sheet));
                Vec::new()
            }
            Phase::Finished { .. } => Vec::new(),
        }
    }

    /// Escape or the Cancel button: closes the sheet, or stops a running batch after the file
    /// it is on.
    pub(super) fn cancel_export(&mut self, mut sheet: Box<ExportSheet>) -> Vec<Effect> {
        if self.quit == Some(Quit::Export) {
            self.quit = None;
            self.dialog = Some(Dialog::Export(sheet));
            return Vec::new();
        }
        let mut effects = Vec::new();
        if let Phase::Running {
            progress,
            cancelling,
        } = &mut sheet.phase
        {
            if !*cancelling {
                *cancelling = true;
                effects.push(Effect::CancelExport(progress.batch));
            }
            self.dialog = Some(Dialog::Export(sheet));
        }
        effects
    }

    /// The messages `App::update` routes to the export sheet.
    pub(super) fn update_export(&mut self, message: Message) -> Vec<Effect> {
        if let Message::ExportDone { batch, .. } = message {
            self.exporting.remove(&batch);
        }
        let mut effects = self.update_sheet(message);
        effects.extend(self.continue_quit());
        effects
    }

    /// Cancel Export and Quit: stops the batch and quits once it has.
    pub(super) fn stop_export_and_quit(&mut self) -> Vec<Effect> {
        if self.quit != Some(Quit::Export) {
            return Vec::new();
        }
        self.quit = None;
        let effects = match self.dialog.take() {
            Some(Dialog::Export(sheet)) => self.cancel_export(sheet),
            other => {
                self.dialog = other;
                Vec::new()
            }
        };
        self.quit = Some(Quit::StoppingExport);
        effects
    }

    /// Once no export runs, a quit waiting on one goes on. A batch that ended by itself
    /// with failures stays on screen instead.
    fn continue_quit(&mut self) -> Vec<Effect> {
        if !self.exporting.is_empty() {
            return Vec::new();
        }
        let failed = self.export_sheet().is_some_and(|sheet| {
            matches!(&sheet.phase, Phase::Finished { progress, cancelled: false }
                if !progress.failed.is_empty())
        });
        match self.quit {
            Some(Quit::Export) if failed => {
                self.quit = None;
                Vec::new()
            }
            Some(Quit::Export | Quit::StoppingExport) => {
                self.quit = None;
                self.dialog = None;
                self.request_quit()
            }
            _ => Vec::new(),
        }
    }

    fn update_sheet(&mut self, message: Message) -> Vec<Effect> {
        let ticket = self.next_export_ticket.wrapping_add(1);
        let Some(sheet) = self.export_sheet_mut() else {
            return Vec::new();
        };
        match message {
            Message::PickExportFolder
                if sheet.phase == Phase::Editing
                    && !matches!(sheet.destination, Destination::Picking(_)) =>
            {
                sheet.destination = Destination::Picking(ticket);
                self.next_export_ticket = ticket;
                vec![Effect::PickExportFolder(ticket)]
            }
            Message::ExportFolderPicked { ticket, result }
                if sheet.destination == Destination::Picking(ticket) =>
            {
                sheet.destination = match result {
                    Ok(Some(path)) => match path.into_os_string().into_string() {
                        Ok(path) => {
                            sheet.form.folder = path;
                            Destination::Ready
                        }
                        Err(_) => Destination::Failed(
                            "Choose a folder with a UTF-8 path or type a different destination."
                                .into(),
                        ),
                    },
                    Ok(None) => Destination::Ready,
                    Err(reason) => Destination::Failed(reason),
                };
                Vec::new()
            }
            Message::ExportForm(edit) => {
                if sheet.phase == Phase::Editing {
                    if matches!(edit, FormEdit::Folder(_)) {
                        sheet.destination = Destination::Ready;
                    }
                    sheet.form.edit(edit);
                }
                Vec::new()
            }
            Message::ExportPreset(name) => {
                if sheet.phase == Phase::Editing {
                    sheet.preset = name;
                }
                Vec::new()
            }
            Message::Exported { batch, result } => {
                if let Phase::Running { progress, .. } = &mut sheet.phase
                    && progress.batch == batch
                {
                    match result {
                        Ok(path) => progress.written.push(path),
                        Err(reason) => progress.failed.push(reason),
                    }
                }
                Vec::new()
            }
            Message::ExportReport { batch, action } => {
                let Phase::Finished { progress, .. } = &mut sheet.phase else {
                    return Vec::new();
                };
                if progress.batch != batch {
                    return Vec::new();
                }
                match action {
                    ReportAction::Page(page) => progress.failure_page = page,
                    ReportAction::Reveal if !progress.written.is_empty() => {
                        return vec![Effect::Reveal(progress.written.clone())];
                    }
                    ReportAction::Reveal => {}
                }
                Vec::new()
            }
            Message::ExportDone { batch, cancelled } => {
                let Phase::Running { progress, .. } = &mut sheet.phase else {
                    return Vec::new();
                };
                if progress.batch != batch {
                    return Vec::new();
                }
                let progress = std::mem::take(progress);
                let reveal =
                    sheet.form.after == AfterExport::Reveal && !progress.written.is_empty();
                let effects = if reveal {
                    vec![Effect::Reveal(progress.written.clone())]
                } else {
                    Vec::new()
                };
                sheet.phase = Phase::Finished {
                    progress,
                    cancelled,
                };
                effects
            }
            Message::PickExportFolder | Message::ExportFolderPicked { .. } => Vec::new(),
            other => unreachable!("App::update routes {other:?} elsewhere"),
        }
    }

    /// The sheet's batch is running and nobody has asked it to stop yet.
    pub(super) fn export_can_stop(&self) -> bool {
        self.export_sheet().is_some_and(|sheet| {
            matches!(
                sheet.phase,
                Phase::Running {
                    cancelling: false,
                    ..
                }
            )
        })
    }

    /// The batch a closing folder should stop, if one is running.
    pub(super) fn running_batch(&self) -> Option<u64> {
        match &self.export_sheet()?.phase {
            Phase::Running { progress, .. } => Some(progress.batch),
            _ => None,
        }
    }
}
