//! The crop tool's half of `App::update`: opening it, its panel and pointer, and closing
//! it as one history entry or none.

use crema_core::{EditParams, Geometry};
use crema_pipeline::crop::{self, Canvas};

use super::{App, CropEdit, Effect};
use crate::crop::{CropSession, grip_at, turned};
use crate::panel::Knob;
use crate::viewer::{Pointer, Quality, Zoom};

impl App {
    /// Opens the crop tool on the viewer's edits, once the picture is decoded.
    pub(super) fn start_crop(&mut self) -> Vec<Effect> {
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        let Some(source) = viewer.source_size() else {
            return Vec::new();
        };
        let effects = self.end_drag();
        let Some(viewer) = self.editor() else {
            return effects;
        };
        viewer.auto_request = None;
        viewer.crop = Some(CropSession::new(
            shown_geometry(viewer.history().current()),
            source,
        ));
        viewer.picker = None;
        viewer.mask = None;
        viewer.spotting = None;
        viewer.before = false;
        viewer.zoom = Zoom::Fit;
        let mut effects = effects;
        effects.extend(self.render(Quality::Full));
        effects
    }

    /// Closes the crop tool, recording what it shows as one entry if it changed anything.
    pub(super) fn finish_crop(&mut self) -> Vec<Effect> {
        let Some(viewer) = self.viewer_mut() else {
            return Vec::new();
        };
        let Some(session) = viewer.crop.take() else {
            return Vec::new();
        };
        viewer.crop_press = None;
        let mut edits = viewer.history().current().clone();
        let geometry = session.result();
        if geometry == shown_geometry(&edits) {
            return self.render(Quality::Full);
        }
        edits.geometry.params = geometry;
        edits.geometry.enabled = true;
        viewer.record(edits);
        self.edited()
    }

    /// Closes the crop tool and drops what it did.
    pub(super) fn cancel_crop(&mut self) -> Vec<Effect> {
        let Some(viewer) = self.viewer_mut() else {
            return Vec::new();
        };
        if viewer.crop.take().is_none() {
            return Vec::new();
        }
        viewer.crop_press = None;
        self.render(Quality::Full)
    }

    pub(super) fn update_crop(&mut self, edit: CropEdit) -> Vec<Effect> {
        let Some(session) = self.viewer_mut().and_then(|v| v.crop.as_mut()) else {
            return Vec::new();
        };
        match edit {
            CropEdit::Preset(preset) => session.set_preset(preset),
            CropEdit::Swap => session.swap(),
            CropEdit::Guides(guides) => session.guides = guides,
            CropEdit::Angle(degrees) => {
                return if session.set_angle(degrees) {
                    self.render(Quality::Full)
                } else {
                    Vec::new()
                };
            }
            CropEdit::AngleSlid(degrees) => {
                return if session.set_angle(degrees) {
                    self.render(Quality::Draft)
                } else {
                    Vec::new()
                };
            }
            CropEdit::AngleReleased => return self.render(Quality::Full),
            CropEdit::Type(field, text) => session.type_field(field, text),
            CropEdit::Submit(field) => session.submit_field(field),
        }
        Vec::new()
    }

    /// A quarter turn: of the crop tool's picture while it is open, else of the edits, as
    /// one entry. Either way the crop turns with the picture.
    pub(super) fn rotate(&mut self, clockwise: bool) -> Vec<Effect> {
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        if let Some(session) = viewer.crop.as_mut() {
            session.turn(clockwise);
            viewer.crop_press = None;
            return self.render(Quality::Full);
        }
        self.change(|e| {
            e.geometry.params = turned(&shown_geometry(e), clockwise);
            e.geometry.enabled = true;
        })
    }

    /// A press, move, or release on the stage while the crop tool is open.
    pub(super) fn crop_pointer(&mut self, pointer: Pointer) -> Vec<Effect> {
        let (viewport, k) = (self.viewport(), self.scale_factor);
        let Some(viewer) = self.viewer_mut() else {
            return Vec::new();
        };
        match pointer {
            Pointer::Pressed(x, y) => {
                let Some(mapping) = viewer.crop_mapping(viewport, k) else {
                    return Vec::new();
                };
                let Some(session) = viewer.crop.as_mut() else {
                    return Vec::new();
                };
                let grip = grip_at(mapping.rect(session.rect()), (x, y));
                session.press(grip, mapping.on_canvas((x, y)));
                viewer.crop_press = Some(mapping);
                Vec::new()
            }
            Pointer::Moved(x, y) => {
                let (Some(mapping), Some(session)) = (viewer.crop_press, viewer.crop.as_mut())
                else {
                    return Vec::new();
                };
                if session.drag(mapping.on_canvas((x, y))) {
                    self.render(Quality::Draft)
                } else {
                    Vec::new()
                }
            }
            Pointer::Released => self.release_crop_press(),
            Pointer::Grabbed(..) | Pointer::Wheel(..) => Vec::new(),
        }
    }

    /// Lets go of a crop press, as when the window loses the mouse.
    pub(super) fn release_crop_press(&mut self) -> Vec<Effect> {
        let Some(viewer) = self.viewer_mut() else {
            return Vec::new();
        };
        viewer.crop_press = None;
        if viewer.crop.as_mut().is_some_and(CropSession::release) {
            self.render(Quality::Full)
        } else {
            Vec::new()
        }
    }
}

/// Sets `knob` on `edits`. The straighten slider keeps the crop where it was on the
/// picture, shrunk about its center only as far as the new angle needs, measured from
/// `base`, the geometry the change started from. That needs the decoded `source`'s size;
/// until then the angle stays as it is.
pub(super) fn set_knob(
    edits: &mut EditParams,
    knob: Knob,
    value: f32,
    base: &Geometry,
    source: Option<(u32, u32)>,
) {
    if knob != Knob::Straighten {
        knob.set(edits, value);
        return;
    }
    let Some((w, h)) = source else {
        return;
    };
    knob.set(edits, value);
    let rect = Canvas::new(w, h, base).rect(base.crop);
    let after = Canvas::new(w, h, &edits.geometry.params);
    edits.geometry.params.crop = after.crop(crop::refit(&after, rect));
}

/// The geometry the picture shows: none while the module is off.
pub(super) fn shown_geometry(edits: &EditParams) -> Geometry {
    if edits.geometry.enabled {
        edits.geometry.params.clone()
    } else {
        Geometry::default()
    }
}
