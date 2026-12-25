//! Finds the members of manual albums that were moved or renamed outside Crema, by what the
//! photos hold and never by guessing.
//!
//! A member is missing only when it can be told to be: its folder can be read and the file is
//! not in it, or its folder is gone while a configured folder above it is there. A drive that
//! is away is not a move, and neither is another drive in its place, so a member is judged
//! only while the drive it was recorded on is certainly the one that is mounted.
//!
//! A missing member is repaired when exactly one file in the folders Crema looks at has its
//! content: the same length, the same key, and the same hash of every byte. A copy beside the
//! original never starts a search, because the original is still there. Two copies, or none,
//! change nothing.
//!
//! A member that holds something else than was recorded was edited, or a new photo took the
//! name of one that moved. It counts as edited only when what it held is nowhere else. If it
//! is elsewhere, nothing is repaired, since nobody can say which of the two was meant.
//!
//! A photo is untouched only while its size, both of its times and its inode are as recorded.
//! When its size and modified time are but the others are not, it is read at both ends again:
//! two frames of a burst can share a size and a time, and swap names. The inode and the change
//! time also differ on a restored backup, a copy, and drives that make inodes up at each mount,
//! so alone they only ever cause a reading.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crema_core::{Format, fold_name};
use crema_io::FileStamp;

use crate::keybook::{Fingerprint, Follow, KeyBook, Known, Membership};
use crate::organization::AlbumId;
use crate::readings::{Readings, State};
use crate::scan::{Root, walk};
use crate::sightings::{PhotoKey, Stamp};
use crate::volume::{Mounts, Volume, same_drive};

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
    pub albums: BTreeMap<AlbumId, BTreeSet<PathBuf>>,
    pub bounds: Bounds,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repair {
    pub album: AlbumId,
    pub from: PathBuf,
    pub to: PathBuf,
    /// The photo's file when it was last seen at `from`, if it was.
    pub was: Option<FileStamp>,
}

/// Why a missing member was not repaired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Left {
    /// Its content was recorded, and no file has it in the folders looked at.
    Nowhere,
    /// Two or more files have its content.
    Several(Vec<PathBuf>),
    /// This one file has its content, and another missing member of the album had the same.
    Shared(PathBuf),
    /// Only this file has its content, and it is in the same album already.
    Twin(PathBuf),
    /// It went missing before its content was recorded. Files of the same name, which may
    /// or may not be the photo.
    NotRecorded { same_name: Vec<PathBuf> },
    /// The search could not be finished, so one match could not be told from several.
    Unsearched(String),
    /// The person undid the repair, or moved the photo to the Trash.
    Declined,
    /// Another file had taken its name before, so which photo the album meant is not known.
    Unsure,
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
    pub left: BTreeMap<Membership, Left>,
    /// Members whose place another file took, with where what they held is now. They are not
    /// followed from now on, and are in every report until [`KeyBook::told`] says that the
    /// person knows.
    pub replaced: BTreeMap<Membership, PathBuf>,
    /// Members whose drive or folder could not be judged, which are left alone.
    pub unjudged: usize,
    pub searched: Searched,
    /// How many members had their content recorded.
    pub recorded: usize,
    /// Files whose content was not recorded, and why.
    pub skipped: Vec<(PathBuf, String)>,
    /// Why something could not be written down, or `None`.
    pub recording: Option<String>,
}

/// The file that is where an album says, as it was when it was judged.
#[derive(Clone, Debug, PartialEq, Eq)]
struct There {
    state: State,
    volume: Option<Volume>,
    online: bool,
}

/// A member whose recorded content is to be found.
struct Wanted {
    member: Membership,
    known: Known,
    /// The file that is there now, unless none is.
    there: Option<There>,
}

/// Finds the photos of `request`'s albums that moved, and records what the others hold. The
/// recording comes first, so that a search that is cut short again and again does not keep a
/// new member from being recorded. Stops when `cancel` is set, with every record made so far
/// written, and the next look goes on in the middle of the file this one was reading.
pub fn look(book: &mut KeyBook, request: &Request, cancel: &AtomicBool) -> Report {
    let read_before = (book.readings.keyed, book.readings.hashed);
    let mut report = Report::default();
    let mut mounts = Mounts::now();
    let survey = survey(book, request, &mut mounts, &mut report, cancel);
    learn(book, &survey.sound, &mut report, cancel);
    if !cancel.load(Ordering::Relaxed)
        && !(survey.wanted.is_empty() && survey.unrecorded.is_empty())
    {
        follow(book, request, survey, &mut mounts, &mut report, cancel);
    }
    report.searched.keyed = book.readings.keyed - read_before.0;
    report.searched.hashed = book.readings.hashed - read_before.1;
    report
}

/// A member that is to be recorded as it is.
struct Seen {
    member: Membership,
    there: There,
    /// What it holds, unless that has to be read.
    fingerprint: Option<Fingerprint>,
}

/// The members by what is to be done about them.
#[derive(Default)]
struct Survey {
    sound: Vec<Seen>,
    wanted: Vec<Wanted>,
    unrecorded: Vec<Membership>,
}

fn survey(
    book: &mut KeyBook,
    request: &Request,
    mounts: &mut Mounts,
    report: &mut Report,
    cancel: &AtomicBool,
) -> Survey {
    let places: Vec<PathBuf> = request
        .roots
        .iter()
        .filter_map(|root| {
            let path = fs::canonicalize(&root.path).ok()?;
            fs::read_dir(&path).ok()?;
            Some(path)
        })
        .collect();
    let mut holders: BTreeMap<&PathBuf, Vec<AlbumId>> = BTreeMap::new();
    for (&album, members) in &request.albums {
        for path in members {
            holders.entry(path).or_default().push(album);
        }
    }
    let mut spellings = Spellings::default();
    let mut survey = Survey::default();
    for (path, albums) in holders {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let standing = standing(path, &places, mounts);
        let respelled = match &standing {
            Standing::There(_) => spellings.listed_as(path),
            _ => None,
        };
        for album in albums {
            let member = Membership::new(album, path);
            match &standing {
                Standing::Unjudged => report.unjudged += 1,
                Standing::There(there) => {
                    if let Some(to) = &respelled
                        && !request.albums[&album].contains(to)
                    {
                        respell(book, &member, to, report);
                        continue;
                    }
                    match judge(book, &member, there, cancel) {
                        Judged::Sound(fingerprint) => survey.sound.push(Seen {
                            member,
                            there: there.clone(),
                            fingerprint,
                        }),
                        Judged::Changed(known) => survey.wanted.push(Wanted {
                            member,
                            known,
                            there: Some(there.clone()),
                        }),
                        Judged::Replaced => {}
                        Judged::Unknown => report.unjudged += 1,
                    }
                }
                Standing::Missing(volume) => match book.get(&member) {
                    None => survey.unrecorded.push(member),
                    Some(known) if !same_drive(known.volume.as_ref(), volume.as_ref()) => {
                        report.unjudged += 1;
                    }
                    Some(known) => match known.follow {
                        Follow::Declined => {
                            report.left.insert(member, Left::Declined);
                        }
                        Follow::Unsure { .. } => {
                            report.left.insert(member, Left::Unsure);
                        }
                        Follow::Yes => survey.wanted.push(Wanted {
                            known: known.clone(),
                            member,
                            there: None,
                        }),
                    },
                },
            }
        }
    }
    survey
}

/// Follows a photo of which only the capitals of the path changed, on a drive that does not
/// tell them apart. The album would not find it under the old spelling.
fn respell(book: &mut KeyBook, member: &Membership, to: &Path, report: &mut Report) {
    let new = Membership::new(member.album, to);
    let known = book.get(member).cloned();
    let was = known.as_ref().map(seen);
    let recorded = match known {
        Some(known) => book.insert(&new, known),
        None => Ok(()),
    };
    if let Err(e) = recorded {
        report.recording = Some(e.to_string());
    }
    report.repairs.push(Repair {
        album: member.album,
        from: member.path.clone(),
        to: to.to_path_buf(),
        was,
    });
}

fn seen(known: &Known) -> FileStamp {
    let Stamp { len, modified } = known.state.stamp;
    FileStamp {
        modified: UNIX_EPOCH + Duration::from_nanos(modified),
        size: len,
        changed: known.state.changed,
        inode: known.state.inode,
        device: 0,
    }
}

/// The names in a folder by their folded form.
type Names = HashMap<Vec<u8>, Vec<OsString>>;

/// How the folders spell the files in them, and where each folder really is.
#[derive(Default)]
struct Spellings(HashMap<PathBuf, Option<(PathBuf, Names)>>);

impl Spellings {
    /// The path of the file at `path` as its folder lists it, if that differs in capitals or
    /// in Unicode normalization.
    fn listed_as(&mut self, path: &Path) -> Option<PathBuf> {
        let (dir, name) = (path.parent()?, path.file_name()?);
        let listed = self.0.entry(dir.to_path_buf()).or_insert_with(|| {
            let real = fs::canonicalize(dir).ok()?;
            // A link to another place is not another spelling.
            let same = fold_name(real.as_os_str()) == fold_name(dir.as_os_str());
            let real = if same { real } else { dir.to_path_buf() };
            let mut names = Names::new();
            for entry in fs::read_dir(&real).ok()? {
                let name = entry.ok()?.file_name();
                names.entry(fold_name(&name)).or_default().push(name);
            }
            Some((real, names))
        });
        let (real, names) = listed.as_ref()?;
        let spelled = match names.get(&fold_name(name))?.as_slice() {
            alike if alike.iter().any(|listed| listed == name) => name,
            [one] => one,
            _ => return None,
        };
        let spelled = real.join(spelled);
        let one_file = |a: fs::Metadata, b: fs::Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
        (spelled != path && one_file(fs::metadata(path).ok()?, fs::metadata(&spelled).ok()?))
            .then_some(spelled)
    }
}

/// Looks for the wanted members and settles each.
fn follow(
    book: &mut KeyBook,
    request: &Request,
    survey: Survey,
    mounts: &mut Mounts,
    report: &mut Report,
    cancel: &AtomicBool,
) {
    let started = Instant::now();
    let Survey {
        wanted, unrecorded, ..
    } = survey;
    // A photo may have been renamed in a folder that is none of the configured ones.
    let around: BTreeSet<&Path> = request
        .albums
        .values()
        .flatten()
        .filter_map(|path| path.parent())
        .filter(|folder| folder.is_dir())
        .collect();
    let mut folders = request.roots.clone();
    folders.extend(around.into_iter().map(|path| Root {
        path: path.to_path_buf(),
        subfolders: false,
    }));
    let search = Search::run(request, &folders, &wanted, &unrecorded, cancel, started);
    report.searched = search.searched.clone();
    let outcomes = resolve(
        &mut book.readings,
        request,
        &search,
        &wanted,
        cancel,
        started,
    );
    for member in unrecorded {
        let same_name = search.same_name(&member.path);
        report.left.insert(member, Left::NotRecorded { same_name });
    }
    let edited = settle(book, wanted, outcomes, mounts, report);
    learn(book, &edited, report, cancel);
}

enum Standing {
    There(There),
    /// With the drive its folder is on, or would be.
    Missing(Option<Volume>),
    Unjudged,
}

/// Whether `path` is there, is missing, or cannot be told. `places` are the configured
/// folders that can be read now.
fn standing(path: &Path, places: &[PathBuf], mounts: &mut Mounts) -> Standing {
    let Some(dir) = path.parent() else {
        return Standing::Unjudged;
    };
    let Ok(volume) = mounts.of(dir) else {
        return Standing::Unjudged;
    };
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            let meta = fs::metadata(path).unwrap_or(meta);
            return match State::of_metadata(&meta) {
                Ok(state) => Standing::There(There {
                    state,
                    volume,
                    online: online_only(&meta),
                }),
                Err(_) => Standing::Unjudged,
            };
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Standing::Unjudged,
    }
    match fs::read_dir(dir) {
        Ok(_) => Standing::Missing(volume),
        Err(e)
            if e.kind() == io::ErrorKind::NotFound
                && places.iter().any(|place| dir.starts_with(place)) =>
        {
            Standing::Missing(volume)
        }
        Err(_) => Standing::Unjudged,
    }
}

enum Judged {
    /// It is the photo that was recorded with this, or one nothing was recorded of.
    Sound(Option<Fingerprint>),
    /// It holds something else than was recorded, on the same drive.
    Changed(Known),
    /// It is another file than the one that is, or was, not to be looked for.
    Replaced,
    /// It may be a photo on another drive that has the same place and name.
    Unknown,
}

fn judge(book: &mut KeyBook, member: &Membership, there: &There, cancel: &AtomicBool) -> Judged {
    let Some(known) = book.get(member).cloned() else {
        return Judged::Sound(None);
    };
    if known.state == there.state && known.volume == there.volume {
        return Judged::Sound(Some(known.fingerprint));
    }
    if there.online {
        return Judged::Unknown;
    }
    let one_drive = same_drive(known.volume.as_ref(), there.volume.as_ref());
    let (was, is) = (known.state.stamp, there.state.stamp);
    let one_content = was.len == is.len
        && match book.readings.key(&member.path) {
            Ok(key) if key != known.fingerprint.key => false,
            // With the size and time agreeing too, the ends are enough.
            Ok(_) if was == is && known.follow == Follow::Yes => true,
            Ok(_) => match book.readings.whole(&member.path, cancel) {
                Ok(Some(read)) => read == known.fingerprint,
                Ok(None) | Err(_) => return Judged::Unknown,
            },
            Err(_) => return Judged::Unknown,
        };
    match known.follow {
        _ if one_content => Judged::Sound(Some(known.fingerprint)),
        _ if !one_drive => Judged::Unknown,
        // Where the photo is now has to be found again to tell the person.
        Follow::Yes | Follow::Unsure { told: false } => Judged::Changed(known),
        Follow::Declined | Follow::Unsure { told: true } => Judged::Replaced,
    }
}

/// A file that is a stand-in for one kept elsewhere: reading it would fetch it.
fn online_only(meta: &fs::Metadata) -> bool {
    meta.len() > 0 && meta.blocks() == 0
}

/// What looking through the folders found.
struct Search {
    by_len: HashMap<u64, Vec<PathBuf>>,
    /// The wanted sizes of which a file is online only.
    unread: BTreeSet<u64>,
    names: HashMap<Vec<u8>, Vec<PathBuf>>,
    /// Why the search did not cover everything, or `None`.
    stopped: Option<String>,
    searched: Searched,
}

impl Search {
    fn run(
        request: &Request,
        folders: &[Root],
        wanted: &[Wanted],
        unrecorded: &[Membership],
        cancel: &AtomicBool,
        started: Instant,
    ) -> Search {
        let sizes: BTreeSet<u64> = wanted.iter().map(|w| w.known.state.stamp.len).collect();
        let wanted_names: BTreeSet<Vec<u8>> = unrecorded
            .iter()
            .filter_map(|member| member.path.file_name().map(fold_name))
            .collect();
        let bounds = request.bounds;
        let mut search = Search {
            by_len: HashMap::new(),
            unread: BTreeSet::new(),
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
                    let gone_or_locked = matches!(
                        e.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
                    );
                    let skippable = gone_or_locked && !configured.contains(warning.path.as_path());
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
                if online_only(&meta) {
                    search.unread.insert(meta.len());
                } else {
                    search.by_len.entry(meta.len()).or_default().push(file);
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

/// The files of one wanted size by their keys.
type ByKey = HashMap<PhotoKey, Vec<PathBuf>>;

/// What one wanted member came to.
enum Outcome {
    /// The one file with its content that it can be.
    Found(PathBuf),
    Left(Left),
}

/// Finds the content of each of `wanted`. What was read stays in `readings`, so that a look
/// that was cut short is not begun again by the next.
fn resolve(
    readings: &mut Readings,
    request: &Request,
    search: &Search,
    wanted: &[Wanted],
    cancel: &AtomicBool,
    started: Instant,
) -> Vec<Outcome> {
    let mut stopped = search.stopped.clone();
    let mut sizes: HashMap<u64, Result<ByKey, String>> = HashMap::new();
    if stopped.is_none() {
        let mut keyed = 0;
        for (&size, paths) in &search.by_len {
            if search.unread.contains(&size) {
                continue;
            }
            let mut by_key = Ok(ByKey::new());
            for path in paths {
                if cancel.load(Ordering::Relaxed) {
                    stopped = Some("stopped".into());
                } else if readings.unread(path) {
                    keyed += 1;
                    if keyed > request.bounds.keyed {
                        let most = request.bounds.keyed;
                        stopped = Some(format!("more than {most} photos of one size to compare"));
                    } else if started.elapsed() > request.bounds.time {
                        let most = request.bounds.time.as_secs();
                        stopped = Some(format!("more than {most} seconds"));
                    }
                }
                if stopped.is_some() {
                    break;
                }
                match (readings.key(path), &mut by_key) {
                    (Ok(key), Ok(by_key)) => by_key.entry(key).or_default().push(path.clone()),
                    (Err(_), _) => by_key = Err(cannot_read(path)),
                    _ => {}
                }
            }
            sizes.insert(size, by_key);
        }
    }
    wanted
        .iter()
        .map(|wanted| {
            if let Some(why) = &stopped {
                return Outcome::Left(Left::Unsearched(why.clone()));
            }
            let size = wanted.known.state.stamp.len;
            if search.unread.contains(&size) {
                return Outcome::Left(Left::Unsearched(
                    "a photo of the same size is online only".into(),
                ));
            }
            let alike = match sizes.get(&size) {
                Some(Err(why)) => return Outcome::Left(Left::Unsearched(why.clone())),
                Some(Ok(by_key)) => by_key.get(&wanted.known.fingerprint.key),
                None => None,
            };
            let alike = alike.map_or(&[][..], Vec::as_slice);
            prove(readings, request, wanted, alike, cancel)
        })
        .collect()
}

/// Reads every byte of the files that agree with `wanted` at their ends.
fn prove(
    readings: &mut Readings,
    request: &Request,
    wanted: &Wanted,
    alike: &[PathBuf],
    cancel: &AtomicBool,
) -> Outcome {
    let has_content = |readings: &mut Readings, path: &Path| match readings.whole(path, cancel) {
        Ok(Some(read)) => Ok(read == wanted.known.fingerprint),
        Ok(None) => Err(Outcome::Left(Left::Unsearched("stopped".into()))),
        Err(_) => Err(Outcome::Left(Left::Unsearched(cannot_read(path)))),
    };
    // Links to one file are not copies of it. The most direct path to it comes first.
    let mut places: Vec<_> = alike
        .iter()
        .map(|path| {
            let real = fs::canonicalize(path).unwrap_or_else(|_| path.clone());
            (real != *path, path.is_symlink(), path, real)
        })
        .collect();
    places.sort();
    let mut files = BTreeSet::new();
    places.retain(|(.., real)| files.insert(real.clone()));
    let mut proven = Vec::new();
    for (.., path, _) in places {
        match has_content(readings, path) {
            Ok(true) => proven.push(path.clone()),
            Ok(false) => {}
            Err(cut_short) => return cut_short,
        }
        if proven.len() == MOST_ALIKE {
            break;
        }
    }
    let beside = |path: &PathBuf| request.albums[&wanted.member.album].contains(path);
    let (members, mut others): (Vec<_>, Vec<_>) = proven.into_iter().partition(beside);
    match (others.len(), members.into_iter().next()) {
        (0, None) => Outcome::Left(Left::Nowhere),
        (0, Some(member)) => Outcome::Left(Left::Twin(member)),
        (1, _) => Outcome::Found(others.remove(0)),
        _ => Outcome::Left(Left::Several(others)),
    }
}

fn cannot_read(path: &Path) -> String {
    format!("{} has the same size and cannot be read", path.display())
}

/// Turns what was found of each of `wanted` into repairs, records and reasons. Returns the
/// members that were edited where they are, to be recorded anew.
fn settle(
    book: &mut KeyBook,
    wanted: Vec<Wanted>,
    outcomes: Vec<Outcome>,
    mounts: &mut Mounts,
    report: &mut Report,
) -> Vec<Seen> {
    // Two missing photos of an album with one content cannot both be told from one file.
    let mut shares: HashMap<(AlbumId, [u8; 32]), usize> = HashMap::new();
    let share = |member: &Membership, known: &Known| (member.album, known.fingerprint.full);
    for (wanted, outcome) in wanted.iter().zip(&outcomes) {
        if wanted.there.is_none() && matches!(outcome, Outcome::Found(_)) {
            *shares
                .entry(share(&wanted.member, &wanted.known))
                .or_default() += 1;
        }
    }
    let mut edited = Vec::new();
    for (wanted, outcome) in wanted.into_iter().zip(outcomes) {
        let Wanted {
            member,
            known,
            there,
        } = wanted;
        let record = match (there, outcome) {
            // Nothing else holds what it held.
            (Some(there), Outcome::Left(Left::Nowhere)) => {
                edited.push(Seen {
                    member,
                    there,
                    fingerprint: None,
                });
                continue;
            }
            (Some(_), found) => {
                let places = match found {
                    Outcome::Found(at) | Outcome::Left(Left::Twin(at)) => vec![at],
                    Outcome::Left(Left::Several(at)) => at,
                    Outcome::Left(_) => Vec::new(),
                };
                let still = |at: &PathBuf| book.readings.state(at).is_some();
                let Some(elsewhere) = places.into_iter().find(still) else {
                    // Looked at again next time.
                    continue;
                };
                let unsure = Known {
                    follow: Follow::Unsure { told: false },
                    ..known
                };
                let written = book.insert(&member, unsure);
                report.replaced.insert(member, elsewhere);
                written
            }
            (None, Outcome::Found(to)) if shares[&share(&member, &known)] > 1 => {
                report.left.insert(member, Left::Shared(to));
                continue;
            }
            (None, Outcome::Found(to)) => {
                let Some(moved) = found_at(&book.readings, &to, known.fingerprint, mounts) else {
                    let why = format!("{} changed in the meantime", to.display());
                    report.left.insert(member, Left::Unsearched(why));
                    continue;
                };
                let new = Membership::new(member.album, &to);
                report.repairs.push(Repair {
                    album: member.album,
                    from: member.path,
                    to,
                    was: Some(seen(&known)),
                });
                book.insert(&new, moved)
            }
            (None, Outcome::Left(left)) => {
                report.left.insert(member, left);
                continue;
            }
        };
        if let Err(e) = record {
            report.recording = Some(e.to_string());
        }
    }
    edited
}

/// The photo that was read at `to`, unless the file there changed since: reading the others
/// can take minutes.
fn found_at(
    readings: &Readings,
    to: &Path,
    fingerprint: Fingerprint,
    mounts: &mut Mounts,
) -> Option<Known> {
    Some(Known {
        state: readings.state(to)?,
        fingerprint,
        volume: mounts.of(to.parent()?).ok()?,
        follow: Follow::Yes,
    })
}

/// Records what each of `members` holds, unless that is recorded already. Files that are
/// online only, or larger than `LARGEST_HASHED`, are not read, and neither is one that
/// changed since it was judged.
fn learn(book: &mut KeyBook, members: &[Seen], report: &mut Report, cancel: &AtomicBool) {
    if let Err(e) = book.write_down() {
        report.recording = Some(e.to_string());
        return;
    }
    for Seen {
        member,
        there,
        fingerprint,
    } in members
    {
        let fingerprint = match *fingerprint {
            Some(fingerprint) => fingerprint,
            None => match read_for_record(&mut book.readings, &member.path, there, cancel) {
                Ok(Some(fingerprint)) => fingerprint,
                Ok(None) => break,
                Err(why) => {
                    report.skipped.push((member.path.clone(), why));
                    continue;
                }
            },
        };
        let known = Known {
            state: there.state,
            fingerprint,
            volume: there.volume.clone(),
            follow: Follow::Yes,
        };
        if book.get(member) == Some(&known) {
            continue;
        }
        match book.insert(member, known) {
            Ok(()) => report.recorded += 1,
            Err(e) => {
                report.recording = Some(e.to_string());
                break;
            }
        }
    }
}

fn read_for_record(
    readings: &mut Readings,
    path: &Path,
    there: &There,
    cancel: &AtomicBool,
) -> Result<Option<Fingerprint>, String> {
    if there.online {
        return Err("it is kept online and was not read".into());
    }
    if there.state.stamp.len > LARGEST_HASHED {
        return Err("it is too large to read whole".into());
    }
    let read = readings.whole(path, cancel).map_err(|e| e.to_string())?;
    if State::of(path).ok() != Some(there.state) {
        return Err("it changed since it was looked at".into());
    }
    Ok(read)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::PermissionsExt;
    use std::time::SystemTime;

    use super::*;
    use crate::keybook::Chosen;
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
    const ALBUM: AlbumId = AlbumId(1);

    fn of(path: &Path) -> Membership {
        Membership::new(ALBUM, path)
    }

    fn left<'a>(report: &'a Report, path: &Path) -> &'a Left {
        &report.left[&of(path)]
    }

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
            let skipped = self.look(&self.request(paths)).skipped;
            assert!(skipped.is_empty(), "{skipped:?}");
        }

        fn request(&self, members: &[&PathBuf]) -> Request {
            Request {
                roots: vec![Root {
                    path: self.root.clone(),
                    subfolders: true,
                }],
                albums: BTreeMap::from([(ALBUM, members.iter().map(|p| (*p).clone()).collect())]),
                ..Request::default()
            }
        }

        fn look(&mut self, request: &Request) -> Report {
            look(&mut self.book, request, &self.no)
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
            w.book.get(&of(&new)).map(|k| k.fingerprint),
            w.book.get(&of(&one)).map(|k| k.fingerprint),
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
            left(&report, &one),
            &Left::Several(vec![w.at("b/one.arw"), w.at("c/one-again.arw")])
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
        assert_eq!(left(&report, &one), &Left::Twin(copy.clone()));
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
        for gone in [&first, &second] {
            assert_eq!(left(&report, gone), &Left::Shared(w.at("b/only.arw")));
        }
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
        assert_eq!(left(&report, &one), &Left::Nowhere);
        assert_eq!(
            PhotoKey::of(&w.at("b/retouched.dng")).unwrap(),
            w.book.get(&of(&one)).unwrap().fingerprint.key,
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
        assert_eq!(left(&report, &one), &Left::Nowhere);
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
        let known = w.book.get(&of(&one)).unwrap().clone();
        // As recorded while the drive was mounted there.
        let volume = Some(Volume {
            mount: drive.clone(),
            id: Some([1; 16]),
        });
        w.book.insert(&of(&one), Known { volume, ..known }).unwrap();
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
        assert_eq!((report.unjudged, report.left.len()), (0, 0));
        assert_eq!((report.repairs, report.replaced.len()), (vec![], 0));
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
        let request = Request {
            roots: vec![Root {
                path: root.clone(),
                subfolders: true,
            }],
            albums: BTreeMap::from([(ALBUM, BTreeSet::from([one.clone()]))]),
            ..Request::default()
        };
        look(&mut book, &request, &no);
        assert_eq!(
            book.get(&of(&one)).unwrap().volume.as_ref().unwrap().mount,
            shm
        );
        fs::rename(root.join("a"), root.join("b")).unwrap();
        let report = look(&mut book, &request, &no);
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
        let report = w.look(&request);
        assert_eq!((report.unjudged, report.left.len()), (0, 0));
        assert_eq!((report.repairs, report.replaced.len()), (vec![], 0));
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
        let before = w.book.get(&of(&one)).unwrap().fingerprint;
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
        assert_eq!((report.repairs, report.left.len()), (vec![], 0));
        assert!(
            report.replaced.is_empty(),
            "nothing else holds what it held"
        );
        assert_ne!(w.book.get(&of(&one)).unwrap().fingerprint, before);
        fs::rename(w.at("a"), w.at("b")).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(repairs(&report), [(one, w.at("b/one.arw"))]);
    }

    #[test]
    fn recording_a_photo_that_has_not_changed_reads_nothing() {
        let mut w = World::new("relocate-unchanged");
        let one = w.photo("a/one.arw", 1);
        let request = w.request(&[&one]);
        assert_eq!(w.look(&request).recorded, 1);
        let read = (w.book.readings.keyed, w.book.readings.hashed);
        assert_eq!(w.look(&request).recorded, 0);
        assert_eq!((w.book.readings.keyed, w.book.readings.hashed), read);
        let (book, _) = KeyBook::open(&w.folder.0.join("data/keys.log")).unwrap();
        assert!(book.get(&of(&one)).is_some(), "it is on disk");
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
            left(&report, &one),
            &Left::NotRecorded {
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
            w.reopen();
            let report = w.look(&request);
            assert!(report.repairs.is_empty(), "{name}");
            let Some(Left::Unsearched(why)) = report.left.get(&of(&one)) else {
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
        let report = look(&mut w.book, &request, &yes);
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
        let Some(Left::Unsearched(why)) = stopped.left.get(&of(&one)) else {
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
        assert!(matches!(left(&report, &one), Left::Unsearched(_)));
        assert_eq!(report.searched.keyed, 0, "it was not opened");
        let report = w.look(&w.request(&[&stand_in]));
        assert_eq!((report.recorded, report.skipped.len()), (0, 1));
        assert!(w.book.get(&of(&stand_in)).is_none());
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
        assert_eq!(left(&report, &jpeg), &Left::Nowhere);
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
        w.book.decline(&[of(&one)]).unwrap();
        let request = w.request(&[&one]);
        let report = w.look(&request);
        assert!(report.repairs.is_empty());
        assert_eq!(left(&report, &one), &Left::Declined);
        assert_eq!(report.searched, Searched::default());

        w.reopen();
        let report = w.look(&request);
        assert_eq!(left(&report, &one), &Left::Declined, "after a restart");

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
        assert_eq!(left(&report, &one), &Left::Nowhere);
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

    /// Runs the calling test again where it may mount drives, and says whether this is that
    /// run. Where the system does not allow it, the test does nothing.
    fn may_mount(test: &str) -> bool {
        if std::env::var_os("CREMA_TEST_MAY_MOUNT").is_some() {
            return true;
        }
        let apart = |args: &[&str]| {
            std::process::Command::new("unshare")
                .arg("-Urm")
                .args(args)
                .env("CREMA_TEST_MAY_MOUNT", "1")
                .output()
        };
        if !apart(&["true"]).is_ok_and(|out| out.status.success()) {
            eprintln!("skipped: {test} may not mount a drive here");
            return false;
        }
        let me = std::env::current_exe().unwrap();
        let name = format!("relocate::tests::{test}");
        let out = apart(&[me.to_str().unwrap(), "--exact", &name, "--nocapture"]).unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        false
    }

    fn run(command: &str, args: &[&dyn AsRef<std::ffi::OsStr>]) {
        let mut command = std::process::Command::new(command);
        assert!(command.args(args).status().unwrap().success());
    }

    fn mount(at: &Path) {
        run("mount", &[&"-t", &"tmpfs", &"tmpfs", &at]);
    }

    fn unmount(at: &Path) {
        run("umount", &[&at]);
    }

    #[test]
    fn another_drive_in_the_place_of_the_one_a_photo_is_on_changes_nothing() {
        if !may_mount("another_drive_in_the_place_of_the_one_a_photo_is_on_changes_nothing") {
            return;
        }
        let mut w = World::new("relocate-cards");
        let card = w.at("card");
        fs::create_dir_all(&card).unwrap();
        mount(&card);
        let one = w.photo("card/DCIM/1.arw", 1);
        let two = w.photo("card/DCIM/2.arw", 2);
        w.record(&[&one, &two]);
        let recorded = w.book.get(&of(&two)).cloned();
        w.photo("backup/one.arw", 1);
        let request = w.request(&[&one, &two]);
        unmount(&card);
        assert_eq!(w.look(&request).unjudged, 2, "the card is away");
        mount(&card);
        w.photo("card/DCIM/2.arw", 7);
        w.photo("card/DCIM/two.arw", 2);
        for _ in 0..2 {
            let report = w.look(&request);
            assert_eq!(report.unjudged, 2, "neither missing nor edited");
            assert_eq!((report.repairs, report.replaced.len()), (vec![], 0));
            assert_eq!(report.recorded, 0);
        }
        assert_eq!(w.book.get(&of(&two)).cloned(), recorded);
        unmount(&card);
    }

    #[test]
    fn a_library_copied_to_a_new_drive_at_the_same_place_is_followed_there() {
        if !may_mount("a_library_copied_to_a_new_drive_at_the_same_place_is_followed_there") {
            return;
        }
        let mut w = World::new("relocate-new-drive");
        let disk = w.at("disk");
        fs::create_dir_all(&disk).unwrap();
        mount(&disk);
        let one = w.photo("disk/a/one.arw", 1);
        w.record(&[&one]);
        unmount(&disk);
        mount(&disk);
        w.photo("disk/a/one.arw", 1);
        w.record(&[&one]);
        fs::rename(w.at("disk/a"), w.at("disk/b")).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(repairs(&report), [(one, w.at("disk/b/one.arw"))]);
        unmount(&disk);
    }

    #[test]
    fn a_folder_of_the_same_disk_mounted_elsewhere_is_away_when_it_is_not_mounted() {
        if !may_mount("a_folder_of_the_same_disk_mounted_elsewhere_is_away_when_it_is_not_mounted")
        {
            return;
        }
        let mut w = World::new("relocate-bind");
        let (store, share) = (w.folder.0.join("store"), w.at("share"));
        fs::create_dir_all(&store).unwrap();
        fs::create_dir_all(&share).unwrap();
        run("mount", &[&"--bind", &store, &share]);
        let one = w.photo("share/one.arw", 1);
        w.record(&[&one]);
        w.photo("backup/one.arw", 1);
        unmount(&share);
        let report = w.look(&w.request(&[&one]));
        assert_eq!((report.repairs, report.unjudged), (vec![], 1));
    }

    #[test]
    fn a_drive_mounted_over_the_folder_of_a_photo_hides_it_and_does_not_move_it() {
        if !may_mount("a_drive_mounted_over_the_folder_of_a_photo_hides_it_and_does_not_move_it") {
            return;
        }
        let mut w = World::new("relocate-hidden-under");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        w.photo("backup/one.arw", 1);
        mount(&w.at("a"));
        let report = w.look(&w.request(&[&one]));
        assert_eq!((report.repairs, report.unjudged), (vec![], 1));
        unmount(&w.at("a"));
        assert_eq!(w.look(&w.request(&[&one])), Report::default());
    }

    #[test]
    fn a_new_photo_under_the_name_of_one_that_moved_is_never_taken_for_it() {
        let mut w = World::new("relocate-name-taken");
        let one = w.photo("inbox/1.arw", 1);
        let request = w.request(&[&one]);
        w.record(&[&one]);
        fs::create_dir_all(w.at("archive")).unwrap();
        fs::rename(&one, w.at("archive/first.arw")).unwrap();
        w.photo("inbox/1.arw", 2);
        let report = w.look(&request);
        let elsewhere = w.at("archive/first.arw");
        assert_eq!(report.replaced, [(of(&one), elsewhere)].into());
        assert_eq!((report.repairs, report.left.len()), (vec![], 0));
        w.reopen();
        let again = w.look(&request).replaced;
        assert_eq!(again, report.replaced, "that look may not have been told");
        w.book.told(&[of(&one)]).unwrap();
        for _ in 0..2 {
            let report = w.look(&request);
            assert_eq!((report.replaced.len(), report.recorded), (0, 0));
            w.reopen();
        }
        fs::rename(&one, w.at("archive/second.arw")).unwrap();
        let report = w.look(&request);
        assert_eq!(report.repairs, [], "neither photo is guessed to be the one");
        assert_eq!(left(&report, &one), &Left::Unsure);
        fs::rename(w.at("archive/first.arw"), &one).unwrap();
        w.look(&request);
        fs::rename(w.at("inbox"), w.at("outbox")).unwrap();
        let report = w.look(&request);
        assert_eq!(repairs(&report), [(one, w.at("outbox/1.arw"))]);
    }

    #[test]
    fn a_photo_whose_time_alone_changed_is_the_photo_it_was_beside_any_copy() {
        let mut w = World::new("relocate-touched");
        let one = w.photo("a/one.arw", 1);
        w.photo("b/copy.arw", 1);
        let request = w.request(&[&one]);
        w.record(&[&one]);
        let later = SystemTime::now() + Duration::from_secs(60);
        let file = File::options().write(true).open(&one).unwrap();
        file.set_modified(later).unwrap();
        let report = w.look(&request);
        assert_eq!((report.replaced.len(), report.recorded), (0, 1));
    }

    #[test]
    fn a_file_with_an_old_record_is_read_and_not_believed() {
        let mut w = World::new("relocate-old-record");
        let one = w.photo("a/one.dng", 1);
        let twin = w.photo("b/twin.dng", 1);
        let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let put_back = || {
            let file = File::options().write(true).open(&twin).unwrap();
            file.set_modified(when).unwrap();
        };
        put_back();
        w.record(&[&one, &twin]);
        // The twin left its album, and a tool that keeps the time wrote another picture.
        fs::write(&twin, bytes(7, LEN)).unwrap();
        put_back();
        fs::remove_file(&one).unwrap();
        for _ in 0..2 {
            let report = w.look(&w.request(&[&one]));
            assert_eq!(
                (report.repairs.len(), left(&report, &one)),
                (0, &Left::Nowhere)
            );
            w.reopen();
        }
    }

    #[test]
    fn a_file_of_the_same_size_that_cannot_be_read_stops_a_repair() {
        let mut w = World::new("relocate-unreadable");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        fs::rename(&one, w.at("a/moved.arw")).unwrap();
        let locked = w.photo("b/locked.arw", 3);
        fs::set_permissions(&locked, PermissionsExt::from_mode(0o000)).unwrap();
        if File::open(&locked).is_ok() {
            return;
        }
        let report = w.look(&w.request(&[&one]));
        assert_eq!(report.repairs, [], "it may be the photo too");
        assert!(matches!(left(&report, &one), Left::Unsearched(why) if why.contains("locked.arw")));
        fs::set_permissions(&locked, PermissionsExt::from_mode(0o600)).unwrap();
        assert_eq!(w.look(&w.request(&[&one])).repairs.len(), 1);
    }

    #[test]
    fn what_one_look_read_the_next_one_does_not_read_again() {
        let mut w = World::new("relocate-again");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        fs::remove_file(&one).unwrap();
        for n in 0..50 {
            w.photo(&format!("many/{n}.arw"), n + 2);
        }
        let mut twin = bytes(1, LEN);
        twin[LEN / 2] ^= 1;
        w.photo_of("many/twin.arw", &twin);
        let request = w.request(&[&one]);
        let first = w.look(&request).searched;
        assert_eq!((first.keyed, first.hashed), (51, 1));
        let second = w.look(&request).searched;
        assert_eq!((second.keyed, second.hashed), (0, 0));
        assert_eq!(second.files, first.files, "it did look");
    }

    #[test]
    fn a_search_out_of_time_reads_nothing_more_and_repairs_nothing() {
        let mut w = World::new("relocate-time");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        fs::rename(&one, w.at("a/moved.arw")).unwrap();
        let mut request = w.request(&[&one]);
        request.bounds.time = Duration::ZERO;
        let report = w.look(&request);
        assert_eq!((report.repairs.len(), report.searched.keyed), (0, 0));
        assert!(matches!(left(&report, &one), Left::Unsearched(_)));
    }

    #[test]
    fn a_photo_of_another_album_can_be_the_one_that_moved() {
        let mut w = World::new("relocate-two-albums");
        let old = w.photo("trip/one.arw", 1);
        w.record(&[&old]);
        fs::rename(w.at("trip"), w.at("trip-2024")).unwrap();
        let new = w.at("trip-2024/one.arw");
        let mut request = w.request(&[&old]);
        let other = BTreeSet::from([new.clone()]);
        request.albums.insert(AlbumId(2), other);
        assert_eq!(repairs(&w.look(&request)), [(old, new)]);
    }

    #[test]
    fn a_declined_photo_is_followed_again_once_it_is_back_but_a_new_one_of_its_name_is_not() {
        let mut w = World::new("relocate-back");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        w.book.decline(&[of(&one)]).unwrap();
        let request = w.request(&[&one]);
        for content in [bytes(2, LEN), bytes(2, LEN + 1)] {
            fs::write(&one, content).unwrap();
            let report = w.look(&request);
            assert_eq!((report.replaced.len(), report.recorded), (0, 0));
            assert_eq!(w.book.get(&of(&one)).unwrap().follow, Follow::Declined);
        }
        fs::rename(&one, w.at("a/new.arw")).unwrap();
        assert_eq!(left(&w.look(&request), &one), &Left::Declined);
        w.photo("a/one.arw", 1);
        assert_eq!(w.look(&request).recorded, 1);
        assert_eq!(w.book.get(&of(&one)).unwrap().follow, Follow::Yes);
    }

    #[test]
    fn a_photo_put_in_an_album_under_a_name_used_before_is_followed_there_alone() {
        let mut w = World::new("relocate-chosen");
        let one = w.photo("a/one.arw", 1);
        let second = AlbumId(2);
        let mut request = w.request(&[&one]);
        let members = request.albums[&ALBUM].clone();
        request.albums.insert(second, members);
        w.look(&request);
        fs::rename(&one, w.at("a/first.arw")).unwrap();
        w.photo("a/one.arw", 2);
        let report = w.look(&request);
        let of_both: Vec<AlbumId> = report.replaced.keys().map(|m| m.album).collect();
        assert_eq!(of_both, [ALBUM, second]);
        let member = Membership::new(second, &one);
        w.book.choose(&[Chosen { member, seen: None }]).unwrap();
        w.reopen();
        assert_eq!(w.look(&request).recorded, 1);
        let was = FileStamp::read(&one).ok().map(FileStamp::recorded);
        fs::rename(&one, w.at("a/second.arw")).unwrap();
        let report = w.look(&request);
        let to = w.at("a/second.arw");
        let from = one.clone();
        let album = second;
        let repair = Repair {
            album,
            from,
            to,
            was,
        };
        assert_eq!(report.repairs, [repair]);
        assert_eq!(left(&report, &one), &Left::Unsure);
    }

    #[test]
    fn a_photo_of_an_album_outside_the_library_is_found_in_its_own_folder() {
        let mut w = World::new("relocate-own-folder");
        let outside = fs::canonicalize(&w.folder.0).unwrap().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let one = outside.join("one.arw");
        fs::write(&one, bytes(1, LEN)).unwrap();
        w.record(&[&one]);
        fs::rename(&one, outside.join("renamed.arw")).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(repairs(&report), [(one, outside.join("renamed.arw"))]);
    }

    #[test]
    fn a_new_member_is_recorded_before_the_search_so_that_no_search_keeps_it_from_that() {
        let mut w = World::new("relocate-record-first");
        let gone = w.photo("a/gone.arw", 1);
        let new = w.photo("a/new.arw", 2);
        w.record(&[&gone]);
        fs::remove_file(&gone).unwrap();
        let mut request = w.request(&[&gone, &new]);
        request.bounds.folders = 0;
        let report = w.look(&request);
        assert!(matches!(left(&report, &gone), Left::Unsearched(_)));
        assert_eq!(report.recorded, 1);
        assert!(w.book.get(&of(&new)).is_some());
    }

    #[test]
    fn a_photo_of_which_only_the_capitals_changed_is_followed_where_drives_ignore_them() {
        if !may_mount(
            "a_photo_of_which_only_the_capitals_changed_is_followed_where_drives_ignore_them",
        ) {
            return;
        }
        let mut w = World::new("relocate-capitals");
        let drive = w.at("drive");
        fs::create_dir_all(&drive).unwrap();
        let mounted = std::process::Command::new("mount")
            .args(["-t", "tmpfs", "-o", "casefold", "tmpfs"])
            .arg(&drive)
            .status();
        if !mounted.is_ok_and(|status| status.success()) {
            eprintln!("skipped: no drive here ignores capitals");
            return;
        }
        fs::create_dir_all(w.at("drive/a")).unwrap();
        run("chattr", &[&"+F", &w.at("drive/a")]);
        let one = w.photo("drive/a/one.arw", 1);
        let two = w.photo("drive/a/two.arw", 2);
        w.record(&[&one, &two]);
        // This kind of drive keeps the old name unless the photo goes over another one.
        fs::rename(&one, w.at("drive/a/other")).unwrap();
        fs::rename(w.at("drive/a/other"), w.at("drive/a/One.ARW")).unwrap();
        assert!(one.is_file(), "the old name still opens it");
        let report = w.look(&w.request(&[&one, &two]));
        let new = w.at("drive/a/One.ARW");
        let known = w.book.get(&of(&new)).cloned();
        unmount(&drive);
        assert_eq!(repairs(&report), [(one, new)]);
        assert_eq!(known.unwrap().follow, Follow::Yes);
    }

    #[test]
    fn a_new_photo_under_a_name_is_followed_once_what_was_there_is_on_no_drive_that_is_in() {
        let mut w = World::new("relocate-edited-or-new");
        let one = w.photo("inbox/1.arw", 1);
        w.record(&[&one]);
        fs::remove_file(&one).unwrap();
        w.photo("inbox/1.arw", 2);
        let request = w.request(&[&one]);
        let report = w.look(&request);
        assert_eq!((report.replaced.len(), report.recorded), (0, 1));
        fs::rename(&one, w.at("inbox/second.arw")).unwrap();
        w.photo("drive/first.arw", 1);
        let report = w.look(&request);
        assert_eq!(repairs(&report), [(one, w.at("inbox/second.arw"))]);
    }

    #[test]
    fn a_photo_on_another_drive_is_the_recorded_one_only_when_its_content_is() {
        let mut w = World::new("relocate-other-drive");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        let was = w.book.get(&of(&one)).unwrap().clone();
        let other = Known {
            volume: Some(Volume {
                mount: w.at("a"),
                id: Some([1; 16]),
            }),
            ..was.clone()
        };
        let mut middle = bytes(1, LEN);
        middle[LEN / 2] ^= 1;
        let hour = Duration::from_secs(3600);
        let time = fs::metadata(&one).unwrap().modified().unwrap();
        for (content, time, unjudged) in [
            (bytes(2, LEN), time, 1),
            (middle, time + hour, 1),
            (bytes(1, LEN), time + hour, 0),
            (bytes(1, LEN), time, 0),
        ] {
            w.book.insert(&of(&one), other.clone()).unwrap();
            fs::write(&one, content).unwrap();
            let file = File::options().write(true).open(&one).unwrap();
            file.set_modified(time).unwrap();
            let report = w.look(&w.request(&[&one]));
            assert_eq!(report.unjudged, unjudged);
            assert_eq!(report.recorded, 1 - unjudged);
            let on = if unjudged == 0 { &was } else { &other };
            assert_eq!(w.book.get(&of(&one)).unwrap().volume, on.volume);
        }
        assert_eq!(w.book.get(&of(&one)).unwrap().fingerprint, was.fingerprint);
    }

    #[test]
    fn a_photo_in_a_folder_that_may_not_be_entered_is_not_missing() {
        let mut w = World::new("relocate-locked");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        w.photo("b/copy.arw", 1);
        let rights = |mode| fs::Permissions::from_mode(mode);
        fs::set_permissions(w.at("a"), rights(0o000)).unwrap();
        // The rights of the superuser open it all the same.
        let open = fs::read_dir(w.at("a")).is_ok();
        let report = w.look(&w.request(&[&one]));
        fs::set_permissions(w.at("a"), rights(0o755)).unwrap();
        assert_eq!((report.repairs, report.left.len()), (vec![], 0));
        assert_eq!(report.unjudged, usize::from(!open));
    }

    #[test]
    fn a_file_over_the_limit_is_not_read_whole_to_be_recorded() {
        let mut w = World::new("relocate-large");
        let one = w.photo("a/one.arw", 1);
        let file = File::options().write(true).open(&one).unwrap();
        file.set_len(LARGEST_HASHED + 1).unwrap();
        let two = w.photo("a/two.arw", 2);
        let report = w.look(&w.request(&[&one, &two]));
        assert_eq!((report.recorded, report.skipped.len()), (1, 1));
        assert!(report.skipped[0].1.contains("too large"));
        assert!(w.book.get(&of(&two)).is_some(), "the next one is");
    }

    #[test]
    fn a_file_that_changed_after_it_was_judged_is_not_recorded_as_the_photo() {
        let mut w = World::new("relocate-late-change");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        let before = w.book.get(&of(&one)).cloned();
        fs::write(&one, bytes(2, LEN + 1)).unwrap();
        let standing = standing(&one, &[w.root.clone()], &mut Mounts::now());
        let Standing::There(there) = standing else {
            panic!()
        };
        fs::write(&one, bytes(3, LEN + 2)).unwrap();
        let mut report = Report::default();
        let seen = Seen {
            member: of(&one),
            there,
            fingerprint: None,
        };
        learn(&mut w.book, &[seen], &mut report, &w.no);
        assert_eq!((report.recorded, report.skipped.len()), (0, 1));
        assert_eq!(w.book.get(&of(&one)).cloned(), before);
    }

    #[test]
    fn a_repaired_photo_is_recorded_with_the_drive_it_went_to() {
        if !may_mount("a_repaired_photo_is_recorded_with_the_drive_it_went_to") {
            return;
        }
        let mut w = World::new("relocate-to-drive");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        let drive = w.at("drive");
        fs::create_dir_all(&drive).unwrap();
        mount(&drive);
        let new = w.photo("drive/one.arw", 1);
        fs::remove_file(&one).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert_eq!(repairs(&report), [(one, new.clone())]);
        w.photo("backup/one.arw", 1);
        unmount(&drive);
        let report = w.look(&w.request(&[&new]));
        assert_eq!((report.repairs, report.unjudged), (vec![], 1));
    }

    #[test]
    fn thousands_of_moved_photos_of_one_size_are_found_in_one_pass_each() {
        let mut w = World::new("relocate-one-size");
        fs::create_dir_all(w.at("m")).unwrap();
        let paths: Vec<PathBuf> = (0..3000_u32)
            .map(|n| w.photo_of(&format!("m/{n}.arw"), &n.to_le_bytes().repeat(600)))
            .collect();
        let paths: Vec<&PathBuf> = paths.iter().collect();
        w.record(&paths);
        fs::rename(w.at("m"), w.at("n")).unwrap();
        let report = w.look(&w.request(&paths));
        assert_eq!(report.repairs.len(), 3000);
        assert_eq!(
            (report.searched.keyed, report.searched.hashed),
            (3000, 3000)
        );
    }
    #[test]
    fn a_search_through_other_files_only_stops_in_time_too() {
        let mut w = World::new("relocate-time-walking");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        fs::remove_file(&one).unwrap();
        for n in 0..300 {
            fs::write(w.at(&format!("a/{n}.txt")), b"").unwrap();
        }
        let mut request = w.request(&[&one]);
        request.bounds.time = Duration::ZERO;
        let report = w.look(&request);
        assert!(matches!(left(&report, &one), Left::Unsearched(_)));
    }

    #[test]
    fn a_look_that_is_stopped_on_the_way_takes_nothing_for_settled() {
        let mut w = World::new("relocate-stopped-midway");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        let moved = w.at("a/moved.arw");
        fs::rename(&one, &moved).unwrap();
        let request = w.request(&[&one]);
        let member = of(&one);
        let known = w.book.get(&member).unwrap().clone();
        let wanted = Wanted {
            member,
            known,
            there: None,
        };
        let yes = AtomicBool::new(true);
        let stopped = |outcome: Outcome| matches!(outcome, Outcome::Left(Left::Unsearched(why)) if why == "stopped");
        let mut readings = Readings::default();
        assert!(stopped(prove(
            &mut readings,
            &request,
            &wanted,
            &[moved],
            &yes
        )));
        let wanted = [wanted];
        let started = Instant::now();
        let search = Search::run(&request, &[], &wanted, &[], &yes, started);
        let outcomes = resolve(&mut readings, &request, &search, &wanted, &yes, started);
        assert!(outcomes.into_iter().all(stopped));
    }

    #[test]
    fn photos_of_two_albums_with_one_content_are_both_followed_to_the_file_left() {
        let mut w = World::new("relocate-two-albums");
        let one = w.photo("a/one.arw", 1);
        let two = w.photo("b/two.arw", 1);
        let mut request = w.request(&[&one]);
        let second = AlbumId(2);
        request.albums.insert(second, [two.clone()].into());
        w.look(&request);
        let to = w.at("c.arw");
        let were = [&one, &two].map(|at| FileStamp::read(at).ok().map(FileStamp::recorded));
        fs::rename(&one, &to).unwrap();
        fs::remove_file(&two).unwrap();
        let repair = |album, from: &PathBuf, was| Repair {
            album,
            from: from.clone(),
            to: to.clone(),
            was,
        };
        let mut found = w.look(&request).repairs;
        found.sort_by_key(|repair| repair.album);
        assert_eq!(
            found,
            [repair(ALBUM, &one, were[0]), repair(second, &two, were[1])]
        );
    }

    #[test]
    fn a_new_photo_is_not_taken_for_an_edit_while_the_search_cannot_end() {
        let mut w = World::new("relocate-unsearched-change");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        fs::rename(&one, w.at("a/moved.arw")).unwrap();
        w.photo("a/one.arw", 2);
        let mut request = w.request(&[&one]);
        request.bounds.files = 0;
        assert_eq!(w.look(&request).recorded, 0);
        let report = w.look(&w.request(&[&one]));
        assert_eq!(report.replaced.len(), 1);
    }

    #[test]
    fn a_declined_photo_on_another_drive_is_back_only_when_every_byte_is() {
        let mut w = World::new("relocate-declined-drive");
        let one = w.photo("a/one.arw", 1);
        w.record(&[&one]);
        let time = fs::metadata(&one).unwrap().modified().unwrap();
        let declined = Known {
            volume: Some(Volume {
                mount: w.at("a"),
                id: Some([1; 16]),
            }),
            follow: Follow::Declined,
            ..w.book.get(&of(&one)).unwrap().clone()
        };
        w.book.insert(&of(&one), declined).unwrap();
        let mut middle = bytes(1, LEN);
        middle[LEN / 2] ^= 1;
        for (content, recorded) in [(middle, 0), (bytes(1, LEN), 1)] {
            fs::write(&one, content).unwrap();
            let file = File::options().write(true).open(&one).unwrap();
            file.set_modified(time).unwrap();
            assert_eq!(w.look(&w.request(&[&one])).recorded, recorded);
        }
    }

    #[test]
    fn a_cached_spelling_only_matches_the_same_file() {
        let w = World::new("relocate-alike");
        let listed = w.photo("a/One.arw", 1);
        let mut before = Spellings::default();
        assert_eq!(before.listed_as(&listed), None);

        let lower = w.at("a/one.arw");
        if lower.try_exists().unwrap() {
            assert_eq!(before.listed_as(&lower), Some(listed));
        } else {
            w.photo("a/one.arw", 2);
            assert_eq!(before.listed_as(&lower), None);
        }
    }

    #[test]
    fn a_photo_that_took_a_name_is_not_exchanged_for_the_first_one_after_it_was_in_the_trash() {
        let mut w = World::new("relocate-unsure-trash");
        let one = w.photo("a/one.arw", 1);
        let request = w.request(&[&one]);
        w.record(&[&one]);
        fs::rename(&one, w.at("a/first.arw")).unwrap();
        w.photo("a/one.arw", 2);
        assert_eq!(w.look(&request).replaced.len(), 1);
        w.book.decline(&[of(&one)]).unwrap();
        for _ in 0..2 {
            w.look(&request);
            w.reopen();
        }
        fs::rename(&one, w.at("a/second.arw")).unwrap();
        let report = w.look(&request);
        assert_eq!(report.repairs, [], "the album showed the second one");
        assert_eq!(left(&report, &one), &Left::Declined);
    }

    #[test]
    fn a_photo_that_moves_again_while_others_are_read_is_followed_by_the_next_look() {
        for (n, (name_taken, new_at_old)) in
            [(false, false), (true, false), (false, true), (true, true)]
                .into_iter()
                .enumerate()
        {
            let mut w = World::new(&format!("relocate-again-{n}"));
            let one = w.photo("a/one.arw", 1);
            let request = w.request(&[&one]);
            w.record(&[&one]);
            let (found, last) = (w.at("a/found.arw"), w.at("a/last.arw"));
            fs::rename(&one, &found).unwrap();
            if new_at_old {
                w.photo("a/one.arw", 2);
            }
            let (mut mounts, mut report) = (Mounts::now(), Report::default());
            let wanted = survey(&mut w.book, &request, &mut mounts, &mut report, &w.no).wanted;
            let now = Instant::now();
            let search = Search::run(&request, &request.roots, &wanted, &[], &w.no, now);
            let readings = &mut w.book.readings;
            let outcomes = resolve(readings, &request, &search, &wanted, &w.no, now);
            assert!(matches!(&outcomes[..], [Outcome::Found(at)] if *at == found));
            fs::rename(&found, &last).unwrap();
            if name_taken {
                w.photo("a/found.arw", 3);
            }
            let edited = settle(&mut w.book, wanted, outcomes, &mut mounts, &mut report);
            assert_eq!((edited.len(), &report.repairs[..]), (0, &[][..]));
            assert_eq!(report.replaced.len(), 0);
            let next = w.look(&request);
            if new_at_old {
                assert_eq!(next.replaced, [(of(&one), last)].into());
            } else {
                assert!(matches!(left(&report, &one), Left::Unsearched(_)));
                assert_eq!(repairs(&next), [(one, last)]);
            }
        }
    }

    fn set_time(path: &Path, seconds: u64) {
        let file = File::options().write(true).open(path).unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
        file.set_modified(time).unwrap();
    }

    #[test]
    fn two_frames_of_one_size_and_time_that_swap_names_are_not_taken_for_each_other() {
        let mut w = World::new("relocate-swap");
        let one = w.photo("a/1.arw", 1);
        let two = w.photo("a/2.arw", 2);
        set_time(&one, 1_700_000_000);
        set_time(&two, 1_700_000_000);
        w.record(&[&one]);
        w.reopen();
        fs::rename(&two, w.at("a/3.arw")).unwrap();
        fs::rename(&one, &two).unwrap();
        fs::rename(w.at("a/3.arw"), &one).unwrap();
        let request = w.request(&[&one]);
        for _ in 0..2 {
            let report = w.look(&request);
            assert_eq!(report.replaced, [(of(&one), two.clone())].into());
            w.reopen();
        }
        w.book.told(&[of(&one)]).unwrap();
        for _ in 0..2 {
            let report = w.look(&request);
            assert_eq!((report.replaced.len(), report.recorded), (0, 0));
            w.reopen();
        }
    }

    #[test]
    fn a_library_restored_from_a_backup_is_read_at_the_ends_once_and_stays_followed() {
        let mut w = World::new("relocate-restored");
        let one = w.photo("a/one.arw", 1);
        set_time(&one, 1_700_000_000);
        w.record(&[&one]);
        w.reopen();
        let request = w.request(&[&one]);
        fs::copy(&one, w.at("backup")).unwrap();
        fs::remove_file(&one).unwrap();
        fs::rename(w.at("backup"), &one).unwrap();
        set_time(&one, 1_700_000_000);
        for (keyed, recorded) in [(1, 1), (0, 0)] {
            let report = w.look(&request);
            assert_eq!((report.replaced.len(), report.recorded), (0, recorded));
            let read = &report.searched;
            assert_eq!((read.keyed, read.hashed), (keyed, 0));
            w.reopen();
        }
        fs::rename(w.at("a"), w.at("b")).unwrap();
        assert_eq!(repairs(&w.look(&request)), [(one, w.at("b/one.arw"))]);
    }

    #[test]
    fn a_link_to_the_moved_photo_is_not_a_second_copy_of_it() {
        let mut w = World::new("relocate-link");
        let link = std::os::unix::fs::symlink::<PathBuf, PathBuf>;
        let one = w.photo("z/one.arw", 1);
        w.record(&[&one]);
        let new = w.at("z/new.arw");
        fs::rename(&one, &new).unwrap();
        link(new.clone(), w.at("favourite.arw")).unwrap();
        link(w.at("z"), w.at("another-way")).unwrap();
        // The library itself can be behind a link, too.
        link(w.root.clone(), w.root.with_file_name("linked")).unwrap();
        let mut behind = w.request(&[&one]);
        behind.roots[0].path = w.root.with_file_name("linked");
        behind.roots.push(Root {
            path: w.at("another-way"),
            subfolders: true,
        });
        for request in [w.request(&[&one]), behind] {
            assert_eq!(repairs(&w.look(&request)), [(one.clone(), new.clone())]);
        }
        fs::hard_link(&new, w.at("z/hard.arw")).unwrap();
        let report = w.look(&w.request(&[&one]));
        assert!(matches!(left(&report, &one), Left::Several(both) if both.len() == 2));
    }

    #[test]
    fn a_pipe_with_the_name_of_a_photo_is_not_opened() {
        let mut w = World::new("relocate-pipe");
        fs::create_dir_all(w.at("a")).unwrap();
        let pipe = w.at("a/pipe.arw");
        run("mkfifo", &[&pipe]);
        let report = w.look(&w.request(&[&pipe]));
        assert_eq!((report.unjudged, report.recorded), (1, 0));
    }
}
