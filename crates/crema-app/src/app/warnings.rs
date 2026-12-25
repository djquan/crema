//! A tile shows one warning. The sheet keeps every file that needs attention.

use super::*;

impl App {
    pub(super) fn note_scan<'a>(
        &mut self,
        arrivals: impl IntoIterator<Item = &'a Arrival>,
        mut notes: Vec<ScanNote>,
    ) {
        if notes.is_empty() {
            return;
        }
        {
            let first = first_warning(&notes);
            for arrival in arrivals {
                let asset = &arrival.scanned.asset;
                if let Some(text) = first(asset) {
                    self.warned.insert(asset.id(), text.to_owned());
                }
            }
        }
        let previous: HashSet<_> = self.scan_warnings.iter().map(|w| &w.path).collect();
        notes.retain(|note| !previous.contains(&note.path));
        self.scan_warnings.extend(notes);
    }

    pub(super) fn note_failures(&mut self, failures: Vec<(AssetId, ScanNote)>) {
        let failed: HashSet<_> = failures.iter().map(|(_, note)| &note.path).collect();
        self.scan_warnings.retain(|old| !failed.contains(&old.path));
        for (id, note) in failures {
            self.library
                .set_sidecar_stamp(id, Some(SidecarStamp::Unverified(None)));
            self.unknown_metadata.insert(id);
            self.warned.insert(id, note.text.clone());
            self.scan_warnings.push(note);
        }
    }

    /// A sidecar reread says nothing about damage to the photo itself.
    pub(super) fn note_rereads(&mut self, rereads: &[Reread]) {
        let mut sidecars = HashSet::new();
        let mut repaired = Vec::new();
        let mut unreadable = Vec::new();
        for read in rereads {
            let error = match &read.edits_lock {
                Some(EditsLock::Unreadable(error)) => Some(error.to_string()),
                Some(lock) if read.edits.is_none() => Some(lock.to_string()),
                _ => None,
            };
            if error.is_none() && !self.warned.contains_key(&read.id) {
                continue;
            }
            let Some(asset) = self.library.asset(read.id) else {
                continue;
            };
            let path = asset.sidecar_path();
            if let Some(text) = error {
                self.warned.insert(read.id, text.clone());
                unreadable.push(ScanNote {
                    path: path.clone(),
                    text,
                });
            } else {
                self.warned.remove(&read.id);
                repaired.push(asset);
            }
            sidecars.insert(path);
        }
        if sidecars.is_empty() {
            return;
        }
        self.scan_warnings
            .retain(|note| !sidecars.contains(&note.path));
        if !self.scan_warnings.is_empty() && !repaired.is_empty() {
            let first = first_warning(&self.scan_warnings);
            for asset in repaired {
                if let Some(text) = first(asset) {
                    self.warned.insert(asset.id(), text.to_owned());
                }
            }
        }
        self.scan_warnings.extend(unreadable);
    }

    /// Drops what was said to be wrong with the files of the photos `ids`.
    pub(super) fn forget_warnings(&mut self, ids: &[AssetId]) {
        if !self.scan_warnings.is_empty() {
            let photos = ids.iter().filter_map(|&id| self.library.asset(id));
            let paths: HashSet<_> = photos.flat_map(warning_paths).collect();
            self.scan_warnings
                .retain(|note| !paths.contains(&note.path));
        }
        for id in ids {
            self.warned.remove(id);
            self.unknown_metadata.remove(id);
        }
    }
}

pub(super) fn warning_paths(asset: &Asset) -> impl Iterator<Item = PathBuf> {
    asset
        .files()
        .map(|file| file.path().to_owned())
        .chain([asset.sidecar_path()])
        .chain(asset.old_sidecar_path())
}

/// Keep scan order even when several files in a pair have warnings.
fn first_warning<'a>(notes: &'a [ScanNote]) -> impl Fn(&Asset) -> Option<&'a str> {
    let mut by_path = HashMap::with_capacity(notes.len());
    for (i, note) in notes.iter().enumerate() {
        by_path.entry(&note.path).or_insert(i);
    }
    move |asset| {
        warning_paths(asset)
            .filter_map(|path| by_path.get(&path))
            .min()
            .map(|&i| notes[i].text.as_str())
    }
}
