//! The spot tool's half of `App::update`: its panel, and placing and dragging spots on the
//! picture. Each spot placed, moved, or resized is one history entry.

use std::sync::Arc;

use crema_core::{EditParams, Spot, Spots};

use super::{App, Effect, Severity};
use crate::spot::{self, Grip, SpotSession};
use crate::viewer::{Drag, Panel, Pointer, Quality, Viewer};

/// What the spot panel asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpotEdit {
    /// Opens the panel, or closes it.
    Panel(bool),
    Remove(usize),
    /// Draws the circles, or only the one under the pointer.
    Circles(bool),
    /// The size slider moving: the selected spot's radius and the next one's.
    Size(f32),
}

impl App {
    pub(super) fn update_spot(&mut self, edit: SpotEdit) -> Vec<Effect> {
        match edit {
            SpotEdit::Panel(true) => self.open_spots(),
            SpotEdit::Panel(false) => {
                let effects = self.end_drag();
                if let Some(viewer) = self.viewer_mut() {
                    viewer.spotting = None;
                }
                effects
            }
            SpotEdit::Remove(index) => {
                let Some(viewer) = self.editor() else {
                    return Vec::new();
                };
                if index >= viewer.history().current().spots.params.list.len() {
                    return Vec::new();
                }
                if let Some(session) = viewer.spotting.as_mut() {
                    session.selected = None;
                }
                self.change(|e| {
                    e.spots.params.list.remove(index);
                    e.spots.enabled &= !e.spots.params.list.is_empty();
                })
            }
            SpotEdit::Circles(circles) => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.spot_tip.circles = circles;
                }
                Vec::new()
            }
            SpotEdit::Size(radius) => {
                // The whole drag of the slider starts from the spot as recorded, so going
                // back brings back where it was covered from.
                let Some(edits) = self.sized_spot(radius, |viewer| viewer.history().recorded())
                else {
                    return Vec::new();
                };
                if let Some(viewer) = self.viewer_mut() {
                    viewer.preview(Drag::Slider, edits);
                }
                self.render(Quality::Draft)
            }
        }
    }

    /// A key's step in size.
    pub(super) fn step_spot_size(&mut self, larger: bool) -> Vec<Effect> {
        let Some(viewer) = self.viewer().filter(|v| v.drag().is_none()) else {
            return Vec::new();
        };
        let held = viewer
            .selected_spot()
            .map_or(viewer.spot_tip.radius, |(_, spot)| spot.radius);
        match self.sized_spot(spot::stepped(held, larger), |viewer| {
            viewer.history().current()
        }) {
            Some(edits) => self.change(|e| *e = edits),
            None => Vec::new(),
        }
    }

    /// Sets the next spot's radius, and gives the edits of `base` with the selected spot's
    /// changed to it, if there is one.
    fn sized_spot(
        &mut self,
        radius: f32,
        base: impl Fn(&Viewer) -> &EditParams,
    ) -> Option<EditParams> {
        let viewer = self.editor()?;
        let radius = radius.clamp(Spot::RADII.0, Spot::RADII.1);
        viewer.spot_tip.radius = radius;
        let (index, _) = viewer.selected_spot()?;
        let held = base(viewer).spots.params.list.get(index)?;
        let sized = spot::resized(held, radius, viewer.pyramid()?);
        Some(with_spot(base(viewer), index, sized))
    }

    fn open_spots(&mut self) -> Vec<Effect> {
        let mut effects = self.end_drag();
        let Some(viewer) = self.editor().filter(|v| v.source_size().is_some()) else {
            return effects;
        };
        viewer.spotting = Some(SpotSession::default());
        viewer.mask = None;
        viewer.picker = None;
        viewer.before = false;
        viewer.panel = Panel::Edit;
        effects.extend(self.render(Quality::Full));
        effects
    }

    /// A press, move, or release on the stage while the spot tool is open. `None` leaves it
    /// to the stage: a press beside the picture pans.
    pub(super) fn spot_pointer(&mut self, pointer: Pointer) -> Option<Vec<Effect>> {
        let viewer = self.viewer()?;
        viewer.spotting?;
        let held = match viewer.drag() {
            Some(Drag::Spot { grip, from, fresh }) => Some((grip, from, fresh)),
            _ => None,
        };
        match (pointer, held) {
            (Pointer::Pressed(x, y), _) => self.press_spot((x, y)),
            (Pointer::Moved(x, y), Some((grip, from, fresh))) => {
                let (viewport, k) = (self.viewport(), self.scale_factor);
                let viewer = self.editor()?;
                let to = viewer.screen(viewport, k)?.on_picture((x, y));
                let (index, _) = viewer.selected_spot()?;
                // A new spot is not in what is recorded yet, so it moves step by step.
                let base = if fresh {
                    viewer.history().current()
                } else {
                    viewer.history().recorded()
                };
                let moved = spot::dragged(base.spots.params.list.get(index)?, grip, from, to);
                let edits = with_spot(base, index, moved);
                let from = if fresh { to } else { from };
                viewer.preview(Drag::Spot { grip, from, fresh }, edits);
                Some(self.render(Quality::Draft))
            }
            (Pointer::Released, Some(_)) => Some(self.end_drag()),
            _ => None,
        }
    }

    fn press_spot(&mut self, at: (f32, f32)) -> Option<Vec<Effect>> {
        let (viewport, k) = (self.viewport(), self.scale_factor);
        let viewer = self.editor()?;
        let screen = viewer.screen(viewport, k)?;
        let on_picture = screen.on_picture(at);
        let selected = viewer.selected_spot().map(|(index, _)| index);
        let mut edits = viewer.history().current().clone();
        let list = &mut edits.spots.params.list;
        let usable = &list[..list.len().min(Spots::MOST)];
        if let Some((index, grip)) = spot::grip_at(usable, selected, &screen, at) {
            viewer.spotting = Some(SpotSession {
                selected: Some(index),
            });
            viewer.spot_tip.radius = usable[index].radius;
            let drag = Drag::Spot {
                grip,
                from: on_picture,
                fresh: false,
            };
            viewer.preview(drag, edits);
            return Some(Vec::new());
        }
        let picture = Arc::clone(viewer.pyramid()?);
        let spot = spot::fresh(on_picture, viewer.spot_tip.radius, &picture)?;
        if list.len() >= Spots::MOST {
            self.tell(
                Severity::Info,
                format!("A picture holds at most {} spots", Spots::MOST),
            );
            return Some(Vec::new());
        }
        list.push(spot);
        viewer.spotting = Some(SpotSession {
            selected: Some(list.len() - 1),
        });
        edits.spots.enabled = true;
        let drag = Drag::Spot {
            grip: Grip::Place,
            from: on_picture,
            fresh: true,
        };
        viewer.preview(drag, edits);
        Some(self.render(Quality::Draft))
    }

    /// Chooses the source of a new spot again, for the place its first drag ends at.
    pub(super) fn settle_spot(&mut self) {
        let fresh = |v: &&mut Viewer| matches!(v.drag(), Some(Drag::Spot { fresh: true, .. }));
        let Some(viewer) = self.viewer_mut().filter(fresh) else {
            return;
        };
        let Some((index, held)) = viewer.selected_spot() else {
            return;
        };
        let Some(picture) = viewer.pyramid() else {
            return;
        };
        let settled = Spot {
            from: Some(picture.source_for(held.at, held.radius)),
            ..*held
        };
        let edits = with_spot(viewer.history().current(), index, settled);
        viewer.preview(Drag::Slider, edits);
    }
}

fn with_spot(edits: &EditParams, index: usize, spot: Spot) -> EditParams {
    let mut edits = edits.clone();
    edits.spots.params.list[index] = spot;
    edits.spots.enabled = true;
    edits
}

impl Viewer {
    /// The spot in hand and its place in the list.
    pub fn selected_spot(&self) -> Option<(usize, &Spot)> {
        let index = self.spotting?.selected.filter(|i| *i < Spots::MOST)?;
        let spot = self.history().current().spots.params.list.get(index)?;
        Some((index, spot))
    }
}
