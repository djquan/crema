//! The crop tool's half of `App::update`: opening it, its panel and pointer, and closing
//! it as one history entry or none.

use crema_core::{EditParams, Geometry, Module};
use crema_pipeline::crop::{self, Canvas};

use super::pasting::pictures;
use super::undoing::Applied;
use super::{App, CropEdit, Effect, Route};
use crate::crop::{CropSession, grip_at, turned};
use crate::keymap::{self, KeySpec, Mods};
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
        viewer.cancel_analysis();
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

    /// Turn each picture with its own crop, as one undo step.
    pub(super) fn rotate(&mut self, clockwise: bool) -> Vec<Effect> {
        if matches!(self.route, Route::Grid) {
            return self.rotate_selection(clockwise);
        }
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        if let Some(session) = viewer.crop.as_mut() {
            session.turn(clockwise);
            viewer.crop_press = None;
            return self.render(Quality::Full);
        }
        self.change(|edits| edits.geometry = rotated(edits, clockwise))
    }

    fn rotate_selection(&mut self, clockwise: bool) -> Vec<Effect> {
        let (selected, refused) = self.editable_selection(None, "Could not rotate");
        let mut turns = Vec::with_capacity(selected.len());
        let mut effects = Vec::new();
        for id in selected {
            let Some(meta) = self.library.meta(id) else {
                continue;
            };
            let mut edits = meta.edits.clone();
            let after = rotated(&edits, clockwise);
            let before = std::mem::replace(&mut edits.geometry, after.clone());
            turns.push(Applied { id, before, after });
            effects.extend(self.save_edits(id, edits));
        }
        let done = (!turns.is_empty()).then(|| {
            format!(
                "Rotated {}. Press {} to undo",
                pictures(turns.len()),
                keymap::chord(KeySpec::Char('z'), Mods::COMMAND),
            )
        });
        self.keep_rotations(turns);
        self.report_edits(refused, None, done);
        effects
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

fn rotated(edits: &EditParams, clockwise: bool) -> Module<Geometry> {
    Module {
        enabled: true,
        params: turned(&shown_geometry(edits), clockwise),
    }
}
