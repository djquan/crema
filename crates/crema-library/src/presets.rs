//! Looks saved under a name, stored in the settings file.

use crema_core::EditParams;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const SECTIONS: usize = EditParams::MODULE_KEYS.len();

/// The modules a preset sets, in the order of `EditParams::MODULE_KEYS`. It leaves the others
/// as they are in the picture.
pub type PresetSections = [bool; SECTIONS];

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub sections: PresetSections,
    pub edits: EditParams,
    /// Whether the edits came from a RAW, whose White Balance means something else on a JPEG.
    pub raw: bool,
}

/// One stored preset: what the file says, and what this version makes of it. A preset that a
/// newer Crema wrote, or that is damaged, is only stored text here, and every save writes it
/// back.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    stored: toml::Value,
    preset: Option<Preset>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Presets {
    entries: Vec<Entry>,
    /// What the file holds when it is not a list at all. Nothing can be added to it then.
    foreign: Option<toml::Value>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PresetError {
    #[error("Enter a name")]
    NoName,
    #[error("Choose at least one section")]
    NoSections,
    #[error("Another preset has this name")]
    Taken,
    #[error("The settings file holds presets this version cannot read. They are kept as they are")]
    Foreign,
    #[error("These edits cannot be stored: {0}")]
    Encode(#[from] toml::ser::Error),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    name: String,
    /// Names from `MODULE_KEYS`.
    sections: Vec<String>,
    raw: bool,
    #[serde(default)]
    edits: toml::Table,
}

fn read(stored: &toml::Value) -> Option<Preset> {
    let Stored {
        name,
        sections: names,
        raw,
        edits,
    } = stored.clone().try_into().ok()?;
    let mut sections = [false; SECTIONS];
    for name in &names {
        sections[EditParams::MODULE_KEYS.iter().position(|key| key == name)?] = true;
    }
    let stored = toml::Value::Table(edits);
    let edits: EditParams = stored.clone().try_into().ok()?;
    let understood = toml::Value::try_from(&edits).ok()?;
    let usable =
        !name.trim().is_empty() && sections.contains(&true) && holds_all_of(&understood, &stored);
    usable.then_some(Preset {
        name,
        sections,
        edits,
        raw,
    })
}

/// Whether `understood` has every key of `stored`, at every level. One that it lacks is a
/// setting this version does not know.
fn holds_all_of(understood: &toml::Value, stored: &toml::Value) -> bool {
    use toml::Value::{Array, Table};
    match (understood, stored) {
        (Table(understood), Table(stored)) => stored.iter().all(|(key, stored)| {
            let known = understood.get(key);
            known.is_some_and(|known| holds_all_of(known, stored))
        }),
        (Array(understood), Array(stored)) => {
            let mut pairs = understood.iter().zip(stored);
            understood.len() == stored.len() && pairs.all(|(u, s)| holds_all_of(u, s))
        }
        _ => true,
    }
}

impl Entry {
    fn new(preset: Preset) -> Result<Entry, PresetError> {
        let keys = EditParams::MODULE_KEYS.iter().zip(preset.sections);
        let sections: Vec<String> = keys
            .filter(|(_, on)| *on)
            .map(|(key, _)| (*key).to_owned())
            .collect();
        let mut edits = toml::Table::try_from(&preset.edits)?;
        edits.retain(|key, _| sections.iter().any(|s| s.as_str() == key));
        let stored = toml::Value::try_from(Stored {
            name: preset.name,
            sections,
            raw: preset.raw,
            edits,
        })?;
        Ok(Entry {
            preset: read(&stored),
            stored,
        })
    }

    fn name(&self) -> Option<&str> {
        self.stored.get("name")?.as_str()
    }
}

impl Presets {
    /// The presets this version can apply, in the order they were saved.
    pub fn iter(&self) -> impl Iterator<Item = &Preset> {
        self.entries.iter().filter_map(|e| e.preset.as_ref())
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.foreign.is_none()
    }

    pub fn get(&self, name: &str) -> Option<&Preset> {
        self.iter().find(|preset| preset.name == name)
    }

    /// How many are kept without this version knowing what they do.
    pub fn unreadable(&self) -> usize {
        let entries = self.entries.iter().filter(|e| e.preset.is_none()).count();
        entries + usize::from(self.foreign.is_some())
    }

    /// Adds `preset`, in place of the one with its name if there is one.
    pub fn save(&mut self, mut preset: Preset) -> Result<(), PresetError> {
        preset.name = self.free_name(&preset.name, Some(&preset.name))?;
        if !preset.sections.contains(&true) {
            return Err(PresetError::NoSections);
        }
        let entry = Entry::new(preset)?;
        match self.entries.iter_mut().find(|e| e.name() == entry.name()) {
            Some(old) => *old = entry,
            None => self.entries.push(entry),
        }
        Ok(())
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), PresetError> {
        let name = self.free_name(to, Some(from))?;
        let entry = self.readable(from);
        if let Some(entry) = entry.map(|index| &mut self.entries[index]) {
            if let Some(table) = entry.stored.as_table_mut() {
                table.insert("name".into(), name.into());
            }
            entry.preset = read(&entry.stored);
        }
        Ok(())
    }

    pub fn remove(&mut self, name: &str) {
        if let Some(index) = self.readable(name) {
            self.entries.remove(index);
        }
    }

    fn readable(&self, name: &str) -> Option<usize> {
        let named = |e: &Entry| e.preset.as_ref().is_some_and(|p| p.name == name);
        self.entries.iter().position(named)
    }

    /// `name` as it is stored, unless a preset other than `own`, or one this version cannot
    /// read, has it.
    fn free_name(&self, name: &str, own: Option<&str>) -> Result<String, PresetError> {
        if self.foreign.is_some() {
            return Err(PresetError::Foreign);
        }
        let name = name.trim();
        if name.is_empty() {
            return Err(PresetError::NoName);
        }
        let own = own.map(str::trim);
        let taken = |e: &Entry| e.name() == Some(name) && (e.preset.is_none() || own != Some(name));
        match self.entries.iter().any(taken) {
            true => Err(PresetError::Taken),
            false => Ok(name.to_owned()),
        }
    }
}

impl Serialize for Presets {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.foreign {
            Some(foreign) => foreign.serialize(serializer),
            None => serializer.collect_seq(self.entries.iter().map(|e| &e.stored)),
        }
    }
}

impl<'de> Deserialize<'de> for Presets {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Presets, D::Error> {
        Ok(match toml::Value::deserialize(deserializer)? {
            toml::Value::Array(list) => Presets {
                entries: list
                    .into_iter()
                    .map(|stored| Entry {
                        preset: read(&stored),
                        stored,
                    })
                    .collect(),
                foreign: None,
            },
            foreign => Presets {
                entries: Vec::new(),
                foreign: Some(foreign),
            },
        })
    }
}
