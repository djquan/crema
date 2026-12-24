//! The id each photo is known by, which it keeps when its file moves while Crema runs, and
//! which no other photo gets that takes its name.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crema_core::{Asset, AssetId};
use crema_io::FileStamp;

/// The photos whose id is not the one their path gives them.
#[derive(Debug, Default)]
pub struct Identities {
    given: HashMap<PathBuf, AssetId>,
    /// The values of `given`.
    taken: HashSet<AssetId>,
    /// The file each photo was when it was last read.
    files: HashMap<AssetId, FileStamp>,
    fresh: u64,
}

impl Identities {
    /// The id of the asset whose primary file is at `photo`.
    pub fn of(&self, photo: &Path) -> AssetId {
        let given = self.given.get(photo).copied();
        given.unwrap_or_else(|| AssetId::of_path(photo))
    }

    /// Gives `asset`, which was read as `file`, its id. If the photo known at its place was
    /// another file, this is a new photo, and the id of that one comes back too.
    pub fn know(&mut self, asset: Asset, file: FileStamp) -> (Asset, Option<AssetId>) {
        let path = asset.primary().path();
        let id = self.of(path);
        if self.files.get(&id).is_none_or(|known| *known == file) {
            self.files.insert(id, file);
            return (asset.known_as(id), None);
        }
        let new = self.renew(path);
        self.files.insert(new, file);
        (asset.known_as(new), Some(id))
    }

    /// The photo at `from` is now at `to` as `file`, with the id it had. A photo that takes
    /// the place it left gets another one.
    pub fn moved(&mut self, from: &Path, to: &Path, file: FileStamp) {
        let id = self.of(from);
        self.files.insert(id, file);
        for path in [from, to] {
            if let Some(old) = self.given.remove(path) {
                self.taken.remove(&old);
            }
        }
        if id != AssetId::of_path(to) {
            self.give(to, id);
        }
        if self.taken.contains(&AssetId::of_path(from)) {
            self.renew(from);
        }
    }

    /// Gives the place at `path` an id that no photo had.
    fn renew(&mut self, path: &Path) -> AssetId {
        if let Some(old) = self.given.remove(path) {
            self.taken.remove(&old);
        }
        self.fresh += 1;
        let name = format!("new photo {} at a name left behind", self.fresh);
        let id = AssetId::of_path(Path::new(&name));
        self.give(path, id);
        id
    }

    fn give(&mut self, path: &Path, id: AssetId) {
        self.given.insert(path.to_path_buf(), id);
        self.taken.insert(id);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use crema_core::group_into_assets;

    use super::*;

    /// The file of the `n`th photo.
    fn file(n: usize) -> FileStamp {
        FileStamp {
            device: 0,
            inode: 0,
            changed: (0, 0),
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(n as u64),
            size: 1,
        }
    }

    #[test]
    fn a_photo_keeps_its_id_and_no_other_ever_has_it_however_they_move() {
        let places: Vec<PathBuf> = (0..5).map(|n| format!("/p/{n}.jpg").into()).collect();
        let mut known = Identities::default();
        let mut state = 7_u32;
        let mut pick = |n: usize| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as usize % n
        };
        let read = |known: &mut Identities, place: &Path, photo: usize| {
            let asset = group_into_assets([place.to_path_buf()]).remove(0);
            known.know(asset, file(photo)).0.id()
        };
        let mut photos: Vec<Option<usize>> = (0..5).map(Some).collect();
        let mut ids: Vec<AssetId> = (0..5).map(|n| read(&mut known, &places[n], n)).collect();
        for step in 0..5_000 {
            let (from, to) = (pick(5), pick(5));
            match pick(3) {
                // Crema sees the photo move.
                0 if from != to && photos[from].is_some() => {
                    let photo = photos[from].take().unwrap();
                    known.moved(&places[from], &places[to], file(photo));
                    photos[to] = Some(photo);
                }
                // Another photo takes the name.
                1 => {
                    ids.push(read(&mut known, &places[to], ids.len()));
                    photos[to] = Some(ids.len() - 1);
                }
                _ => {}
            }
            for (place, photo) in places.iter().zip(&photos) {
                if let Some(photo) = *photo {
                    assert_eq!(read(&mut known, place, photo), ids[photo], "step {step}");
                }
            }
            let now: HashSet<AssetId> = places.iter().map(|place| known.of(place)).collect();
            assert_eq!(now.len(), places.len(), "step {step}");
        }
        let all: HashSet<AssetId> = ids.iter().copied().collect();
        assert!(ids.len() > 1_000);
        assert_eq!(all.len(), ids.len());
    }

    #[test]
    fn a_photo_that_takes_a_name_says_whose_it_was() {
        let mut known = Identities::default();
        let asset = || group_into_assets([PathBuf::from("/p/a.jpg")]).remove(0);
        let (first, before) = known.know(asset(), file(1));
        assert_eq!(before, None);
        assert_eq!(known.know(asset(), file(1)), (first.clone(), None));
        let (second, before) = known.know(asset(), file(2));
        assert_eq!(before, Some(first.id()));
        assert_ne!(second.id(), first.id());
        assert_eq!(known.of(Path::new("/p/a.jpg")), second.id());
    }
}
