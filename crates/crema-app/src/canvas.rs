//! The viewer's three drawn widgets: the image stage, the histogram, and the curve editor.
//! Each turns mouse input into `Message`s and leaves every decision to `App::update`.

use crema_core::CurvePoint;
use crema_pipeline::Histogram;
use iced::mouse::{self, Button, Cursor, ScrollDelta};
use iced::widget::canvas::{Action, Event, Frame, Geometry, Image, Path, Program, Stroke};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme};

use crate::app::Message;
use crate::viewer::{Channel, Pointer};

/// The picture, with the clipping overlay on top when it is on.
pub struct Stage<'a> {
    pub image: Option<(&'a iced::widget::image::Handle, Rectangle)>,
    pub overlay: Option<&'a iced::widget::image::Handle>,
    pub picking: bool,
    pub zoomed: bool,
}

impl Program<Message> for Stage<'_> {
    /// Whether the left button went down over the stage and is still down.
    type State = bool;

    fn update(
        &self,
        pressed: &mut bool,
        event: &Event,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Option<Action<Message>> {
        let relative = |p: Point| (p.x - bounds.x, p.y - bounds.y);
        let pointer = match event {
            Event::Mouse(mouse::Event::ButtonPressed(Button::Left)) => {
                let p = cursor.position_over(bounds)?;
                *pressed = true;
                let (x, y) = relative(p);
                Pointer::Pressed(x, y)
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if *pressed => {
                let (x, y) = relative(*position);
                Pointer::Moved(x, y)
            }
            Event::Mouse(mouse::Event::ButtonReleased(Button::Left)) if *pressed => {
                *pressed = false;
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
            _ => return None,
        };
        Some(Action::publish(Message::Pointer(pointer)).and_capture())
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
        if let Some((handle, rect)) = self.image {
            frame.draw_image(rect, Image::new(handle.clone()));
            if let Some(overlay) = self.overlay {
                frame.draw_image(rect, Image::new(overlay.clone()));
            }
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        pressed: &bool,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> mouse::Interaction {
        if !cursor.is_over(bounds) {
            mouse::Interaction::default()
        } else if self.picking {
            mouse::Interaction::Crosshair
        } else if self.zoomed && *pressed {
            mouse::Interaction::Grabbing
        } else if self.zoomed {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::default()
        }
    }
}

const CHANNEL_COLORS: [Color; 3] = [
    Color::from_rgba(0.95, 0.25, 0.25, 0.65),
    Color::from_rgba(0.3, 0.85, 0.35, 0.65),
    Color::from_rgba(0.3, 0.5, 1.0, 0.65),
];

/// RGB histogram, each channel a filled area scaled to the tallest bin of the shown ones.
pub struct HistogramChart<'a> {
    pub histogram: Option<&'a Histogram>,
    pub channels: [bool; 3],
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
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill_rectangle(
            Point::ORIGIN,
            bounds.size(),
            Color::from_rgb8(0x18, 0x18, 0x1a),
        );
        if let Some(histogram) = self.histogram {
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
        }
        vec![frame.into_geometry()]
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
