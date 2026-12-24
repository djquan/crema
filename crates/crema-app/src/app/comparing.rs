//! Compare's half of `App::update`: entering and leaving, swapping, following the
//! selection on the right, and zoom and pan on either side, mirrored while synchronized.

use crema_core::AssetId;

use super::{App, Effect, FILM_H, Route, STATUS_H, Severity, TOOLBAR_H};
use crate::compare::{Back, Compare, Pane, pair};
use crate::viewer::{Pointer, Quality, Side, WHEEL_STEP, Zoom, ZoomTo, pan, zoom_at, zoom_to};

/// The control bar over the two sides, each side's caption, and the gap between them.
pub const COMPARE_BAR_H: f32 = 34.0;
pub const CAPTION_H: f32 = 24.0;
pub const PANE_GAP: f32 = 2.0;

impl App {
    pub fn compare(&self) -> Option<&Compare> {
        match &self.route {
            Route::Compare(compare) => Some(compare),
            _ => None,
        }
    }

    pub(crate) fn compare_mut(&mut self) -> Option<&mut Compare> {
        match &mut self.route {
            Route::Compare(compare) => Some(compare),
            _ => None,
        }
    }

    /// One side's image area in logical pixels.
    pub(crate) fn pane_viewport_logical(&self) -> (f32, f32) {
        (
            ((self.main_width() - PANE_GAP) / 2.0).max(1.0),
            (self.window.height - TOOLBAR_H - COMPARE_BAR_H - CAPTION_H - FILM_H - STATUS_H)
                .max(1.0),
        )
    }

    pub(crate) fn pane_viewport(&self) -> (f32, f32) {
        let (w, h) = self.pane_viewport_logical();
        (w * self.scale_factor, h * self.scale_factor)
    }

    /// Enters compare on the selection, or leaves it.
    pub(super) fn toggle_compare(&mut self) -> Vec<Effect> {
        if self.compare().is_some() {
            return self.leave_compare();
        }
        let selected = self.selection.in_order(self.library.shown());
        let Some((left, right)) = pair(&selected, self.selection.focus()) else {
            self.tell(Severity::Info, "Select two or more pictures to compare");
            return Vec::new();
        };
        let back = if self.viewer().is_some() {
            Back::Viewer
        } else {
            Back::Grid
        };
        let mut effects = self.end_drag();
        effects.extend(self.finish_crop());
        self.keep_history();
        if let Some(viewer) = self.viewer_mut() {
            viewer.cancel_analysis();
            viewer.mask = None;
            viewer.spotting = None;
        }
        let kept = match std::mem::replace(&mut self.route, Route::Grid) {
            Route::Viewer(viewer) if viewer.asset == left => Some(*viewer),
            _ => None,
        };
        let left = match kept {
            Some(viewer) => viewer,
            None => match self.new_viewer(left, Side::Raw, None) {
                Some((viewer, open)) => {
                    effects.push(open);
                    viewer
                }
                None => return effects,
            },
        };
        let Some((right, open)) = self.new_viewer(right, Side::Raw, None) else {
            return effects;
        };
        effects.push(open);
        self.selection.refocus(right.asset);
        self.route = Route::Compare(Box::new(Compare {
            left,
            right,
            focus: Pane::Right,
            sync: false,
            back,
        }));
        effects.extend(self.render(Quality::Full));
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// Back where compare was entered from, showing the selection, which the right side
    /// follows.
    fn leave_compare(&mut self) -> Vec<Effect> {
        let Route::Compare(compare) = std::mem::replace(&mut self.route, Route::Grid) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        if compare.back == Back::Viewer {
            self.route = Route::Viewer(Box::new(compare.right));
            effects.extend(self.render(Quality::Full));
        }
        effects.extend(self.reveal_focus());
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// Leaves compare for the one-up viewer on the left side's picture.
    pub(super) fn select_left(&mut self) -> Vec<Effect> {
        let Route::Compare(compare) = std::mem::replace(&mut self.route, Route::Grid) else {
            return Vec::new();
        };
        self.selection.select_only(compare.left.asset);
        self.route = Route::Viewer(Box::new(compare.left));
        let mut effects = self.render(Quality::Full);
        effects.extend(self.reveal_focus());
        effects.extend(self.refresh_thumbs());
        effects
    }

    /// Exchanges the sides. The right side still follows the selection, so the focus
    /// moves to the picture that is now there.
    pub(super) fn swap_compare(&mut self) -> Vec<Effect> {
        let Some(compare) = self.compare_mut() else {
            return Vec::new();
        };
        compare.swap();
        let right = compare.right.asset;
        if self.selection.contains(right) {
            self.selection.refocus(right);
        } else {
            self.selection.select_only(right);
        }
        let mut effects = self.render(Quality::Full);
        effects.extend(self.refresh_thumbs());
        effects
    }

    pub(super) fn toggle_sync(&mut self) -> Vec<Effect> {
        let Some(compare) = self.compare_mut() else {
            return Vec::new();
        };
        compare.sync = !compare.sync;
        if !compare.sync {
            return Vec::new();
        }
        let zoom = compare.focused().zoom;
        let other = compare.focus.other();
        compare.pane_mut(other).zoom = zoom;
        self.render_pane(other, Quality::Full)
    }

    pub(super) fn switch_pane(&mut self) -> Vec<Effect> {
        if let Some(compare) = self.compare_mut() {
            compare.focus = compare.focus.other();
        }
        Vec::new()
    }

    /// Where a step from position `from` to `to` lands. In compare the right side never
    /// shows the pinned picture, so a step onto it goes one further the same way, or
    /// stays where it was when there is none.
    pub(super) fn past_pinned(&self, from: Option<usize>, to: usize) -> usize {
        let pinned = self
            .compare()
            .and_then(|c| self.library.position(c.left.asset));
        if pinned != Some(to) {
            return to;
        }
        let further = match from {
            Some(from) if from > to => to.checked_sub(1),
            _ => Some(to + 1).filter(|&i| i < self.library.shown().len()),
        };
        further.or(from).unwrap_or(to)
    }

    /// Puts the right side on `id`: in compare the selection is the two sides, the right
    /// focused. Elsewhere `id` alone.
    pub(super) fn select_right(&mut self, id: AssetId) {
        match self.compare().map(|c| c.left.asset) {
            Some(left) if left != id => {
                self.selection.select_only(left);
                self.selection.toggle(id);
            }
            _ => self.selection.select_only(id),
        }
    }

    /// The right side follows the selection's focus to `id`.
    pub(super) fn follow(&mut self, id: AssetId) -> Vec<Effect> {
        if self.compare().is_none_or(|c| c.right.asset == id) {
            return Vec::new();
        }
        let Some((viewer, open)) = self.new_viewer(id, Side::Raw, None) else {
            return Vec::new();
        };
        let Some(compare) = self.compare_mut() else {
            return Vec::new();
        };
        let zoom = compare.sync.then_some(compare.left.zoom);
        compare.right = viewer;
        if let Some(zoom) = zoom {
            compare.right.zoom = zoom;
        }
        vec![open]
    }

    /// The one picture the user is looking at: compare's focused side, the viewer's, or
    /// the focused one in the grid.
    pub fn current_asset(&self) -> Option<AssetId> {
        match &self.route {
            Route::Compare(compare) => Some(compare.focused().asset),
            Route::Viewer(viewer) => Some(viewer.asset),
            Route::Grid | Route::People(_) | Route::Cull => self.selection.focus(),
        }
    }

    /// What ratings, flags, keywords, and Trash act on: compare's focused side, or the
    /// selection.
    pub(super) fn targets(&self) -> Vec<AssetId> {
        match self.compare() {
            Some(compare) => vec![compare.focused().asset],
            None if self.bursts_page() => self.selection.focus().into_iter().collect(),
            None if self.selection.len() == 1 && self.selection.focus().is_some() => self
                .selection
                .focus()
                .filter(|&id| self.library.position(id).is_some())
                .into_iter()
                .collect(),
            None => self.selection.in_order(self.library.shown()),
        }
    }

    /// A zoom on the focused side, and on the other too while synchronized.
    pub(super) fn compare_zoom(&mut self, to: ZoomTo) -> Vec<Effect> {
        let viewport = self.pane_viewport();
        let Some(compare) = self.compare_mut() else {
            return Vec::new();
        };
        let focus = compare.focus;
        let viewer = compare.pane_mut(focus);
        let Some(full) = viewer.full() else {
            return Vec::new();
        };
        let middle = (viewport.0 / 2.0, viewport.1 / 2.0);
        viewer.zoom = match to {
            ZoomTo::Fit => Zoom::Fit,
            ZoomTo::Scale(scale) => zoom_to(viewer.zoom, scale, full, viewport),
            ZoomTo::In => zoom_at(viewer.zoom, WHEEL_STEP.powi(3), middle, full, viewport),
            ZoomTo::Out => zoom_at(viewer.zoom, WHEEL_STEP.powi(-3), middle, full, viewport),
        };
        self.mirror(focus, Quality::Full)
    }

    /// A press, drag, or wheel on one side. A press focuses that side.
    pub(super) fn pane_pointer(&mut self, pane: Pane, pointer: Pointer) -> Vec<Effect> {
        let (k, viewport) = (self.scale_factor, self.pane_viewport());
        let Some(compare) = self.compare_mut() else {
            return Vec::new();
        };
        let viewer = compare.pane_mut(pane);
        match pointer {
            Pointer::Pressed(x, y) | Pointer::Grabbed(x, y) => {
                viewer.panning = Some((x * k, y * k));
                compare.focus = pane;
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
                self.mirror(pane, Quality::Draft)
            }
            Pointer::Released => {
                if viewer.panning.take().is_some() {
                    self.mirror(pane, Quality::Full)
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
                self.mirror(pane, Quality::Full)
            }
        }
    }

    /// Renders `pane` after its zoom changed, and while synchronized gives the other side
    /// the same zoom and renders it too.
    fn mirror(&mut self, pane: Pane, quality: Quality) -> Vec<Effect> {
        let mut effects = self.render_pane(pane, quality);
        let Some(compare) = self.compare_mut() else {
            return effects;
        };
        if compare.sync {
            let zoom = compare.pane(pane).zoom;
            compare.pane_mut(pane.other()).zoom = zoom;
            effects.extend(self.render_pane(pane.other(), quality));
        }
        effects
    }

    pub(super) fn render_pane(&mut self, pane: Pane, quality: Quality) -> Vec<Effect> {
        let viewport = self.pane_viewport();
        self.compare_mut()
            .map(|c| super::viewing::render_effects(c.pane_mut(pane), quality, viewport))
            .unwrap_or_default()
    }

    /// Keeps compare consistent with the library after a query or a trash. The right side
    /// follows the focus. A right side the list no longer shows moves to the item that
    /// took its place at `gone`, the position it had, skipping the pinned one. Compare
    /// closes when the pinned picture is deleted or nothing else is left to show.
    pub(super) fn recheck_compare(&mut self, gone: Option<usize>) -> Vec<Effect> {
        let Some(compare) = self.compare() else {
            return Vec::new();
        };
        let (left, right) = (compare.left.asset, compare.right.asset);
        if self.library.asset(left).is_none() {
            return self.leave_compare();
        }
        let shown = self.library.shown();
        if shown.contains(&right) {
            return match self.selection.focus() {
                Some(focus) if focus != left => self.follow(focus),
                _ => Vec::new(),
            };
        }
        let at = gone.unwrap_or(0).min(shown.len());
        let next = shown[at..]
            .iter()
            .chain(shown[..at].iter().rev())
            .copied()
            .find(|&id| id != left);
        let Some(next) = next else {
            self.selection.select_only(left);
            return self.leave_compare();
        };
        self.select_right(next);
        self.follow(next)
    }
}
