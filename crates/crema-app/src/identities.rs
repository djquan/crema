//! The id each photo is known by, which it keeps when its file moves while Crema runs.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crema_core::{Asset, AssetId};

/// The photos whose id is not the one their path gives them.
#[derive(Debug, Default)]
pub struct Identities {
    given: HashMap<PathBuf, AssetId>,
    /// The values of `given`.
    taken: HashSet<AssetId>,
    fresh: u64,
}

impl Identities {
    /// The id of the asset whose primary file is at `photo`.
    pub fn of(&self, photo: &Path) -> AssetId {
        let given = self.given.get(photo).copied();
        given.unwrap_or_else(|| AssetId::of_path(photo))
    }

    pub fn know(&self, asset: Asset) -> Asset {
        let id = self.of(asset.primary().path());
        asset.known_as(id)
    }

    /// The photo at `from` is now at `to`, with the id it had. A photo that takes the place
    /// it left gets another one.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        let id = self.of(from);
        for path in [from, to] {
            if let Some(old) = self.given.remove(path) {
                self.taken.remove(&old);
            }
        }
        if id != AssetId::of_path(to) {
            self.give(to, id);
        }
        if self.taken.contains(&AssetId::of_path(from)) {
            self.fresh += 1;
            let name = format!("new photo {} at a name left behind", self.fresh);
            self.give(from, AssetId::of_path(Path::new(&name)));
        }
    }

    fn give(&mut self, path: &Path, id: AssetId) {
        self.given.insert(path.to_path_buf(), id);
        self.taken.insert(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_places_have_one_id_however_photos_move() {
        let places: Vec<PathBuf> = (0..5).map(|n| PathBuf::from(format!("/p/{n}"))).collect();
        let mut known = Identities::default();
        let mut photos: Vec<Option<AssetId>> = places.iter().map(|p| Some(known.of(p))).collect();
        let mut state = 7_u32;
        let mut pick = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as usize % places.len()
        };
        for step in 0..2_000 {
            let (from, to) = (pick(), pick());
            if from == to || photos[from].is_none() {
                continue;
            }
            known.moved(&places[from], &places[to]);
            photos[to] = photos[from].take();
            assert_eq!(Some(known.of(&places[to])), photos[to], "step {step}");
            if pick() > 1 {
                photos[from] = Some(known.of(&places[from]));
            }
            let ids: HashSet<AssetId> = places.iter().map(|place| known.of(place)).collect();
            assert_eq!(ids.len(), places.len(), "step {step}");
        }
    }
}
