//! Who is in the photos: what is turned on, what the looks found, and the names given.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use crema_library::{
    ActiveSource, Being, Cast, Known, ModelFile, People, PeopleModel, PersonId, PhotoKey, Progress,
    Recognition, Root, Species, Spot, Stranger,
};
use iced::widget::image::Handle;

use super::{App, Dialog, Effect, Quit, Route, Severity};
use crate::recognizer::{Heard, Names, Order};

/// How many of a long list the page shows.
const STRANGERS_SHOWN: usize = 40;
const STRANGER_FACES: usize = 3;
const FACES_SHOWN: usize = 60;
/// Faces kept for coming back to the page.
const FACES_HELD: usize = 600;

/// Whose photos the grid shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Who {
    Person(PersonId),
    Species(Species),
}

/// What the user asks for in the settings or on the People page.
#[derive(Clone, Debug)]
pub enum Ask {
    OpenSettings,
    People(Option<PeopleModel>),
    Pets(bool),
    /// Whether masks can find the subject.
    Subjects(bool),
    Download,
    CancelDownload,
    TryAgain,
    DeleteData,
    OpenPage,
    OpenPerson(PersonId),
    /// Show only their photos in the grid, or everyone's again.
    Show(Option<Who>),
    /// The name being typed for someone.
    Draft(Naming, String),
    /// Give the name typed.
    Submit(Naming),
    /// These are them.
    Confirm(PersonId, Vec<Spot>),
    /// This is not them.
    Refuse(PersonId, Spot),
    /// Forget a name, asked for twice.
    Forget(PersonId),
}

/// Who a name is being typed for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Naming {
    /// The unnamed one seen here.
    Stranger(Spot),
    Person(PersonId),
}

/// The People page.
#[derive(Debug, Default)]
pub struct PeoplePage {
    /// The one whose faces are shown, instead of everyone.
    pub open: Option<PersonId>,
    pub draft: Option<(Naming, String)>,
    /// Forget was pressed once.
    pub forgetting: bool,
}

enum Face {
    Waiting,
    Unavailable,
    Ready(Handle),
}

#[derive(Default)]
pub struct Recognizing {
    pub people: People,
    /// Why names cannot be changed: their file is there and could not be read.
    pub locked: Option<String>,
    /// The model files that are here.
    here: Vec<ModelFile>,
    stored: bool,
    pub deleting: bool,
    download_turn: u64,
    /// Bytes here and in all of the download under way.
    pub download: Option<(u64, u64)>,
    /// What the look under way looks for, and where.
    looking: Option<(Recognition, Vec<Root>)>,
    /// Look once more when the one under way ends.
    again: bool,
    /// There may be something new to see.
    due: bool,
    turn: u64,
    /// Counts the changes to the names.
    revision: u64,
    pub progress: Option<Progress>,
    /// Why the last look ended early.
    pub failed: Option<String>,
    /// Why the last download did.
    pub not_downloaded: Option<String>,
    pub cast: Cast,
    /// The look that supplied the paths in the current cast.
    cast_turn: u64,
    /// A newer cast, which waits so that nothing moves under a name being typed.
    held_back: Option<Box<Cast>>,
    /// The photos each one is in.
    photos: BTreeMap<Who, BTreeSet<PhotoKey>>,
    pub who: Option<Who>,
    /// Where the photos of `who` are.
    who_paths: HashSet<PathBuf>,
    face_turn: u64,
    faces: HashMap<(PhotoKey, [u32; 4]), Face>,
}

impl Recognizing {
    pub fn new(names: Result<People, String>, here: Vec<ModelFile>) -> Recognizing {
        let (people, locked) = match names {
            Ok(people) => (people, None),
            Err(reason) => (People::default(), Some(reason)),
        };
        Recognizing {
            people,
            locked,
            stored: !here.is_empty(),
            here,
            due: true,
            ..Recognizing::default()
        }
    }

    /// Those of `files` that are not here.
    pub fn missing(&self, mut files: Vec<ModelFile>) -> Vec<ModelFile> {
        files.retain(|file| !self.here.contains(file));
        files
    }

    /// Whether there is anything to delete.
    pub fn has_data(&self) -> bool {
        !self.deleting && (self.stored || !self.cast.paths.is_empty())
    }

    pub fn is_looking(&self) -> bool {
        self.looking.is_some()
    }

    /// Whether the grid may show a photo at `path`.
    pub fn shows(&self, path: &std::path::Path) -> bool {
        self.who.is_none() || self.who_paths.contains(path)
    }

    pub fn known(&self, id: PersonId) -> Option<&Known> {
        self.cast.known.iter().find(|known| known.id == id)
    }

    /// Nothing is downloading, and the last look for what is `wanted` is over.
    pub fn settled(&self, wanted: &Recognition) -> bool {
        let looked = self.progress.is_some() || !wanted.any();
        let ended = self.failed.is_some() || self.not_downloaded.is_some();
        !self.deleting && self.download.is_none() && (ended || (self.looking.is_none() && looked))
    }

    /// The faces asked for have arrived.
    pub fn faces_settled(&self) -> bool {
        !self
            .faces
            .values()
            .any(|face| matches!(face, Face::Waiting))
    }

    fn drop_pending_faces(&mut self) -> Effect {
        self.face_turn += 1;
        self.faces.retain(|_, face| matches!(face, Face::Ready(_)));
        Effect::Recognize(Order::DropFaces)
    }

    /// How many photos they are in.
    pub fn photo_count(&self, who: Who) -> usize {
        self.photos.get(&who).map_or(0, BTreeSet::len)
    }

    pub fn species(&self) -> impl Iterator<Item = Species> {
        self.cast.animals.keys().copied()
    }

    pub fn strangers_shown(&self) -> &[Stranger] {
        &self.cast.strangers[..self.cast.strangers.len().min(STRANGERS_SHOWN)]
    }

    /// The face of `spot`, once it is here.
    pub fn face(&self, spot: &Spot) -> Option<&Handle> {
        match self.faces.get(&spot.key())? {
            Face::Ready(picture) => Some(picture),
            Face::Waiting | Face::Unavailable => None,
        }
    }

    fn names(&self) -> Names {
        Names {
            revision: self.revision,
            people: self.people.clone(),
        }
    }

    /// Whether `alike` is taken at its word. A pet's likeness is too often wrong for that.
    fn counts_alike(&self, id: PersonId) -> bool {
        self.people
            .get(id)
            .is_some_and(|person| person.being == Being::Person)
    }

    /// Those who look like `id` and wait for the user to say.
    pub fn to_check(&self, id: PersonId) -> usize {
        match self.known(id) {
            Some(known) if !self.counts_alike(id) => known.alike.len(),
            _ => 0,
        }
    }

    /// Lists again who is in which photo, after `cast` changed.
    fn index(&mut self) {
        let mut photos: BTreeMap<Who, BTreeSet<PhotoKey>> = BTreeMap::new();
        for known in &self.cast.known {
            let alike = known.alike.iter().filter(|_| self.counts_alike(known.id));
            let spots = known.confirmed.iter().chain(alike);
            photos.insert(Who::Person(known.id), spots.map(|s| s.photo).collect());
        }
        for (&species, seen) in &self.cast.animals {
            photos.insert(Who::Species(species), seen.iter().copied().collect());
        }
        self.photos = photos;
        self.find_paths();
    }

    fn find_paths(&mut self) {
        let photos = self.who.and_then(|who| self.photos.get(&who));
        self.who_paths = photos
            .into_iter()
            .flatten()
            .filter_map(|key| self.cast.paths.get(key))
            .flatten()
            .cloned()
            .collect();
    }
}

pub fn species_name(species: Species) -> &'static str {
    match species {
        Species::Cat => "Cats",
        Species::Dog => "Dogs",
        Species::Bird => "Birds",
        Species::Horse => "Horses",
        Species::Sheep => "Sheep",
        Species::Cow => "Cows",
        Species::Elephant => "Elephants",
        Species::Bear => "Bears",
        Species::Zebra => "Zebras",
        Species::Giraffe => "Giraffes",
    }
}

/// The faces of `known` on their page: those confirmed, and those that look like them.
pub fn faces_shown(known: &Known) -> (&[Spot], &[Spot]) {
    let most = |spots: &'_ [Spot]| spots.len().min(FACES_SHOWN);
    (
        &known.confirmed[..most(&known.confirmed)],
        &known.alike[..most(&known.alike)],
    )
}

/// The faces that stand for a group.
pub fn stranger_faces(stranger: &Stranger) -> &[Spot] {
    &stranger.spots[..stranger.spots.len().min(STRANGER_FACES)]
}

/// The face that stands for someone named.
pub fn cover(known: &Known) -> Option<&Spot> {
    known.confirmed.first().or(known.alike.first())
}

impl App {
    pub(crate) fn who_name(&self, who: Who) -> String {
        match who {
            Who::Person(id) => {
                let person = self.recognition.people.get(id);
                person.map_or_else(String::new, |person| person.name.clone())
            }
            Who::Species(species) => species_name(species).into(),
        }
    }

    pub(crate) fn people_page(&self) -> Option<&PeoplePage> {
        match &self.route {
            Route::People(page) => Some(page),
            _ => None,
        }
    }

    fn people_page_mut(&mut self) -> Option<&mut PeoplePage> {
        match &mut self.route {
            Route::People(page) => Some(page),
            _ => None,
        }
    }

    pub(super) fn ask(&mut self, ask: Ask) -> Vec<Effect> {
        match ask {
            Ask::OpenSettings => {
                if self.dialog.is_some() {
                    return Vec::new();
                }
                self.dialog = Some(Dialog::Settings);
                vec![Effect::Recognize(Order::CheckModels)]
            }
            Ask::People(model) => {
                self.config.recognition.people = model;
                self.recognition_changed()
            }
            Ask::Pets(on) => {
                self.config.recognition.pets = on;
                self.recognition_changed()
            }
            Ask::Subjects(on) => {
                self.config.select_subject = on;
                let mut effects = vec![self.save()];
                effects.extend(self.drop_download());
                effects
            }
            Ask::Download => {
                let files = self.recognition.missing(self.config.models());
                if files.is_empty()
                    || self.recognition.download.is_some()
                    || self.recognition.deleting
                {
                    return Vec::new();
                }
                self.recognition.not_downloaded = None;
                let total = files.iter().map(|file| file.bytes).sum();
                self.recognition.download = Some((0, total));
                self.recognition.download_turn += 1;
                vec![Effect::Recognize(Order::Download {
                    turn: self.recognition.download_turn,
                    files,
                })]
            }
            Ask::CancelDownload => {
                self.recognition.download = None;
                vec![Effect::Recognize(Order::CancelDownload)]
            }
            Ask::TryAgain => self.look(),
            Ask::DeleteData => {
                if self.recognition.deleting {
                    return Vec::new();
                }
                self.recognition.deleting = true;
                self.recognition.here.clear();
                self.config.recognition.people = None;
                self.config.recognition.pets = false;
                self.config.select_subject = false;
                let mut effects = self.recognition_changed();
                self.recognition.face_turn += 1;
                self.recognition.faces.clear();
                effects.push(Effect::Recognize(Order::DeleteData));
                effects
            }
            Ask::OpenPage => {
                let mut effects = self.close_viewer();
                self.dialog = None;
                self.route = Route::People(PeoplePage::default());
                effects.extend(self.want_faces());
                effects
            }
            Ask::OpenPerson(id) => {
                let known = self.recognition.known(id).is_some();
                let Some(page) = self.people_page_mut().filter(|_| known) else {
                    return Vec::new();
                };
                *page = PeoplePage {
                    open: Some(id),
                    ..PeoplePage::default()
                };
                let mut effects = self.take_held_back();
                effects.extend(self.want_faces());
                effects
            }
            Ask::Show(who) => self.show_who(who),
            Ask::Draft(named, name) => {
                let Some(page) = self.people_page_mut() else {
                    return Vec::new();
                };
                let typing = !name.is_empty();
                page.forgetting = false;
                page.draft = typing.then_some((named, name));
                if typing {
                    Vec::new()
                } else {
                    self.take_held_back()
                }
            }
            Ask::Submit(named) => self.submit_name(named),
            Ask::Confirm(id, mut spots) => self.change_names(|recognition| {
                let known = recognition.cast.known.iter_mut().find(|k| k.id == id)?;
                let mut offered: HashSet<_> = known.alike.iter().map(Spot::key).collect();
                spots.retain(|spot| offered.remove(&spot.key()));
                if spots.is_empty() {
                    return None;
                }
                let person = recognition.people.get(id)?;
                let (being, name) = (person.being, person.name.clone());
                recognition.people.name(being, &name, &spots)?;
                known.alike.retain(|spot| offered.contains(&spot.key()));
                known.confirmed.extend(spots);
                Some(())
            }),
            Ask::Refuse(id, spot) => self.change_names(|recognition| {
                let known = recognition.cast.known.iter_mut().find(|k| k.id == id)?;
                if !known.confirmed.contains(&spot) && !known.alike.contains(&spot) {
                    return None;
                }
                recognition.people.refuse(id, spot);
                known.alike.retain(|s| *s != spot);
                known.confirmed.retain(|s| *s != spot);
                Some(())
            }),
            Ask::Forget(id) => {
                let Some(page) = self.people_page_mut().filter(|page| page.open == Some(id)) else {
                    return Vec::new();
                };
                if !page.forgetting {
                    page.forgetting = true;
                    return Vec::new();
                }
                *page = PeoplePage::default();
                if self.recognition.who == Some(Who::Person(id)) {
                    self.recognition.who = None;
                }
                self.change_names(|recognition| {
                    recognition.people.forget(id);
                    recognition.cast.known.retain(|known| known.id != id);
                    Some(())
                })
            }
        }
    }

    pub(super) fn heard(&mut self, heard: Heard) -> Vec<Effect> {
        match heard {
            Heard::Models { here, stored } => {
                if self.recognition.deleting {
                    return Vec::new();
                }
                self.recognition.stored = stored;
                let wanted = self.config.recognition.files();
                let lacked = !self.recognition.missing(wanted.clone()).is_empty();
                self.recognition.here = here;
                let complete = self.recognition.missing(wanted).is_empty();
                if self.recognition.due || (lacked && complete) {
                    return self.look();
                }
            }
            Heard::Downloading { turn, bytes } => {
                if turn == self.recognition.download_turn
                    && let Some((here, _)) = &mut self.recognition.download
                {
                    *here = bytes;
                }
            }
            Heard::Downloaded { turn, result } => {
                if turn != self.recognition.download_turn || self.recognition.deleting {
                    return Vec::new();
                }
                if self.recognition.download.take().is_some()
                    && let Err(reason) = result
                {
                    self.recognition.not_downloaded = Some(reason.clone());
                    self.tell(Severity::Error, format!("No models yet: {reason}"));
                }
                return vec![Effect::Recognize(Order::CheckModels)];
            }
            Heard::Looking { turn, progress } => {
                if turn == self.recognition.turn {
                    self.recognition.progress = Some(progress);
                }
            }
            Heard::Cast {
                turn,
                revision,
                cast,
            } => {
                let recognition = &mut self.recognition;
                if (turn, revision) != (recognition.turn, recognition.revision) {
                    return Vec::new();
                }
                recognition.held_back = Some(cast);
                if self.people_page().is_none_or(|page| page.draft.is_none()) {
                    return self.take_held_back();
                }
            }
            Heard::Looked { turn, result } => {
                if turn != self.recognition.turn {
                    return Vec::new();
                }
                self.recognition.looking = None;
                match result {
                    Ok(progress) => self.recognition.progress = Some(progress),
                    Err(reason) => {
                        self.recognition.progress = None;
                        self.recognition.failed = Some(reason.clone());
                        self.tell(Severity::Error, format!("Recognition stopped: {reason}"));
                        return vec![Effect::Recognize(Order::CheckModels)];
                    }
                }
                if self.recognition.again {
                    return self.look();
                }
            }
            Heard::Face {
                turn,
                spot,
                picture,
            } => {
                if turn == self.recognition.face_turn
                    && let Some(face @ Face::Waiting) = self.recognition.faces.get_mut(&spot.key())
                {
                    *face = picture.map_or(Face::Unavailable, Face::Ready);
                }
            }
            Heard::Deleted(result) => {
                self.recognition.deleting = false;
                let mut effects = vec![Effect::Recognize(Order::CheckModels)];
                match result {
                    Ok(()) => self.tell(Severity::Info, "Models and recognition data deleted"),
                    Err(reason) => {
                        if self.quit() == Some(Quit::Saving) {
                            effects.extend(self.stay());
                        }
                        self.tell(Severity::Error, format!("Not everything deleted: {reason}"))
                    }
                }
                return effects;
            }
            Heard::NamesSaved(Ok(())) => {}
            Heard::NamesSaved(Err(reason)) => {
                self.tell(Severity::Error, format!("Names not saved: {reason}"));
            }
        }
        Vec::new()
    }

    fn recognition_changed(&mut self) -> Vec<Effect> {
        let mut effects = vec![self.save()];
        effects.extend(self.drop_download());
        self.recognition.failed = None;
        if !self.config.recognition.any() && self.people_page().is_some() {
            effects.extend(self.close_viewer());
        }
        effects.extend(self.look());
        effects
    }

    /// Ends the download under way, as other models are wanted now.
    fn drop_download(&mut self) -> Option<Effect> {
        self.recognition.not_downloaded = None;
        let download = self.recognition.download.take();
        download.map(|_| Effect::Recognize(Order::CancelDownload))
    }

    /// Looks at the photos of every folder that have not been looked at, when recognition is
    /// on and its models are here. Otherwise it stops looking.
    pub(super) fn look(&mut self) -> Vec<Effect> {
        let wanted = &self.config.recognition;
        let recognition = &mut self.recognition;
        recognition.again = false;
        let ready = wanted.any() && recognition.missing(wanted.files()).is_empty();
        if !ready || self.config.roots.is_empty() {
            return self.stop_looking();
        }
        let what = (wanted.clone(), self.config.roots.clone());
        if recognition.looking.as_ref() == Some(&what) {
            recognition.again = true;
            return Vec::new();
        }
        recognition.turn += 1;
        recognition.due = false;
        recognition.progress = None;
        recognition.failed = None;
        recognition.held_back = None;
        let (wanted, roots) = what.clone();
        recognition.looking = Some(what);
        vec![Effect::Recognize(Order::Look {
            turn: recognition.turn,
            wanted,
            roots,
            names: recognition.names(),
        })]
    }

    fn stop_looking(&mut self) -> Vec<Effect> {
        let recognition = &mut self.recognition;
        recognition.turn += 1;
        recognition.due = true;
        recognition.progress = None;
        recognition.held_back = None;
        let mut effects = Vec::new();
        if recognition.looking.take().is_some() {
            effects.push(Effect::Recognize(Order::StopLooking));
        }
        recognition.cast = Cast::default();
        recognition.index();
        if recognition.who.take().is_some() {
            effects.extend(self.requery());
        }
        effects
    }

    /// Looks again when a finished scan of the library found a photo no look has seen.
    pub(super) fn look_for_new(&mut self) -> Vec<Effect> {
        if !self.config.recognition.any() {
            return Vec::new();
        }
        let seen: HashSet<&PathBuf> = self.recognition.cast.paths.values().flatten().collect();
        let new = |asset: &crema_core::Asset| !seen.contains(&asset.primary().path().to_path_buf());
        if self.recognition.due || self.library.assets().iter().any(new) {
            return self.look();
        }
        Vec::new()
    }

    /// The photo at `from` is at `to` now, and still shows the person that is looked at.
    pub(super) fn follow_who(&mut self, from: &std::path::Path, to: &std::path::Path) {
        if self.recognition.who_paths.remove(from) {
            self.recognition.who_paths.insert(to.to_path_buf());
        }
    }

    /// The next finished scan is followed by a look, as files may have changed.
    pub(super) fn look_is_due(&mut self) {
        self.recognition.due = true;
    }

    /// Puts the cast that waited in place.
    fn take_held_back(&mut self) -> Vec<Effect> {
        let recognition = &mut self.recognition;
        let Some(cast) = recognition.held_back.take() else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        // A refresh can restore a missing photo or find it at another path.
        // Regrouping names within the same look keeps the current requests.
        if recognition.cast_turn != recognition.turn {
            recognition.cast_turn = recognition.turn;
            if recognition
                .faces
                .values()
                .any(|face| !matches!(face, Face::Ready(_)))
            {
                effects.push(recognition.drop_pending_faces());
            }
        }
        recognition.cast = *cast;
        effects.extend(self.cast_changed());
        effects
    }

    fn cast_changed(&mut self) -> Vec<Effect> {
        let before = std::mem::take(&mut self.recognition.who_paths);
        self.recognition.index();
        let mut effects = Vec::new();
        if self.recognition.who_paths != before {
            effects.extend(self.requery());
        }
        effects.extend(self.want_faces());
        effects
    }

    /// Makes a change to the names and to the cast on screen, which the regrouping it asks
    /// for then follows up. `change` returns `None` when there is nothing to do.
    fn change_names(&mut self, change: impl FnOnce(&mut Recognizing) -> Option<()>) -> Vec<Effect> {
        if let Some(reason) = &self.recognition.locked {
            let words = format!("Names cannot be changed: {reason}");
            self.tell(Severity::Warning, words);
            return Vec::new();
        }
        if change(&mut self.recognition).is_none() {
            return Vec::new();
        }
        let recognition = &mut self.recognition;
        recognition.revision += 1;
        recognition.held_back = None;
        let mut effects = vec![
            Effect::Recognize(Order::SaveNames(Box::new(recognition.people.clone()))),
            Effect::Recognize(Order::Regroup {
                turn: recognition.turn,
                names: recognition.names(),
            }),
        ];
        effects.extend(self.cast_changed());
        effects
    }

    fn submit_name(&mut self, named: Naming) -> Vec<Effect> {
        let Some(page) = self.people_page_mut() else {
            return Vec::new();
        };
        let Some((_, name)) = page.draft.take_if(|(who, _)| *who == named) else {
            return Vec::new();
        };
        let mut effects = match named {
            Naming::Stranger(spot) => self.change_names(|recognition| {
                let strangers = &mut recognition.cast.strangers;
                let at = strangers.iter().position(|s| s.spots.contains(&spot))?;
                let being = strangers[at].being;
                let id = recognition
                    .people
                    .name(being, &name, &strangers[at].spots)?;
                let spots = strangers.remove(at).spots;
                let known = &mut recognition.cast.known;
                match known.iter_mut().find(|known| known.id == id) {
                    Some(known) => known.confirmed.extend(spots),
                    None => known.push(Known {
                        id,
                        confirmed: spots,
                        alike: Vec::new(),
                    }),
                }
                Some(())
            }),
            Naming::Person(id) => {
                let mut now = id;
                let mut conflict = false;
                let effects = self.change_names(|recognition| {
                    recognition.people.get(id)?;
                    let Some(target) = recognition.people.rename(id, &name) else {
                        conflict = !name.trim().is_empty();
                        return None;
                    };
                    now = target;
                    if now != id {
                        let known = &mut recognition.cast.known;
                        if let Some(at) = known.iter().position(|known| known.id == id) {
                            let mut gone = known.remove(at);
                            if let Some(kept) = known.iter_mut().find(|known| known.id == now) {
                                kept.confirmed.extend(gone.confirmed);
                            } else {
                                gone.id = now;
                                known.push(gone);
                            }
                        }
                        if recognition.who == Some(Who::Person(id)) {
                            recognition.who = Some(Who::Person(now));
                        }
                    }
                    Some(())
                });
                if conflict {
                    self.tell(
                        Severity::Warning,
                        "Cannot merge these names because their saved details conflict.",
                    );
                }
                if let Some(page) = self.people_page_mut() {
                    page.open = Some(now);
                    page.forgetting = false;
                }
                effects
            }
        };
        effects.extend(self.take_held_back());
        effects
    }

    fn show_who(&mut self, who: Option<Who>) -> Vec<Effect> {
        let mut effects = if who.is_some() && self.source != Some(ActiveSource::AllPhotos) {
            let mut effects = self.open_source(ActiveSource::AllPhotos);
            effects.push(self.save());
            effects
        } else {
            self.close_viewer()
        };
        self.recognition.who = who;
        self.recognition.find_paths();
        self.scroll_y = 0.0;
        effects.push(Effect::ScrollTo(0.0));
        effects.extend(self.requery());
        effects
    }

    /// Asks for the faces the page shows that are not here.
    fn want_faces(&mut self) -> Vec<Effect> {
        let Some(page) = self.people_page() else {
            return Vec::new();
        };
        let recognition = &self.recognition;
        let spots: Vec<Spot> = match page.open.and_then(|id| recognition.known(id)) {
            Some(known) => {
                let (confirmed, alike) = faces_shown(known);
                alike.iter().chain(confirmed).copied().collect()
            }
            None => {
                let named = recognition.cast.known.iter().filter_map(cover);
                let strangers = recognition.strangers_shown().iter();
                named
                    .chain(strangers.flat_map(stranger_faces))
                    .copied()
                    .collect()
            }
        };
        let recognition = &mut self.recognition;
        let wanted: Vec<(Spot, Vec<PathBuf>)> = spots
            .into_iter()
            .filter_map(|spot| {
                let paths = recognition.cast.paths.get(&spot.photo)?;
                let Entry::Vacant(entry) = recognition.faces.entry(spot.key()) else {
                    return None;
                };
                entry.insert(Face::Waiting);
                Some((spot, paths.clone()))
            })
            .collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        vec![Effect::Recognize(Order::Faces {
            turn: recognition.face_turn,
            wanted,
        })]
    }

    /// Leaves one person for everyone. `None` when the page shows everyone already.
    pub(super) fn back_to_everyone(&mut self) -> Option<Vec<Effect>> {
        let page = self.people_page_mut()?;
        page.open.take()?;
        *page = PeoplePage::default();
        let mut effects = self.take_held_back();
        effects.extend(self.want_faces());
        Some(effects)
    }

    /// Tidies up as the page closes.
    pub(super) fn leave_people(&mut self) -> Vec<Effect> {
        if self.people_page().is_none() {
            return Vec::new();
        }
        self.route = Route::Grid;
        if self.recognition.faces.len() > FACES_HELD {
            self.recognition.faces.clear();
        }
        let mut effects = vec![self.recognition.drop_pending_faces()];
        effects.extend(self.take_held_back());
        effects
    }
}
