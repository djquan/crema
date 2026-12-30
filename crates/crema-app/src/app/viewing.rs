//! The viewer and editor half of `App::update`.

use std::collections::VecDeque;
use std::sync::Arc;

use crema_core::{Asset, AssetId, CurvePoint, EditParams, History};
use crema_io::{LensCorrection, xmp::SidecarChange};
use crema_pipeline::wanted_noise;

use super::cropping::{set_knob, shown_geometry};
use super::{App, Effect, FILM_H, Message, PANEL_W, RAIL_W, Route, STATUS_H, Severity, TOOLBAR_H};
use crate::compare::Pane;
use crate::panel::Section;
use crate::viewer::{
    Channel, Cleaned, Drag, Frame, NextPhoto, Picker, Placement, Pointer, Quality, Side, Source,
    Viewer, WHEEL_STEP, ZoomTo, pan, zoom_at, zoom_to,
};

/// Pictures whose undo history outlives the viewer leaving them.
pub(super) const HISTORIES_KEPT: usize = 64;

/// The undo histories of the pictures left most recently, newest first, for this session.
#[derive(Debug, Default)]
pub(super) struct Histories(pub(super) VecDeque<(AssetId, History)>);

impl Histories {
    fn keep(&mut self, id: AssetId, history: History) {
        self.forget(&[id]);
        self.0.push_front((id, history));
        self.0.truncate(HISTORIES_KEPT);
    }

    /// `id`'s history, carrying on from `edits`: a change made while the picture was not
    /// open is one more step to undo.
    fn resume(&self, id: AssetId, edits: &EditParams) -> History {
        match self.0.iter().find(|(kept, _)| *kept == id) {
            Some((_, history)) => {
                let mut history = history.clone();
                // Sources chosen while it was open are no change made since.
                let chosen = &history.current().spots.params;
                let mut edits = edits.clone();
                if edits.spots.params.is_open_form_of(chosen) {
                    edits.spots.params = chosen.clone();
                }
                history.push(edits);
                history
            }
            None => History::new(edits.clone()),
        }
    }

    pub(super) fn forget(&mut self, ids: &[AssetId]) {
        self.0.retain(|(id, _)| !ids.contains(id));
    }
}

/// How close, in curve units, a press must be to grab a point.
const CURVE_GRAB: f32 = 0.04;
/// Curve points keep at least this far apart on x, so the curve stays a function.
const CURVE_GAP: f32 = 0.01;

impl App {
    /// Puts `frame` on screen now when the renderer can draw it at once, or has the
    /// renderer take it into memory first so the picture before it stays up meanwhile.
    fn offer(&mut self, session: u64, frame: Frame) -> Vec<Effect> {
        if frame.draws_at_once() {
            self.present(session, frame);
            Vec::new()
        } else {
            vec![Effect::Present {
                session,
                frame: Box::new(frame),
            }]
        }
    }

    fn present(&mut self, session: u64, frame: Frame) {
        let Some(viewer) = self.session_mut(session) else {
            return;
        };
        let show = match frame.placement {
            Placement::Fit => viewer
                .frame
                .as_ref()
                .is_none_or(|f| f.placement == Placement::Fit && f.width < frame.width),
            Placement::At { .. } => viewer.renders.finished(frame.generation),
        };
        if show {
            viewer.show(frame);
        }
    }

    /// The messages `App::update` routes to the viewer.
    pub(super) fn update_viewer(&mut self, message: Message) -> Vec<Effect> {
        match message {
            Message::ScaleFactor(factor) => {
                self.scale_factor = factor.max(0.25);
                self.rerender()
            }
            Message::KeyReleased(key) => {
                if crate::keymap::held(key) {
                    self.update_viewer(Message::Before(false))
                } else {
                    Vec::new()
                }
            }
            Message::Previewed { session, preview } => self.offer(session, stand_in(preview)),
            Message::Decoded { session, result } => {
                let Some(viewer) = self.session_mut(session) else {
                    return Vec::new();
                };
                let asked = viewer.lens.asked.take();
                let held = matches!(viewer.source, Source::Ready(_));
                match result {
                    Ok(opened) if held && opened.lens != viewer.wanted_lens() => {}
                    Ok(opened) => {
                        viewer.lens.failed = None;
                        viewer.lens.applied = Some(opened.lens);
                        viewer.lens.parts = Some(opened.parts);
                        viewer.put_source(Source::Ready(opened.pyramid));
                    }
                    Err(reason) if held => {
                        viewer.lens.failed = asked;
                        self.tell(Severity::Error, reason);
                    }
                    Err(reason) => viewer.source = Source::Failed(reason),
                }
                self.render(Quality::Full)
            }
            Message::Detailed {
                session,
                ask,
                lens,
                result,
            } => {
                let Some(viewer) = self.session_mut(session) else {
                    return Vec::new();
                };
                if viewer.lens.applied != Some(lens) {
                    return Vec::new();
                }
                match viewer.detailed(ask, result) {
                    Ok(false) => return Vec::new(),
                    Ok(true) => {}
                    Err(reason) => self.tell(Severity::Error, reason),
                }
                self.render(Quality::Full)
            }
            Message::Cleaned {
                session,
                source,
                result,
            } => {
                let Some(viewer) = self.session_mut(session) else {
                    return Vec::new();
                };
                if !viewer.pyramid().is_some_and(|p| Arc::ptr_eq(p, &source)) {
                    return Vec::new();
                }
                match result {
                    Ok(cleaned) => viewer.cleaned = Cleaned::Ready(cleaned),
                    Err(reason) => {
                        viewer.cleaned = Cleaned::Failed;
                        self.tell(Severity::Error, reason);
                    }
                }
                self.render(Quality::Full)
            }
            Message::Info { session, result } => {
                if let Some(viewer) = self.session_mut(session) {
                    viewer.info = Some(result);
                }
                Vec::new()
            }
            Message::Rendered {
                session,
                generation,
                result,
            } => {
                let Some(viewer) = self.session_mut(session) else {
                    return Vec::new();
                };
                match result {
                    Ok(frame) if viewer.renders.newer(generation) => self.offer(session, frame),
                    Ok(_) => Vec::new(),
                    Err(reason) => {
                        let reason = format!("{}: {reason}", viewer.path.display());
                        if let Some(why) = viewer.renders.failed(generation, reason) {
                            let message = why.to_owned();
                            self.tell(Severity::Error, message);
                        }
                        Vec::new()
                    }
                }
            }
            Message::Presented { session, frame } => {
                self.present(session, *frame);
                Vec::new()
            }
            Message::Sampled {
                session,
                request,
                white_balance,
            } => {
                let Some(viewer) = self
                    .viewer_mut()
                    .filter(|v| v.session == session && v.sample_request == Some(request))
                else {
                    return Vec::new();
                };
                viewer.sample_request = None;
                let white_balance = match white_balance {
                    Ok(balance) => balance,
                    Err(reason) => {
                        self.tell(Severity::Error, reason);
                        return Vec::new();
                    }
                };
                self.change(|e| {
                    e.white_balance.enabled = true;
                    e.white_balance.params = white_balance;
                })
            }
            Message::Slide(knob, value) => {
                let Some(viewer) = self.editor() else {
                    return Vec::new();
                };
                let base = shown_geometry(viewer.history().recorded());
                let mut edits = viewer.history().current().clone();
                set_knob(&mut edits, knob, value, &base, viewer.source_size());
                viewer.preview(Drag::Slider, edits);
                self.render(Quality::Draft)
            }
            Message::SlideReleased => self.release(),
            Message::SetKnob(knob, value) => {
                let source = self.viewer().and_then(Viewer::source_size);
                self.change(|e| set_knob(e, knob, value, &shown_geometry(e), source))
            }
            Message::Nudge(knob, direction) => {
                let source = self.viewer().and_then(Viewer::source_size);
                self.change(|e| {
                    let value = knob.get(e) + knob.spec().step * f32::from(direction);
                    set_knob(e, knob, value, &shown_geometry(e), source);
                })
            }
            Message::ToggleSection(section) => self.change(|e| {
                let on = section.enabled(e);
                section.set_enabled(e, !on);
            }),
            Message::ResetSection(section) => self.change(|e| section.reset(e)),
            Message::ResetAll => self.change(|e| *e = EditParams::default()),
            Message::Expand(section) => {
                if let Some(viewer) = self.viewer_mut() {
                    let open = &mut viewer.expanded[section.index()];
                    *open = !*open;
                }
                Vec::new()
            }
            Message::Crop(edit) => self.update_crop(edit),
            Message::Mask(edit) => self.update_mask(edit),
            Message::AreaFound {
                session,
                request,
                of,
                found,
            } => self.area_found(session, request, of, found),
            Message::Spot(edit) => self.update_spot(edit),
            Message::AutoWhiteBalance => self.sample_white(None),
            Message::Auto => self.auto_adjust(),
            Message::AutoAdjusted {
                session,
                request,
                result,
            } => {
                let current = self
                    .viewer()
                    .is_some_and(|v| v.session == session && v.auto_request == Some(request));
                if !current {
                    return Vec::new();
                }
                self.viewer_mut().unwrap().auto_request = None;
                if !self.viewer().is_some_and(|v| self.can_auto(v)) {
                    return Vec::new();
                }
                match result {
                    Ok(adjustments) => self.change(|edits| {
                        edits.tone.enabled = true;
                        edits.tone.params = adjustments.tone;
                        edits.enhance.enabled = true;
                        edits.enhance.params = adjustments.enhance;
                    }),
                    Err(reason) => {
                        let path = &self.viewer().unwrap().path;
                        self.tell(
                            Severity::Error,
                            format!("Auto could not adjust {}: {reason}", path.display()),
                        );
                        Vec::new()
                    }
                }
            }
            Message::Pick(picker) => {
                if let Some(viewer) = self.editor() {
                    viewer.picker = (viewer.picker != Some(picker)).then_some(picker);
                }
                Vec::new()
            }
            Message::HslBand(band) => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.hsl_band = band % 8;
                }
                Vec::new()
            }
            Message::CurveChannel(channel) => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.curve_channel = channel;
                }
                Vec::new()
            }
            Message::CurvePressed(at) => self.curve_press(at),
            Message::CurveMoved(at) => self.curve_move(at),
            Message::CurveReleased => {
                if matches!(
                    self.viewer().and_then(Viewer::drag),
                    Some(Drag::CurvePoint(_))
                ) {
                    self.release()
                } else {
                    Vec::new()
                }
            }
            Message::CurveRemove(at) => {
                let Some(viewer) = self.viewer() else {
                    return Vec::new();
                };
                let channel = viewer.curve_channel;
                let curve = curve(viewer.history().current(), channel);
                let Some(index) = nearest_point(curve, at) else {
                    return Vec::new();
                };
                if index == 0 || index + 1 == curve.len() {
                    return Vec::new();
                }
                self.change(|e| {
                    curve_mut(e, channel).remove(index);
                    e.curves.enabled = true;
                })
            }
            Message::HistogramChannel(channel) => {
                if let Some(viewer) = self.viewer_mut()
                    && let Some(on) = viewer.histogram_channels.get_mut(channel)
                {
                    *on = !*on;
                    viewer.histogram_cache.clear();
                }
                Vec::new()
            }
            Message::Panel(panel) => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.panel = panel;
                }
                Vec::new()
            }
            Message::ToggleClipping => {
                if let Some(viewer) = self.viewer_mut() {
                    viewer.clipping = !viewer.clipping;
                }
                self.render(Quality::Full)
            }
            Message::ToggleSide => {
                let Some(viewer) = self.viewer() else {
                    return Vec::new();
                };
                let id = viewer.asset;
                let side = match viewer.side {
                    Side::Raw => Side::Jpeg,
                    Side::Jpeg => Side::Raw,
                };
                match self.library.asset(id) {
                    Some(Asset::Pair { .. }) => self.open_side(id, side),
                    _ => Vec::new(),
                }
            }
            Message::Zoom(to) if self.compare().is_some() => self.compare_zoom(to),
            Message::Zoom(to) => self.zoom(to),
            Message::Pointer(pointer) => self.pointer(pointer),
            Message::Before(before) => self.show_before(before),
            other => unreachable!("App::update routes {other:?} elsewhere"),
        }
    }

    /// Shows the picture without its edits, or with them again.
    pub(super) fn show_before(&mut self, before: bool) -> Vec<Effect> {
        let Some(viewer) = self.viewer_mut() else {
            return Vec::new();
        };
        if viewer.before == before {
            return Vec::new();
        }
        viewer.before = before;
        self.render(Quality::Full)
    }

    /// The image area in physical pixels.
    pub(crate) fn viewport(&self) -> (f32, f32) {
        let (w, h) = self.viewport_logical();
        (w * self.scale_factor, h * self.scale_factor)
    }

    pub(crate) fn viewport_logical(&self) -> (f32, f32) {
        (
            (self.main_width() - RAIL_W - PANEL_W).max(1.0),
            (self.window.height - TOOLBAR_H - FILM_H - STATUS_H).max(1.0),
        )
    }

    /// The viewer, or both sides of compare.
    pub(super) fn sessions(&self) -> impl Iterator<Item = &Viewer> {
        match &self.route {
            Route::Viewer(viewer) => [Some(viewer.as_ref()), None],
            Route::Compare(compare) => [Some(&compare.left), Some(&compare.right)],
            Route::Grid | Route::People(_) | Route::Cull => [None, None],
        }
        .into_iter()
        .flatten()
    }

    pub(super) fn sessions_mut(&mut self) -> impl Iterator<Item = &mut Viewer> {
        match &mut self.route {
            Route::Viewer(viewer) => [Some(viewer.as_mut()), None],
            Route::Compare(compare) => [Some(&mut compare.left), Some(&mut compare.right)],
            Route::Grid | Route::People(_) | Route::Cull => [None, None],
        }
        .into_iter()
        .flatten()
    }

    fn session_mut(&mut self, session: u64) -> Option<&mut Viewer> {
        self.sessions_mut().find(|v| v.session == session)
    }

    /// Why the picture in `viewer` cannot be edited, or `None` when it can.
    pub(crate) fn edit_block(&self, viewer: &Viewer) -> Option<String> {
        if viewer.side == Side::Jpeg {
            return Some(
                "This is the JPEG of a RAW+JPEG pair. Edits belong to the RAW: press R.".into(),
            );
        }
        if let Some(reason) = self.saves.edits_locked(viewer.asset) {
            return Some(format!("Edits locked: {reason}"));
        }
        matches!(viewer.source, Source::Failed(_))
            .then(|| "This picture could not be decoded, so it cannot be edited.".into())
    }

    /// The viewer, when its picture can be edited.
    pub(super) fn editor(&mut self) -> Option<&mut Viewer> {
        let editable = self.viewer().is_some_and(|v| self.edit_block(v).is_none());
        self.viewer_mut().filter(|_| editable)
    }

    pub(super) fn open_viewer(&mut self, id: AssetId) -> Vec<Effect> {
        self.open_side(id, Side::Raw)
    }

    /// Opens `id` in place of whatever the viewer shows, zoomed and marked as that was.
    fn open_side(&mut self, id: AssetId, side: Side) -> Vec<Effect> {
        let shown_as = self.viewer().map(|v| (v.zoom, v.clipping));
        let from_bursts = self.bursts_page() || self.culling.from_bursts && self.viewer().is_some();
        if self.bursts_page() {
            self.leave_page_for_picture();
        }
        let mut effects = if from_bursts {
            self.release_viewer()
        } else {
            self.close_viewer()
        };
        self.culling.from_bursts = from_bursts;
        let next = (side == Side::Raw).then(|| self.likely_next(id)).flatten();
        if let Some((mut viewer, open)) = self.new_viewer(id, side, next) {
            if let Some((zoom, clipping)) = shown_as {
                (viewer.zoom, viewer.clipping) = (zoom, clipping);
            }
            effects.push(open);
            self.route = Route::Viewer(Box::new(viewer));
        }
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// A viewer session for `id`, showing its thumbnail until the decode it asks for lands.
    /// `next` is the file to decode ahead after it.
    pub(super) fn new_viewer(
        &mut self,
        id: AssetId,
        side: Side,
        next: Option<NextPhoto>,
    ) -> Option<(Viewer, Effect)> {
        let (asset, meta) = (self.library.asset(id)?, self.library.meta(id)?);
        let path = match (asset, side) {
            (Asset::Pair { jpeg, .. }, Side::Jpeg) => jpeg.path().to_path_buf(),
            _ => asset.primary().path().to_path_buf(),
        };
        self.next_session += 1;
        let mut viewer = Viewer::new(
            id,
            path.clone(),
            self.next_session,
            side,
            self.histories.resume(id, &meta.edits),
            self.panel_layout,
        );
        if let Some(thumb) = self.thumbs.picture(&id) {
            viewer.frame = Some(stand_in(thumb.clone()));
        }
        let lens = viewer.wanted_lens();
        viewer.lens.asked = Some(lens);
        let open = Effect::Open {
            session: viewer.session,
            path,
            next,
            lens,
        };
        Some((viewer, open))
    }

    /// Opens the second picture of each pair wherever the first one is on screen.
    pub(super) fn reopen(&mut self, heirs: &[(AssetId, AssetId)]) -> Vec<Effect> {
        let stale: Vec<(u64, AssetId, Side)> = self
            .sessions()
            .filter_map(|viewer| {
                let &(_, new) = heirs.iter().find(|(old, _)| *old == viewer.asset)?;
                Some((viewer.session, new, viewer.side))
            })
            .collect();
        let mut effects = Vec::new();
        for (session, id, side) in stale {
            if let Some(viewer) = self.session_mut(session) {
                self.panel_layout = viewer.layout();
            }
            if let Some((new, open)) = self.new_viewer(id, side, None)
                && let Some(viewer) = self.session_mut(session)
            {
                *viewer = new;
                effects.push(open);
            }
        }
        effects
    }

    /// Decodes each picture on screen again when the lens switch of its edits is not what its
    /// source was decoded with, unless its file has no lens data to change it. The picture
    /// stays up until the new one is ready.
    pub(super) fn sync_lens(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        for viewer in self.sessions_mut() {
            let wanted = viewer.wanted_lens();
            if viewer.lens.failed != Some(wanted) {
                viewer.lens.failed = None;
            }
            if !viewer.lens.is_due(wanted) {
                continue;
            }
            viewer.cancel_analysis();
            viewer.lens.asked = Some(wanted);
            // A session has one request waiting at a time, so this one takes the place of a
            // detail nobody has started on.
            viewer.asked = None;
            effects.push(Effect::Open {
                session: viewer.session,
                path: viewer.path.clone(),
                next: None,
                lens: wanted,
            });
        }
        effects
    }

    /// Asks for each picture on screen without its noise, once its edits want that.
    pub(super) fn sync_cleaning(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        for viewer in self.sessions_mut() {
            // The JPEG of a pair shows none of the edits.
            let wanted =
                viewer.side != Side::Jpeg && wanted_noise(viewer.history().current()).is_some();
            match (&viewer.cleaned, viewer.pyramid()) {
                (Cleaned::Missing, Some(source)) if wanted => {
                    let source = Arc::clone(source);
                    viewer.cleaned = Cleaned::Asked;
                    effects.push(Effect::Clean {
                        session: viewer.session,
                        source,
                    });
                }
                (Cleaned::Failed, _) if !wanted => viewer.cleaned = Cleaned::Missing,
                _ => {}
            }
        }
        effects
    }

    /// The file a step in the direction the viewer last moved would open.
    fn likely_next(&mut self, id: AssetId) -> Option<NextPhoto> {
        let at = self.library.position(id)?;
        let forward = self.last_opened.is_none_or(|last| at >= last);
        self.last_opened = Some(at);
        let next = if forward {
            at.checked_add(1)
        } else {
            at.checked_sub(1)
        }?;
        let next = *self.library.shown().get(next)?;
        Some(NextPhoto {
            path: self.library.asset(next)?.primary().path().to_path_buf(),
            lens: LensCorrection::when(self.library.meta(next)?.edits.lens.enabled),
        })
    }

    /// Leaves the viewer, recording a drag still in progress and what the crop tool
    /// shows.
    pub(super) fn close_viewer(&mut self) -> Vec<Effect> {
        let mut effects = self.release_viewer();
        effects.extend(self.leave_bursts());
        effects
    }

    /// Leaves the viewer without closing the bursts page it may have been opened from.
    pub(super) fn release_viewer(&mut self) -> Vec<Effect> {
        let mut effects = self.leave_people();
        effects.extend(self.end_drag());
        effects.extend(self.finish_crop());
        if let Some(viewer) = self.viewer() {
            self.panel_layout = viewer.layout();
        }
        self.keep_history();
        self.route = Route::Grid;
        effects
    }

    /// Keeps the viewer's undo history for coming back.
    pub(super) fn keep_history(&mut self) {
        if let Some(viewer) = self.viewer()
            && (viewer.history().can_undo() || viewer.history().can_redo())
        {
            let (id, history) = (viewer.asset, viewer.history().clone());
            self.histories.keep(id, history);
        }
    }

    /// Records and saves a drag still in progress, as when nothing will release it. A
    /// crop press lets go; the crop tool stays open.
    pub(super) fn end_drag(&mut self) -> Vec<Effect> {
        if self.viewer().is_some_and(|v| v.drag().is_some()) {
            self.settle_spot();
            self.release()
        } else {
            self.release_crop_press()
        }
    }

    /// A full-quality render of what the viewer shows, if there is a viewer.
    pub(super) fn rerender(&mut self) -> Vec<Effect> {
        self.render(Quality::Full)
    }

    /// Renders what is on screen: the viewer, or both sides of compare.
    pub(super) fn render(&mut self, quality: Quality) -> Vec<Effect> {
        if self.compare().is_some() {
            let mut effects = self.render_pane(Pane::Left, quality);
            effects.extend(self.render_pane(Pane::Right, quality));
            return effects;
        }
        let viewport = self.viewport();
        self.viewer_mut()
            .map(|v| render_effects(v, quality, viewport))
            .unwrap_or_default()
    }

    pub(crate) fn can_auto(&self, viewer: &Viewer) -> bool {
        self.edit_block(viewer).is_none()
            && viewer.pyramid().is_some()
            && viewer.crop.is_none()
            && viewer.drag().is_none()
            && !viewer.before
            && viewer.auto_request.is_none()
    }

    fn auto_adjust(&mut self) -> Vec<Effect> {
        if !self.viewer().is_some_and(|v| self.can_auto(v)) {
            return Vec::new();
        }
        let viewer = self.editor().unwrap();
        let source = Arc::clone(viewer.pyramid().unwrap());
        let edits = Box::new(viewer.history().current().clone());
        let request = viewer.begin_auto();
        vec![Effect::AutoAdjust {
            session: viewer.session,
            request,
            source,
            edits,
        }]
    }

    /// Applies `edit` to the viewer's edits as one history entry, then saves.
    pub(super) fn change(&mut self, edit: impl FnOnce(&mut EditParams)) -> Vec<Effect> {
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        let mut edits = viewer.history().current().clone();
        edit(&mut edits);
        viewer.record(edits);
        self.edited()
    }

    /// The end of a slider, curve, mask, or spot drag: one history entry for the whole drag.
    pub(super) fn release(&mut self) -> Vec<Effect> {
        let Some(viewer) = self.viewer_mut() else {
            return Vec::new();
        };
        viewer.release();
        self.edited()
    }

    /// The viewer's recorded edits changed: render them at full quality and, if they
    /// differ from the library's, save them and redo the thumbnail.
    pub(super) fn edited(&mut self) -> Vec<Effect> {
        let mut effects = self.render(Quality::Full);
        let Some(viewer) = self.viewer() else {
            return effects;
        };
        let (id, edits) = (viewer.asset, viewer.history().current().clone());
        self.last_edited = Some(id);
        effects.extend(self.save_edits(id, edits));
        effects
    }

    /// Stores `edits` for `id`, queues the sidecar write, and asks for a new thumbnail.
    pub(super) fn save_edits(&mut self, id: AssetId, edits: EditParams) -> Vec<Effect> {
        if self.saves.edits_locked(id).is_some() {
            return Vec::new();
        }
        let Some(asset) = self.library.asset(id).cloned() else {
            return Vec::new();
        };
        if self.library.meta(id).is_none_or(|meta| meta.edits == edits) {
            return Vec::new();
        }
        let Some(meta) = self.library.meta_mut(id) else {
            return Vec::new();
        };
        let was = std::mem::replace(&mut meta.edits, edits.clone());
        let before = was.any_enabled();
        if before != edits.any_enabled() {
            self.edit_membership_changed(id, before);
        }
        let mut effects = self.write(
            id,
            asset,
            SidecarChange {
                edits: Some(was),
                ..SidecarChange::default()
            },
            SidecarChange {
                edits: Some(edits),
                ..SidecarChange::default()
            },
        );
        effects.extend(self.forget_thumbs(&[id]));
        effects
    }

    /// Edits `id` got from outside its open session, in the viewer or on a side of compare,
    /// become that session's next history entry, unless the user is in the middle of a drag.
    pub(super) fn adopt_edits(&mut self, id: AssetId, edits: &EditParams) -> Vec<Effect> {
        let viewport = match self.compare() {
            Some(_) => self.pane_viewport(),
            None => self.viewport(),
        };
        let mut effects = Vec::new();
        for viewer in self.sessions_mut() {
            if viewer.asset == id && viewer.drag().is_none() {
                viewer.record(edits.clone());
                effects.extend(render_effects(viewer, Quality::Full, viewport));
            }
        }
        effects
    }

    pub(super) fn undo(&mut self) -> Vec<Effect> {
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        if viewer.undo() {
            self.edited()
        } else {
            self.tell(Severity::Info, "Nothing to undo");
            Vec::new()
        }
    }

    pub(super) fn redo(&mut self) -> Vec<Effect> {
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        if viewer.redo() {
            self.edited()
        } else {
            self.tell(Severity::Info, "Nothing to redo");
            Vec::new()
        }
    }

    /// Samples the picture on screen, under the geometry it shows: the original's while
    /// "before" is held, so `point` is where the click was.
    fn sample_white(&mut self, point: Option<[f32; 2]>) -> Vec<Effect> {
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        let Some(source) = viewer.pyramid().cloned() else {
            return Vec::new();
        };
        let edits = EditParams {
            geometry: viewer.shown_edits().geometry,
            ..EditParams::default()
        };
        let request = viewer.next_request();
        viewer.auto_request = None;
        viewer.sample_request = Some(request);
        vec![Effect::SampleWhite {
            request,
            session: viewer.session,
            source,
            edits: Box::new(edits),
            point,
        }]
    }

    fn zoom(&mut self, to: ZoomTo) -> Vec<Effect> {
        let viewport = self.viewport();
        let Some(viewer) = self.viewer_mut() else {
            return Vec::new();
        };
        let Some(full) = viewer.full() else {
            return Vec::new();
        };
        let middle = (viewport.0 / 2.0, viewport.1 / 2.0);
        viewer.zoom = match to {
            ZoomTo::Fit => crate::viewer::Zoom::Fit,
            ZoomTo::Scale(scale) => zoom_to(viewer.zoom, scale, full, viewport),
            ZoomTo::In => zoom_at(viewer.zoom, WHEEL_STEP.powi(3), middle, full, viewport),
            ZoomTo::Out => zoom_at(viewer.zoom, WHEEL_STEP.powi(-3), middle, full, viewport),
        };
        self.render(Quality::Full)
    }

    fn pointer(&mut self, pointer: Pointer) -> Vec<Effect> {
        if self.viewer().is_some_and(|v| v.crop.is_some()) && !matches!(pointer, Pointer::Wheel(..))
        {
            return self.crop_pointer(pointer);
        }
        if let Some(effects) = self.spot_pointer(pointer) {
            return effects;
        }
        if let Some(effects) = self.mask_pointer(pointer) {
            return effects;
        }
        let k = self.scale_factor;
        let viewport = self.viewport();
        let Some(viewer) = self.viewer_mut() else {
            return Vec::new();
        };
        match pointer {
            Pointer::Pressed(x, y) => {
                let at = (x * k, y * k);
                let point = viewer.view(viewport).and_then(|v| v.point(at));
                match (viewer.picker.take(), point) {
                    (Some(Picker::WhiteBalance), Some(point)) => self.sample_white(Some(point)),
                    (Some(Picker::HslBand), Some(point)) => {
                        if let Some(band) = viewer.band_at(point) {
                            viewer.hsl_band = band;
                            viewer.expanded[Section::Hsl.index()] = true;
                        }
                        Vec::new()
                    }
                    (Some(picker), None) => {
                        viewer.picker = Some(picker);
                        Vec::new()
                    }
                    (None, _) => {
                        viewer.panning = Some(at);
                        Vec::new()
                    }
                }
            }
            Pointer::Grabbed(x, y) => {
                viewer.panning = Some((x * k, y * k));
                Vec::new()
            }
            Pointer::Moved(x, y) => {
                let at = (x * k, y * k);
                let (Some(last), Some(full)) = (viewer.panning, viewer.full()) else {
                    return Vec::new();
                };
                viewer.panning = Some(at);
                let zoom = pan(viewer.zoom, (at.0 - last.0, at.1 - last.1), full, viewport);
                if zoom == viewer.zoom {
                    return Vec::new();
                }
                viewer.zoom = zoom;
                self.render(Quality::Draft)
            }
            Pointer::Released => {
                if viewer.panning.take().is_some() {
                    self.render(Quality::Full)
                } else {
                    Vec::new()
                }
            }
            Pointer::Wheel(lines, x, y) => {
                let Some(full) = viewer.full() else {
                    return Vec::new();
                };
                let zoom = zoom_at(
                    viewer.zoom,
                    WHEEL_STEP.powf(lines),
                    (x * k, y * k),
                    full,
                    viewport,
                );
                if zoom == viewer.zoom {
                    return Vec::new();
                }
                viewer.zoom = zoom;
                self.render(Quality::Full)
            }
        }
    }

    fn curve_press(&mut self, at: [f32; 2]) -> Vec<Effect> {
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        let channel = viewer.curve_channel;
        let mut edits = viewer.history().current().clone();
        let points = curve_mut(&mut edits, channel);
        let index = match nearest_point(points, at) {
            Some(index) => index,
            None => {
                let Some(index) = insertion(points, at[0]) else {
                    return Vec::new();
                };
                points.insert(index, CurvePoint { x: at[0], y: at[1] });
                index
            }
        };
        place(points, index, at);
        edits.curves.enabled = true;
        viewer.preview(Drag::CurvePoint(index), edits);
        self.render(Quality::Draft)
    }

    fn curve_move(&mut self, at: [f32; 2]) -> Vec<Effect> {
        let Some(viewer) = self.editor() else {
            return Vec::new();
        };
        let Some(Drag::CurvePoint(index)) = viewer.drag() else {
            return Vec::new();
        };
        let channel = viewer.curve_channel;
        let mut edits = viewer.history().current().clone();
        place(curve_mut(&mut edits, channel), index, at);
        viewer.preview(Drag::CurvePoint(index), edits);
        self.render(Quality::Draft)
    }
}

/// A thumbnail or embedded preview standing in until the first render.
fn stand_in(picture: super::ThumbImage) -> Frame {
    Frame {
        generation: 0,
        image: picture.handle,
        allocation: None,
        width: picture.width,
        height: picture.height,
        placement: Placement::Fit,
        histogram: None,
        quality: Quality::Draft,
        elapsed: std::time::Duration::ZERO,
    }
}

fn curve(edits: &EditParams, channel: Channel) -> &[CurvePoint] {
    let c = &edits.curves.params;
    match channel {
        Channel::Rgb => &c.rgb.points,
        Channel::Red => &c.red.points,
        Channel::Green => &c.green.points,
        Channel::Blue => &c.blue.points,
    }
}

fn curve_mut(edits: &mut EditParams, channel: Channel) -> &mut Vec<CurvePoint> {
    let c = &mut edits.curves.params;
    match channel {
        Channel::Rgb => &mut c.rgb.points,
        Channel::Red => &mut c.red.points,
        Channel::Green => &mut c.green.points,
        Channel::Blue => &mut c.blue.points,
    }
}

fn nearest_point(points: &[CurvePoint], at: [f32; 2]) -> Option<usize> {
    points
        .iter()
        .enumerate()
        .map(|(i, p)| (i, (p.x - at[0]).hypot(p.y - at[1])))
        .filter(|(_, d)| *d <= CURVE_GRAB)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Where a new point at `x` goes: between the two points around it, never outside the end
/// points. `None` when those two are too close for one more point a gap from each.
fn insertion(points: &[CurvePoint], x: f32) -> Option<usize> {
    let index = points
        .iter()
        .position(|p| p.x > x)
        .unwrap_or(points.len())
        .clamp(1, points.len() - 1);
    (points[index].x - points[index - 1].x >= 2.0 * CURVE_GAP).then_some(index)
}

/// Moves point `index` to `at`, kept a gap inside its neighbors on x. The end points keep
/// their x at 0 and 1.
fn place(points: &mut [CurvePoint], index: usize, at: [f32; 2]) {
    let last = points.len() - 1;
    let x = if index == 0 {
        0.0
    } else if index == last {
        1.0
    } else {
        let lo = points[index - 1].x + CURVE_GAP;
        let hi = points[index + 1].x - CURVE_GAP;
        at[0].min(hi).max(lo)
    };
    points[index] = CurvePoint {
        x,
        y: at[1].clamp(0.0, 1.0),
    };
}

/// The effects of asking `viewer` for a render: the render, and a detail decode when it
/// wants one.
pub(super) fn render_effects(
    viewer: &mut Viewer,
    quality: Quality,
    viewport: (f32, f32),
) -> Vec<Effect> {
    let Some(asked) = viewer.render(quality, viewport) else {
        return Vec::new();
    };
    let mut effects = vec![Effect::Render(Box::new(asked.job))];
    if let Some(ask) = asked.detail {
        effects.extend(viewer.lens.applied.map(|lens| Effect::Detail {
            session: viewer.session,
            path: viewer.path.clone(),
            ask,
            lens,
        }));
    }
    effects
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> Vec<CurvePoint> {
        vec![CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 1.0, y: 1.0 }]
    }

    #[test]
    fn points_stay_between_their_neighbors_and_ends_stay_at_the_edges() {
        let mut points = identity();
        points.insert(1, CurvePoint { x: 0.5, y: 0.5 });
        place(&mut points, 1, [1.4, 0.8]);
        assert_eq!(points[1], CurvePoint { x: 0.99, y: 0.8 });
        place(&mut points, 0, [0.3, -1.0]);
        assert_eq!(points[0], CurvePoint { x: 0.0, y: 0.0 });
        place(&mut points, 2, [0.2, 0.9]);
        assert_eq!(points[2], CurvePoint { x: 1.0, y: 0.9 });
    }

    #[test]
    fn placing_between_neighbors_closer_than_two_gaps_stays_finite() {
        let mut points = identity();
        points.insert(1, CurvePoint { x: 0.5, y: 0.5 });
        points.insert(2, CurvePoint { x: 0.505, y: 0.5 });
        points.insert(3, CurvePoint { x: 0.51, y: 0.5 });
        for x in [0.0, 0.505, 1.0, f32::NAN] {
            place(&mut points, 2, [x, 0.4]);
            assert!(points[2].x.is_finite(), "{x}: {points:?}");
            assert!(points[2].x >= points[1].x, "{x}: {points:?}");
        }
    }

    #[test]
    fn a_new_point_goes_between_the_end_points_and_only_where_it_fits() {
        let mut points = identity();
        assert_eq!(insertion(&points, 0.5), Some(1));
        assert_eq!(insertion(&points, 1.0), Some(1), "not after the end point");
        assert_eq!(
            insertion(&points, -0.3),
            Some(1),
            "not before the start point"
        );
        points.insert(1, CurvePoint { x: 0.5, y: 0.5 });
        points.insert(2, CurvePoint { x: 0.53, y: 0.5 });
        assert_eq!(insertion(&points, 0.51), Some(2));
        points[2].x = 0.515;
        assert_eq!(insertion(&points, 0.51), None, "two gaps do not fit");
        assert_eq!(insertion(&points, 0.7), Some(3));
    }

    #[test]
    fn a_press_grabs_only_a_near_point() {
        let points = identity();
        assert_eq!(nearest_point(&points, [0.02, 0.01]), Some(0));
        assert_eq!(nearest_point(&points, [0.5, 0.5]), None);
        assert_eq!(nearest_point(&points, [0.99, 0.98]), Some(1));
    }
}
