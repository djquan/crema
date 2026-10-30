//! Copy Edits, Paste Edits, Paste Special (pick the sections), and Paste Most Recent Edit.

use crema_core::{AssetId, EditParams};

use super::{App, Dialog, Effect, NOT_DECODED, Severity, develops, thousands};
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

/// What plain Paste carries: everything but crop and rotation, which belong to each picture.
const PASTE: [bool; Section::ALL.len()] = {
    let mut sections = [true; Section::ALL.len()];
    sections[Section::Crop as usize] = false;
    sections
};

impl App {
    pub fn paste_sheet(&self) -> Option<&PasteSheet> {
        match &self.dialog {
            Some(Dialog::PasteSpecial(sheet)) => Some(sheet),
            _ => None,
        }
    }

    /// The viewer's edits, or the focused asset's in the grid.
    pub(super) fn copy_edits(&mut self) {
        let id = self.viewer().map(|v| v.asset).or(self.selection.focus());
        let Some((id, asset)) = id.and_then(|id| Some((id, self.library.asset(id)?))) else {
            return;
        };
        let raw = asset.primary().format().is_raw();
        let edits = match self.viewer() {
            Some(viewer) => viewer.history().current().clone(),
            None => match self.library.meta(id) {
                Some(meta) => meta.edits.clone(),
                None => return,
            },
        };
        self.clipboard = Some(Copied { edits, raw });
    }

    pub(super) fn paste_edits(&mut self) -> Vec<Effect> {
        match self.clipboard.clone() {
            Some(copied) => self.paste(&copied.edits, &PASTE, None),
            None => Vec::new(),
        }
    }

    /// Opens Paste Special with the sections the copy has on checked, except crop, and
    /// White Balance unchecked when the copy came from a RAW and goes onto a JPEG, or the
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
            Some(copied) => self.paste(&copied.edits, &sheet.sections, None),
            None => Vec::new(),
        }
    }

    /// Pastes the edits of the picture edited last onto the selection, without copying.
    pub(super) fn paste_recent(&mut self) -> Vec<Effect> {
        let Some(source) = self.last_edited else {
            return Vec::new();
        };
        let Some(edits) = self.library.meta(source).map(|m| m.edits.clone()) else {
            return Vec::new();
        };
        self.paste(&edits, &PASTE, Some(source))
    }

    /// Puts the chosen sections of `copied` onto every selected asset except `source`,
    /// skipping what Crema cannot decode and what is locked, and saying so.
    fn paste(
        &mut self,
        copied: &EditParams,
        sections: &[bool; Section::ALL.len()],
        source: Option<AssetId>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut skipped = 0;
        let mut locked: Vec<String> = Vec::new();
        for id in self.selection.in_order(self.library.shown()) {
            if Some(id) == source {
                continue;
            }
            if !self.library.asset(id).is_some_and(develops) {
                skipped += 1;
                continue;
            }
            if let Some(reason) = self.saves.edits_locked(id) {
                locked.push(reason.to_owned());
                continue;
            }
            let Some(meta) = self.library.meta(id) else {
                continue;
            };
            let mut edits = meta.edits.clone();
            for section in Section::ALL {
                if sections[section as usize] {
                    section.copy(copied, &mut edits);
                }
            }
            match self.editor().filter(|v| v.asset == id) {
                Some(viewer) => {
                    viewer.record(edits);
                    effects.extend(self.edited());
                }
                None => effects.extend(self.save_edits(id, edits)),
            }
        }
        let refused = skipped + locked.len();
        let words = match locked.first() {
            Some(reason) if refused == 1 => {
                Some(format!("Edits not pasted onto 1 picture: {reason}"))
            }
            Some(reason) => Some(format!(
                "Edits not pasted onto {} pictures: {reason}",
                thousands(refused)
            )),
            None if skipped > 0 => Some(format!(
                "Edits not pasted onto {} HEIC: {NOT_DECODED}",
                thousands(skipped)
            )),
            None => None,
        };
        if let Some(words) = words {
            self.tell(Severity::Warning, words);
        }
        effects
    }
}
