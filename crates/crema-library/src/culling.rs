//! Measures photos for culling and finds the bursts among them.
//!
//! Each photo is measured once, from the picture the camera made and not from a develop of
//! the RAW, which would take a second a photo. What was measured is kept by what is in the
//! file that was read, the JPEG of a RAW+JPEG pair. So moving or renaming one, or opening the
//! folder again, costs nothing, and a pass that was stopped carries on where it was.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;

use crema_core::Asset;
use crema_core::cull::{
    self, Acuity, Contender, GRID, LOOK_LEN, Look, Measure, Ranking, Region, Shot,
};
use crema_io::{FileStamp, read_shot_info};
use crema_pipeline::focus;
use crema_vision::Rect;

use crate::log::{Log, Record};
use crate::models::Recognition;
use crate::pool::caught;
use crate::recognition::Progress;
use crate::sightings::{PhotoKey, PhotoKeys, Places, Subject};
use crate::thumbs::{camera_file, camera_picture};

/// Starts a new file whenever what is measured changes, so that old numbers are not mixed
/// with new.
const MAGIC: &[u8; 16] = b"crema measures02";

/// Where faces and animals were seen, by photo.
#[derive(Default)]
pub struct Faces(Vec<Places>);

impl Faces {
    /// Reads what recognition has found so far for the subjects that are on, without
    /// disturbing a look going on. Nothing is read for a subject that is off, and nothing
    /// is found where recognition has not looked.
    pub fn read(sightings: &Path, wanted: &Recognition) -> Faces {
        let people = wanted.people.map(Subject::People);
        let pets = wanted.pets.then_some(Subject::Pets);
        Faces(
            people
                .into_iter()
                .chain(pets)
                .map(|subject| Places::open(sightings, subject))
                .collect(),
        )
    }

    /// Includes any new complete sightings since the previous update.
    pub fn refresh(&mut self) {
        for places in &mut self.0 {
            places.refresh();
        }
    }

    fn regions(&self, key: PhotoKey) -> Vec<Region> {
        self.0
            .iter()
            .flat_map(|places| places.get(key))
            .filter_map(region)
            .collect()
    }
}

/// The files a frame was ranked by. Faces come from the primary, focus from the camera JPEG.
#[derive(Clone, Debug, PartialEq)]
pub struct BurstSource {
    pub asset: Asset,
    pub primary: FileStamp,
    pub jpeg: Option<FileStamp>,
}

/// Frames of one burst, as positions in the photos given, in the order they were shot.
#[derive(Clone, Debug, PartialEq)]
pub struct Burst {
    pub frames: Vec<usize>,
    /// Every file used for this ranking, including both halves of a pair.
    pub sources: Vec<BurstSource>,
    /// One mark for each of `frames`.
    pub ranking: Ranking,
}

pub struct Culler {
    keys: PhotoKeys,
    measuring: bool,
    log: Log,
    measures: HashMap<PhotoKey, Measure>,
}

impl Culler {
    /// Opens what was measured before in `dir`, creating it as needed.
    pub fn open(dir: &Path) -> io::Result<Culler> {
        let mut measures = HashMap::new();
        let log = Log::open(&dir.join("measures.log"), MAGIC, |record| {
            let (key, measure) = read_measure(record)?;
            measures.insert(key, measure);
            Some(())
        })?;
        Ok(Culler {
            keys: PhotoKeys::open(dir)?,
            measuring: false,
            log,
            measures,
        })
    }

    /// Measures the photos not measured yet, `workers` at a time, telling `progress` after
    /// each. A photo that cannot be read is counted and left for the next pass. Stops
    /// early once `cancel` is set.
    pub fn measure(
        &mut self,
        photos: &[Asset],
        workers: usize,
        cancel: &AtomicBool,
        progress: impl FnMut(Progress),
    ) -> io::Result<Progress> {
        if self.measuring {
            self.keys.start_pass();
        }
        self.measure_chunk(photos, workers, cancel, progress)
    }

    /// Adds the next chunk to the current pass. A newly opened culler starts empty.
    pub fn measure_chunk(
        &mut self,
        photos: &[Asset],
        workers: usize,
        cancel: &AtomicBool,
        progress: impl FnMut(Progress),
    ) -> io::Result<Progress> {
        self.measuring = true;
        self.measure_by(measure_photo, photos, workers, cancel, progress)
    }

    fn measure_by(
        &mut self,
        look: impl Fn(&Asset) -> Option<Measure> + Sync,
        photos: &[Asset],
        workers: usize,
        cancel: &AtomicBool,
        mut progress: impl FnMut(Progress),
    ) -> io::Result<Progress> {
        let mut at = Progress {
            total: photos.len(),
            ..Progress::default()
        };
        progress(at);
        let mut queued = HashMap::<PhotoKey, Vec<&Asset>>::new();
        for photo in photos {
            if cancel.load(Ordering::Relaxed) {
                return Ok(at);
            }
            let read = camera_file(photo).path();
            // Faces are kept by the photo itself, which is not the file read here for a pair.
            let key = self.keys.key(photo.primary().path()).and_then(|primary| {
                if read == photo.primary().path() {
                    Ok(primary)
                } else {
                    self.keys.key(read)
                }
            });
            match key {
                Err(_) => {
                    at.failed += 1;
                    at.done += 1;
                }
                Ok(key) if self.measures.contains_key(&key) => at.done += 1,
                Ok(key) => queued.entry(key).or_default().push(photo),
            }
        }
        progress(at);
        let wanted: Vec<_> = queued.into_iter().collect();
        let next = AtomicUsize::new(0);
        let (sender, receiver) = mpsc::channel();
        let current = |photo: &Asset| {
            photo
                .files()
                .all(|file| self.keys.current(file.path(), true).is_some())
        };
        thread::scope(|scope| {
            for _ in 0..workers.clamp(1, wanted.len().max(1)) {
                let (sender, next, wanted, look) = (sender.clone(), &next, &wanted, &look);
                scope.spawn(move || {
                    while !cancel.load(Ordering::Relaxed)
                        && let Some((key, copies)) =
                            wanted.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        let measured = copies.iter().find_map(|photo| {
                            if cancel.load(Ordering::Relaxed) {
                                return None;
                            }
                            let measure = caught(|| look(photo)).ok().flatten()?;
                            current(photo).then_some(measure)
                        });
                        if sender.send((*key, copies, measured)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(sender);
            for (key, copies, measured) in receiver {
                if let Some(measure) = measured {
                    self.log.append(&write_measure(key, &measure))?;
                    self.measures.insert(key, measure);
                    at.failed += copies.iter().filter(|photo| !current(photo)).count();
                } else {
                    at.failed += copies.len();
                }
                at.done += copies.len();
                progress(at);
            }
            Ok(at)
        })
    }

    /// The bursts among `photos`, from what is measured of them. A photo not measured, with
    /// no capture time, or without a look-alike shot close to it is in none.
    pub fn bursts(&self, photos: &[Asset], faces: &Faces) -> Vec<Burst> {
        let current = |path: &Path| self.keys.current(path, self.measuring);
        let known: Vec<_> = photos
            .iter()
            .enumerate()
            .filter_map(|(at, photo)| {
                let (primary, stamp) = current(photo.primary().path())?;
                let (key, jpeg) = match photo {
                    Asset::Single { .. } => (primary, None),
                    Asset::Pair { jpeg, .. } => {
                        let (key, file) = current(jpeg.path())?;
                        (key, Some(file))
                    }
                };
                Some((at, self.measures.get(&key)?, primary, stamp, jpeg))
            })
            .collect();
        let measures: Vec<&Measure> = known.iter().map(|entry| entry.1).collect();
        cull::bursts(&measures)
            .into_iter()
            .map(|group| {
                let regions: Vec<Vec<Region>> =
                    group.iter().map(|&at| faces.regions(known[at].2)).collect();
                let contenders: Vec<Contender> = group
                    .iter()
                    .zip(&regions)
                    .map(|(&at, faces)| Contender {
                        measure: known[at].1,
                        faces,
                    })
                    .collect();
                Burst {
                    frames: group.iter().map(|&at| known[at].0).collect(),
                    sources: group
                        .iter()
                        .map(|&at| {
                            let (index, _, _, primary, jpeg) = known[at];
                            BurstSource {
                                asset: photos[index].clone(),
                                primary,
                                jpeg,
                            }
                        })
                        .collect(),
                    ranking: cull::rank(&contenders),
                }
            })
            .collect()
    }
}

/// A seen rectangle as a region of the picture, or `None` for one that is not on it.
fn region(rect: &Rect) -> Option<Region> {
    let on_picture = |from: f32, len: f32| {
        from.is_finite() && len.is_finite() && len > 0.0 && from >= -1.0 && from + len <= 2.0
    };
    (on_picture(rect.x, rect.width) && on_picture(rect.y, rect.height)).then_some(Region {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    })
}

/// What is measured of one photo, or `None` when it cannot be read or has no picture of the
/// camera's to judge by.
fn measure_photo(photo: &Asset) -> Option<Measure> {
    let picture = camera_picture(photo, focus::MOST_EDGE as u32).ok()??;
    let shot = shot_of(camera_file(photo).path());
    focus::measure(
        picture.as_raw(),
        picture.width() as usize,
        picture.height() as usize,
        shot,
    )
}

/// When and by what the photo was taken, as its file says.
fn shot_of(path: &Path) -> Option<Shot> {
    let info = read_shot_info(path).ok()?;
    let at_ms = info
        .captured?
        .instant()
        .checked_mul(1000)?
        .checked_add(i64::from(info.millis.unwrap_or(0)))?;
    let camera = info.camera.map_or(0, |camera| {
        let hash = blake3::hash(format!("{}\0{}", camera.make, camera.model).as_bytes());
        u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("eight bytes"))
    });
    Some(Shot { at_ms, camera })
}

const HAS_SHOT: u8 = 1;
const HAS_ACUITY: u8 = 2;

fn write_measure(key: PhotoKey, measure: &Measure) -> Vec<u8> {
    let mut record = key.bytes().to_vec();
    let flags = u8::from(measure.shot.is_some()) * HAS_SHOT
        + u8::from(measure.acuity.is_some()) * HAS_ACUITY;
    record.push(flags);
    if let Some(shot) = measure.shot {
        record.extend(shot.at_ms.to_le_bytes());
        record.extend(shot.camera.to_le_bytes());
    }
    record.extend(measure.size.0.to_le_bytes());
    record.extend(measure.size.1.to_le_bytes());
    record.extend(measure.look.0);
    if let Some(acuity) = &measure.acuity {
        record.extend(acuity.0);
    }
    record
}

fn read_measure(record: &[u8]) -> Option<(PhotoKey, Measure)> {
    let mut record = Record(record);
    let key = PhotoKey::from_bytes(record.take()?);
    let [flags] = record.take()?;
    let shot = if flags & HAS_SHOT != 0 {
        Some(Shot {
            at_ms: i64::from_le_bytes(record.take()?),
            camera: u64::from_le_bytes(record.take()?),
        })
    } else {
        None
    };
    let size = (
        u16::from_le_bytes(record.take()?),
        u16::from_le_bytes(record.take()?),
    );
    let look = Look(record.take::<LOOK_LEN>()?);
    let acuity = if flags & HAS_ACUITY != 0 {
        Some(Acuity(record.take::<{ GRID * GRID }>()?))
    } else {
        None
    };
    record.0.is_empty().then_some((
        key,
        Measure {
            shot,
            size,
            look,
            acuity,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crema_core::group_into_assets;

    #[test]
    fn a_photo_that_panics_the_decoder_counts_as_not_measured_and_the_pass_goes_on() {
        let dir = std::env::temp_dir().join(format!("crema-cull-panic-{}", std::process::id()));
        let photos = dir.join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        let paths: Vec<_> = (0..4).map(|i| photos.join(format!("{i}.jpg"))).collect();
        for (i, path) in paths.iter().enumerate() {
            std::fs::write(path, format!("photo {i}")).unwrap();
        }
        let assets = group_into_assets(paths);
        let mut culler = Culler::open(&dir.join("cache")).unwrap();
        let look = |photo: &Asset| {
            assert!(photo.primary().name() != "1.jpg", "a decoder bug");
            focus::measure(&[90; 40 * 30 * 3], 40, 30, None)
        };
        let end = culler
            .measure_by(look, &assets, 1, &AtomicBool::new(false), |_| {})
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((end.done, end.failed, end.total), (4, 1, 4));
    }
}
