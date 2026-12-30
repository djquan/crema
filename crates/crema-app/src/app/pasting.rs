//! Copy Edits, Paste Edits, Paste Special (pick the sections), and Paste Most Recent Edit.

use crema_core::{AssetId, EditParams};

use super::undoing::Applied;
use super::{App, Dialog, Effect, Route, Severity, thousands};
use crate::keymap::{self, KeySpec, Mods};
use crate::panel::Section;

/// Edits on the clipboard, and whether they came from a RAW, whose White Balance means
/// something else on a JPEG.
#[derive(Clone, Debug, PartialEq)]
pub struct Copied {
    pub edits: EditParams,
    pub raw: bool,
}

/// Paste Special: which sections of the copied edits go onto the selection.
#[derive(Clone, Debug, PartialEq)]
pub struct PasteSheet {
    pub sections: [bool; Section::ALL.len()],
    /// Why White Balance starts unchecked, when it does.
    pub note: Option<&'static str>,
}

/// What plain Paste carries: everything but crop, rotation, spots, and masks, which belong
/// to what is in each picture, and the lens correction, which moves what lies under them.
pub(super) const PASTE: [bool; Section::ALL.len()] = {
    let mut sections = [true; Section::ALL.len()];
    sections[Section::Crop as usize] = false;
    sections[Section::Spots as usize] = false;
    sections[Section::Masks as usize] = false;
    sections[Section::Lens as usize] = false;
    sections
};

/// How the status bar tells of edits put onto pictures: `done` and `refused` go before their
/// number, and `note` stands by itself.
pub(super) struct Words {
    pub(super) done: String,
    pub(super) refused: String,
    pub(super) note: Option<String>,
}

impl App {
    pub fn paste_sheet(&self) -> Option<&PasteSheet> {
        match &self.dialog {
            Some(Dialog::PasteSpecial(sheet)) => Some(sheet),
            _ => None,
        }
    }

    pub(crate) fn edit_source_problem(&self, id: AssetId) -> Option<String> {
        let reason = self.unreadable_edits(id)?;
        let file = self.library.asset(id)?.primary().name();
        Some(format!("{}: {reason}", file.display()))
    }

    fn check_edit_source(&mut self, id: AssetId) -> bool {
        if let Some(problem) = self.edit_source_problem(id) {
            self.tell(
                Severity::Warning,
                format!("Could not copy edits from {problem}"),
            );
            return false;
        }
        true
    }

    /// The current picture's edits, as the viewer shows them if it is open.
    pub(super) fn current_edits(&mut self) -> Option<Copied> {
        let id = self.current_asset()?;
        if !self.check_edit_source(id) {
            return None;
        }
        let raw = self.library.asset(id)?.primary().format().is_raw();
        let edits = match self.viewer() {
            Some(viewer) => viewer.history().current().clone(),
            None => self.library.meta(id)?.edits.clone(),
        };
        Some(Copied { edits, raw })
    }

    pub(super) fn copy_edits(&mut self) {
        if self.current_asset().is_some() {
            // A failed copy must not leave Paste armed with a different photo.
            self.clipboard = self.current_edits();
        }
    }

    pub(super) fn paste_edits(&mut self) -> Vec<Effect> {
        match self.clipboard.clone() {
            Some(copied) => self.paste(copied.edits, &PASTE, None),
            None => Vec::new(),
        }
    }

    /// Opens Paste Special with the sections plain Paste carries checked if the copy has them
    /// on, and White Balance unchecked when the copy came from a RAW and goes onto a JPEG, or the
    /// other way.
    pub(super) fn open_paste_special(&mut self) -> Vec<Effect> {
        let Some(copied) = &self.clipboard else {
            return Vec::new();
        };
        let targets = self.selection.in_order(self.library.shown());
        if self.dialog.is_some() || targets.is_empty() {
            return Vec::new();
        }
        let mixed = targets.iter().any(|&id| {
            self.library
                .asset(id)
                .is_some_and(|a| a.primary().format().is_raw() != copied.raw)
        });
        let mut sections = PASTE;
        for section in Section::ALL {
            sections[section as usize] &= section.enabled(&copied.edits);
        }
        let leaves_out_white_balance = mixed && sections[Section::WhiteBalance as usize];
        let note = leaves_out_white_balance.then(|| {
            sections[Section::WhiteBalance as usize] = false;
            if copied.raw {
                "White Balance is unchecked: it was copied from a RAW and goes onto a JPEG."
            } else {
                "White Balance is unchecked: it was copied from a JPEG and goes onto a RAW."
            }
        });
        self.dialog = Some(Dialog::PasteSpecial(Box::new(PasteSheet {
            sections,
            note,
        })));
        Vec::new()
    }

    pub(super) fn toggle_paste_section(&mut self, section: Section) {
        if let Some(Dialog::PasteSpecial(sheet)) = &mut self.dialog {
            let on = &mut sheet.sections[section as usize];
            *on = !*on;
        }
    }

    pub(super) fn confirm_paste_special(&mut self, sheet: PasteSheet) -> Vec<Effect> {
        match self.clipboard.clone() {
            Some(copied) => self.paste(copied.edits, &sheet.sections, None),
            None => Vec::new(),
        }
    }

    /// Pastes the edits of the picture edited last onto the selection, without copying.
    pub(super) fn paste_recent(&mut self) -> Vec<Effect> {
        let Some(source) = self.last_edited else {
            return Vec::new();
        };
        if !self.check_edit_source(source) {
            return Vec::new();
        }
        let Some(edits) = self.library.meta(source).map(|m| m.edits.clone()) else {
            return Vec::new();
        };
        self.paste(edits, &PASTE, Some(source))
    }

    /// Puts the chosen sections of `copied` onto every selected asset except `source`.
    fn paste(
        &mut self,
        mut copied: EditParams,
        sections: &[bool; Section::ALL.len()],
        source: Option<AssetId>,
    ) -> Vec<Effect> {
        // Dust sits at the same place in every photo, but what covers it does not.
        if sections[Section::Spots as usize] {
            copied.spots.params = copied.spots.params.unsourced();
        }
        let onto = |before: &EditParams, _raw| Section::merge(before, &copied, sections);
        let words = Words {
            done: "Edits pasted onto".into(),
            refused: "Edits not pasted onto".into(),
            note: None,
        };
        self.put(onto, source, words)
    }

    /// Batch operations need a known starting point, including when replaying a step.
    pub(super) fn unreadable_edits(&self, id: AssetId) -> Option<&str> {
        self.saves.edits_locked(id).or_else(|| {
            self.unknown_metadata
                .contains(&id)
                .then_some("the saved edits could not be read")
        })
    }

    pub(super) fn editable_selection(
        &self,
        source: Option<AssetId>,
        refused: &str,
    ) -> (Vec<AssetId>, Option<String>) {
        let mut selected = self.selection.in_order(self.library.shown());
        let mut skipped = 0;
        let mut first = None;
        selected.retain(|&id| {
            if Some(id) == source {
                return false;
            }
            if self.unreadable_edits(id).is_some() {
                skipped += 1;
                first.get_or_insert(id);
                return false;
            }
            true
        });
        let warning = first
            .and_then(|id| self.edit_source_problem(id))
            .map(|problem| format!("{refused} {}: {problem}", pictures(skipped)));
        (selected, warning)
    }

    pub(super) fn report_edits(
        &mut self,
        refused: Option<String>,
        note: Option<String>,
        done: Option<String>,
    ) {
        let severity = if refused.is_some() {
            Severity::Warning
        } else {
            Severity::Info
        };
        let words: Vec<_> = refused.into_iter().chain(note).chain(done).collect();
        if !words.is_empty() {
            self.tell(severity, words.join(". "));
        }
    }

    /// Gives every selected asset except `source` the edits that `change` makes of its own
    /// and of whether it is a RAW, skipping what is locked and saying so.
    pub(super) fn put(
        &mut self,
        change: impl Fn(&EditParams, bool) -> Option<EditParams>,
        source: Option<AssetId>,
        words: Words,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        let (selected, refused) = self.editable_selection(source, &words.refused);
        let mut pasted = Vec::new();
        for id in selected {
            let Some((asset, meta)) = self.library.asset(id).zip(self.library.meta(id)) else {
                continue;
            };
            // A drag may show settings different from the last recorded step.
            let preview = self
                .viewer()
                .filter(|v| v.asset == id && v.drag().is_some())
                .map(|v| v.history().current());
            let Some(edits) = change(
                preview.unwrap_or(&meta.edits),
                asset.primary().format().is_raw(),
            ) else {
                continue;
            };
            if preview.is_none() || edits != meta.edits {
                pasted.push(Applied {
                    id,
                    before: meta.edits.clone(),
                    after: edits.clone(),
                });
            }
            match self.editor().filter(|v| v.asset == id) {
                Some(viewer) => {
                    viewer.record(edits);
                    effects.extend(self.edited());
                }
                None => {
                    effects.extend(self.adopt_edits(id, &edits));
                    effects.extend(self.save_edits(id, edits));
                }
            }
        }
        let done = self.remember_paste(pasted, &words.done);
        self.report_edits(refused, words.note, done);
        effects
    }

    /// Keeps `pasted` for Undo in the grid and says so. The viewer's own Undo covers a
    /// paste that changed only the picture it shows.
    fn remember_paste(&mut self, pasted: Vec<Applied<EditParams>>, done: &str) -> Option<String> {
        let viewing = self.viewer().map(|v| v.asset);
        if pasted.iter().all(|p| Some(p.id) == viewing) {
            return None;
        }
        let place = match self.route {
            Route::Grid => "",
            _ => " in the grid",
        };
        let words = format!(
            "{done} {}. Press {}{place} to undo",
            pictures(pasted.len()),
            keymap::chord(KeySpec::Char('z'), Mods::COMMAND),
        );
        self.keep_paste(pasted);
        Some(words)
    }
}

pub(super) fn pictures(count: usize) -> String {
    match count {
        1 => "1 picture".into(),
        _ => format!("{} pictures", thousands(count)),
    }
}
