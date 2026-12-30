//! The Presets sheet: looks saved under a name, put onto the selection, renamed, and deleted.

use crema_core::EditParams;
use crema_library::{Preset, PresetSections};

use super::pasting::{Copied, PASTE, Words, pictures};
use super::{App, Dialog, Effect};
use crate::panel::Section;

#[derive(Clone, Debug, PartialEq)]
pub enum PresetSheet {
    List,
    /// Naming the current picture's edits and choosing the sections to keep.
    Save {
        name: String,
        sections: PresetSections,
        copied: Box<Copied>,
        error: Option<String>,
    },
    Rename {
        from: String,
        name: String,
        error: Option<String>,
    },
    Delete(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PresetEdit {
    /// Puts the preset with this name onto the selection.
    Apply(String),
    New,
    Rename(String),
    Delete(String),
    Name(String),
    Section(Section),
}

/// `edits` with `preset` over them, in a picture whose file is a RAW or not. White Balance
/// stays the picture's own when the preset took it from the other kind.
pub fn with_preset(preset: &Preset, edits: &EditParams, raw: bool) -> EditParams {
    preset_change(preset, edits, raw).unwrap_or_else(|| edits.clone())
}

fn preset_change(preset: &Preset, edits: &EditParams, raw: bool) -> Option<EditParams> {
    let mut sections = preset.sections;
    sections[Section::WhiteBalance.index()] &= preset.raw == raw;
    Section::merge(edits, &preset.edits, &sections)
}

impl App {
    pub fn preset_sheet(&self) -> Option<&PresetSheet> {
        match &self.dialog {
            Some(Dialog::Presets(sheet)) => Some(sheet),
            _ => None,
        }
    }

    pub(super) fn open_presets(&mut self) -> Vec<Effect> {
        if self.dialog.is_none() {
            self.show_presets(PresetSheet::List);
        }
        Vec::new()
    }

    fn show_presets(&mut self, sheet: PresetSheet) {
        self.dialog = Some(Dialog::Presets(Box::new(sheet)));
    }

    pub(super) fn update_presets(&mut self, edit: PresetEdit) -> Vec<Effect> {
        let Some(Dialog::Presets(sheet)) = &mut self.dialog else {
            return Vec::new();
        };
        match (edit, &mut **sheet) {
            (PresetEdit::Apply(name), PresetSheet::List) => return self.apply_preset(&name),
            (PresetEdit::New, PresetSheet::List) => {
                let Some(copied) = self.current_edits() else {
                    return Vec::new();
                };
                let mut sections = PASTE;
                for section in Section::ALL {
                    sections[section as usize] &= section.enabled(&copied.edits);
                }
                self.show_presets(PresetSheet::Save {
                    name: String::new(),
                    sections,
                    copied: Box::new(copied),
                    error: None,
                });
                return vec![Effect::Focus(crate::view::PRESET_NAME)];
            }
            (PresetEdit::Rename(from), PresetSheet::List) => {
                self.show_presets(PresetSheet::Rename {
                    name: from.clone(),
                    from,
                    error: None,
                });
                return vec![Effect::Focus(crate::view::PRESET_NAME)];
            }
            (PresetEdit::Delete(name), PresetSheet::List) => {
                self.show_presets(PresetSheet::Delete(name));
            }
            (
                PresetEdit::Name(text),
                PresetSheet::Save { name, error, .. } | PresetSheet::Rename { name, error, .. },
            ) => {
                *name = text;
                *error = None;
            }
            (
                PresetEdit::Section(section),
                PresetSheet::Save {
                    sections, error, ..
                },
            ) => {
                sections[section as usize] ^= true;
                *error = None;
            }
            _ => {}
        }
        Vec::new()
    }

    pub(super) fn confirm_presets(&mut self, sheet: PresetSheet) -> Vec<Effect> {
        let presets = &mut self.config.presets;
        let refused = match sheet.clone() {
            PresetSheet::List => {
                self.show_presets(PresetSheet::List);
                return Vec::new();
            }
            PresetSheet::Save {
                name,
                sections,
                copied,
                ..
            } => {
                let Copied { edits, raw } = *copied;
                presets.save(Preset {
                    name,
                    sections,
                    edits,
                    raw,
                })
            }
            PresetSheet::Rename { from, name, .. } => presets.rename(&from, &name),
            PresetSheet::Delete(name) => {
                presets.remove(&name);
                Ok(())
            }
        };
        let Err(why) = refused else {
            self.show_presets(PresetSheet::List);
            return vec![self.save()];
        };
        let mut sheet = sheet;
        if let PresetSheet::Save { error, .. } | PresetSheet::Rename { error, .. } = &mut sheet {
            *error = Some(why.to_string());
        }
        self.show_presets(sheet);
        Vec::new()
    }

    /// Escape: from naming or deleting back to the list, and from the list out.
    pub(super) fn cancel_presets(&mut self, sheet: PresetSheet) -> Vec<Effect> {
        if sheet != PresetSheet::List {
            self.show_presets(PresetSheet::List);
        }
        Vec::new()
    }

    fn apply_preset(&mut self, name: &str) -> Vec<Effect> {
        let Some(preset) = self.config.presets.get(name).cloned() else {
            return Vec::new();
        };
        self.dialog = None;
        let mut spared = 0;
        if preset.sections[Section::WhiteBalance as usize] {
            let targets = self.selection.in_order(self.library.shown());
            let other = targets.iter().filter(|&&id| {
                let asset = self.library.asset(id);
                asset.is_some_and(|a| a.primary().format().is_raw() != preset.raw)
            });
            spared = other.count();
        }
        let note = (spared > 0).then(|| {
            let from = if preset.raw { "RAW" } else { "JPEG" };
            let count = pictures(spared);
            format!("White Balance came from a {from}, so it is left alone on {count}")
        });
        let words = Words {
            done: format!("“{name}” applied to"),
            refused: format!("“{name}” not applied to"),
            note,
        };
        self.put(|edits, raw| preset_change(&preset, edits, raw), None, words)
    }
}
