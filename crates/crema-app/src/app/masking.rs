//! The mask tool's half of `App::update`: its panel, and dragging and painting on the
//! picture. Each drag or stroke is one history entry.

use crema_core::{Mask, MaskShape, Masks};

use super::{App, Effect, Severity};
use crate::mask::{self, Kind, MaskSession, Tip};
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
            MaskEdit::Add(kind) => self.add_mask(kind),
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
        });
        viewer.spotting = None;
        viewer.picker = None;
        viewer.before = false;
        viewer.panel = Panel::Edit;
        effects.extend(self.render(Quality::Full));
        effects
    }

    fn add_mask(&mut self, kind: Kind) -> Vec<Effect> {
        let (viewport, k) = (self.viewport(), self.scale_factor);
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        let Some(screen) = viewer.screen(viewport, k) else {
            return Vec::new();
        };
        let held = viewer.history().current().masks.params.list.len();
        if held >= Masks::MOST {
            self.tell(
                Severity::Info,
                format!("A picture holds at most {} masks", Masks::MOST),
            );
            return Vec::new();
        }
        let shape = mask::fresh(kind, &screen);
        viewer.mask = Some(MaskSession {
            selected: Some(held),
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
