//! Opening and closing library sources and changing the folders in the sidebar.

use std::path::PathBuf;

use crema_library::{ActiveSource, Root};

use super::{App, Effect, RootCheck};
use crate::library::Library;

impl App {
    pub(super) fn set_subfolders(&mut self, index: usize, subfolders: bool) -> Vec<Effect> {
        let Some(root) = self.config.roots.get_mut(index) else {
            return Vec::new();
        };
        if root.subfolders == subfolders {
            return Vec::new();
        }
        root.subfolders = subfolders;
        let mut effects = vec![self.save()];
        if let Some(source) = self.source.clone() {
            effects.extend(self.open_source(source));
        }
        effects
    }

    pub(super) fn remove_folder(&mut self, index: usize) -> Vec<Effect> {
        if index >= self.config.roots.len() {
            return Vec::new();
        }
        self.config.roots.remove(index);
        let mut effects = Vec::new();
        if let Some(ActiveSource::Folder(path)) = &self.source {
            if !self.config.roots.iter().any(|r| &r.path == path) {
                self.config.last_folder = None;
                if self.config.roots.is_empty() {
                    self.source = None;
                    self.config.organization.last_source = None;
                    effects.extend(self.close_folder());
                } else {
                    effects.extend(self.open_folder(0));
                }
            }
        } else if let Some(source) = self.source.clone() {
            effects.extend(self.open_source(source));
        }
        effects.push(self.save());
        effects.extend(self.look());
        effects
    }

    pub(crate) fn folder_index(&self) -> Option<usize> {
        match &self.source {
            Some(ActiveSource::Folder(path)) => {
                self.config.roots.iter().position(|r| &r.path == path)
            }
            _ => None,
        }
    }

    pub(super) fn open_folder(&mut self, index: usize) -> Vec<Effect> {
        self.open_source(ActiveSource::Folder(self.config.roots[index].path.clone()))
    }

    pub(super) fn open_source(&mut self, source: ActiveSource) -> Vec<Effect> {
        if let ActiveSource::Album(id) = source
            && self.config.organization.album(id).is_none()
        {
            return Vec::new();
        }
        let mut effects = self.close_folder();
        self.recognition.who = None;
        if let ActiveSource::Folder(path) = &source {
            self.config.last_folder = Some(path.clone());
        }
        if !self.config.organization.protected() {
            self.config.organization.last_source = Some(source.clone());
        }
        let roots = self.config.organization.roots(&source, &self.config.roots);
        self.source = Some(source);
        self.scan.active = true;
        effects.push(Effect::Scan {
            generation: self.scan.generation,
            roots,
        });
        effects.extend(self.check_roots(RootCheck::Timer));
        effects.extend(self.look_for_moves());
        effects
    }

    /// Adds the folder at `path` to the sidebar unless it is there, and opens it.
    pub(super) fn add_folder(&mut self, path: PathBuf) -> Vec<Effect> {
        self.folder_input.clear();
        let index = match self.config.roots.iter().position(|r| r.path == path) {
            Some(index) => index,
            None => {
                self.config.roots.push(Root {
                    path,
                    subfolders: true,
                });
                self.config.roots.len() - 1
            }
        };
        let mut effects = self.open_folder(index);
        effects.push(self.save());
        effects
    }

    fn close_folder(&mut self) -> Vec<Effect> {
        self.album_drag = None;
        self.album_pointer = None;
        let mut effects = self.close_viewer();
        effects.extend(self.running_batch().map(Effect::CancelExport));
        self.scan.close();
        self.scan_warnings.clear();
        self.warned.clear();
        self.unknown_metadata.clear();
        self.edit_filter = Default::default();
        self.saves.close_source();
        self.library = Library::default();
        self.relocation.close_source();
        self.thumbs.clear();
        self.selection.clear();
        self.dialog = None;
        self.scroll_y = 0.0;
        effects.extend([Effect::CancelThumbs, Effect::ScrollTo(0.0)]);
        effects
    }
}
