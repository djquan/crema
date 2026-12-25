//! The viewer's three drawn widgets: the image stage, the histogram, and the curve editor.
//! Each turns mouse input into `Message`s and leaves every decision to `App::update`.

use std::cell::Cell;

use crema_core::CurvePoint;
use crema_pipeline::Histogram;
use crema_pipeline::crop::Handle;
use iced::mouse::{self, Button, Cursor, Interaction, ScrollDelta};
use iced::widget::canvas::{
    Action, Cache, Event, Fill, Frame, Geometry, Image, LineDash, Path, Program, Stroke, fill,
};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme, Vector};

use crate::app::Message;
use crate::compare::Pane;
use crate::crop::{Grip, Guides, grip_at, handle_point};
use crate::mask::{self, Outline};
use crate::spot::Circles;
use crate::viewer::{Channel, Pointer};

/// The picture.
pub struct Stage<'a> {
    pub image: Option<(&'a iced::widget::image::Handle, Rectangle)>,
    pub tool: Tool,
    /// Which side of compare this stage is, if it is one.
    pub pane: Option<Pane>,
}

/// What a press on the stage does, and so the shape the pointer takes over it.
#[derive(Clone, Debug, PartialEq)]
pub enum Tool {
    /// Pans, once there is more picture than room.
    Pan {
        zoomed: bool,
    },
    Pick,
    /// Holds the crop, drawn as this rectangle.
    Crop(Rectangle),
    /// Holds a mask's handles, and pans beside them.
    Mask {
        handles: Vec<Point>,
        zoomed: bool,
    },
    Paint,
    /// Holds the spots' circles, and makes a spot beside them.
    Spots(Vec<(Point, f32)>),
}

impl Tool {
    fn shape(&self, at: Point, pressed: bool) -> Interaction {
        let held = |held: bool| match (held, pressed) {
            (false, _) => Interaction::default(),
            (true, true) => Interaction::Grabbing,
            (true, false) => Interaction::Grab,
        };
        match self {
            Tool::Pick | Tool::Paint => Interaction::Crosshair,
            Tool::Pan { zoomed } => held(*zoomed),
            Tool::Mask { handles, zoomed } => {
                held(*zoomed || handles.iter().any(|h| h.distance(at) <= mask::REACH))
            }
            Tool::Spots(circles) if circles.iter().any(|(c, r)| c.distance(at) <= *r) => held(true),
            Tool::Spots(_) => Interaction::Crosshair,
            Tool::Crop(rect) => match grip_at(*rect, (at.x, at.y)) {
                Grip::Handle(Handle::TopLeft | Handle::BottomRight) => {
                    Interaction::ResizingDiagonallyDown
                }
                Grip::Handle(Handle::TopRight | Handle::BottomLeft) => {
                    Interaction::ResizingDiagonallyUp
                }
                Grip::Handle(Handle::Left | Handle::Right) => Interaction::ResizingHorizontally,
                Grip::Handle(Handle::Top | Handle::Bottom) => Interaction::ResizingVertically,
                Grip::Move if pressed => Interaction::Grabbing,
                Grip::Move => Interaction::Grab,
                Grip::Rotate => Interaction::Crosshair,
            },
        }
    }
}

/// The crop tool's rectangle over the picture, in logical pixels from the stage's corner.
/// A canvas of its own stacked over the stage: iced draws a frame's images above its
/// shapes, so drawn into the stage's frame it would sit under the picture. It must not
/// shape the pointer, which is the stage's to do: iced takes the mouse away from every
/// layer under one that does.
#[derive(Clone, Copy, PartialEq)]
pub struct CropOverlay {
    pub rect: Rectangle,
    /// The tilted picture's corners. Past them is empty canvas, drawn in a tone of its
    /// own so it never reads as shaded picture.
    pub picture: [Point; 4],
    pub guides: Guides,
    pub pressed: bool,
}

/// Empty canvas around a straightened picture: lighter than any shaded picture.
const EMPTY_CANVAS: Color = Color::from_rgb(0.2, 0.2, 0.22);
const DOT_RADIUS: f32 = 4.5;

/// Where a handle's dot is drawn: on the crop's border, moved in just far enough to draw
/// whole when that border lies on the stage's edge, as it does at Fit.
fn dot_center(rect: Rectangle, handle: Handle, size: Size) -> Point {
    let (x, y) = handle_point(rect, handle);
    let reach = DOT_RADIUS + 1.0;
    let keep = |v: f32, len: f32| v.clamp(reach, (len - reach).max(reach));
    Point::new(keep(x, size.width), keep(y, size.height))
}

fn draw_dot(frame: &mut Frame, center: Point) {
    let dot = Path::circle(center, DOT_RADIUS);
    frame.fill(&dot, Color::WHITE);
    frame.stroke(
        &dot,
        Stroke::default()
            .with_color(Color::from_rgba(0.0, 0.0, 0.0, 0.6))
            .with_width(1.0),
    );
}

impl CropOverlay {
    /// Shades what the crop leaves out, then draws its guides, border, and handles.
    fn paint(&self, frame: &mut Frame, size: Size) {
        let r = self.rect;
        let shade = Path::new(|p| {
            p.rectangle(Point::ORIGIN, size);
            p.rectangle(r.position(), r.size());
        });
        let alpha = if self.pressed { 0.45 } else { 0.62 };
        frame.fill(
            &shade,
            Fill {
                style: fill::Style::Solid(Color::from_rgba(0.06, 0.06, 0.07, alpha)),
                rule: fill::Rule::EvenOdd,
            },
        );
        let empty = Path::new(|p| {
            p.rectangle(Point::ORIGIN, size);
            p.move_to(self.picture[0]);
            for &corner in &self.picture[1..] {
                p.line_to(corner);
            }
            p.close();
        });
        frame.fill(
            &empty,
            Fill {
                style: fill::Style::Solid(EMPTY_CANVAS),
                rule: fill::Rule::EvenOdd,
            },
        );
        let guide = Stroke::default()
            .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.45))
            .with_width(1.0);
        for t in self.guides.lines() {
            let x = r.x + r.width * t;
            let y = r.y + r.height * t;
            frame.stroke(
                &Path::line(Point::new(x, r.y), Point::new(x, r.y + r.height)),
                guide,
            );
            frame.stroke(
                &Path::line(Point::new(r.x, y), Point::new(r.x + r.width, y)),
                guide,
            );
        }
        frame.stroke(
            &Path::rectangle(r.position(), r.size()),
            Stroke::default().with_color(Color::WHITE).with_width(1.0),
        );
        for handle in Handle::ALL {
            draw_dot(frame, dot_center(r, handle, size));
        }
    }
}

/// One damage region for the whole overlay. Otherwise the software renderer
/// repaints the picture under each changed handle as well as under the shade.
#[derive(Default)]
pub struct CropLayer {
    overlay: Cell<Option<CropOverlay>>,
    cache: Cache,
}

impl Program<Message> for CropOverlay {
    type State = CropLayer;

    fn draw(
        &self,
        state: &CropLayer,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<Geometry> {
        if state.overlay.replace(Some(*self)) != Some(*self) {
            state.cache.clear();
        }
        vec![state.cache.draw(renderer, bounds.size(), |frame| {
            self.paint(frame, bounds.size());
        })]
    }
}

/// The selected mask's outline over the picture, or the brush under the pointer. As the
/// crop's, it must not shape the pointer.
pub enum MaskOverlay {
    Shape(Outline),
    /// The brush's radius and the part of it at full strength, and whether it erases.
    Brush {
        radius: f32,
        core: f32,
        erase: bool,
    },
}

/// A line that shows on light and on dark.
fn draw_line(frame: &mut Frame, path: &Path, alpha: f32, dashes: &[f32]) {
    for (color, width) in [(Color::BLACK, 3.0), (Color::WHITE, 1.2)] {
        let color = Color {
            a: alpha * if width > 2.0 { 0.35 } else { 1.0 },
            ..color
        };
        let stroke = Stroke {
            line_dash: LineDash {
                segments: dashes,
                offset: 0,
            },
            ..Stroke::default().with_color(color).with_width(width)
        };
        frame.stroke(path, stroke);
    }
}

impl MaskOverlay {
    fn paint(&self, frame: &mut Frame, at: Option<Point>) {
        let line = |frame: &mut Frame, path: &Path, alpha: f32| draw_line(frame, path, alpha, &[]);
        match self {
            MaskOverlay::Shape(outline) => {
                for (points, alpha) in &outline.lines {
                    let path = Path::new(|p| {
                        for (i, &(x, y)) in points.iter().enumerate() {
                            match i {
                                0 => p.move_to(Point::new(x, y)),
                                _ => p.line_to(Point::new(x, y)),
                            }
                        }
                    });
                    line(frame, &path, *alpha);
                }
                for &(x, y) in &outline.dots {
                    draw_dot(frame, Point::new(x, y));
                }
            }
            MaskOverlay::Brush {
                radius,
                core,
                erase,
            } => {
                let Some(at) = at else {
                    return;
                };
                line(frame, &Path::circle(at, *radius), 0.9);
                line(frame, &Path::circle(at, *core), 0.45);
                let arm = 4.0;
                let across = Path::line(at - Vector::new(arm, 0.0), at + Vector::new(arm, 0.0));
                line(frame, &across, 0.9);
                if !erase {
                    let down = Path::line(at - Vector::new(0.0, arm), at + Vector::new(0.0, arm));
                    line(frame, &down, 0.9);
                }
            }
        }
    }
}

impl Program<Message> for MaskOverlay {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        self.paint(&mut frame, cursor.position_in(bounds));
        vec![frame.into_geometry()]
    }
}

/// The spots' circles, the selected one's source, and the next spot under the pointer. As
/// the crop's, it must not shape the pointer.
pub struct SpotOverlay {
    /// Each spot's circles, and whether it is the selected one.
    pub circles: Vec<(Circles, bool)>,
    /// The next spot's radius.
    pub radius: f32,
}

impl SpotOverlay {
    /// Every circle a press grabs: its middle and how far from it.
    pub fn grips(&self) -> Vec<(Point, f32)> {
        let held = self.circles.iter().flat_map(|(c, selected)| {
            let source = c.source.filter(|_| *selected);
            let reach = c.reach();
            [Some(c.place), source]
                .into_iter()
                .flatten()
                .map(move |(x, y)| (Point::new(x, y), reach))
        });
        held.collect()
    }

    fn paint(&self, frame: &mut Frame, at: Option<Point>) {
        let point = |(x, y): (f32, f32)| Point::new(x, y);
        for (c, selected) in &self.circles {
            let place = Path::circle(point(c.place), c.radius);
            if !selected {
                draw_line(frame, &place, 0.5, &[]);
                continue;
            }
            draw_line(frame, &place, 1.0, &[]);
            let Some(source) = c.source.map(point) else {
                continue;
            };
            draw_line(frame, &Path::circle(source, c.radius), 1.0, &[4.0, 3.0]);
            let across = source - point(c.place);
            let length = across.x.hypot(across.y);
            if length > 2.0 * c.radius {
                let rim = across * (c.radius / length);
                let link = Path::line(point(c.place) + rim, source - rim);
                draw_line(frame, &link, 0.6, &[]);
            }
        }
        let Some(at) = at else {
            return;
        };
        let grips = self.grips();
        if !grips
            .iter()
            .any(|(center, reach)| center.distance(at) <= *reach)
        {
            draw_line(frame, &Path::circle(at, self.radius), 0.8, &[]);
        }
    }
}

impl Program<Message> for SpotOverlay {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        self.paint(&mut frame, cursor.position_in(bounds));
        vec![frame.into_geometry()]
    }
}

impl Program<Message> for Stage<'_> {
    /// The button that went down over the stage and is still down.
    type State = Option<Button>;

    fn update(
        &self,
        pressed: &mut Option<Button>,
        event: &Event,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Option<Action<Message>> {
        let relative = |p: Point| (p.x - bounds.x, p.y - bounds.y);
        let pointer = match event {
            Event::Mouse(mouse::Event::ButtonPressed(button @ (Button::Left | Button::Middle)))
                if pressed.is_none_or(|held| held == *button) =>
            {
                let p = cursor.position_over(bounds)?;
                *pressed = Some(*button);
                let (x, y) = relative(p);
                match button {
                    Button::Middle => Pointer::Grabbed(x, y),
                    _ => Pointer::Pressed(x, y),
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if pressed.is_some() => {
                let (x, y) = relative(*position);
                Pointer::Moved(x, y)
            }
            Event::Mouse(mouse::Event::ButtonReleased(button)) if *pressed == Some(*button) => {
                *pressed = None;
                Pointer::Released
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let p = cursor.position_over(bounds)?;
                let lines = match delta {
                    ScrollDelta::Lines { y, .. } => *y,
                    ScrollDelta::Pixels { y, .. } => *y / 40.0,
                };
                let (x, y) = relative(p);
                Pointer::Wheel(lines, x, y)
            }
            Event::Mouse(mouse::Event::CursorMoved { .. })
                if matches!(self.tool, Tool::Paint | Tool::Spots(_)) =>
            {
                return Some(Action::request_redraw());
            }
            _ => return None,
        };
        let message = match self.pane {
            Some(pane) => Message::PanePointer(pane, pointer),
            None => Message::Pointer(pointer),
        };
        Some(Action::publish(message).and_capture())
    }

    fn draw(
        &self,
        _pressed: &Option<Button>,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        if let Some((handle, rect)) = self.image {
            frame.draw_image(rect, Image::new(handle.clone()));
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        pressed: &Option<Button>,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Interaction {
        if *pressed == Some(Button::Middle) {
            return Interaction::Grabbing;
        }
        cursor
            .position_in(bounds)
            .map(|at| self.tool.shape(at, pressed.is_some()))
            .unwrap_or_default()
    }
}

const CHANNEL_COLORS: [Color; 3] = [
    Color::from_rgba(0.95, 0.25, 0.25, 0.65),
    Color::from_rgba(0.3, 0.85, 0.35, 0.65),
    Color::from_rgba(0.3, 0.5, 1.0, 0.65),
];

/// RGB histogram, each channel a filled area scaled to the tallest bin of the shown ones.
/// Drawn once into `cache`; the viewer clears it when the histogram or channels change.
pub struct HistogramChart<'a> {
    pub histogram: Option<&'a Histogram>,
    pub channels: [bool; 3],
    pub cache: &'a Cache,
}

impl Program<Message> for HistogramChart<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<Geometry> {
        let chart = self.cache.draw(renderer, bounds.size(), |frame| {
            frame.fill_rectangle(
                Point::ORIGIN,
                bounds.size(),
                Color::from_rgb8(0x18, 0x18, 0x1a),
            );
            let Some(histogram) = self.histogram else {
                return;
            };
            // The end bins hold every clipped pixel; leaving them out of the scale keeps
            // the rest of the curve readable.
            let peak = (0..3)
                .filter(|&c| self.channels[c])
                .flat_map(|c| histogram.channels[c][1..255].iter().copied())
                .max()
                .unwrap_or(0)
                .max(1) as f32;
            let (w, h) = (bounds.width, bounds.height);
            for c in (0..3).filter(|&c| self.channels[c]) {
                let bins = &histogram.channels[c];
                let area = Path::new(|p| {
                    p.move_to(Point::new(0.0, h));
                    for (i, &count) in bins.iter().enumerate() {
                        let x = i as f32 / 255.0 * w;
                        let y = h - (count as f32 / peak).min(1.0) * (h - 2.0);
                        p.line_to(Point::new(x, y));
                    }
                    p.line_to(Point::new(w, h));
                    p.close();
                });
                frame.fill(&area, CHANNEL_COLORS[c]);
            }
        });
        vec![chart]
    }
}

/// The curve of one channel with its points; press to grab or add a point, drag to move
/// it, right-click to remove it.
pub struct CurveEditor {
    pub points: Vec<CurvePoint>,
    /// The curve as the pipeline applies it, sampled evenly from 0 to 1.
    pub values: Vec<f32>,
    pub channel: Channel,
}

const CURVE_INSET: f32 = 6.0;

impl CurveEditor {
    fn to_curve(bounds: Rectangle, p: Point) -> [f32; 2] {
        let size = Size::new(
            bounds.width - 2.0 * CURVE_INSET,
            bounds.height - 2.0 * CURVE_INSET,
        );
        [
            ((p.x - bounds.x - CURVE_INSET) / size.width).clamp(0.0, 1.0),
            (1.0 - (p.y - bounds.y - CURVE_INSET) / size.height).clamp(0.0, 1.0),
        ]
    }
}

impl Program<Message> for CurveEditor {
    type State = bool;

    fn update(
        &self,
        pressed: &mut bool,
        event: &Event,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Option<Action<Message>> {
        let message = match event {
            Event::Mouse(mouse::Event::ButtonPressed(Button::Left)) => {
                let p = cursor.position_over(bounds)?;
                *pressed = true;
                Message::CurvePressed(Self::to_curve(bounds, p))
            }
            Event::Mouse(mouse::Event::ButtonPressed(Button::Right)) => {
                let p = cursor.position_over(bounds)?;
                Message::CurveRemove(Self::to_curve(bounds, p))
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if *pressed => {
                Message::CurveMoved(Self::to_curve(bounds, *position))
            }
            Event::Mouse(mouse::Event::ButtonReleased(Button::Left)) if *pressed => {
                *pressed = false;
                Message::CurveReleased
            }
            _ => return None,
        };
        Some(Action::publish(message).and_capture())
    }

    fn draw(
        &self,
        _pressed: &bool,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let (w, h) = (
            bounds.width - 2.0 * CURVE_INSET,
            bounds.height - 2.0 * CURVE_INSET,
        );
        let at = |x: f32, y: f32| Point::new(CURVE_INSET + x * w, CURVE_INSET + (1.0 - y) * h);
        frame.fill_rectangle(
            Point::ORIGIN,
            bounds.size(),
            Color::from_rgb8(0x18, 0x18, 0x1a),
        );
        let grid = Color::from_rgb8(0x38, 0x38, 0x3c);
        for i in 0..=4 {
            let t = i as f32 / 4.0;
            frame.stroke(
                &Path::line(at(t, 0.0), at(t, 1.0)),
                Stroke::default().with_color(grid),
            );
            frame.stroke(
                &Path::line(at(0.0, t), at(1.0, t)),
                Stroke::default().with_color(grid),
            );
        }
        let color = match self.channel {
            Channel::Rgb => Color::from_rgb8(0xe0, 0xe0, 0xe0),
            Channel::Red => Color::from_rgb8(0xf0, 0x50, 0x50),
            Channel::Green => Color::from_rgb8(0x60, 0xd0, 0x60),
            Channel::Blue => Color::from_rgb8(0x60, 0x90, 0xff),
        };
        let n = self.values.len().max(2) - 1;
        let curve = Path::new(|p| {
            for (i, v) in self.values.iter().enumerate() {
                let point = at(i as f32 / n as f32, *v);
                if i == 0 {
                    p.move_to(point);
                } else {
                    p.line_to(point);
                }
            }
        });
        frame.stroke(&curve, Stroke::default().with_color(color).with_width(1.5));
        for point in &self.points {
            frame.fill(&Path::circle(at(point.x, point.y), 4.0), color);
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_crop_overlay_follows_each_change_without_leaving_old_marks() {
        use iced::advanced::Renderer as _;
        use iced::advanced::graphics::geometry::Renderer as _;
        use iced::advanced::renderer::Headless;

        let mut renderer = crate::testing::renderer();
        let layer = CropLayer::default();
        let mut crop = CropOverlay {
            rect: Rectangle::new(Point::new(16.0, 12.0), Size::new(72.0, 48.0)),
            picture: [
                Point::ORIGIN,
                Point::new(120.0, 0.0),
                Point::new(120.0, 80.0),
                Point::new(0.0, 80.0),
            ],
            guides: Guides::Thirds,
            pressed: false,
        };
        let mut previous = Vec::new();
        let mut check = |crop: CropOverlay, width: u32| {
            let bounds = Rectangle::with_size(Size::new(width as f32, 80.0));
            let mut pixels = |state: &CropLayer| {
                renderer.reset(bounds);
                for shape in crop.draw(state, &renderer, &Theme::Dark, bounds, Cursor::Unavailable)
                {
                    renderer.draw_geometry(shape);
                }
                renderer.screenshot(Size::new(width, 80), 1.0, Color::from_rgb8(80, 90, 100))
            };
            let shown = pixels(&layer);
            assert!(shown != previous, "the change must be visible");
            assert!(shown == pixels(&layer), "redrawing changes nothing");
            assert!(shown == pixels(&CropLayer::default()), "stale overlay");
            previous = shown;
        };
        check(crop, 120);
        crop.pressed = true;
        check(crop, 120);
        crop.rect.x += 8.0;
        check(crop, 120);
        crop.guides = Guides::Grid;
        check(crop, 120);
        crop.picture[0].y = 10.0;
        check(crop, 120);
        check(crop, 140);
    }

    #[test]
    fn dots_on_a_crop_filling_the_stage_draw_whole() {
        let size = Size::new(800.0, 500.0);
        let full = Rectangle::new(Point::ORIGIN, size);
        for handle in Handle::ALL {
            let c = dot_center(full, handle, size);
            assert!(
                c.x - DOT_RADIUS >= 0.0
                    && c.y - DOT_RADIUS >= 0.0
                    && c.x + DOT_RADIUS <= size.width
                    && c.y + DOT_RADIUS <= size.height,
                "{handle:?} at {c:?}"
            );
        }
        let inside = Rectangle::new(Point::new(100.0, 80.0), Size::new(300.0, 200.0));
        for handle in Handle::ALL {
            let (x, y) = handle_point(inside, handle);
            assert_eq!(
                dot_center(inside, handle, size),
                Point::new(x, y),
                "{handle:?}: away from the edge a dot sits on the border"
            );
        }
    }
}
