//! The mask tool's half of `App::update`: its panel, finding the sky or the subject, and
//! dragging and painting on the picture. Each drag or stroke is one history entry.

use std::sync::Arc;

use crema_core::{Area, AreaKind, Mask, MaskShape, Masks};
use crema_library::SUBJECT;

use super::{App, Ask, Effect, Severity};
use crate::mask::{self, Kind, MaskSession, Tip};
use crate::recognizer::Order;
use crate::viewer::{Drag, Panel, Pointer, Quality, Viewer};

const NO_ROOM: &str = "This picture's masks hold all the paint they can";

/// What the mask panel asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MaskEdit {
    /// Opens the panel, or closes it.
    Panel(bool),
    Add(Kind),
    Select(usize),
    /// Turns a mask on or off without taking it away.
    Toggle(usize),
    Invert(usize),
    Remove(usize),
    /// Shows the selected mask in red.
    Show(bool),
    Tip(Tip),
}

impl App {
    pub(super) fn update_mask(&mut self, edit: MaskEdit) -> Vec<Effect> {
        match edit {
            MaskEdit::Panel(true) => self.open_masks(),
            MaskEdit::Panel(false) => {
                let mut effects = self.end_drag();
                if self.viewer_mut().and_then(|v| v.mask.take()).is_some() {
                    effects.extend(self.render(Quality::Full));
                }
                effects
            }
            MaskEdit::Add(Kind::Area(of)) => self.find_area(of),
            MaskEdit::Add(kind) => {
                let (viewport, k) = (self.viewport(), self.scale_factor);
                self.viewer()
                    .and_then(|v| mask::fresh(kind, &v.screen(viewport, k)?))
                    .map_or_else(Vec::new, |shape| self.add_mask(shape))
            }
            MaskEdit::Select(index) => {
                let Some(session) = self.viewer_mut().and_then(|v| v.mask.as_mut()) else {
                    return Vec::new();
                };
                session.selected = (session.selected != Some(index)).then_some(index);
                self.render(Quality::Full)
            }
            MaskEdit::Toggle(index) => self.change_mask(index, |mask| mask.enabled = !mask.enabled),
            MaskEdit::Invert(index) => {
                self.change_mask(index, |mask| mask.inverted = !mask.inverted)
            }
            MaskEdit::Remove(index) => {
                let Some(viewer) = self.editor() else {
                    return Vec::new();
                };
                if index >= viewer.history().current().masks.params.list.len() {
                    return Vec::new();
                }
                if let Some(session) = viewer.mask.as_mut() {
                    session.selected = None;
                }
                self.change(|e| {
                    e.masks.params.list.remove(index);
                    e.masks.enabled &= !e.masks.params.list.is_empty();
                })
            }
            MaskEdit::Show(show) => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.show_mask = show;
                }
                self.render(Quality::Full)
            }
            MaskEdit::Tip(tip) => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.tip = tip;
                }
                Vec::new()
            }
        }
    }

    /// Opens the mask panel on the last mask, if there is one.
    fn open_masks(&mut self) -> Vec<Effect> {
        let mut effects = self.end_drag();
        let Some(viewer) = self.editor().filter(|v| v.source_size().is_some()) else {
            return effects;
        };
        let held = viewer.history().current().masks.params.list.len();
        viewer.mask = Some(MaskSession {
            selected: held.min(Masks::MOST).checked_sub(1),
            finding: None,
        });
        viewer.spotting = None;
        viewer.picker = None;
        viewer.before = false;
        viewer.panel = Panel::Edit;
        effects.extend(self.render(Quality::Full));
        effects
    }

    fn find_area(&mut self, of: AreaKind) -> Vec<Effect> {
        if !self.has_room_for_a_mask() {
            return Vec::new();
        }
        if of == AreaKind::Subject && !self.can_find_subjects() {
            return self.ask(Ask::OpenSettings);
        }
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        let Some(source) = viewer.pyramid().map(Arc::clone) else {
            return Vec::new();
        };
        let request = viewer.next_request();
        let Some(tool) = viewer.mask.as_mut().filter(|tool| tool.finding.is_none()) else {
            return Vec::new();
        };
        tool.finding = Some((of, request));
        vec![Effect::FindArea {
            request,
            of,
            session: viewer.session,
            source,
            edits: Box::new(viewer.history().current().clone()),
        }]
    }

    fn can_find_subjects(&self) -> bool {
        self.config.select_subject && self.recognition.missing(vec![SUBJECT]).is_empty()
    }

    /// Adds a mask of what was looked for, unless the tool or the picture was closed since.
    pub(super) fn area_found(
        &mut self,
        session: u64,
        request: u64,
        of: AreaKind,
        found: Result<Option<Area>, String>,
    ) -> Vec<Effect> {
        let tool = self
            .viewer_mut()
            .filter(|v| v.session == session)
            .and_then(|v| v.mask.as_mut())
            .filter(|tool| tool.finding == Some((of, request)));
        let Some(tool) = tool else {
            return Vec::new();
        };
        tool.finding = None;
        match found {
            Ok(Some(area)) => {
                let mut effects = self.end_drag();
                effects.extend(self.add_mask(MaskShape::Area(area)));
                effects
            }
            Ok(None) => {
                let words = match of {
                    AreaKind::Sky => "No daytime sky was found at the top of this picture",
                    AreaKind::Subject => "Nothing in this picture stands out as its subject",
                };
                self.tell(Severity::Info, words);
                Vec::new()
            }
            Err(reason) => {
                let title = Kind::Area(of).name();
                self.tell(
                    Severity::Error,
                    format!("The {title} was not looked for: {reason}"),
                );
                // A model file that turned out damaged is gone now.
                vec![Effect::Recognize(Order::CheckModels)]
            }
        }
    }

    /// Whether the picture can take another mask, saying so when it cannot.
    fn has_room_for_a_mask(&mut self) -> bool {
        let room = self
            .viewer()
            .is_some_and(|v| v.history().current().masks.params.list.len() < Masks::MOST);
        if !room {
            self.tell(
                Severity::Info,
                format!("A picture holds at most {} masks", Masks::MOST),
            );
        }
        room
    }

    fn add_mask(&mut self, shape: MaskShape) -> Vec<Effect> {
        if !self.has_room_for_a_mask() {
            return Vec::new();
        }
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        viewer.mask = Some(MaskSession {
            selected: Some(viewer.history().current().masks.params.list.len()),
            finding: viewer.mask.and_then(|tool| tool.finding),
        });
        self.change(|e| {
            e.masks.params.list.push(Mask::new(shape));
            e.masks.enabled = true;
        })
    }

    /// Changes one mask and checks the Masks section, as moving a slider does its own.
    fn change_mask(&mut self, index: usize, edit: impl FnOnce(&mut Mask)) -> Vec<Effect> {
        let holds = self
            .viewer()
            .is_some_and(|v| index < v.history().current().masks.params.list.len());
        if !holds {
            return Vec::new();
        }
        self.change(|e| {
            edit(&mut e.masks.params.list[index]);
            e.masks.enabled = true;
        })
    }

    /// What the brush paints with now: holding Alt turns painting into erasing and back.
    pub(crate) fn brush(&self, viewer: &Viewer) -> Tip {
        Tip {
            erase: viewer.tip.erase != self.modifiers.alt,
            ..viewer.tip
        }
    }

    /// A press, move, or release on the stage while a mask is selected. `None` leaves it to
    /// the stage: a press on nothing pans.
    pub(super) fn mask_pointer(&mut self, pointer: Pointer) -> Option<Vec<Effect>> {
        let dragging = matches!(self.viewer()?.drag(), Some(Drag::Paint | Drag::Mask { .. }));
        if dragging && pointer == Pointer::Released {
            return Some(self.release());
        }
        let done = self.mask_drag(pointer);
        done.or_else(|| (dragging && matches!(pointer, Pointer::Moved(..))).then(Vec::new))
    }

    fn mask_drag(&mut self, pointer: Pointer) -> Option<Vec<Effect>> {
        let (viewport, k) = (self.viewport(), self.scale_factor);
        let tip = self.brush(self.viewer()?);
        let viewer = self.editor()?;
        let screen = viewer.screen(viewport, k)?;
        let room = viewer.takes_paint();
        let (index, selected) = viewer.selected_mask()?;
        match (pointer, viewer.drag()) {
            (Pointer::Pressed(x, y), _) => {
                let at = screen.on_picture((x, y));
                if let MaskShape::Brush(_) = &selected.shape {
                    if !screen.reaches((x, y), tip.radius) {
                        return None;
                    }
                    if !room {
                        self.tell(Severity::Info, NO_ROOM);
                        return Some(Vec::new());
                    }
                    let mut edits = viewer.history().current().clone();
                    if let MaskShape::Brush(brush) = &mut edits.masks.params.list[index].shape {
                        mask::start_stroke(brush, tip, at);
                    }
                    edits.masks.enabled = true;
                    viewer.preview(Drag::Paint, edits);
                    return Some(self.render(Quality::Draft));
                }
                let grip = mask::grip_at(&selected.shape, &screen, (x, y))?;
                let edits = viewer.history().current().clone();
                viewer.preview(Drag::Mask { grip, from: at }, edits);
                Some(Vec::new())
            }
            (Pointer::Moved(..), Some(Drag::Paint)) if !room => {
                self.tell(Severity::Info, NO_ROOM);
                Some(self.release())
            }
            (Pointer::Moved(x, y), Some(Drag::Paint)) => {
                let mut edits = viewer.history().current().clone();
                let far = match &mut edits.masks.params.list[index].shape {
                    MaskShape::Brush(brush) => {
                        mask::extend_stroke(brush, screen.on_picture((x, y)), &screen)
                    }
                    _ => false,
                };
                if !far {
                    return Some(Vec::new());
                }
                viewer.preview(Drag::Paint, edits);
                Some(self.render(Quality::Draft))
            }
            (Pointer::Moved(x, y), Some(drag @ Drag::Mask { grip, from })) => {
                let mut edits = viewer.history().recorded().clone();
                let mask = edits.masks.params.list.get_mut(index)?;
                let to = screen.on_picture((x, y));
                mask.shape = mask::dragged(&mask.shape, grip, from, to, &screen);
                viewer.preview(drag, edits);
                Some(self.render(Quality::Draft))
            }
            _ => None,
        }
    }
}
