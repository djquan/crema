//! Following manual album members that were moved or renamed outside Crema, and undoing it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crema_library::{ActiveSource, AlbumId, AlbumKind, Left, Repair, Report, Request};

use super::{App, Effect, Severity};
use crate::relocator::{self, Heard};

/// What a repair changed in one album, to put back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Moved {
    album: AlbumId,
    from: PathBuf,
    to: PathBuf,
    /// The album held the new path already, which an undo must leave there.
    to_was_member: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Repaired {
    /// Which of the two kinds of undo came last.
    pub(super) serial: u64,
    moves: Vec<Moved>,
}

impl Repaired {
    pub(crate) fn photos(&self) -> usize {
        self.moves
            .iter()
            .map(|m| &m.from)
            .collect::<BTreeSet<_>>()
            .len()
    }
}

#[derive(Debug, Default)]
pub struct Relocation {
    asked: u64,
    settled: u64,
    clock: u64,
    /// Members not to be followed from where they were, until the key file says so too.
    declined: BTreeSet<PathBuf>,
    /// Why each missing member of the newest look was not repaired.
    left: BTreeMap<PathBuf, Left>,
    /// What the person was told already, so that a focus does not say it again.
    told: BTreeSet<(PathBuf, &'static str)>,
    unavailable_told: bool,
    pub(crate) undo: Option<Repaired>,
}

impl Relocation {
    /// A number above every one given before, for ordering undos.
    pub(super) fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    /// Whether every look asked for is over.
    pub fn settled(&self) -> bool {
        self.settled >= self.asked
    }

    /// What to say of a member that is missing, or `None` when nothing is known of it.
    pub(super) fn words_for(&self, path: &Path) -> Option<String> {
        let shown = path.display();
        Some(match self.left.get(path)? {
            Left::Nowhere => format!(
                "{shown} is missing, and no file in your folders has its content. Album membership is retained."
            ),
            Left::Several(found) => format!(
                "{shown} is missing. {} files have its content, so Crema changed nothing. Album membership is retained.",
                found.len().max(2)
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
        })
    }
}

impl App {
    /// Asks for a look at where the members of the manual albums are, which also records what
    /// the ones that are there hold.
    pub(super) fn look_for_moves(&mut self) -> Vec<Effect> {
        if self.config.organization.protected() {
            return Vec::new();
        }
        let albums: Vec<BTreeSet<PathBuf>> = self
            .config
            .organization
            .albums
            .iter()
            .filter_map(|album| match &album.kind {
                AlbumKind::Manual { members } if !members.is_empty() => Some(members.clone()),
                _ => None,
            })
            .collect();
        if albums.is_empty() {
            return Vec::new();
        }
        self.relocation.asked += 1;
        vec![Effect::Relocate(relocator::Order::Look {
            turn: self.relocation.asked,
            request: Request {
                roots: self.config.roots.clone(),
                albums,
                declined: self.relocation.declined.clone(),
                ..Request::default()
            },
        })]
    }

    pub(super) fn relocated(&mut self, heard: Heard) -> Vec<Effect> {
        match heard {
            Heard::Looked { report, .. } => self.apply_report(*report),
            Heard::Settled { turn } => {
                self.relocation.settled = self.relocation.settled.max(turn);
                Vec::new()
            }
            Heard::Unavailable { turn, reason } => {
                self.relocation.settled = self.relocation.settled.max(turn);
                if !std::mem::replace(&mut self.relocation.unavailable_told, true) {
                    self.tell(
                        Severity::Warning,
                        format!("Crema cannot follow album photos that move: {reason}"),
                    );
                }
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

    fn apply_report(&mut self, report: Report) -> Vec<Effect> {
        let repairs: Vec<Repair> = report
            .repairs
            .into_iter()
            .filter(|repair| !self.relocation.declined.contains(&repair.from))
            .collect();
        self.relocation
            .declined
            .retain(|path| report.left.get(path) != Some(&Left::Declined));
        self.relocation.left = report.left;
        let moves = self.repair_albums(&repairs);
        let mut words = Vec::new();
        let mut effects = Vec::new();
        if !moves.is_empty() {
            let photos = moves.iter().map(|m| &m.from).collect::<BTreeSet<_>>().len();
            let albums = moves.iter().map(|m| m.album).collect::<BTreeSet<_>>().len();
            words.push(format!(
                "{photos} moved {} found again in {albums} {}.",
                if photos == 1 { "photo" } else { "photos" },
                if albums == 1 { "album" } else { "albums" },
            ));
            let changed: BTreeSet<AlbumId> = moves.iter().map(|m| m.album).collect();
            let serial = self.relocation.tick();
            self.relocation.undo = Some(Repaired { serial, moves });
            effects.push(self.save());
            if let Some(ActiveSource::Album(open)) = self.source
                && changed.contains(&open)
            {
                effects.extend(self.open_source(ActiveSource::Album(open)));
            }
        }
        words.extend(self.unresolved_words());
        self.refresh_missing_notes();
        if !words.is_empty() {
            self.tell(Severity::Info, words.join(" "));
        }
        effects
    }

    /// Replaces each repaired path in every manual album that holds it.
    fn repair_albums(&mut self, repairs: &[Repair]) -> Vec<Moved> {
        let mut moves = Vec::new();
        for album in &mut self.config.organization.albums {
            let AlbumKind::Manual { members } = &mut album.kind else {
                continue;
            };
            for repair in repairs {
                if members.remove(&repair.from) {
                    let added = members.insert(repair.to.clone());
                    moves.push(Moved {
                        album: album.id,
                        from: repair.from.clone(),
                        to: repair.to.clone(),
                        to_was_member: !added,
                    });
                }
            }
        }
        moves
    }

    /// One sentence for what was not repaired and not yet said, or none.
    fn unresolved_words(&mut self) -> Option<String> {
        let (mut several, mut nowhere, mut unrecorded, mut unsearched) = (0, 0, 0, Vec::new());
        for (path, left) in &self.relocation.left {
            let kind = match left {
                Left::Several(_) => "several",
                Left::Nowhere => "nowhere",
                Left::NotRecorded { .. } => "unrecorded",
                Left::Unsearched(_) => "unsearched",
                Left::Declined => continue,
            };
            if !self.relocation.told.insert((path.clone(), kind)) {
                continue;
            }
            match left {
                Left::Several(_) => several += 1,
                Left::Nowhere => nowhere += 1,
                Left::NotRecorded { .. } => unrecorded += 1,
                Left::Unsearched(why) if !unsearched.contains(why) => unsearched.push(why.clone()),
                _ => {}
            }
        }
        let photos = |n: usize| format!("{n} {}", if n == 1 { "photo" } else { "photos" });
        let mut said = Vec::new();
        if several > 0 {
            said.push(format!(
                "{} in your albums have more than one possible match, so Crema changed nothing.",
                photos(several)
            ));
        }
        if nowhere > 0 {
            said.push(format!(
                "{} in your albums are missing and no file has their content.",
                photos(nowhere)
            ));
        }
        if unrecorded > 0 {
            said.push(format!(
                "{} in your albums are missing and were never recorded, so Crema cannot tell where they went.",
                photos(unrecorded)
            ));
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
        for note in &mut self.scan_warnings {
            if let Some(text) = self.relocation.words_for(&note.path) {
                note.text = text;
            }
        }
    }

    pub(super) fn undo_repair(&mut self) -> Vec<Effect> {
        if !self.organization_writable() {
            return Vec::new();
        }
        let Some(undo) = self.relocation.undo.take() else {
            return Vec::new();
        };
        let mut changed = BTreeSet::new();
        for moved in &undo.moves {
            let Some(album) = self
                .config
                .organization
                .albums
                .iter_mut()
                .find(|a| a.id == moved.album)
            else {
                continue;
            };
            let AlbumKind::Manual { members } = &mut album.kind else {
                continue;
            };
            if !moved.to_was_member {
                members.remove(&moved.to);
            }
            members.insert(moved.from.clone());
            changed.insert(moved.album);
            self.relocation.declined.insert(moved.from.clone());
        }
        let photos = undo.photos();
        self.tell(
            Severity::Info,
            format!(
                "Put {photos} {} back where the albums had {}. Crema will not look for {} again.",
                if photos == 1 { "photo" } else { "photos" },
                if photos == 1 { "it" } else { "them" },
                if photos == 1 { "it" } else { "them" },
            ),
        );
        let mut effects = vec![self.save()];
        if let Some(ActiveSource::Album(open)) = self.source
            && changed.contains(&open)
        {
            effects.extend(self.open_source(ActiveSource::Album(open)));
        } else {
            effects.extend(self.look_for_moves());
        }
        effects
    }

    /// The photos at `paths` went to the Trash, which is not a move: a copy elsewhere does
    /// not take their place in an album.
    pub(super) fn trashed_from_albums(&mut self, paths: Vec<PathBuf>) -> Vec<Effect> {
        let albums = &self.config.organization.albums;
        let members: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| {
                albums.iter().any(|album| {
                    matches!(&album.kind, AlbumKind::Manual { members } if members.contains(path))
                })
            })
            .collect();
        if members.is_empty() {
            return Vec::new();
        }
        self.relocation.declined.extend(members);
        self.look_for_moves()
    }
}
