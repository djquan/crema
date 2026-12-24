use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};

/// A part of the picture that was found by looking at it, as a map of how much each place
/// belongs to it. The map is stored, so showing it needs nothing that found it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Area {
    pub of: AreaKind,
    /// The size of the map, which covers the whole upright picture.
    pub width: u32,
    pub height: u32,
    /// Rows from the top, each place 0 to 255. See `pack`.
    data: Arc<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AreaKind {
    Subject,
    Sky,
}

impl Area {
    /// The longest side a map may have. A larger one does nothing.
    pub const MOST_SIDE: u32 = 2048;

    /// `None` when `alpha` is not `width` by `height`, or a side is 0 or too long.
    pub fn new(of: AreaKind, width: u32, height: u32, alpha: &[u8]) -> Option<Area> {
        (places(width, height)? == alpha.len()).then(|| Area {
            of,
            width,
            height,
            data: Arc::new(base64(&pack(alpha))),
        })
    }

    /// The map, or `None` when what is stored is not one.
    pub fn alpha(&self) -> Option<Vec<u8>> {
        let size = places(self.width, self.height)?;
        unpack(&unbase64(&self.data)?, size)
    }

    /// Reuse the last few unpacked maps while rendering successive edits. Each is
    /// at most 4 MiB. A weak key leaves the packed string free to go with its history.
    pub fn shared_alpha(&self) -> Option<Arc<[u8]>> {
        struct Map {
            data: Weak<String>,
            alpha: Arc<[u8]>,
        }
        static MAPS: Mutex<Vec<Map>> = Mutex::new(Vec::new());
        const KEPT: usize = 4;
        let size = places(self.width, self.height)?;
        let data = Arc::downgrade(&self.data);
        let lock = || MAPS.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut maps = lock();
            if let Some(i) = maps
                .iter()
                .position(|m| m.data.ptr_eq(&data) && m.alpha.len() == size)
            {
                let alpha = maps[i].alpha.clone();
                maps[..=i].rotate_right(1);
                return Some(alpha);
            }
        }
        let alpha: Arc<[u8]> = self.alpha()?.into();
        let mut maps = lock();
        maps.truncate(KEPT - 1);
        maps.insert(
            0,
            Map {
                data,
                alpha: alpha.clone(),
            },
        );
        Some(alpha)
    }
}

fn places(width: u32, height: u32) -> Option<usize> {
    let fits = |side: u32| (1..=Area::MOST_SIDE).contains(&side);
    (fits(width) && fits(height)).then(|| width as usize * height as usize)
}

/// Most places are all in or all out, so a 0 or a 255 is followed by how many more of it
/// come, seven bits to a byte with the lowest first and the top bit set on all but the last.
/// Any other value stands for itself.
fn pack(alpha: &[u8]) -> Vec<u8> {
    let mut packed = Vec::new();
    for run in alpha.chunk_by(|a, b| a == b) {
        if !matches!(run[0], 0 | 255) {
            packed.extend_from_slice(run);
            continue;
        }
        packed.push(run[0]);
        let mut more = run.len() - 1;
        while more >= 128 {
            packed.push(more as u8 | 128);
            more >>= 7;
        }
        packed.push(more as u8);
    }
    packed
}

/// Undoes `pack`, for exactly `places` places.
fn unpack(packed: &[u8], places: usize) -> Option<Vec<u8>> {
    let mut alpha = Vec::with_capacity(places);
    let mut bytes = packed.iter().copied();
    while let Some(value) = bytes.next() {
        let mut more = 0;
        if matches!(value, 0 | 255) {
            for shift in (0..).step_by(7) {
                let byte = bytes.next().filter(|_| shift < 28)?;
                more |= usize::from(byte & 127) << shift;
                if byte < 128 {
                    break;
                }
            }
        }
        if more >= places - alpha.len() {
            return None;
        }
        alpha.resize(alpha.len() + more + 1, value);
    }
    (alpha.len() == places).then_some(alpha)
}

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 without padding.
fn base64(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let at = |i: usize| u32::from(three.get(i).copied().unwrap_or(0));
        let bits = at(0) << 16 | at(1) << 8 | at(2);
        for digit in 0..=three.len() {
            text.push(char::from(DIGITS[(bits >> (18 - 6 * digit)) as usize & 63]));
        }
    }
    text
}

fn unbase64(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3 + 2);
    for four in text.as_bytes().chunks(4) {
        let mut bits = 0;
        for (i, digit) in four.iter().enumerate() {
            let value = match digit {
                b'A'..=b'Z' => digit - b'A',
                b'a'..=b'z' => digit - b'a' + 26,
                b'0'..=b'9' => digit - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            bits |= u32::from(value) << (18 - 6 * i);
        }
        let whole = [(bits >> 16) as u8, (bits >> 8) as u8, bits as u8];
        bytes.extend_from_slice(&whole[..four.len() - 1]);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sky(width: u32, height: u32, alpha: &[u8]) -> Option<Area> {
        Area::new(AreaKind::Sky, width, height, alpha)
    }

    #[test]
    fn cloned_maps_share_storage_and_round_trip_as_text() {
        let map = sky(2, 2, &[0, 80, 128, 255]).unwrap();
        let mut copy = map.clone();
        assert!(Arc::ptr_eq(&map.data, &copy.data));
        assert_eq!(&*copy.shared_alpha().unwrap(), &[0, 80, 128, 255]);
        let text = toml::to_string(&map).unwrap();
        assert!(text.contains(&format!("data = \"{}\"", map.data)));
        assert_eq!(toml::from_str::<Area>(&text).unwrap(), map);
        copy.width = 1;
        assert!(copy.shared_alpha().is_none());
    }

    #[test]
    fn a_map_comes_back_as_it_was_stored() {
        let mut seed = 7_u32;
        let mut random = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 16
        };
        for size in [(1, 1), (2, 1), (3, 5), (300, 7), (129, 129), (2048, 2)] {
            let places = (size.0 * size.1) as usize;
            let mut alpha = Vec::new();
            while alpha.len() < places {
                let value = [0, 255, 1, 254, random() as u8][random() as usize % 5];
                let run = 1 + random() as usize % 700;
                alpha.resize((alpha.len() + run).min(places), value);
            }
            let area = sky(size.0, size.1, &alpha).unwrap();
            assert_eq!(area.alpha().unwrap(), alpha, "{size:?}");
        }
    }

    #[test]
    fn an_area_that_is_all_in_takes_a_few_bytes() {
        let area = sky(2048, 2048, &vec![255; 2048 * 2048]).unwrap();
        assert!(area.data.len() < 10, "{}", area.data);
        assert_eq!(area.alpha().unwrap().len(), 2048 * 2048);
    }

    #[test]
    fn a_map_of_another_size_is_refused() {
        assert_eq!(sky(3, 3, &[0; 8]), None);
        assert_eq!(sky(0, 3, &[]), None);
        assert_eq!(sky(2049, 1, &[0; 2049]), None);
    }

    #[test]
    fn stored_text_that_is_no_map_of_its_size_gives_none() {
        let stored = |width, height, packed: &[u8]| Area {
            of: AreaKind::Sky,
            width,
            height,
            data: Arc::new(base64(packed)),
        };
        assert_eq!(stored(2, 2, &[0, 3]).alpha(), Some(vec![0; 4]));
        let huge = [255, 255, 255, 255, 255, 255, 255, 255, 127];
        for packed in [
            &[][..],
            &[0],
            &[0, 2],
            &[0, 4],
            &[9, 9, 9],
            &[9; 5],
            &[9; 6],
            &[0, 128],
            &huge,
        ] {
            assert_eq!(stored(2, 2, packed).alpha(), None, "{packed:?}");
        }
        assert_eq!(stored(u32::MAX, u32::MAX, &[0, 0]).alpha(), None);
        for text in ["é", "A", "AAA=", "A A", "AA\n"] {
            let mut area = stored(1, 1, &[7]);
            area.data = Arc::new(text.into());
            assert_eq!(area.alpha(), None, "{text:?}");
        }
    }
}
