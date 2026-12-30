//! Keywords: the viewer's panel, the Add / Remove Keywords sheet, the keyword clipboard,
//! and the keyword filter. Every change is written to the sidecars at once, as ratings are.

use std::collections::BTreeMap;

use crema_core::{AssetId, KeywordPath};
use crema_io::xmp::{KeywordChange, SidecarChange};

mod list;
pub use list::{KeywordFilter, KeywordList};

use super::{App, Dialog, Effect, Route};
use crate::viewer::Panel;

/// The id of the Add field, in the panel and in the sheet.
pub const KEYWORD_FIELD: &str = "keyword-field";

/// How many completions the Add field offers at most.
pub(super) const SUGGESTIONS: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub enum KeywordEdit {
    /// The Add field's text changed.
    Type(String),
    /// Enter in the Add field: adds what it holds.
    Submit,
    Add(KeywordPath),
    Remove(KeywordPath),
    /// Narrows the grid to assets with this keyword too.
    Filter(KeywordPath),
    Unfilter(KeywordPath),
    ChooseFilter,
    Find(String),
    NextPage,
    PreviousPage,
    ToggleFilter(KeywordPath),
    ClearKeywords,
}

/// The inverse of just the changes that took effect on each photo.
pub(super) type KeywordUndo = BTreeMap<AssetId, KeywordChange>;

/// Changes are written immediately. Cancel applies their inverse to the current sidecars.
#[derive(Clone, Debug, PartialEq)]
pub struct KeywordSheet {
    pub ids: Vec<AssetId>,
    undo: KeywordUndo,
    /// The rows: every keyword the assets had at the start or were given since, so one
    /// removed from all of them can be added back.
    pub listed: KeywordList,
}

impl KeywordSheet {
    fn remember(&mut self, changes: KeywordUndo) {
        for (id, change) in changes {
            let back = self.undo.entry(id).or_default();
            for word in change.add {
                if !back.remove.remove(&word) {
                    back.add.insert(word);
                }
            }
            for word in change.remove {
                if !back.add.remove(&word) {
                    back.remove.insert(word);
                }
            }
            if back.is_empty() {
                self.undo.remove(&id);
            }
        }
    }
}

impl App {
    pub fn keyword_sheet(&self) -> Option<&KeywordSheet> {
        match &self.dialog {
            Some(Dialog::Keywords(sheet)) => Some(sheet),
            _ => None,
        }
    }

    pub fn keyword_entry(&self) -> &str {
        &self.keyword_entry
    }

    /// What adding or removing a keyword changes: the sheet's assets while it is open.
    pub fn keyword_targets(&self) -> Vec<AssetId> {
        match self.keyword_sheet() {
            Some(sheet) => sheet.ids.clone(),
            None => self.targets(),
        }
    }

    /// Library keywords that complete the Add field's text: those with a level that starts
    /// with it, ignoring case, leaving out ones every target already has.
    pub fn keyword_suggestions(&self) -> Vec<&KeywordPath> {
        let typed = normalize(&self.keyword_entry);
        if typed.is_empty() {
            return Vec::new();
        }
        let completes = completion(&typed);
        let targets = self.keyword_targets();
        let everywhere = |path: &KeywordPath| {
            !targets.is_empty()
                && targets.iter().all(|&id| {
                    self.library
                        .meta(id)
                        .is_some_and(|m| m.keywords.contains(path))
                })
        };
        self.library
            .keywords()
            .filter(|path| completes(path) && !everywhere(path))
            .take(SUGGESTIONS)
            .collect()
    }

    pub(super) fn update_keywords(&mut self, edit: KeywordEdit) -> Vec<Effect> {
        match edit {
            KeywordEdit::Find(_) | KeywordEdit::NextPage | KeywordEdit::PreviousPage => {
                let list = match &mut self.dialog {
                    Some(Dialog::FilterKeywords(filter)) => &mut filter.list,
                    Some(Dialog::Keywords(sheet)) => &mut sheet.listed,
                    _ => return Vec::new(),
                };
                if let KeywordEdit::Find(search) = edit {
                    list.find(search);
                } else {
                    list.step(edit == KeywordEdit::NextPage);
                }
                Vec::new()
            }
            KeywordEdit::ClearKeywords => {
                if let Some(Dialog::FilterKeywords(filter)) = &mut self.dialog {
                    filter.chosen.clear();
                }
                Vec::new()
            }
            KeywordEdit::ToggleFilter(path) => {
                if let Some(Dialog::FilterKeywords(filter)) = &mut self.dialog
                    && !filter.chosen.remove(&path)
                {
                    filter.chosen.insert(path);
                }
                Vec::new()
            }
            _ if matches!(self.dialog, Some(Dialog::FilterKeywords(_))) => Vec::new(),
            KeywordEdit::ChooseFilter => {
                if self.dialog.is_some() || !matches!(self.route, Route::Grid) {
                    return Vec::new();
                }
                let chosen = self.config.last_query.keywords.clone();
                let words = self.library.keywords().chain(&chosen).cloned().collect();
                self.dialog = Some(Dialog::FilterKeywords(Box::new(KeywordFilter::new(
                    words, chosen,
                ))));
                vec![Effect::Focus(KEYWORD_FIELD)]
            }
            KeywordEdit::Type(text) => {
                self.keyword_entry = text;
                Vec::new()
            }
            KeywordEdit::Submit if self.keyword_entry.trim().is_empty() => {
                match self.dialog.take() {
                    Some(Dialog::Keywords(sheet)) => self.close_keyword_sheet(*sheet, true),
                    other => {
                        self.dialog = other;
                        Vec::new()
                    }
                }
            }
            KeywordEdit::Submit => match KeywordPath::parse(&self.keyword_entry) {
                Ok(path) => {
                    self.keyword_entry.clear();
                    self.add_keyword(path)
                }
                Err(_) => Vec::new(),
            },
            KeywordEdit::Add(path) => {
                self.keyword_entry.clear();
                self.add_keyword(path)
            }
            KeywordEdit::Remove(path) => self.retag(KeywordChange {
                remove: [path].into(),
                ..KeywordChange::default()
            }),
            KeywordEdit::Filter(path) => {
                if self.config.last_query.keywords.insert(path) {
                    self.query_changed()
                } else {
                    Vec::new()
                }
            }
            KeywordEdit::Unfilter(path) => {
                if self.config.last_query.keywords.remove(&path) {
                    self.query_changed()
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Adds `path` to the targets, each level spelled as the library already spells it when
    /// they differ only in case, so `dog` does not become a second `Dog`.
    fn add_keyword(&mut self, path: KeywordPath) -> Vec<Effect> {
        let path = path.respelled(self.library.keywords());
        if let Some(Dialog::Keywords(sheet)) = &mut self.dialog {
            sheet.listed.insert(&path);
        }
        self.retag(KeywordChange {
            add: [path].into(),
            ..KeywordChange::default()
        })
    }

    /// Makes `change` to the keywords of every target.
    fn retag(&mut self, change: KeywordChange) -> Vec<Effect> {
        let ids = self.keyword_targets();
        let (effects, undo) = self.change_keywords(ids.into_iter().map(|id| (id, change.clone())));
        if let Some(Dialog::Keywords(sheet)) = &mut self.dialog {
            sheet.remember(undo);
        } else if matches!(self.route, Route::Grid) {
            self.keep_keywords(undo);
        }
        effects
    }

    fn change_keywords(
        &mut self,
        changes: impl IntoIterator<Item = (AssetId, KeywordChange)>,
    ) -> (Vec<Effect>, KeywordUndo) {
        let mut effects = Vec::new();
        let mut undo = KeywordUndo::new();
        for (id, keywords) in changes {
            let Some(asset) = self.library.asset(id).cloned() else {
                continue;
            };
            let Some(now) = self.library.meta(id).map(|meta| &meta.keywords) else {
                continue;
            };
            let back = KeywordChange {
                add: keywords.remove.intersection(now).cloned().collect(),
                remove: keywords.add.difference(now).cloned().collect(),
            };
            let change = SidecarChange {
                keywords,
                ..SidecarChange::default()
            };
            if back.is_empty() {
                effects.extend(self.confirm(id, asset, change));
                continue;
            }
            undo.insert(id, back);
            if let Some(meta) = self.library.meta_mut(id) {
                meta.keywords = change.keywords.apply(std::mem::take(&mut meta.keywords));
            }
            effects.extend(self.write(id, asset, SidecarChange::default(), change));
        }
        if !undo.is_empty() {
            effects.extend(self.requery());
        }
        (effects, undo)
    }

    pub(super) fn undo_keywords(
        &mut self,
        mut undo: KeywordUndo,
    ) -> (Vec<Effect>, KeywordUndo, usize) {
        let mut changed = 0;
        undo.retain(|&id, back| {
            let Some(meta) = self.library.meta(id) else {
                return false;
            };
            back.add.retain(|word| !meta.keywords.contains(word));
            back.remove.retain(|word| meta.keywords.contains(word));
            if back.is_empty() {
                changed += 1;
                return false;
            }
            true
        });
        let (effects, inverse) = self.change_keywords(undo);
        (effects, inverse, changed)
    }

    /// Cmd+K: the viewer's Keywords panel, with the cursor in its Add field.
    pub(super) fn focus_keywords(&mut self) -> Vec<Effect> {
        match self.viewer_mut() {
            Some(viewer) if viewer.crop.is_none() => {
                viewer.panel = Panel::Keywords;
                vec![Effect::Focus(KEYWORD_FIELD)]
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn open_keyword_sheet(&mut self) -> Vec<Effect> {
        let ids = self.keyword_targets();
        if self.dialog.is_some() || ids.is_empty() {
            return Vec::new();
        }
        let listed = ids
            .iter()
            .filter_map(|&id| self.library.meta(id))
            .flat_map(|meta| meta.keywords.iter().cloned())
            .collect();
        self.keyword_entry.clear();
        self.dialog = Some(Dialog::Keywords(Box::new(KeywordSheet {
            ids,
            undo: KeywordUndo::new(),
            listed: KeywordList::new(listed),
        })));
        vec![Effect::Focus(KEYWORD_FIELD)]
    }

    pub(super) fn close_keyword_sheet(&mut self, sheet: KeywordSheet, keep: bool) -> Vec<Effect> {
        self.keyword_entry.clear();
        if keep {
            if matches!(self.route, Route::Grid) {
                self.keep_keywords(sheet.undo);
            }
            Vec::new()
        } else {
            self.undo_keywords(sheet.undo).0
        }
    }

    pub(super) fn copy_keywords(&mut self) {
        if let Some(meta) = self.current_asset().and_then(|id| self.library.meta(id)) {
            self.keyword_clipboard = Some(meta.keywords.clone());
        }
    }

    /// Adds the copied keywords to every target, keeping the ones they have.
    pub(super) fn paste_keywords(&mut self) -> Vec<Effect> {
        let Some(copied) = self.keyword_clipboard.clone() else {
            return Vec::new();
        };
        self.retag(KeywordChange {
            add: copied,
            ..KeywordChange::default()
        })
    }

    pub(super) fn clear_filter(&mut self) -> Vec<Effect> {
        let query = &mut self.config.last_query;
        query.rating = Default::default();
        query.flag = None;
        query.file_type = None;
        query.edited = None;
        query.keywords.clear();
        query.name_contains.clear();
        self.recognition.who = None;
        self.query_changed()
    }
}

/// What a person typed, lowercased with its levels trimmed and joined as the panel shows
/// them, so `animals|d` and `Animals > D` read alike. A trailing separator stays.
fn normalize(typed: &str) -> String {
    let levels: Vec<&str> = typed.split(['>', '|']).map(str::trim).collect();
    let joined = levels.join(" > ");
    if joined.chars().all(|c| c == '>' || c.is_whitespace()) {
        return String::new();
    }
    joined.to_lowercase()
}

/// Match whole parent levels and the prefix of the last level, at any depth.
fn completion(typed: &str) -> impl Fn(&KeywordPath) -> bool + '_ {
    let (parents, last) = match typed.rsplit_once(" > ") {
        Some((head, tail)) => (head.split(" > ").collect::<Vec<_>>(), tail),
        None => (Vec::new(), typed),
    };
    move |path| {
        path.levels().windows(parents.len() + 1).any(|levels| {
            levels[parents.len()].lowercase().starts_with(last)
                && parents
                    .iter()
                    .zip(levels)
                    .all(|(part, level)| *part == level.lowercase())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> KeywordPath {
        KeywordPath::parse(text).unwrap()
    }

    #[test]
    fn typed_text_normalizes_either_separator() {
        assert_eq!(normalize("Animals|D"), "animals > d");
        assert_eq!(normalize("  Animals >  Dog "), "animals > dog");
        assert_eq!(normalize("Animals >"), "animals > ");
        assert_eq!(normalize("  "), "");
        assert_eq!(normalize(">"), "");
    }

    #[test]
    fn completion_matches_the_start_of_any_level_ignoring_case() {
        let puppy = path("Animals > Dog > Puppy");
        for typed in [
            "a",
            "animals",
            "animals > d",
            "animals > dog > p",
            "do",
            "dog > pu",
            "dog|",
            "Animals|Dog|",
            "pup",
        ] {
            assert!(completion(&normalize(typed))(&puppy), "{typed}");
        }
        for typed in [
            "nimals",
            "og",
            "animals > p",
            "puppy >",
            "puppy > x",
            "animals dog",
            "ani > dog",
        ] {
            assert!(!completion(&normalize(typed))(&puppy), "{typed}");
        }
    }
}
