//! Search and page through a snapshot, so a refresh cannot move a row under a click.
use std::collections::BTreeSet;

use crema_core::KeywordPath;

use super::normalize;

const PAGE: usize = 12;

#[derive(Clone, Debug, PartialEq)]
pub struct KeywordList {
    pub search: String,
    all: Vec<KeywordPath>,
    matches: Vec<usize>,
    start: usize,
}

impl KeywordList {
    pub(super) fn new(words: BTreeSet<KeywordPath>) -> Self {
        Self {
            search: String::new(),
            matches: (0..words.len()).collect(),
            all: words.into_iter().collect(),
            start: 0,
        }
    }

    pub fn all(&self) -> &[KeywordPath] {
        &self.all
    }

    pub(super) fn insert(&mut self, path: &KeywordPath) {
        if let Err(index) = self.all.binary_search(path) {
            self.all.insert(index, path.clone());
            self.update();
        }
    }

    pub(super) fn find(&mut self, search: String) {
        self.search = search;
        self.start = 0;
        self.update();
    }

    fn update(&mut self) {
        let part = normalize(&self.search);
        let hierarchical = part.contains(" > ");
        self.matches.clear();
        self.matches
            .extend(self.all.iter().enumerate().filter_map(|(i, path)| {
                let found = if hierarchical {
                    path.to_string().to_lowercase().contains(&part)
                } else {
                    path.levels().iter().any(|k| k.lowercase().contains(&part))
                };
                found.then_some(i)
            }));
    }

    pub(super) fn step(&mut self, next: bool) {
        if !next {
            self.start = self.start.saturating_sub(PAGE);
        } else if self.has_next() {
            self.start += PAGE;
        }
    }

    pub fn has_next(&self) -> bool {
        self.start + PAGE < self.matches.len()
    }

    pub fn has_previous(&self) -> bool {
        self.start > 0
    }

    pub fn needs_search(&self) -> bool {
        self.all.len() > PAGE
    }

    pub fn rows(&self) -> impl ExactSizeIterator<Item = &KeywordPath> {
        self.matches[self.start..]
            .iter()
            .take(PAGE)
            .map(|&index| &self.all[index])
    }

    pub fn range(&self) -> String {
        let count = self.matches.len();
        if count == 0 {
            "No matches".into()
        } else if count == 1 {
            "1 match".into()
        } else {
            format!(
                "{}–{} of {}",
                crate::app::thousands(self.start + 1),
                crate::app::thousands((self.start + PAGE).min(count)),
                crate::app::thousands(count)
            )
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeywordFilter {
    pub list: KeywordList,
    pub chosen: BTreeSet<KeywordPath>,
}

impl KeywordFilter {
    pub(super) fn new(words: BTreeSet<KeywordPath>, chosen: BTreeSet<KeywordPath>) -> Self {
        let mut list = KeywordList::new(words);
        // Show existing filters first on open. Checking a box must not reorder the list.
        if !chosen.is_empty() {
            list.matches
                .sort_by_key(|&i| !chosen.contains(&list.all[i]));
        }
        Self { list, chosen }
    }
}
