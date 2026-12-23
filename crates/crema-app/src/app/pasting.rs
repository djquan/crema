//! Copy Edits, Paste Edits, Paste Special (pick the sections), and Paste Most Recent Edit,
//! and undoing the last paste as a whole.

use crema_core::{AssetId, EditParams};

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

/// One picture a paste changed, and its edits on both sides of it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pasted {
    id: AssetId,
    before: EditParams,
    after: EditParams,
}

/// What plain Paste carries: everything but crop, rotation, and masks, which belong to what
/// is in each picture, and the lens correction, which moves what lies under them.
const PASTE: [bool; Section::ALL.len()] = {
    let mut sections = [true; Section::ALL.len()];
    sections[Section::Crop as usize] = false;
    sections[Section::Masks as usize] = false;
    sections[Section::Lens as usize] = false;
    sections
};

impl App {
    pub fn paste_sheet(&self) -> Option<&PasteSheet> {
        match &self.dialog {
            Some(Dialog::PasteSpecial(sheet)) => Some(sheet),
            _ => None,
        }
    }

    /// The current picture's edits, as the viewer shows them if it is open.
    pub(super) fn copy_edits(&mut self) {
        let id = self.current_asset();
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
    /// skipping what is locked and saying so.
    fn paste(
        &mut self,
        copied: &EditParams,
        sections: &[bool; Section::ALL.len()],
        source: Option<AssetId>,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut locked: Vec<String> = Vec::new();
        let mut pasted: Vec<Pasted> = Vec::new();
        for id in self.selection.in_order(self.library.shown()) {
            if Some(id) == source {
                continue;
            }
            if let Some(reason) = self.saves.edits_locked(id) {
                locked.push(reason.to_owned());
                continue;
            }
            let Some(meta) = self.library.meta(id) else {
                continue;
            };
            let before = meta.edits.clone();
            let mut edits = before.clone();
            for section in Section::ALL {
                if sections[section as usize] {
                    section.copy(copied, &mut edits);
                }
            }
            if edits != before {
                pasted.push(Pasted {
                    id,
                    before,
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
        let refused = locked.first().map(|reason| {
            let count = pictures(locked.len());
            format!("Edits not pasted onto {count}: {reason}")
        });
        let done = self.remember_paste(pasted);
        let severity = match refused {
            Some(_) => Severity::Warning,
            None => Severity::Info,
        };
        let words: Vec<String> = refused.into_iter().chain(done).collect();
        if !words.is_empty() {
            self.tell(severity, words.join(". "));
        }
        effects
    }

    /// Keeps `pasted` for Undo in the grid and says so. The viewer's own Undo covers a
    /// paste that changed only the picture it shows.
    fn remember_paste(&mut self, pasted: Vec<Pasted>) -> Option<String> {
        let viewing = self.viewer().map(|v| v.asset);
        if pasted.iter().all(|p| Some(p.id) == viewing) {
            return None;
        }
        let place = match self.route {
            Route::Grid => "",
            _ => " in the grid",
        };
        let words = format!(
            "Edits pasted onto {}. Press {}{place} to undo",
            pictures(pasted.len()),
            keymap::chord(KeySpec::Char('z'), Mods::COMMAND),
        );
        self.last_paste = pasted;
        Some(words)
    }

    /// Puts back what the last paste replaced, except where the edits changed again since.
    /// Pictures outside the open folder wait for an undo there.
    pub(super) fn undo_paste(&mut self) -> Vec<Effect> {
        let pasted = std::mem::take(&mut self.last_paste);
        if pasted.is_empty() {
            self.tell(Severity::Info, "Nothing to undo");
            return Vec::new();
        }
        let mut effects = Vec::new();
        let (mut undone, mut changed) = (0, 0);
        for paste in pasted {
            match self.library.meta(paste.id).map(|m| &m.edits) {
                None => self.last_paste.push(paste),
                Some(edits) if *edits == paste.before => {}
                Some(edits)
                    if *edits != paste.after || self.saves.edits_locked(paste.id).is_some() =>
                {
                    changed += 1;
                }
                Some(_) => {
                    undone += 1;
                    effects.extend(self.save_edits(paste.id, paste.before));
                }
            }
        }
        let mut words = match undone {
            0 => "Nothing to undo".to_owned(),
            _ => format!("Paste undone on {}", pictures(undone)),
        };
        if changed > 0 {
            words += &format!("; {} edited since left alone", thousands(changed));
        }
        if !self.last_paste.is_empty() {
            let away = thousands(self.last_paste.len());
            words += &format!("; {away} not in this folder");
        }
        self.tell(Severity::Info, words);
        effects
    }
}

fn pictures(count: usize) -> String {
    match count {
        1 => "1 picture".into(),
        _ => format!("{} pictures", thousands(count)),
    }
}
