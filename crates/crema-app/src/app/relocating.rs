//! Following manual album members that were moved or renamed outside Crema, and undoing it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crema_core::{Asset, AssetId};
use crema_library::{ActiveSource, AlbumId, AlbumKind, Left, Membership, Repair, Report, Request};

use super::{App, Dialog, Effect, Reread, ScanNote, Severity, warned_about};
use crate::library::Arrival;
use crate::relocator::{Heard, Mark, Order};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Repaired {
    /// Which of the two kinds of undo came last.
    pub(super) serial: u64,
    /// What to put back.
    moves: Vec<Repair>,
}

impl Repaired {
    pub(crate) fn photos(&self) -> usize {
        photos_in(&self.moves)
    }
}

fn photos_in(moves: &[Repair]) -> usize {
    moves.iter().map(|m| &m.from).collect::<BTreeSet<_>>().len()
}

#[derive(Debug, Default)]
pub struct Relocation {
    asked: u64,
    settled: u64,
    clock: u64,
    /// Why each missing member of the newest look was not repaired.
    left: BTreeMap<Membership, Left>,
    /// What the person was told already, so that a focus does not say it again.
    told: BTreeSet<(PathBuf, &'static str)>,
    unavailable_told: bool,
    /// The members of the open album that are not there, as the warnings say.
    pub(super) missing: BTreeSet<PathBuf>,
    /// Folders of the open album that the last of its photos left. That they cannot be read
    /// is no news.
    pub(super) emptied: BTreeSet<PathBuf>,
    pub(crate) undo: Option<Repaired>,
}

impl Relocation {
    /// A number above every one given before, for ordering undos.
    pub(super) fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    pub(super) fn close_source(&mut self) {
        self.missing.clear();
        self.emptied.clear();
    }

    /// Drops what an undo would do in an album that is gone.
    pub(super) fn forget_album(&mut self, album: AlbumId) {
        if let Some(undo) = &mut self.undo {
            undo.moves.retain(|moved| moved.album != album);
            if undo.moves.is_empty() {
                self.undo = None;
            }
        }
    }

    /// Whether every look asked for is over.
    pub fn settled(&self) -> bool {
        self.settled >= self.asked
    }

    /// What to say of a member that is missing, or `None` when nothing is known of it.
    pub(super) fn words_for(&self, album: AlbumId, path: &Path) -> Option<String> {
        let shown = path.display();
        Some(match self.left.get(&Membership::new(album, path))? {
            Left::Nowhere => format!(
                "{shown} is missing, and no file in your folders has its content. Album membership is retained."
            ),
            Left::Several(found) => format!(
                "{shown} is missing. {} files have its content, so Crema changed nothing. Album membership is retained.",
                found.len()
            ),
            Left::Shared(found) => format!(
                "{shown} is missing. {} has its content, but so had another missing photo, so Crema changed nothing. Album membership is retained.",
                found.display()
            ),
            Left::Twin(found) => format!(
                "{shown} is missing. {} has its content and is in the album already. Album membership is retained.",
                found.display()
            ),
            Left::NotRecorded { same_name } => {
                let hint = match same_name.first() {
                    Some(first) => format!(
                        " A file of the same name is at {}; Crema cannot tell whether it is the same photo. Add it to the album again if it is.",
                        first.display()
                    ),
                    None => String::new(),
                };
                format!(
                    "{shown} is unavailable. Crema had not recorded what it holds, so it cannot tell where it went.{hint} Album membership is retained."
                )
            }
            Left::Unsearched(why) => format!(
                "{shown} is unavailable. Crema could not finish looking for it: {why}. Album membership is retained."
            ),
            Left::Declined => format!(
                "{shown} is unavailable. You moved it to the Trash or undid its repair, so Crema does not look for it. Album membership is retained."
            ),
            Left::Unsure => format!(
                "{shown} is unavailable. Another file had taken its name before, so Crema cannot tell which photo the album meant. Album membership is retained."
            ),
        })
    }
}

impl App {
    /// Asks for a look at where the members of the manual albums are, which also records what
    /// the ones that are there hold.
    ///
    /// Not while photos go to the Trash, which is not a move: the look that follows tells.
    pub(super) fn look_for_moves(&mut self) -> Vec<Effect> {
        if self.trashing.is_some() {
            return Vec::new();
        }
        let albums: BTreeMap<AlbumId, BTreeSet<PathBuf>> = self
            .config
            .organization
            .albums
            .iter()
            .filter_map(|album| match &album.kind {
                AlbumKind::Manual { members } if !members.is_empty() => {
                    Some((album.id, members.clone()))
                }
                _ => None,
            })
            .collect();
        if albums.is_empty() {
            return Vec::new();
        }
        self.relocation.asked += 1;
        vec![Effect::Relocate(Order::Look {
            turn: self.relocation.asked,
            request: Request {
                roots: self.config.roots.clone(),
                albums,
                ..Request::default()
            },
            missing: self.relocation.missing.clone(),
        })]
    }

    /// Keeps the members of albums among `paths` from being followed, until they are back.
    pub(super) fn decline(&self, paths: &[PathBuf]) -> Vec<Effect> {
        let mut members = Vec::new();
        for album in &self.config.organization.albums {
            if let AlbumKind::Manual { members: held } = &album.kind {
                let held = paths.iter().filter(|path| held.contains(*path));
                members.extend(held.map(|path| Membership::new(album.id, path)));
            }
        }
        if members.is_empty() {
            return Vec::new();
        }
        vec![Effect::Relocate(Order::Mark(Mark::Decline(members)))]
    }

    /// The person put what is at `paths` now in `album`.
    pub(super) fn choose(&self, album: AlbumId, paths: &BTreeSet<PathBuf>) -> Vec<Effect> {
        if paths.is_empty() {
            return Vec::new();
        }
        let members = paths.iter().map(|path| Membership::new(album, path));
        vec![Effect::Relocate(Order::Mark(Mark::Choose(
            members.collect(),
        )))]
    }

    pub(super) fn relocated(&mut self, heard: Heard) -> Vec<Effect> {
        match heard {
            Heard::Looked {
                turn,
                report,
                arrivals,
                notes,
            } => {
                if turn != self.relocation.asked {
                    return Vec::new();
                }
                self.apply_report(*report, arrivals, notes)
            }
            Heard::Settled { turn } => {
                self.relocation.settled = self.relocation.settled.max(turn);
                Vec::new()
            }
            Heard::Unavailable { turn, reason } => {
                self.relocation.settled = self.relocation.settled.max(turn);
                self.cannot_follow(&reason);
                Vec::new()
            }
            Heard::SetAside(path) => {
                self.tell(
                    Severity::Warning,
                    format!(
                        "The file that records what album photos hold could not be read whole. It was kept as {} and a new one started.",
                        path.display()
                    ),
                );
                Vec::new()
            }
        }
    }

    fn cannot_follow(&mut self, reason: &str) {
        if !std::mem::replace(&mut self.relocation.unavailable_told, true) {
            self.tell(
                Severity::Warning,
                format!("Crema cannot follow album photos that move: {reason}"),
            );
        }
    }

    fn apply_report(
        &mut self,
        report: Report,
        arrivals: Vec<Arrival>,
        notes: Vec<ScanNote>,
    ) -> Vec<Effect> {
        self.relocation.left = report.left;
        let moves = self.repair_albums(report.repairs);
        let mut effects = Vec::new();
        let mut words = Vec::new();
        let mut severity = Severity::Info;
        if !moves.is_empty() {
            let photos = photos_in(&moves);
            let albums = moves.iter().map(|m| m.album).collect::<BTreeSet<_>>().len();
            words.push(format!(
                "{photos} moved {} found again in {albums} {}.",
                if photos == 1 { "photo" } else { "photos" },
                if albums == 1 { "album" } else { "albums" },
            ));
            effects.push(self.save());
        }
        if !moves.is_empty() || !arrivals.is_empty() {
            effects.extend(self.show_moved(&moves, arrivals, notes));
        }
        if !moves.is_empty() {
            let serial = self.relocation.tick();
            self.relocation.undo = Some(Repaired { serial, moves });
        }
        if let Some(first) = report.replaced.first() {
            severity = Severity::Warning;
            let of = match report.replaced.len() {
                1 => first.path.display().to_string(),
                n => format!("{n} album photos, such as {}", first.path.display()),
            };
            words.push(format!(
                "Another file took the name of {of}, which is now {}. Check your albums.",
                first.elsewhere.display(),
            ));
        }
        words.extend(self.unresolved_words());
        self.refresh_missing_notes();
        if !words.is_empty() {
            self.tell(severity, words.join(" "));
        }
        if let Some(reason) = report.recording {
            self.cannot_follow(&format!(
                "what the photos hold could not be recorded: {reason}"
            ));
        }
        effects
    }

    /// Shows the photos of `moves` where they are now, as `arrivals` were read there. Each
    /// stays the photo it was: selected, open, in its burst and with its unsaved changes.
    /// Other arrivals are photos of the open album that are back.
    fn show_moved(
        &mut self,
        moves: &[Repair],
        arrivals: Vec<Arrival>,
        mut notes: Vec<ScanNote>,
    ) -> Vec<Effect> {
        let origins = origins(moves);
        for (to, from) in &origins {
            let recovered = self.recovering.follow(from, to);
            self.saves.notes.extend(recovered);
            self.follow_who(from, to);
        }
        let mut effects = Vec::new();
        let (mut shown, mut new) = (Vec::new(), Vec::new());
        for mut arrival in arrivals {
            let at = arrival.scanned.asset.primary().path().to_path_buf();
            if let Some((old, from)) = self.known_before(&arrival.scanned.asset, &origins) {
                // Both are on screen if the photo was copied before the original went. The one
                // that is open stays, and so does one that is there alone.
                let there = self.identities.of(&at);
                let open = self.sessions().iter().any(|viewer| viewer.asset == there);
                let alone =
                    self.library.asset(there).is_some() && self.library.asset(old).is_none();
                if !open && !alone {
                    self.identities.moved(&from, &at);
                }
                arrival.scanned.asset = self.identities.know(arrival.scanned.asset);
                let id = arrival.scanned.asset.id();
                self.show_at(id, &arrival, &origins);
                effects.extend(self.saves.follow(old, there, &arrival));
                for gone in [old, there] {
                    if gone != id {
                        self.drop_photo(gone);
                    }
                }
            } else {
                arrival.scanned.asset = self.identities.know(arrival.scanned.asset);
            }
            let asset = &arrival.scanned.asset;
            if self.library.asset(asset.id()).is_some() {
                shown.push(arrival);
            } else if self.in_open_album(asset) {
                new.push(arrival);
            }
        }
        let about =
            |arrival: &Arrival, note: &ScanNote| warned_about(&arrival.scanned.asset, &note.path);
        notes.retain(|note| shown.iter().chain(&new).any(|arrival| about(arrival, note)));
        effects.extend(self.reread(shown));
        self.arrive(new, notes);
        self.note_emptied(moves);
        effects.extend(self.arrange_followed());
        effects.extend(self.look_for_new());
        effects
    }

    /// The photo that is `asset` now, with the path of its main file before `origins`, when all
    /// of its files came along.
    fn known_before(
        &self,
        asset: &Asset,
        origins: &HashMap<&Path, &Path>,
    ) -> Option<(AssetId, PathBuf)> {
        let from = *origins.get(asset.primary().path())?;
        let id = self.identities.of(from);
        let came: HashSet<&Path> = asset
            .files()
            .filter_map(|file| origins.get(file.path()).copied())
            .collect();
        let whole = |old: &Asset| {
            old.primary().path() == from && old.files().all(|file| came.contains(file.path()))
        };
        let old = [self.library.asset(id), self.saves.asset(id)];
        old.into_iter()
            .flatten()
            .all(whole)
            .then(|| (id, from.to_path_buf()))
    }

    /// Has the library and the viewers read the photo `id` from where `arrival` found it.
    fn show_at(&mut self, id: AssetId, arrival: &Arrival, origins: &HashMap<&Path, &Path>) {
        let asset = &arrival.scanned.asset;
        if let Some(old) = self.library.asset(id) {
            self.scan_warnings
                .retain(|note| !warned_about(old, &note.path));
            self.warned.remove(&id);
        }
        self.library.moved(asset.clone(), &arrival.scanned.meta);
        for viewer in self.sessions_mut() {
            let to = asset
                .files()
                .find(|file| origins.get(file.path()) == Some(&viewer.path.as_path()));
            if viewer.asset == id
                && let Some(to) = to
            {
                viewer.path = to.path().to_path_buf();
            }
        }
    }

    /// Takes in what `arrivals`, which are in the library, hold now.
    fn reread(&mut self, mut arrivals: Vec<Arrival>) -> Vec<Effect> {
        let mut rereads = Vec::new();
        for arrival in &mut arrivals {
            self.saves.overlay(arrival);
            let scanned = &arrival.scanned;
            let id = scanned.asset.id();
            if !scanned.metadata_readable {
                self.unknown_metadata.insert(id);
                continue;
            }
            rereads.push(Reread {
                id,
                sidecar_mtime: arrival.sidecar_mtime,
                rating: scanned.meta.rating,
                flag: scanned.meta.flag,
                keywords: scanned.meta.keywords.clone(),
                edits: (scanned.edits_lock.is_none()).then(|| scanned.meta.edits.clone()),
                edits_lock: scanned.edits_lock.clone(),
            });
        }
        self.take_in(rereads, true).0
    }

    fn in_open_album(&self, asset: &Asset) -> bool {
        self.source.as_ref().is_some_and(|source| {
            matches!(source, ActiveSource::Album(id) if matches!(
                self.config.organization.album(*id).map(|album| &album.kind),
                Some(AlbumKind::Manual { .. })
            )) && self.config.organization.contains(source, asset)
        })
    }

    fn drop_photo(&mut self, id: AssetId) {
        self.thumbs.remove(&id);
        self.thumb_seen.remove(&id);
        self.abandoned_thumbs.remove(&id);
        self.library.remove(&[id]);
    }

    /// Drops the warnings about folders of the open album that its last photo left.
    fn note_emptied(&mut self, moves: &[Repair]) {
        let Some(source) = &self.source else {
            return;
        };
        let roots = self.config.organization.roots(source, &self.config.roots);
        let emptied = &mut self.relocation.emptied;
        emptied.extend(
            moves
                .iter()
                .filter_map(|m| m.from.parent().map(Path::to_path_buf)),
        );
        emptied.retain(|folder| !roots.iter().any(|root| root.path == *folder));
        self.scan_warnings
            .retain(|note| !emptied.contains(&note.path));
    }

    /// Shows the photos as they belong now. A menu and a drag go on, unless a photo they are
    /// about is gone.
    fn arrange_followed(&mut self) -> Vec<Effect> {
        let selected = self.selection.len();
        let effects = self.arrange();
        if self.selection.len() != selected {
            self.dismiss_photo_context();
            self.album_drag = None;
            self.album_pointer = None;
        }
        effects
    }

    /// Replaces each repaired path in its album. Returns what was replaced.
    fn repair_albums(&mut self, mut repairs: Vec<Repair>) -> Vec<Repair> {
        repairs.retain(|repair| {
            self.members_mut(repair.album).is_some_and(|members| {
                members.remove(&repair.from) && members.insert(repair.to.clone())
            })
        });
        repairs
    }

    fn members_mut(&mut self, album: AlbumId) -> Option<&mut BTreeSet<PathBuf>> {
        let mut albums = self.config.organization.albums.iter_mut();
        match &mut albums.find(|a| a.id == album)?.kind {
            AlbumKind::Manual { members } => Some(members),
            AlbumKind::Smart { .. } => None,
        }
    }

    /// One sentence for what was not repaired and not yet said, or none.
    fn unresolved_words(&mut self) -> Option<String> {
        let (mut several, mut nowhere, mut twins, mut unsure) = (0, 0, 0, 0);
        let (mut unrecorded, mut unsearched) = (0, Vec::new());
        for (Membership { path, .. }, left) in &self.relocation.left {
            let kind = match left {
                Left::Several(_) | Left::Shared(_) => "several",
                Left::Twin(_) => "twin",
                Left::Unsure => "unsure",
                Left::Nowhere => "nowhere",
                Left::NotRecorded { .. } => "unrecorded",
                Left::Unsearched(_) => "unsearched",
                Left::Declined => continue,
            };
            if !self.relocation.told.insert((path.clone(), kind)) {
                continue;
            }
            match left {
                Left::Several(_) | Left::Shared(_) => several += 1,
                Left::Twin(_) => twins += 1,
                Left::Unsure => unsure += 1,
                Left::Nowhere => nowhere += 1,
                Left::NotRecorded { .. } => unrecorded += 1,
                Left::Unsearched(why) if !unsearched.contains(why) => unsearched.push(why.clone()),
                _ => {}
            }
        }
        let photos = |n: usize| match n {
            1 => "1 photo in your albums is".to_owned(),
            n => format!("{n} photos in your albums are"),
        };
        let mut said = Vec::new();
        for (count, words) in [
            (
                several,
                "missing with more than one possible match, so Crema changed nothing.",
            ),
            (
                nowhere,
                "missing, and no file in your folders has the content.",
            ),
            (
                twins,
                "missing, and the only file with the content is in the same album already.",
            ),
            (
                unsure,
                "missing after another file had taken the name, so Crema changed nothing.",
            ),
            (
                unrecorded,
                "not there and never recorded, so Crema cannot tell a move from a drive that is away.",
            ),
        ] {
            if count > 0 {
                said.push(format!("{} {words}", photos(count)));
            }
        }
        for why in unsearched {
            said.push(format!(
                "Crema could not look for moved photos: {why}, so it changed nothing."
            ));
        }
        (!said.is_empty()).then(|| said.join(" "))
    }

    /// Gives the warnings already on screen what the newest look found out.
    fn refresh_missing_notes(&mut self) {
        if self.scanning {
            return;
        }
        self.note_missing_members();
        if self.scan_warnings.is_empty() && self.dialog == Some(Dialog::ScanWarnings) {
            self.dialog = None;
        }
    }

    pub(super) fn undo_repair(&mut self) -> Vec<Effect> {
        if !self.organization_writable() {
            return Vec::new();
        }
        let Some(undo) = self.relocation.undo.take() else {
            return Vec::new();
        };
        let mut back = undo.moves;
        back.retain(|moved| {
            // Taken out of the album since, it does not come back.
            self.members_mut(moved.album).is_some_and(|members| {
                members.remove(&moved.to) && {
                    members.insert(moved.from.clone());
                    true
                }
            })
        });
        let photos = photos_in(&back);
        if photos == 0 {
            self.tell(
                Severity::Info,
                "The repaired photos are not in the albums any more",
            );
            return Vec::new();
        }
        self.tell(
            Severity::Info,
            format!(
                "Put {photos} {} back where the albums had {}. Crema will not look for {} again.",
                if photos == 1 { "photo" } else { "photos" },
                if photos == 1 { "it" } else { "them" },
                if photos == 1 { "it" } else { "them" },
            ),
        );
        let members = back.iter().map(|m| Membership::new(m.album, &m.from));
        let declined = Order::Mark(Mark::Decline(members.clone().collect()));
        self.relocation
            .left
            .extend(members.map(|member| (member, Left::Declined)));
        let mut effects = vec![self.save(), Effect::Relocate(declined)];
        effects.extend(self.arrange_followed());
        self.refresh_missing_notes();
        effects.extend(self.look_for_moves());
        effects
    }
}

/// The path each photo had, by the one it has now. A name that two albums meant two photos by
/// is left out.
pub(super) fn origins(moves: &[Repair]) -> HashMap<&Path, &Path> {
    let mut targets: HashMap<&Path, BTreeSet<&Path>> = HashMap::new();
    for moved in moves {
        targets.entry(&moved.from).or_default().insert(&moved.to);
    }
    targets
        .into_iter()
        .filter(|(_, to)| to.len() == 1)
        .flat_map(|(from, to)| to.into_iter().map(move |to| (to, from)))
        .collect()
}
