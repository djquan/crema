//! Finds the members of manual albums that were moved or renamed outside Crema, by what the
//! photos hold and never by guessing.
//!
//! A member is missing only when it can be told to be: its folder can be read and the file is
//! not in it, or its folder is gone while a configured folder above it is there. A drive that
//! is away is not a move, so a member whose recorded mount point is not mounted is left alone,
//! whatever else is found.
//!
//! A missing member is repaired when exactly one file in the folders Crema looks at has its
//! content: the same length, the same key, and the same hash of every byte. A copy beside the
//! original never starts a search, because the original is still there. Two copies, or none,
//! change nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crema_core::{Format, fold_name};

use crate::keybook::{Fingerprint, KeyBook, Known, full_hash};
use crate::scan::{Root, walk};
use crate::sightings::{PhotoKey, Stamp};

/// How far one search goes before it stops and repairs nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub folders: usize,
    /// Files looked at by name and size. Only files of a wanted size are read.
    pub files: usize,
    /// Files read at both ends to get their key.
    pub keyed: usize,
    pub time: Duration,
}

impl Default for Bounds {
    fn default() -> Bounds {
        Bounds {
            folders: 50_000,
            files: 500_000,
            keyed: 30_000,
            time: Duration::from_secs(120),
        }
    }
}

/// Files above this size are not read whole, so a photo this large is not repaired.
pub const LARGEST_HASHED: u64 = 2 << 30;
/// Files with the key of a missing photo that are read whole, at most, before there is
/// plainly more than one.
const MOST_ALIKE: usize = 8;
/// Names of one file name offered for a member whose key was never recorded.
const MOST_SAME_NAME: usize = 4;

#[derive(Clone, Debug, Default)]
pub struct Request {
    /// The configured folders, with their Show Subfolders settings.
    pub roots: Vec<Root>,
    /// The members of each manual album.
    pub albums: Vec<BTreeSet<PathBuf>>,
    /// Paths not to be repaired from now on: their repair was undone, or the photo went to
    /// the Trash.
    pub declined: BTreeSet<PathBuf>,
    pub bounds: Bounds,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repair {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// Why a missing member was not repaired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Left {
    /// Its content was recorded, and no file has it in the folders looked at.
    Nowhere,
    /// Two or more files have its content, or other missing members share it.
    Several(Vec<PathBuf>),
    /// It went missing before its content was recorded. Files of the same name, which may
    /// or may not be the photo.
    NotRecorded { same_name: Vec<PathBuf> },
    /// The search could not be finished, so one match could not be told from several.
    Unsearched(String),
    /// The person undid the repair, or moved the photo to the Trash.
    Declined,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Searched {
    pub folders: usize,
    pub files: usize,
    pub keyed: usize,
    pub hashed: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub repairs: Vec<Repair>,
    pub left: BTreeMap<PathBuf, Left>,
    /// Members whose drive or folder could not be judged, which are left alone.
    pub unjudged: usize,
    pub searched: Searched,
    /// Why a repair could not be recorded, or `None`.
    pub recording: Option<String>,
}

pub struct Look {
    pub report: Report,
    /// The members that are there, to have their content recorded.
    pub present: Vec<PathBuf>,
}

/// The photos of `request`'s albums that moved, and where to.
pub fn look(book: &mut KeyBook, request: &Request, cancel: &AtomicBool) -> Look {
    let started = Instant::now();
    let places: Vec<PathBuf> = request
        .roots
        .iter()
        .filter_map(|root| {
            let path = fs::canonicalize(&root.path).ok()?;
            fs::read_dir(&path).ok()?;
            Some(path)
        })
        .collect();
    let members: BTreeSet<&PathBuf> = request.albums.iter().flatten().collect();
    let mut report = Report::default();
    for path in &request.declined {
        if let Some(known) = book.get(path)
            && !known.declined
        {
            let declined = Known {
                declined: true,
                ..known.clone()
            };
            if let Err(e) = book.insert(path, declined) {
                report.recording = Some(e.to_string());
            }
        }
    }
    let mut present = BTreeSet::new();
    let mut wanted = Vec::new();
    let mut unrecorded = Vec::new();
    for &path in &members {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let known = book.get(path);
        match standing(path, &places, known.and_then(|k| k.volume.as_deref())) {
            Standing::Present => {
                present.insert(path.clone());
            }
            Standing::Unjudged => report.unjudged += 1,
            Standing::Missing => match known {
                Some(known) if known.declined => {
                    report.left.insert(path.clone(), Left::Declined);
                }
                Some(known) => wanted.push((path.clone(), known.clone())),
                None => unrecorded.push(path.clone()),
            },
        }
    }
    if !cancel.load(Ordering::Relaxed) && !(wanted.is_empty() && unrecorded.is_empty()) {
        let mut folders: Vec<Root> = request.roots.clone();
        folders.extend(
            present
                .iter()
                .filter_map(|path| path.parent())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(|path| Root {
                    path: path.to_path_buf(),
                    subfolders: false,
                }),
        );
        let search = Search::run(request, &folders, &wanted, &unrecorded, cancel, started);
        report.searched = search.searched.clone();
        resolve(
            book,
            request,
            &search,
            &wanted,
            &present,
            cancel,
            &mut report,
        );
        for path in unrecorded {
            let same_name = search.same_name(&path);
            report.left.insert(path, Left::NotRecorded { same_name });
        }
    }
    Look {
        report,
        present: present.into_iter().collect(),
    }
}

enum Standing {
    Present,
    Missing,
    Unjudged,
}

/// Whether `path` is there, is missing, or cannot be told. `places` are the configured
/// folders that can be read now; `volume` is the mount point it was recorded under.
fn standing(path: &Path, places: &[PathBuf], volume: Option<&Path>) -> Standing {
    match fs::symlink_metadata(path) {
        Ok(_) => return Standing::Present,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Standing::Unjudged,
    }
    let Some(dir) = path.parent() else {
        return Standing::Unjudged;
    };
    match fs::read_dir(dir) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if !places.iter().any(|place| dir.starts_with(place)) {
                return Standing::Unjudged;
            }
        }
        Err(_) => return Standing::Unjudged,
    }
    if volume.is_some_and(|volume| !mounted(volume)) {
        return Standing::Unjudged;
    }
    Standing::Missing
}

/// The mount point `dir` is under, which is `None` on the volume the system started from.
pub(crate) fn volume_of(dir: &Path) -> Option<PathBuf> {
    let device = fs::metadata(dir).ok()?.dev();
    let mut current = dir;
    while let Some(parent) = current.parent() {
        match fs::metadata(parent) {
            Ok(meta) if meta.dev() == device => current = parent,
            Ok(_) => return Some(current.to_path_buf()),
            Err(_) => return None,
        }
    }
    None
}

/// Whether a volume is mounted at `mount`: it is a folder on another device than its parent.
/// An empty folder left where a drive was is not.
fn mounted(mount: &Path) -> bool {
    let (Ok(here), Some(parent)) = (fs::metadata(mount), mount.parent()) else {
        return false;
    };
    fs::metadata(parent).is_ok_and(|above| above.dev() != here.dev())
}

/// A file that is a stand-in for one kept elsewhere: reading it would fetch it.
fn online_only(meta: &fs::Metadata) -> bool {
    meta.len() > 0 && meta.blocks() == 0
}

struct Candidate {
    path: PathBuf,
    stamp: Stamp,
}

/// What looking through the folders found.
struct Search {
    by_len: HashMap<u64, Vec<Candidate>>,
    /// Files of a wanted size that could not be read: online only, or unreadable.
    unread: HashMap<u64, usize>,
    names: HashMap<Vec<u8>, Vec<PathBuf>>,
    /// Why the search did not cover everything, or `None`.
    stopped: Option<String>,
    searched: Searched,
}

impl Search {
    fn run(
        request: &Request,
        folders: &[Root],
        wanted: &[(PathBuf, Known)],
        unrecorded: &[PathBuf],
        cancel: &AtomicBool,
        started: Instant,
    ) -> Search {
        let sizes: BTreeSet<u64> = wanted.iter().map(|(_, known)| known.stamp.len).collect();
        let wanted_names: BTreeSet<Vec<u8>> = unrecorded
            .iter()
            .filter_map(|path| path.file_name().map(fold_name))
            .collect();
        let bounds = request.bounds;
        let mut search = Search {
            by_len: HashMap::new(),
            unread: HashMap::new(),
            names: HashMap::new(),
            stopped: None,
            searched: Searched::default(),
        };
        let configured: BTreeSet<&Path> = request.roots.iter().map(|r| r.path.as_path()).collect();
        'walk: for listing in walk(folders) {
            let listing = match listing {
                Ok(listing) => listing,
                Err(warning) => {
                    let crate::Problem::Unlistable(e) = &warning.problem else {
                        continue;
                    };
                    let skippable = e.kind() == io::ErrorKind::PermissionDenied
                        && !configured.contains(warning.path.as_path());
                    if !skippable {
                        search.stop(format!("{} could not be read", warning.path.display()));
                        break 'walk;
                    }
                    continue;
                }
            };
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            search.searched.folders += 1;
            if search.searched.folders > bounds.folders {
                search.stop(format!("more than {} folders", bounds.folders));
                break;
            }
            for file in listing.files {
                search.searched.files += 1;
                if search.searched.files > bounds.files {
                    search.stop(format!("more than {} files", bounds.files));
                    break 'walk;
                }
                if search.searched.files.is_multiple_of(256) && started.elapsed() > bounds.time {
                    search.stop(format!("more than {} seconds", bounds.time.as_secs()));
                    break 'walk;
                }
                if let Some(name) = file.file_name().map(fold_name)
                    && wanted_names.contains(&name)
                {
                    let same = search.names.entry(name).or_default();
                    if same.len() < MOST_SAME_NAME {
                        same.push(file.clone());
                    }
                }
                if file.extension().and_then(Format::from_extension).is_none() {
                    continue;
                }
                let Ok(meta) = fs::metadata(&file) else {
                    continue;
                };
                if !sizes.contains(&meta.len()) {
                    continue;
                }
                match Stamp::of_metadata(&meta) {
                    Ok(stamp) if !online_only(&meta) => search
                        .by_len
                        .entry(meta.len())
                        .or_default()
                        .push(Candidate { path: file, stamp }),
                    _ => *search.unread.entry(meta.len()).or_default() += 1,
                }
            }
        }
        if cancel.load(Ordering::Relaxed) {
            search.stop("stopped".into());
        }
        search
    }

    fn stop(&mut self, why: String) {
        self.stopped.get_or_insert(why);
    }

    fn same_name(&self, path: &Path) -> Vec<PathBuf> {
        path.file_name()
            .and_then(|name| self.names.get(&fold_name(name)))
            .map(|names| {
                let mut names: Vec<_> = names.iter().filter(|n| *n != path).cloned().collect();
                names.sort();
                names
            })
            .unwrap_or_default()
    }
}

/// The key of each file read so far, and the hash of every byte of those that needed one.
struct Proof<'a> {
    book: &'a KeyBook,
    cancel: &'a AtomicBool,
    keys: HashMap<PathBuf, Option<PhotoKey>>,
    fulls: HashMap<PathBuf, Option<[u8; 32]>>,
    searched: Searched,
    most_keyed: usize,
    stopped: Option<String>,
}

impl Proof<'_> {
    /// The key of `candidate`, from the book when the file is what it was, or `None` when
    /// it cannot be read or the bound on reads is reached.
    fn key(&mut self, candidate: &Candidate) -> Option<PhotoKey> {
        if let Some(known) = self.book.get(&candidate.path)
            && known.stamp == candidate.stamp
        {
            return Some(known.fingerprint.key);
        }
        if let Some(key) = self.keys.get(&candidate.path) {
            return *key;
        }
        if self.searched.keyed >= self.most_keyed {
            let most = self.most_keyed;
            self.stopped
                .get_or_insert_with(|| format!("more than {most} photos of one size to compare"));
            return None;
        }
        self.searched.keyed += 1;
        let key = PhotoKey::of(&candidate.path).ok();
        self.keys.insert(candidate.path.clone(), key);
        key
    }

    fn full(&mut self, candidate: &Candidate) -> Option<[u8; 32]> {
        if let Some(known) = self.book.get(&candidate.path)
            && known.stamp == candidate.stamp
        {
            return Some(known.fingerprint.full);
        }
        if let Some(full) = self.fulls.get(&candidate.path) {
            return *full;
        }
        self.searched.hashed += 1;
        let full = full_hash(&candidate.path, self.cancel).ok().flatten();
        self.fulls.insert(candidate.path.clone(), full);
        full
    }

    /// Whether a file of this size could not be read, so that it cannot be ruled out.
    fn unreadable(&self, candidates: &[Candidate]) -> bool {
        candidates
            .iter()
            .any(|c| matches!(self.keys.get(&c.path), Some(None)))
    }
}

/// What one missing member came to.
enum Outcome {
    Found(PathBuf),
    Left(Left),
}

fn resolve(
    book: &mut KeyBook,
    request: &Request,
    search: &Search,
    wanted: &[(PathBuf, Known)],
    present: &BTreeSet<PathBuf>,
    cancel: &AtomicBool,
    report: &mut Report,
) {
    let mut proof = Proof {
        book,
        cancel,
        keys: HashMap::new(),
        fulls: HashMap::new(),
        searched: search.searched.clone(),
        most_keyed: request.bounds.keyed,
        stopped: None,
    };
    let none: &[Candidate] = &[];
    let mut outcomes: Vec<Outcome> = Vec::new();
    for (_, known) in wanted {
        let size = known.stamp.len;
        let candidates = search.by_len.get(&size).map_or(none, Vec::as_slice);
        outcomes.push(if let Some(why) = &search.stopped {
            Outcome::Left(Left::Unsearched(why.clone()))
        } else if search.unread.contains_key(&size) {
            Outcome::Left(Left::Unsearched(
                "a photo of the same size is online only or cannot be read".into(),
            ))
        } else {
            let mut alike = Vec::new();
            for candidate in candidates {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if proof.key(candidate) == Some(known.fingerprint.key)
                    && !present.contains(&candidate.path)
                {
                    alike.push(candidate);
                    if alike.len() > MOST_ALIKE {
                        break;
                    }
                }
            }
            let mut proven = Vec::new();
            if alike.len() <= MOST_ALIKE {
                for candidate in alike.iter().copied() {
                    if proof.full(candidate) == Some(known.fingerprint.full) {
                        proven.push(candidate.path.clone());
                    }
                }
            }
            if cancel.load(Ordering::Relaxed) {
                Outcome::Left(Left::Unsearched("stopped".into()))
            } else if let Some(why) = proof.stopped.clone() {
                Outcome::Left(Left::Unsearched(why))
            } else if proof.unreadable(candidates) {
                Outcome::Left(Left::Unsearched(
                    "a photo of the same size cannot be read".into(),
                ))
            } else if alike.len() > MOST_ALIKE {
                Outcome::Left(Left::Several(
                    alike.iter().map(|c| c.path.clone()).collect(),
                ))
            } else {
                match proven.len() {
                    0 => Outcome::Left(Left::Nowhere),
                    1 => Outcome::Found(proven.remove(0)),
                    _ => Outcome::Left(Left::Several(proven)),
                }
            }
        });
    }
    let stamps: HashMap<&Path, Stamp> = search
        .by_len
        .values()
        .flatten()
        .map(|c| (c.path.as_path(), c.stamp))
        .collect();
    // Two missing photos with one content cannot both be told from one file.
    let mut shares: HashMap<[u8; 32], usize> = HashMap::new();
    for ((_, known), outcome) in wanted.iter().zip(&outcomes) {
        if matches!(outcome, Outcome::Found(_)) {
            *shares.entry(known.fingerprint.full).or_default() += 1;
        }
    }
    report.searched.keyed = proof.searched.keyed;
    report.searched.hashed = proof.searched.hashed;
    let mut learned = Vec::new();
    for ((path, known), outcome) in wanted.iter().zip(outcomes) {
        match outcome {
            Outcome::Found(to) if shares[&known.fingerprint.full] > 1 => {
                report.left.insert(path.clone(), Left::Several(vec![to]));
            }
            Outcome::Found(to) => {
                if let Some(stamp) = stamps.get(to.as_path()) {
                    let volume = to.parent().and_then(volume_of);
                    learned.push((
                        to.clone(),
                        Known {
                            stamp: *stamp,
                            fingerprint: known.fingerprint,
                            volume,
                            declined: false,
                        },
                    ));
                }
                report.repairs.push(Repair {
                    from: path.clone(),
                    to,
                });
            }
            Outcome::Left(left) => {
                report.left.insert(path.clone(), left);
            }
        }
    }
    for (path, known) in learned {
        if let Err(e) = book.insert(&path, known) {
            report.recording = Some(e.to_string());
        }
    }
}

/// What a pass over the members that are there recorded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Learned {
    pub recorded: usize,
    /// Members of which nothing was recorded, and why.
    pub skipped: Vec<(PathBuf, String)>,
}

/// Records what each of `paths` holds, unless the record is of the file as it is now. A photo
/// edited in place gets a new record under its path, so it stays the same photo. Files that
/// are online only, or larger than `LARGEST_HASHED`, are not read. Stops when `cancel` is set,
/// with every record made so far on disk.
pub fn learn(book: &mut KeyBook, paths: &[PathBuf], cancel: &AtomicBool) -> io::Result<Learned> {
    let mut learned = Learned::default();
    let mut volumes: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let skip = |learned: &mut Learned, why: &str| {
            learned.skipped.push((path.clone(), why.to_owned()));
        };
        let meta = match fs::metadata(path) {
            Ok(meta) => meta,
            Err(e) => {
                skip(&mut learned, &e.to_string());
                continue;
            }
        };
        if online_only(&meta) {
            skip(&mut learned, "it is kept online and was not read");
            continue;
        }
        if meta.len() > LARGEST_HASHED {
            skip(&mut learned, "it is too large to read whole");
            continue;
        }
        let stamp = Stamp::of_metadata(&meta)?;
        let volume = match path.parent() {
            Some(dir) => volumes
                .entry(dir.to_path_buf())
                .or_insert_with(|| volume_of(dir))
                .clone(),
            None => None,
        };
        let fingerprint = match book.get(path) {
            Some(known) if known.stamp == stamp => {
                if known.volume == volume && !known.declined {
                    continue;
                }
                known.fingerprint
            }
            _ => match Fingerprint::of(path, cancel) {
                Ok(Some(fingerprint)) => fingerprint,
                Ok(None) => break,
                Err(e) => {
                    skip(&mut learned, &e.to_string());
                    continue;
                }
            },
        };
        if Stamp::of(path).ok() != Some(stamp) {
            skip(&mut learned, "it changed while it was read");
            continue;
        }
        book.insert(
            path,
            Known {
                stamp,
                fingerprint,
                volume,
                declined: false,
            },
        )?;
        learned.recorded += 1;
    }
    Ok(learned)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::PermissionsExt;
    use std::time::SystemTime;

    use super::*;
    use crate::sightings::tests::Folder;

    /// Bytes that differ with `seed` all through, so no two photos agree at the ends.
    fn bytes(seed: u8, len: usize) -> Vec<u8> {
        let mut state = u32::from(seed).wrapping_mul(2_654_435_761).wrapping_add(1);
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect()
    }

    const LEN: usize = 300 << 10;

    struct World {
        folder: Folder,
        book: KeyBook,
        root: PathBuf,
        no: AtomicBool,
    }

    impl World {
        fn new(label: &str) -> World {
            let folder = Folder::new(label);
            let root = fs::canonicalize(&folder.0).unwrap().join("library");
            fs::create_dir_all(&root).unwrap();
            let (book, _) = KeyBook::open(&folder.0.join("data/keys.log")).unwrap();
            World {
                folder,
                book,
                root,
                no: AtomicBool::new(false),
            }
        }

        fn reopen(&mut self) {
            let (book, aside) = KeyBook::open(&self.folder.0.join("data/keys.log")).unwrap();
            assert_eq!(aside, None);
            self.book = book;
        }

        fn at(&self, relative: &str) -> PathBuf {
            self.root.join(relative)
        }

        fn photo(&self, relative: &str, seed: u8) -> PathBuf {
            self.photo_of(relative, &bytes(seed, LEN))
        }

        fn photo_of(&self, relative: &str, content: &[u8]) -> PathBuf {
            let path = self.at(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        }

        fn record(&mut self, paths: &[&PathBuf]) {
            let paths: Vec<PathBuf> = paths.iter().map(|p| (*p).clone()).collect();
            let learned = learn(&mut self.book, &paths, &self.no).unwrap();
            assert!(learned.skipped.is_empty(), "{:?}", learned.skipped);
        }

        fn request(&self, members: &[&PathBuf]) -> Request {
            Request {
                roots: vec![Root {
                    path: self.root.clone(),
                    subfolders: true,
                }],
                albums: vec![members.iter().map(|p| (*p).clone()).collect()],
                ..Request::default()
            }
        }

        fn look(&mut self, request: &Request) -> Report {
            look(&mut self.book, request, &self.no).report
        }
    }

    fn repairs(report: &Report) -> Vec<(PathBuf, PathBuf)> {
        report
            .repairs
            .iter()
            .map(|r| (r.from.clone(), r.to.clone()))
            .collect()
    }

    #[test]
    fn a_renamed_folder_is_followed_by_the_photos_in_it() {
        let mut w = World::new("relocate-rename");
        let one = w.photo("trip/one.arw", 1);
        let two = w.photo("trip/two.arw", 2);
        w.photo("other/three.arw", 3);
        w.record(&[&one, &two]);
        fs::rename(w.at("trip"), w.at("trip-2024")).unwrap();
        let report = w.look(&w.request(&[&one, &two]));
        assert_eq!(
            repairs(&report),
            [
                (one.clone(), w.at("trip-2024/one.arw")),
                (two.clone(), w.at("trip-2024/two.arw"))
            ]
        );
        assert!(report.left.is_empty());
    }

    #[test]
    fn a_photo_moved_to_another_folder_is_found_there_and_recorded_under_its_new_path() {
        let mut w = World::new("relocate-move");
        let one = w.photo("a/one.arw", 1);
        w.photo("a/two.arw", 2);
        w.record(&[&one]);
        fs::create_dir_all(w.at("b/deep")).unwrap();
        fs::rename(&one, w.at("b/deep/one.arw")).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(repairs(&report), [(one.clone(), w.at("b/deep/one.arw"))]);
        let new = w.at("b/deep/one.arw");
        assert_eq!(
            w.book.get(&new).map(|k| k.fingerprint),
            w.book.get(&one).map(|k| k.fingerprint),
            "the next move is found from the new path too"
        );
        fs::rename(&new, w.at("c.arw")).unwrap();
        let again = w.look(&w.request(&[&new]));
        assert_eq!(repairs(&again), [(new, w.at("c.arw"))]);
    }

    #[test]
    fn a_photo_where_the_album_says_starts_no_search() {
        let mut w = World::new("relocate-present");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        let copy = w.at("b/copy.arw");
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::copy(&one, &copy).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(
            report,
            Report::default(),
            "a copy beside it changes nothing"
        );
    }

    #[test]
    fn two_copies_with_the_original_gone_repair_nothing_and_name_both() {
        let mut w = World::new("relocate-two");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        fs::create_dir_all(w.at("b")).unwrap();
        fs::create_dir_all(w.at("c")).unwrap();
        fs::copy(&one, w.at("b/one.arw")).unwrap();
        fs::rename(&one, w.at("c/one-again.arw")).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert!(report.repairs.is_empty());
        assert_eq!(
            report.left[&one],
            Left::Several(vec![w.at("b/one.arw"), w.at("c/one-again.arw")])
        );
    }

    #[test]
    fn a_file_that_is_a_member_itself_is_not_the_photo_that_moved() {
        let mut w = World::new("relocate-member");
        let one = w.photo("a/one.arw", 1);
        let copy = w.at("b/copy.arw");
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::copy(&one, &copy).unwrap();
        w.record(&[&one, &copy]);
        fs::remove_file(&one).unwrap();
        let report = w.look(&w.request(&[&one, &copy]));
        assert!(report.repairs.is_empty());
        assert_eq!(report.left[&one], Left::Nowhere);
        fs::create_dir_all(w.at("c")).unwrap();
        fs::copy(&copy, w.at("c/moved.arw")).unwrap();
        let report = w.look(&w.request(&[&one, &copy]));
        assert_eq!(repairs(&report), [(one, w.at("c/moved.arw"))]);
    }

    #[test]
    fn two_missing_photos_with_one_content_are_not_both_given_the_one_file_left() {
        let mut w = World::new("relocate-twins");
        let first = w.photo("a/first.arw", 1);
        let second = w.at("a/second.arw");
        fs::copy(&first, &second).unwrap();
        w.record(&[&first, &second]);
        fs::create_dir_all(w.at("b")).unwrap();
        fs::rename(&first, w.at("b/only.arw")).unwrap();
        fs::remove_file(&second).unwrap();
        let report = w.look(&w.request(&[&first, &second]));
        assert!(report.repairs.is_empty());
        assert_eq!(report.left.len(), 2);
        assert!(matches!(report.left[&first], Left::Several(_)));
    }

    #[test]
    fn a_retouched_copy_with_the_same_length_and_ends_is_not_the_photo() {
        let mut w = World::new("relocate-retouched");
        let original = bytes(1, 400 << 10);
        let one = w.photo_of("a/one.dng", &original);
        w.record(&[&one]);
        let mut retouched = original.clone();
        retouched[200 << 10] ^= 0x55;
        w.photo_of("b/retouched.dng", &retouched);
        fs::remove_file(&one).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert!(report.repairs.is_empty());
        assert_eq!(report.left[&one], Left::Nowhere);
        assert_eq!(
            PhotoKey::of(&w.at("b/retouched.dng")).unwrap(),
            w.book.get(&one).unwrap().fingerprint.key,
            "only the full hash tells them apart"
        );
        let found = w.photo_of("c/original-back.dng", &original);
        let report = w.look(&w.request(&[&one]));
        assert_eq!(repairs(&report), [(one, found)]);
    }

    #[test]
    fn photos_of_one_size_with_other_content_are_not_matches() {
        let mut w = World::new("relocate-size");
        let one = w.photo("a/one.arw", 1);
        w.photo("b/same-size.arw", 2);
        w.photo("b/same-size-too.arw", 3);
        w.record(&[&one]);
        fs::remove_file(&one).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(report.left[&one], Left::Nowhere);
        assert_eq!(report.searched.keyed, 2, "both were read, nothing else was");
        assert_eq!(report.searched.hashed, 0);
    }

    #[test]
    fn only_files_of_the_missing_photos_size_are_read() {
        let mut w = World::new("relocate-sizes");
        let one = w.photo("a/one.arw", 1);
        for n in 0..40 {
            w.photo_of(&format!("b/{n}.arw"), &bytes(n, LEN + 1 + usize::from(n)));
        }
        w.record(&[&one]);
        fs::rename(&one, w.at("b/moved.arw")).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(report.repairs.len(), 1);
        assert_eq!(report.searched.keyed, 1);
        assert_eq!(report.searched.hashed, 1);
        assert_eq!(report.searched.files, 41);
    }

    #[test]
    fn a_member_whose_mount_point_is_an_empty_folder_is_left_alone_and_comes_back_unchanged() {
        let mut w = World::new("relocate-away");
        let drive = w.at("drive");
        let one = w.photo("drive/trip/one.arw", 1);
        w.record(&[&one]);
        let known = w.book.get(&one).unwrap().clone();
        // As recorded while the drive was mounted there.
        w.book
            .insert(
                &one,
                Known {
                    volume: Some(drive.clone()),
                    ..known
                },
            )
            .unwrap();
        fs::create_dir_all(w.at("elsewhere")).unwrap();
        fs::rename(&one, w.at("elsewhere/one-copy.arw")).unwrap();
        fs::remove_dir(w.at("drive/trip")).unwrap();
        for what in ["the folder is empty", "the folder is gone"] {
            if what == "the folder is gone" {
                fs::remove_dir(&drive).unwrap();
            }
            let report = w.look(&w.request(&[&one]));
            assert!(report.repairs.is_empty(), "{what}");
            assert!(report.left.is_empty(), "{what}: it is not even missing");
            assert_eq!(report.unjudged, 1, "{what}");
            assert_eq!(report.searched, Searched::default(), "{what}: no search");
        }
        fs::create_dir_all(w.at("drive/trip")).unwrap();
        fs::rename(w.at("elsewhere/one-copy.arw"), &one).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(
            report,
            Report::default(),
            "the drive is back, so is the photo"
        );
    }

    #[test]
    fn a_mount_point_that_is_still_mounted_lets_a_move_be_found() {
        let shm = Path::new("/dev/shm");
        if !shm.is_dir() {
            return;
        }
        let base = shm.join(format!("crema-relocate-mounted-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("a")).unwrap();
        let root = fs::canonicalize(&base).unwrap();
        let one = root.join("a/one.arw");
        fs::write(&one, bytes(1, LEN)).unwrap();
        let folder = Folder::new("relocate-mounted");
        let (mut book, _) = KeyBook::open(&folder.0.join("keys.log")).unwrap();
        let no = AtomicBool::new(false);
        learn(&mut book, std::slice::from_ref(&one), &no).unwrap();
        assert_eq!(book.get(&one).unwrap().volume.as_deref(), Some(shm));
        fs::rename(root.join("a"), root.join("b")).unwrap();
        let request = Request {
            roots: vec![Root {
                path: root.clone(),
                subfolders: true,
            }],
            albums: vec![BTreeSet::from([one.clone()])],
            ..Request::default()
        };
        let report = look(&mut book, &request, &no).report;
        let _ = fs::remove_dir_all(&base);
        assert_eq!(repairs(&report), [(one, root.join("b/one.arw"))]);
    }

    #[test]
    fn a_configured_folder_that_is_missing_makes_its_members_unjudged_not_missing() {
        let mut w = World::new("relocate-root-away");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        let other = w.folder.0.join("other-root");
        fs::create_dir_all(&other).unwrap();
        let copy = other.join("one.arw");
        fs::copy(&one, &copy).unwrap();
        fs::remove_dir_all(w.at("a")).unwrap();
        fs::remove_dir_all(&w.root).unwrap();
        let mut request = w.request(&[&one]);
        request.roots.push(Root {
            path: fs::canonicalize(&other).unwrap(),
            subfolders: true,
        });
        let report = w.look(&request);
        assert_eq!(report.repairs, []);
        assert!(report.left.is_empty());
        assert_eq!(report.unjudged, 1);
        fs::create_dir_all(w.at("a")).unwrap();
        fs::write(&one, bytes(1, LEN)).unwrap();
        assert_eq!(w.look(&request), Report::default());
    }

    #[test]
    fn a_folder_outside_every_configured_one_is_not_judged_missing() {
        let mut w = World::new("relocate-outside");
        let outside = w.folder.0.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let one = fs::canonicalize(&outside).unwrap().join("one.arw");
        fs::write(&one, bytes(1, LEN)).unwrap();
        w.record(&[&one]);
        fs::remove_dir_all(&outside).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!((report.unjudged, report.left.len()), (1, 0));
    }

    #[test]
    fn a_photo_edited_in_place_is_recorded_again_and_still_found_after_a_move() {
        let mut w = World::new("relocate-edited");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        let before = w.book.get(&one).unwrap().fingerprint;
        let edited = bytes(9, LEN);
        fs::write(&one, &edited).unwrap();
        let later = SystemTime::now() + Duration::from_secs(60);
        File::options()
            .write(true)
            .open(&one)
            .unwrap()
            .set_modified(later)
            .unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(report, Report::default(), "the same path is the same photo");
        w.record(&[&one]);
        assert_ne!(w.book.get(&one).unwrap().fingerprint, before);
        fs::rename(w.at("a"), w.at("b")).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(repairs(&report), [(one, w.at("b/one.arw"))]);
    }

    #[test]
    fn recording_a_photo_that_has_not_changed_reads_nothing() {
        let mut w = World::new("relocate-unchanged");
        let one = w.photo("a/one.arw", 1);
        let paths = [one.clone()];
        assert_eq!(learn(&mut w.book, &paths, &w.no).unwrap().recorded, 1);
        assert_eq!(learn(&mut w.book, &paths, &w.no).unwrap().recorded, 0);
        let (book, _) = KeyBook::open(&w.folder.0.join("data/keys.log")).unwrap();
        assert!(book.get(&one).is_some(), "it is on disk");
    }

    #[test]
    fn a_member_with_no_record_is_not_repaired_and_files_of_its_name_are_named() {
        let mut w = World::new("relocate-unrecorded");
        let one = w.photo("a/one.arw", 1);
        fs::create_dir_all(w.at("b")).unwrap();
        fs::rename(&one, w.at("b/ONE.ARW")).unwrap();
        w.photo("c/other.arw", 2);
        let report = w.look(&w.request(&[&one]));
        assert!(report.repairs.is_empty());
        assert_eq!(
            report.left[&one],
            Left::NotRecorded {
                same_name: vec![w.at("b/ONE.ARW")]
            }
        );
    }

    #[test]
    fn a_search_that_reaches_a_bound_repairs_nothing_and_says_which() {
        let mut w = World::new("relocate-bounds");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        fs::create_dir_all(w.at("z")).unwrap();
        fs::rename(&one, w.at("z/one.arw")).unwrap();
        for n in 0..5 {
            w.photo_of(&format!("b/{n}.arw"), &bytes(n + 10, LEN));
        }
        let ok = w.look(&w.request(&[&one]));
        assert_eq!(ok.repairs.len(), 1, "unbounded, it is found");
        fs::rename(w.at("z/one.arw"), &one).unwrap();
        fs::rename(&one, w.at("z/one.arw")).unwrap();
        for (name, bounds) in [
            (
                "folders",
                Bounds {
                    folders: 1,
                    ..Bounds::default()
                },
            ),
            (
                "files",
                Bounds {
                    files: 3,
                    ..Bounds::default()
                },
            ),
            (
                "keyed",
                Bounds {
                    keyed: 2,
                    ..Bounds::default()
                },
            ),
            (
                "time",
                Bounds {
                    time: Duration::ZERO,
                    files: 1_000,
                    ..Bounds::default()
                },
            ),
        ] {
            let mut request = w.request(&[&one]);
            request.bounds = bounds;
            for n in 0..300 {
                w.photo_of(&format!("filler/{n}.txt"), b"x");
            }
            let report = w.look(&request);
            assert!(report.repairs.is_empty(), "{name}");
            let Some(Left::Unsearched(why)) = report.left.get(&one) else {
                panic!("{name}: {report:?}");
            };
            assert!(why.contains("more than"), "{name}: {why}");
        }
    }

    #[test]
    fn a_search_that_is_stopped_repairs_nothing() {
        let mut w = World::new("relocate-stopped");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        fs::rename(&one, w.at("moved.arw")).unwrap();
        let request = w.request(&[&one]);
        let yes = AtomicBool::new(true);
        let report = look(&mut w.book, &request, &yes).report;
        assert!(report.repairs.is_empty());
        assert_eq!(
            fs::read(w.at("moved.arw")).unwrap(),
            bytes(1, LEN),
            "and nothing was written"
        );
    }

    #[test]
    fn a_folder_that_cannot_be_entered_is_skipped_but_a_configured_one_stops_the_search() {
        let mut w = World::new("relocate-denied");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        w.photo("closed/x.arw", 2);
        fs::rename(&one, w.at("b.arw")).unwrap();
        fs::set_permissions(w.at("closed"), fs::Permissions::from_mode(0o000)).unwrap();
        let can_read = fs::read_dir(w.at("closed")).is_ok();
        let report = w.look(&w.request(&[&one]));
        let mut request = w.request(&[&one]);
        request.roots.push(Root {
            path: w.at("closed"),
            subfolders: false,
        });
        let stopped = w.look(&request);
        fs::set_permissions(w.at("closed"), fs::Permissions::from_mode(0o700)).unwrap();
        if can_read {
            return;
        }
        assert_eq!(repairs(&report), [(one.clone(), w.at("b.arw"))]);
        assert!(stopped.repairs.is_empty());
        let Some(Left::Unsearched(why)) = stopped.left.get(&one) else {
            panic!("{stopped:?}");
        };
        assert!(why.contains("closed"), "{why}");
    }

    #[test]
    fn a_file_that_is_kept_online_is_never_read_and_its_size_stops_a_repair() {
        let mut w = World::new("relocate-online");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        let stand_in = w.at("b/stand-in.arw");
        fs::create_dir_all(stand_in.parent().unwrap()).unwrap();
        File::create(&stand_in)
            .unwrap()
            .set_len(LEN as u64)
            .unwrap();
        if fs::metadata(&stand_in).unwrap().blocks() != 0 {
            return;
        }
        fs::rename(&one, w.at("c.arw")).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert!(report.repairs.is_empty());
        assert!(matches!(report.left[&one], Left::Unsearched(_)));
        assert_eq!(report.searched.keyed, 0, "it was not opened");
        let learned = learn(&mut w.book, std::slice::from_ref(&stand_in), &w.no).unwrap();
        assert_eq!(learned.recorded, 0);
        assert_eq!(learned.skipped.len(), 1);
        assert!(w.book.get(&stand_in).is_none());
    }

    #[test]
    fn a_raw_and_its_jpeg_that_moved_together_are_found_together() {
        let mut w = World::new("relocate-pair");
        let raw = w.photo("a/IMG_1.arw", 1);
        let jpeg = w.photo_of("a/IMG_1.jpg", &bytes(2, LEN / 2));
        w.record(&[&raw, &jpeg]);
        fs::rename(w.at("a"), w.at("b")).unwrap();
        let report = w.look(&w.request(&[&raw, &jpeg]));
        assert_eq!(
            repairs(&report),
            [
                (raw.clone(), w.at("b/IMG_1.arw")),
                (jpeg.clone(), w.at("b/IMG_1.jpg"))
            ]
        );
    }

    #[test]
    fn when_only_one_half_of_a_pair_is_found_that_half_is_repaired_alone() {
        let mut w = World::new("relocate-half");
        let raw = w.photo("a/IMG_1.arw", 1);
        let jpeg = w.photo_of("a/IMG_1.jpg", &bytes(2, LEN / 2));
        w.record(&[&raw, &jpeg]);
        fs::create_dir_all(w.at("b")).unwrap();
        fs::rename(&raw, w.at("b/IMG_1.arw")).unwrap();
        fs::remove_file(&jpeg).unwrap();
        let report = w.look(&w.request(&[&raw, &jpeg]));
        assert_eq!(repairs(&report), [(raw, w.at("b/IMG_1.arw"))]);
        assert_eq!(report.left[&jpeg], Left::Nowhere);
    }

    #[test]
    fn halves_of_a_pair_in_different_folders_are_each_followed_to_where_its_content_is() {
        let mut w = World::new("relocate-split");
        let raw = w.photo("a/IMG_1.arw", 1);
        let jpeg = w.photo_of("a/IMG_1.jpg", &bytes(2, LEN / 2));
        w.record(&[&raw, &jpeg]);
        fs::create_dir_all(w.at("b")).unwrap();
        fs::create_dir_all(w.at("c")).unwrap();
        fs::rename(&raw, w.at("b/IMG_1.arw")).unwrap();
        fs::rename(&jpeg, w.at("c/IMG_1.jpg")).unwrap();
        let report = w.look(&w.request(&[&raw, &jpeg]));
        assert_eq!(
            repairs(&report),
            [(raw, w.at("b/IMG_1.arw")), (jpeg, w.at("c/IMG_1.jpg"))]
        );
    }

    #[test]
    fn a_repair_the_person_undid_is_not_made_again_and_is_said_so() {
        let mut w = World::new("relocate-declined");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        fs::rename(w.at("a"), w.at("b")).unwrap();
        let mut request = w.request(&[&one]);
        request.declined.insert(one.clone());
        let report = w.look(&request);
        assert!(report.repairs.is_empty());
        assert_eq!(report.left[&one], Left::Declined);
        assert_eq!(report.searched, Searched::default());

        w.reopen();
        let request = w.request(&[&one]);
        assert_eq!(
            w.look(&request).left[&one],
            Left::Declined,
            "after a restart"
        );

        fs::rename(w.at("b"), w.at("a")).unwrap();
        w.record(&[&one]);
        fs::rename(w.at("a"), w.at("c")).unwrap();
        w.reopen();
        assert_eq!(
            w.look(&request).repairs.len(),
            1,
            "it was back since, so a new move is followed"
        );
    }

    #[test]
    fn the_folders_other_members_are_in_are_searched_even_outside_the_library() {
        let mut w = World::new("relocate-members-folders");
        let outside = fs::canonicalize(&w.folder.0).unwrap().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let stays = outside.join("stays.arw");
        fs::write(&stays, bytes(2, LEN)).unwrap();
        let one = outside.join("one.arw");
        fs::write(&one, bytes(1, LEN)).unwrap();
        w.record(&[&stays, &one]);
        fs::create_dir_all(w.at("lib")).unwrap();
        fs::rename(&one, outside.join("renamed.arw")).unwrap();
        let report = w.look(&w.request(&[&stays, &one]));
        assert_eq!(repairs(&report), [(one, outside.join("renamed.arw"))]);
    }

    #[test]
    fn hidden_folders_and_files_that_are_not_photos_are_not_candidates() {
        let mut w = World::new("relocate-hidden");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        fs::create_dir_all(w.at(".cache")).unwrap();
        fs::rename(&one, w.at(".cache/one.arw")).unwrap();
        fs::copy(w.at(".cache/one.arw"), w.at("a/one.txt")).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert!(report.repairs.is_empty());
        assert_eq!(report.left[&one], Left::Nowhere);
    }

    #[test]
    fn a_search_of_ten_thousand_files_reads_only_what_could_be_the_photo() {
        let mut w = World::new("relocate-ten-thousand");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        for n in 0..10_000_u32 {
            let path = w.at(&format!("many/{}/{n}.jpg", n % 50));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, n.to_le_bytes()).unwrap();
        }
        fs::rename(&one, w.at("many/7/moved.arw")).unwrap();
        let started = Instant::now();
        let report = w.look(&w.request(&[&one]));
        let took = started.elapsed();
        assert_eq!(repairs(&report), [(one, w.at("many/7/moved.arw"))]);
        assert_eq!(report.searched.files, 10_001);
        assert_eq!(report.searched.keyed, 1);
        assert!(took < Duration::from_secs(30), "{took:?}");
        eprintln!("searched 10,001 files in {took:?}");
    }
}
