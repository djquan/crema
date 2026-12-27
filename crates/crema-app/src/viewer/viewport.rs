//! Placement of the visible part of a photo at each zoom level.
//!
//! ```text
//!   full     the edited image at full resolution (pyramid level 0 through the geometry)
//!   frame    full scaled by `View::scale`, physical pixels; only `window` of it is drawn
//!   viewport the canvas, physical pixels; `offset` centers a window smaller than it
//!
//!   frame (W x H)
//!   +--------------------------------+
//!   |        window                  |
//!   |   +------------+               |
//!   |   |  on screen |               |
//!   |   +------------+               |
//!   +--------------------------------+
//! ```
//!

use crema_core::EditParams;
use crema_pipeline::{OutputSpec, Window, frame_size};
use iced::Rectangle;

use super::Quality;

pub const MAX_SCALE: f32 = 8.0;
/// A draft render has this fraction of a full render's resolution on each axis.
pub const DRAFT_DIVISOR: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zoom {
    Fit,
    /// Physical pixels per full-resolution pixel, around a center given as a fraction of
    /// the frame.
    Scale {
        scale: f32,
        center: [f32; 2],
    },
}

/// Where a frame's pixels belong.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    /// A stand-in, the thumbnail or embedded preview, fitted to the viewport.
    Fit,
    /// The window at `(x, y)` of the whole picture rendered `frame` big. A draft's frame
    /// is about half the view's, rounded, so each axis scales by its own ratio.
    At { frame: (u32, u32), x: u32, y: u32 },
}

/// What the viewer shows of the frame at its current zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub scale: f32,
    pub frame: (u32, u32),
    pub window: Window,
    /// Where the window's top-left corner sits in the viewport.
    pub offset: (f32, f32),
}

/// The fit scale never enlarges past 1:1.
pub fn fit_scale(full: (u32, u32), viewport: (f32, f32)) -> f32 {
    if full.0 == 0 || full.1 == 0 {
        return 1.0;
    }
    (viewport.0 / full.0 as f32)
        .min(viewport.1 / full.1 as f32)
        .min(1.0)
}

pub fn view(zoom: Zoom, full: (u32, u32), viewport: (f32, f32)) -> View {
    let (scale, center) = match zoom {
        Zoom::Fit => (fit_scale(full, viewport), [0.5, 0.5]),
        Zoom::Scale { scale, center } => (scale, center),
    };
    let frame = (
        ((full.0 as f32 * scale).round() as u32).max(1),
        ((full.1 as f32 * scale).round() as u32).max(1),
    );
    let axis = |size: u32, port: f32, center: f32| {
        let span = (port.floor().max(1.0) as u32).min(size);
        let start = (center * size as f32 - span as f32 / 2.0).round();
        let start = start.clamp(0.0, (size - span) as f32) as u32;
        (start, span, (port - span as f32) / 2.0)
    };
    let (x, width, ox) = axis(frame.0, viewport.0, center[0]);
    let (y, height, oy) = axis(frame.1, viewport.1, center[1]);
    View {
        scale,
        frame,
        window: Window {
            x,
            y,
            width,
            height,
        },
        offset: (ox, oy),
    }
}

impl View {
    /// The point under `cursor` (viewport pixels) as a fraction of the frame, if the
    /// frame is there.
    pub fn point(&self, cursor: (f32, f32)) -> Option<[f32; 2]> {
        let x = (cursor.0 - self.offset.0 + self.window.x as f32) / self.frame.0 as f32;
        let y = (cursor.1 - self.offset.1 + self.window.y as f32) / self.frame.1 as f32;
        ((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)).then_some([x, y])
    }

    /// Where a frame with this placement and size lands in the viewport.
    pub fn rect(&self, placement: Placement, size: (u32, u32), viewport: (f32, f32)) -> Rectangle {
        match placement {
            Placement::Fit => fit_rect(size, viewport),
            Placement::At { frame, x, y } => {
                let kx = self.frame.0 as f32 / frame.0 as f32;
                let ky = self.frame.1 as f32 / frame.1 as f32;
                Rectangle {
                    x: x as f32 * kx - self.window.x as f32 + self.offset.0,
                    y: y as f32 * ky - self.window.y as f32 + self.offset.1,
                    width: size.0 as f32 * kx,
                    height: size.1 as f32 * ky,
                }
            }
        }
    }
}

/// A stand-in picture scaled to fill the viewport one way and centered the other.
pub fn fit_rect(size: (u32, u32), viewport: (f32, f32)) -> Rectangle {
    let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
    let k = (viewport.0 / w).min(viewport.1 / h);
    let (dw, dh) = (w * k, h * k);
    Rectangle {
        x: (viewport.0 - dw) / 2.0,
        y: (viewport.1 - dh) / 2.0,
        width: dw,
        height: dh,
    }
}

/// `zoom` scaled by `factor`, keeping the point under `cursor` where it is. Zooming out
/// past the fit scale snaps to fit.
pub fn zoom_at(
    zoom: Zoom,
    factor: f32,
    cursor: (f32, f32),
    full: (u32, u32),
    viewport: (f32, f32),
) -> Zoom {
    let before = view(zoom, full, viewport);
    let fit = fit_scale(full, viewport);
    let scale = (before.scale * factor).min(MAX_SCALE);
    if scale <= fit * 1.0001 {
        return Zoom::Fit;
    }
    let under = [
        ((cursor.0 - before.offset.0 + before.window.x as f32) / before.frame.0 as f32)
            .clamp(0.0, 1.0),
        ((cursor.1 - before.offset.1 + before.window.y as f32) / before.frame.1 as f32)
            .clamp(0.0, 1.0),
    ];
    scaled(scale, under, cursor, full, viewport)
}

/// A zoom at `scale` that puts the frame point `under` (a fraction) at `cursor`.
fn scaled(
    scale: f32,
    under: [f32; 2],
    cursor: (f32, f32),
    full: (u32, u32),
    viewport: (f32, f32),
) -> Zoom {
    let frame = (full.0 as f32 * scale, full.1 as f32 * scale);
    let span = (frame.0.min(viewport.0), frame.1.min(viewport.1));
    let offset = ((viewport.0 - span.0) / 2.0, (viewport.1 - span.1) / 2.0);
    let center = [
        (under[0] * frame.0 - (cursor.0 - offset.0) + span.0 / 2.0) / frame.0,
        (under[1] * frame.1 - (cursor.1 - offset.1) + span.1 / 2.0) / frame.1,
    ];
    settle(Zoom::Scale { scale, center }, full, viewport)
}

/// A fixed zoom (100%, 200%) around the center of what is on screen now.
pub fn zoom_to(zoom: Zoom, scale: f32, full: (u32, u32), viewport: (f32, f32)) -> Zoom {
    let middle = (viewport.0 / 2.0, viewport.1 / 2.0);
    let now = view(zoom, full, viewport);
    let under = now.point(middle).unwrap_or([0.5, 0.5]);
    scaled(scale.min(MAX_SCALE), under, middle, full, viewport)
}

/// Moves the image by `delta` viewport pixels, as dragging it does.
pub fn pan(zoom: Zoom, delta: (f32, f32), full: (u32, u32), viewport: (f32, f32)) -> Zoom {
    match zoom {
        Zoom::Fit => Zoom::Fit,
        Zoom::Scale { scale, center } => {
            let frame = (full.0 as f32 * scale, full.1 as f32 * scale);
            let center = [center[0] - delta.0 / frame.0, center[1] - delta.1 / frame.1];
            settle(Zoom::Scale { scale, center }, full, viewport)
        }
    }
}

/// Stores the center the view actually shows, so panning past an edge does not build up
/// distance that must be dragged back before the image moves.
fn settle(zoom: Zoom, full: (u32, u32), viewport: (f32, f32)) -> Zoom {
    match zoom {
        Zoom::Fit => Zoom::Fit,
        Zoom::Scale { scale, .. } => {
            let v = view(zoom, full, viewport);
            Zoom::Scale {
                scale,
                center: [
                    (v.window.x as f32 + v.window.width as f32 / 2.0) / v.frame.0 as f32,
                    (v.window.y as f32 + v.window.height as f32 / 2.0) / v.frame.1 as f32,
                ],
            }
        }
    }
}

/// What to render for a view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// The pyramid level to render from.
    pub level: usize,
    pub frame: (u32, u32),
    pub window: Window,
    pub placement: Placement,
}

/// The smallest pyramid level that still covers the frame, and the frame and window at
/// the quality asked for. `levels` are the pyramid's sizes, largest first.
pub fn plan(levels: &[(u32, u32)], edits: &EditParams, view: &View, quality: Quality) -> Plan {
    let (frame, window) = match quality {
        Quality::Full => (view.frame, view.window),
        Quality::Draft => {
            let d = DRAFT_DIVISOR;
            let frame = (
                ((view.frame.0 as f32 / d).round() as u32).max(1),
                ((view.frame.1 as f32 / d).round() as u32).max(1),
            );
            // Start rounded down and end rounded up, so the draft covers the whole window.
            let span = |start: u32, len: u32, size: u32| {
                let from = ((start as f32 / d) as u32).min(size - 1);
                let to = (((start + len) as f32 / d).ceil() as u32).clamp(from + 1, size);
                (from, to - from)
            };
            let (x, width) = span(view.window.x, view.window.width, frame.0);
            let (y, height) = span(view.window.y, view.window.height, frame.1);
            (
                frame,
                Window {
                    x,
                    y,
                    width,
                    height,
                },
            )
        }
    };
    let level = (0..levels.len())
        .rev()
        .find(|&i| {
            let (w, h) = frame_size(levels[i].0, levels[i].1, edits, OutputSpec::Full);
            w >= frame.0 && h >= frame.1
        })
        .unwrap_or(0);
    Plan {
        level,
        frame,
        window,
        placement: Placement::At {
            frame,
            x: window.x,
            y: window.y,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewer::WHEEL_STEP;

    const PORT: (f32, f32) = (1000.0, 800.0);
    const FULL: (u32, u32) = (9504, 6336);

    #[test]
    fn fit_shows_the_whole_frame_centered_and_never_enlarges() {
        let v = view(Zoom::Fit, FULL, PORT);
        assert!((v.scale - 1000.0 / 9504.0).abs() < 1e-6);
        assert_eq!(v.frame, (1000, 667));
        assert_eq!(v.window, Window::whole(1000, 667));
        assert_eq!(v.offset, (0.0, 66.5));
        let small = view(Zoom::Fit, (400, 300), PORT);
        assert_eq!(small.scale, 1.0);
        assert_eq!(small.window, Window::whole(400, 300));
        assert_eq!(small.offset, (300.0, 250.0));
    }

    #[test]
    fn a_zoomed_view_shows_the_window_around_its_center_inside_the_frame() {
        let v = view(
            Zoom::Scale {
                scale: 1.0,
                center: [0.5, 0.5],
            },
            FULL,
            PORT,
        );
        assert_eq!(v.frame, FULL);
        assert_eq!(
            v.window,
            Window {
                x: 4252,
                y: 2768,
                width: 1000,
                height: 800
            }
        );
        let corner = view(
            Zoom::Scale {
                scale: 1.0,
                center: [-3.0, 9.0],
            },
            FULL,
            PORT,
        );
        assert_eq!((corner.window.x, corner.window.y), (0, 6336 - 800));
    }

    #[test]
    fn wheel_zoom_keeps_the_point_under_the_cursor() {
        let cursor = (700.0, 200.0);
        let mut zoom = Zoom::Fit;
        for _ in 0..12 {
            let before = view(zoom, FULL, PORT);
            let under = before.point(cursor).unwrap();
            zoom = zoom_at(zoom, WHEEL_STEP, cursor, FULL, PORT);
            let v = view(zoom, FULL, PORT);
            let now = v.point(cursor).unwrap();
            // An axis the frame does not fill stays centered instead.
            let port = [PORT.0, PORT.1];
            for axis in 0..2 {
                let size = [v.frame.0, v.frame.1][axis] as f32;
                let was = [before.frame.0, before.frame.1][axis] as f32;
                if size > port[axis] && was > port[axis] {
                    assert!(
                        (now[axis] - under[axis]).abs() < 1.5 / size,
                        "{under:?} moved to {now:?} at scale {}",
                        v.scale
                    );
                }
            }
        }
        for _ in 0..40 {
            zoom = zoom_at(zoom, 1.0 / WHEEL_STEP, cursor, FULL, PORT);
        }
        assert_eq!(zoom, Zoom::Fit, "zooming out far enough returns to fit");
        let mut big = Zoom::Fit;
        for _ in 0..80 {
            big = zoom_at(big, WHEEL_STEP, cursor, FULL, PORT);
        }
        assert_eq!(view(big, FULL, PORT).scale, MAX_SCALE);
    }

    #[test]
    fn zoom_to_keeps_the_middle_of_the_screen() {
        let z = zoom_to(Zoom::Fit, 1.0, FULL, PORT);
        let v = view(z, FULL, PORT);
        assert_eq!(v.scale, 1.0);
        let middle = v.point((500.0, 400.0)).unwrap();
        assert!((middle[0] - 0.5).abs() < 1e-3 && (middle[1] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn panning_moves_the_window_and_stops_at_the_edges() {
        let start = Zoom::Scale {
            scale: 1.0,
            center: [0.5, 0.5],
        };
        let moved = pan(start, (100.0, -50.0), FULL, PORT);
        let (a, b) = (view(start, FULL, PORT), view(moved, FULL, PORT));
        assert_eq!(b.window.x, a.window.x - 100);
        assert_eq!(b.window.y, a.window.y + 50);
        let far = pan(start, (1e6, 0.0), FULL, PORT);
        assert_eq!(view(far, FULL, PORT).window.x, 0);
        let back = pan(far, (-10.0, 0.0), FULL, PORT);
        assert_eq!(
            view(back, FULL, PORT).window.x,
            10,
            "no dead distance builds up past the edge"
        );
        assert_eq!(pan(Zoom::Fit, (5.0, 5.0), FULL, PORT), Zoom::Fit);
    }

    #[test]
    fn frames_land_where_their_placement_says() {
        let v = view(Zoom::Fit, FULL, PORT);
        let full = v.rect(
            Placement::At {
                frame: v.frame,
                x: 0,
                y: 0,
            },
            v.frame,
            PORT,
        );
        assert_eq!(
            full,
            Rectangle::new((0.0, 66.5).into(), (1000.0, 667.0).into())
        );
        let draft = v.rect(
            Placement::At {
                frame: (500, 334),
                x: 0,
                y: 0,
            },
            (500, 334),
            PORT,
        );
        assert_eq!(draft, full, "a half-size draft is stretched to fill");
        let preview = v.rect(Placement::Fit, (1616, 1080), PORT);
        assert!((preview.width - 1000.0).abs() < 1e-3);
        assert!((preview.y - (800.0 - 1080.0 * 1000.0 / 1616.0) / 2.0).abs() < 1e-3);
        let zoomed = view(
            Zoom::Scale {
                scale: 1.0,
                center: [0.5, 0.5],
            },
            FULL,
            PORT,
        );
        let stale = zoomed.rect(
            Placement::At {
                frame: zoomed.frame,
                x: zoomed.window.x + 10,
                y: zoomed.window.y,
            },
            (1000, 800),
            PORT,
        );
        assert_eq!(
            (stale.x, stale.y),
            (10.0, 0.0),
            "an older pan shows shifted"
        );
    }

    fn levels() -> Vec<(u32, u32)> {
        vec![(9504, 6336), (4752, 3168), (2376, 1584), (1188, 792)]
    }

    #[test]
    fn a_draft_frame_lands_exactly_on_the_full_frame() {
        let edits = EditParams::default();
        let zooms = [
            Zoom::Fit,
            Zoom::Scale {
                scale: 0.33375,
                center: [0.71, 0.29],
            },
        ];
        for zoom in zooms {
            let v = view(zoom, FULL, PORT);
            assert!(v.frame.1 % 2 == 1, "an odd frame side: {:?}", v.frame);
            for quality in [Quality::Full, Quality::Draft] {
                let p = plan(&levels(), &edits, &v, quality);
                let size = (p.window.width, p.window.height);
                let rect = v.rect(p.placement, size, PORT);
                let at = |x: u32, y: u32| {
                    (
                        rect.x + (x as f32 - p.window.x as f32) * rect.width / size.0 as f32,
                        rect.y + (y as f32 - p.window.y as f32) * rect.height / size.1 as f32,
                    )
                };
                let start = (
                    v.offset.0 - v.window.x as f32,
                    v.offset.1 - v.window.y as f32,
                );
                let end = (start.0 + v.frame.0 as f32, start.1 + v.frame.1 as f32);
                for (got, want) in [(at(0, 0), start), (at(p.frame.0, p.frame.1), end)] {
                    assert!(
                        (got.0 - want.0).abs() < 1e-2 && (got.1 - want.1).abs() < 1e-2,
                        "{zoom:?} {quality:?}: {got:?} should be {want:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_draft_covers_every_viewport_pixel_the_full_window_shows() {
        let edits = EditParams::default();
        for port in [PORT, (999.0, 801.0)] {
            for i in 0..60 {
                let center = [0.5 + i as f32 * 1e-4, 0.5 + i as f32 * 7e-5];
                let v = view(Zoom::Scale { scale: 1.0, center }, FULL, port);
                let p = plan(&levels(), &edits, &v, Quality::Draft);
                let rect = v.rect(p.placement, (p.window.width, p.window.height), port);
                let shown = (
                    v.offset.0,
                    v.offset.1,
                    v.offset.0 + v.window.width as f32,
                    v.offset.1 + v.window.height as f32,
                );
                assert!(
                    rect.x <= shown.0 + 1e-3
                        && rect.y <= shown.1 + 1e-3
                        && rect.x + rect.width >= shown.2 - 1e-3
                        && rect.y + rect.height >= shown.3 - 1e-3,
                    "{:?} drafted as {:?} lands at {rect:?}, short of {shown:?}",
                    v.window,
                    p.window
                );
            }
        }
    }

    #[test]
    fn plans_take_the_smallest_level_that_covers_the_frame() {
        let edits = EditParams::default();
        let fit = view(Zoom::Fit, FULL, (2200.0, 1500.0));
        let full = plan(&levels(), &edits, &fit, Quality::Full);
        assert_eq!(full.level, 2);
        assert_eq!(full.frame, fit.frame);
        assert_eq!(full.window, fit.window);
        let draft = plan(&levels(), &edits, &fit, Quality::Draft);
        assert_eq!(draft.level, 3);
        assert_eq!(fit.frame, (2200, 1467));
        assert_eq!(draft.frame, (1100, 734));
        assert_eq!(draft.window, Window::whole(1100, 734));
        assert_eq!(
            draft.placement,
            Placement::At {
                frame: (1100, 734),
                x: 0,
                y: 0
            }
        );
        let one = view(
            Zoom::Scale {
                scale: 1.0,
                center: [0.5, 0.5],
            },
            FULL,
            (2200.0, 1500.0),
        );
        assert_eq!(plan(&levels(), &edits, &one, Quality::Full).level, 0);
        assert_eq!(plan(&levels(), &edits, &one, Quality::Draft).level, 1);
    }

    #[test]
    fn a_crop_needs_a_bigger_level_for_the_same_frame() {
        let mut edits = EditParams::default();
        edits.geometry.enabled = true;
        edits.geometry.params.crop = Some(crema_core::CropRect {
            x: 0.25,
            y: 0.25,
            width: 0.5,
            height: 0.5,
        });
        let full = frame_size(9504, 6336, &edits, OutputSpec::Full);
        assert_eq!(full, (4752, 3168));
        let v = view(Zoom::Fit, full, (2200.0, 1500.0));
        assert_eq!(plan(&levels(), &edits, &v, Quality::Full).level, 1);
    }
}
