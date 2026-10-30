//! The one-up viewer: left rail, image stage, edit or info panel, and filmstrip.

use crema_core::{Asset, Flag};
use crema_pipeline::curve_values;
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Row, Space, button, canvas, center, checkbox, column, container, image, mouse_area,
    row, scrollable, slider, stack, text,
};
use iced::{Alignment, Color, ContentFit, Element, Fill, Rectangle};

use crate::app::{App, FILM_H, Message, PANEL_W, RAIL_W, Thumb};
use crate::canvas::{CurveEditor, HistogramChart, Stage};
use crate::keymap::Action;
use crate::panel::{AspectChoice, BAND_HUES, BANDS, Knob, Section};
use crate::style;
use crate::widget::release_after_keys;
use crate::viewer::{
    Channel, Panel, Picker, Side, Source, Viewer, Zoom, ZoomTo, film_range, info_rows, shutter,
};

impl App {
    pub(super) fn viewer_page<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        column![
            row![self.rail(viewer), self.stage(viewer), self.panel(viewer)].height(Fill),
            self.filmstrip(viewer),
        ]
        .into()
    }

    fn rail(&self, viewer: &Viewer) -> Element<'_, Message> {
        let meta = self.library.meta(viewer.asset);
        let stars = meta.map_or(0, |m| m.rating.stars());
        let flag = meta.map_or(Flag::None, |m| m.flag);
        let star = |n: u8| {
            let lit = n <= stars;
            rail_button(
                if lit { "★" } else { "☆" },
                Message::Action(Action::Rate(if n == stars { 0 } else { n })),
                lit.then_some(style::PICK),
            )
        };
        let mut items: Vec<Element<'_, Message>> = vec![
            rail_button("＋", Message::Zoom(ZoomTo::In), None),
            rail_button("－", Message::Zoom(ZoomTo::Out), None),
            rail_button(
                "Fit",
                Message::Zoom(ZoomTo::Fit),
                (viewer.zoom == Zoom::Fit).then_some(style::ACCENT),
            ),
            rail_button("1:1", Message::Zoom(ZoomTo::Scale(1.0)), None),
            rail_button("2:1", Message::Zoom(ZoomTo::Scale(2.0)), None),
            Space::new().height(Fill).into(),
        ];
        items.extend((1..=5).map(star));
        items.push(rail_button(
            "⚑",
            Message::Action(Action::SetFlag(if flag == Flag::Picked {
                Flag::None
            } else {
                Flag::Picked
            })),
            (flag == Flag::Picked).then_some(style::PICK),
        ));
        items.push(rail_button(
            "✕",
            Message::Action(Action::SetFlag(if flag == Flag::Rejected {
                Flag::None
            } else {
                Flag::Rejected
            })),
            (flag == Flag::Rejected).then_some(style::REJECT),
        ));
        items.push(Space::new().height(Fill).into());
        items.push(rail_button(
            "◐",
            Message::ToggleClipping,
            viewer.clipping.then_some(style::ACCENT),
        ));
        if matches!(self.library.asset(viewer.asset), Some(Asset::Pair { .. })) {
            let label = match viewer.side {
                Side::Raw => "RAW",
                Side::Jpeg => "JPG",
            };
            items.push(rail_button(label, Message::ToggleSide, Some(style::ACCENT)));
        }
        container(
            Column::with_children(items)
                .spacing(4)
                .align_x(Alignment::Center),
        )
        .width(RAIL_W)
        .height(Fill)
        .padding([10, 2])
        .style(style::fill(style::CHROME))
        .into()
    }

    fn stage<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let k = self.scale_factor;
        let logical = |r: Rectangle| Rectangle {
            x: r.x / k,
            y: r.y / k,
            width: r.width / k,
            height: r.height / k,
        };
        let frame = viewer.frame.as_ref();
        let image = frame.zip(viewer.frame_rect(self.viewport()).map(logical));
        let stage = canvas(Stage {
            image: image.map(|(f, rect)| (&f.image, rect)),
            overlay: frame.and_then(|f| f.clip.as_ref()),
            picking: viewer.picker.is_some(),
            zoomed: viewer.zoom != Zoom::Fit,
        })
        .width(Fill)
        .height(Fill);
        let note = match (&viewer.source, viewer.before, viewer.picker) {
            (Source::Failed(reason), _, _) => Some(reason.clone()),
            (Source::Loading, _, _) => Some("Decoding…".to_string()),
            (_, true, _) => Some("Original".to_string()),
            (_, _, Some(Picker::WhiteBalance)) => Some("Click something grey".to_string()),
            (_, _, Some(Picker::HslBand)) => Some("Click a color".to_string()),
            _ => None,
        };
        let label: Element<'_, Message> = match note {
            Some(note) => container(
                container(text(note).size(11).color(style::BADGE_TEXT))
                    .padding([2, 8])
                    .style(style::badge(style::BADGE)),
            )
            .padding(10)
            .into(),
            None => Space::new().into(),
        };
        container(stack![stage, label])
            .width(Fill)
            .height(Fill)
            .clip(true)
            .style(style::fill(style::GRID_BG))
            .into()
    }

    fn panel<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let tab = |label: &'static str, panel: Panel| {
            button(text(label).size(12).center())
                .on_press(Message::Panel(panel))
                .width(Fill)
                .padding([3, 0])
                .style(style::segment(viewer.panel == panel))
        };
        let tabs = row![tab("Edit", Panel::Edit), tab("Info", Panel::Info)].spacing(2);
        let body = match viewer.panel {
            Panel::Edit => self.edit_panel(viewer),
            Panel::Info => self.info_panel(viewer),
        };
        container(column![tabs, body].spacing(8))
            .width(PANEL_W)
            .height(Fill)
            .padding(8)
            .style(style::fill(style::CHROME))
            .into()
    }

    fn info_panel<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let name = self
            .library
            .asset(viewer.asset)
            .map(|a| a.primary().name().to_string_lossy().into_owned())
            .unwrap_or_default();
        let rows: Element<'_, Message> = match &viewer.info {
            None => text("Reading…").size(12).color(style::MUTED).into(),
            Some(Err(reason)) => text(reason.clone()).size(12).color(style::REJECT).into(),
            Some(Ok(info)) => {
                Column::with_children(info_rows(&name, info).into_iter().map(|(label, value)| {
                    column![
                        text(label).size(10).color(style::MUTED),
                        text(value).size(12),
                    ]
                    .spacing(1)
                    .into()
                }))
                .spacing(8)
                .into()
            }
        };
        scrollable(container(rows).padding([4, 6]).width(Fill))
            .height(Fill)
            .into()
    }

    fn edit_panel<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let mut sections: Vec<Element<'_, Message>> = Vec::new();
        for section in Section::ALL {
            sections.push(self.section(viewer, section));
        }
        let accordion = scrollable(
            Column::with_children(sections)
                .spacing(3)
                .padding(iced::Padding::ZERO.right(6)),
        )
        .height(Fill);
        let footer = row![
            small_button("Copy", Some(Message::Action(Action::CopyEdits))),
            small_button(
                "Paste",
                self.clipboard
                    .as_ref()
                    .map(|_| Message::Action(Action::PasteEdits)),
            ),
            Space::new().width(Fill),
            small_button(
                "↶",
                viewer
                    .history()
                    .can_undo()
                    .then_some(Message::Action(Action::Undo)),
            ),
            small_button(
                "↷",
                viewer
                    .history()
                    .can_redo()
                    .then_some(Message::Action(Action::Redo)),
            ),
            small_button("Reset", viewer.editable().then_some(Message::ResetAll)),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        column![
            self.exposure_header(viewer),
            self.histogram(viewer),
            accordion,
            footer,
        ]
        .spacing(8)
        .into()
    }

    fn exposure_header(&self, viewer: &Viewer) -> Element<'_, Message> {
        let asset = self.library.asset(viewer.asset);
        let raw = asset.is_some_and(|a| a.primary().format().is_raw()) && viewer.side == Side::Raw;
        let mut parts: Vec<Element<'_, Message>> = vec![
            container(
                text(if raw { "RAW" } else { "JPEG" })
                    .size(10)
                    .color(style::BADGE_TEXT),
            )
            .padding([1, 4])
            .style(style::badge(style::BADGE))
            .into(),
        ];
        if let Some(exposure) = self
            .library
            .meta(viewer.asset)
            .and_then(|m| m.exposure.as_ref())
        {
            let facts = [
                exposure.exposure_time_s.map(shutter),
                exposure.iso.map(|iso| format!("ISO {iso}")),
                exposure.f_number.map(|f| format!("ƒ {f:.1}")),
                exposure.exposure_bias_ev.map(|ev| format!("{ev:+.1} ev")),
            ];
            parts.extend(
                facts
                    .into_iter()
                    .flatten()
                    .map(|fact| text(fact).size(11).wrapping(Wrapping::None).into()),
            );
        }
        container(
            Row::with_children(parts)
                .spacing(10)
                .align_y(Alignment::Center),
        )
        .padding([4, 6])
        .width(Fill)
        .style(style::fill(style::PANEL))
        .into()
    }

    fn histogram<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let chart = canvas(HistogramChart {
            histogram: viewer.frame.as_ref().and_then(|f| f.histogram.as_deref()),
            channels: viewer.histogram_channels,
        })
        .width(Fill)
        .height(84);
        let colors = [style::RED, style::GREEN, style::BLUE];
        let toggles = Row::with_children((0..3).map(|c| {
            button(Space::new().width(10).height(10))
                .on_press(Message::HistogramChannel(c))
                .padding(0)
                .style(style::swatch(colors[c], viewer.histogram_channels[c]))
                .into()
        }))
        .spacing(6);
        container(
            column![
                row![Space::new().width(Fill), toggles].align_y(Alignment::Center),
                chart
            ]
            .spacing(4),
        )
        .padding(6)
        .style(style::fill(style::PANEL))
        .into()
    }

    fn section<'a>(&'a self, viewer: &'a Viewer, section: Section) -> Element<'a, Message> {
        let edits = viewer.history().current();
        let open = viewer.expanded[section.index()];
        let editable = viewer.editable();
        let mut enable = checkbox(section.enabled(edits)).size(13);
        if editable {
            enable = enable.on_toggle(move |_| Message::ToggleSection(section));
        }
        let header = row![
            button(
                row![
                    text(if open { "▾" } else { "▸" })
                        .size(11)
                        .color(style::MUTED),
                    text(section.title()).size(12),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .on_press(Message::Expand(section))
            .width(Fill)
            .padding([4, 4])
            .style(style::flat),
            enable,
            small_button("↺", editable.then_some(Message::ResetSection(section))),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        let mut body: Vec<Element<'_, Message>> = vec![header.into()];
        if open {
            body.push(self.section_body(viewer, section));
        }
        container(Column::with_children(body).spacing(4))
            .padding([2, 4])
            .style(style::fill(style::PANEL))
            .into()
    }

    fn section_body<'a>(&'a self, viewer: &'a Viewer, section: Section) -> Element<'a, Message> {
        let edits = viewer.history().current();
        let editable = viewer.editable();
        let mut parts: Vec<Element<'_, Message>> = Vec::new();
        match section {
            Section::Crop => {
                parts.push(
                    row![
                        small_button(
                            "⟲ Left",
                            editable.then_some(Message::Rotate { clockwise: false })
                        ),
                        small_button(
                            "⟳ Right",
                            editable.then_some(Message::Rotate { clockwise: true })
                        ),
                    ]
                    .spacing(4)
                    .into(),
                );
                let current = AspectChoice::of(&edits.geometry.params);
                parts.push(
                    Row::with_children(AspectChoice::ALL.iter().map(|&choice| {
                        button(text(choice.label()).size(10))
                            .on_press_maybe(editable.then_some(Message::Aspect(choice)))
                            .padding([2, 4])
                            .style(style::segment(choice == current))
                            .into()
                    }))
                    .spacing(2)
                    .wrap()
                    .into(),
                );
            }
            Section::WhiteBalance => parts.push(
                row![
                    small_button("Auto", editable.then_some(Message::AutoWhiteBalance)),
                    button(text("Eyedropper").size(11))
                        .on_press_maybe(editable.then_some(Message::Pick(Picker::WhiteBalance)))
                        .padding([2, 8])
                        .style(style::segment(viewer.picker == Some(Picker::WhiteBalance))),
                ]
                .spacing(4)
                .into(),
            ),
            Section::Curves => {
                parts.push(
                    Row::with_children(Channel::ALL.iter().map(|&channel| {
                        let label = match channel {
                            Channel::Rgb => "RGB",
                            Channel::Red => "R",
                            Channel::Green => "G",
                            Channel::Blue => "B",
                        };
                        button(text(label).size(11).center())
                            .on_press(Message::CurveChannel(channel))
                            .width(Fill)
                            .padding([2, 0])
                            .style(style::segment(viewer.curve_channel == channel))
                            .into()
                    }))
                    .spacing(2)
                    .into(),
                );
                let curve = match viewer.curve_channel {
                    Channel::Rgb => &edits.curves.params.rgb,
                    Channel::Red => &edits.curves.params.red,
                    Channel::Green => &edits.curves.params.green,
                    Channel::Blue => &edits.curves.params.blue,
                };
                parts.push(
                    canvas(CurveEditor {
                        points: curve.points.clone(),
                        values: curve_values(curve, 129),
                        channel: viewer.curve_channel,
                    })
                    .width(Fill)
                    .height(200)
                    .into(),
                );
            }
            Section::Hsl => {
                let mut dots: Vec<Element<'_, Message>> = (0..8u8)
                    .map(|band| {
                        button(Space::new().width(14).height(14))
                            .on_press(Message::HslBand(band))
                            .padding(0)
                            .style(style::swatch(
                                hue_color(BAND_HUES[band as usize]),
                                viewer.hsl_band == band,
                            ))
                            .into()
                    })
                    .collect();
                dots.push(Space::new().width(Fill).into());
                dots.push(
                    button(text("⊕").size(13))
                        .on_press_maybe(editable.then_some(Message::Pick(Picker::HslBand)))
                        .padding([0, 4])
                        .style(style::segment(viewer.picker == Some(Picker::HslBand)))
                        .into(),
                );
                parts.push(
                    Row::with_children(dots)
                        .spacing(6)
                        .align_y(Alignment::Center)
                        .into(),
                );
                parts.push(
                    text(capitalized(BANDS[viewer.hsl_band as usize]))
                        .size(11)
                        .color(style::MUTED)
                        .into(),
                );
            }
            _ => {}
        }
        for knob in section.knobs(viewer.hsl_band) {
            parts.push(knob_row(knob, knob.get(edits), editable));
        }
        Column::with_children(parts)
            .spacing(6)
            .padding(iced::Padding::from([2, 4]).bottom(6))
            .into()
    }

    fn filmstrip<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let shown = self.library.shown();
        let range = self.library.position(viewer.asset).map_or(0..0, |focus| {
            film_range(focus, shown.len(), self.main_width())
        });
        let cells = shown[range].iter().map(|&id| {
            let picture: Element<'_, Message> = match self.thumbs.get(&id) {
                Some(Thumb::Ready(thumb))
                | Some(Thumb::Pending {
                    stale: Some(thumb), ..
                }) => image(thumb.handle.clone())
                    .content_fit(ContentFit::Contain)
                    .width(Fill)
                    .height(Fill)
                    .into(),
                _ => center(
                    text(
                        self.library
                            .asset(id)
                            .map(super::format_label)
                            .unwrap_or_default(),
                    )
                    .size(11)
                    .color(style::MUTED),
                )
                .into(),
            };
            mouse_area(
                container(picture)
                    .padding(3)
                    .width(84)
                    .height(64)
                    .style(style::tile(id == viewer.asset)),
            )
            .on_press(Message::FilmPressed(id))
            .into()
        });
        container(
            center(
                Row::with_children(cells)
                    .spacing(8)
                    .align_y(Alignment::Center),
            )
            .padding([0, 8]),
        )
        .width(Fill)
        .height(FILM_H)
        .style(style::fill(style::FILTER_BAR))
        .into()
    }
}

/// Label, stepper, value, then the slider.
fn knob_row<'a>(knob: Knob, value: f32, editable: bool) -> Element<'a, Message> {
    let spec = knob.spec();
    let step = |label: &'static str, direction: i8| {
        button(text(label).size(11).color(style::MUTED))
            .on_press_maybe(editable.then_some(Message::Nudge(knob, direction)))
            .padding([0, 4])
            .style(style::flat)
    };
    let mut track = slider(0.0..=1.0, knob.position(value), move |t| {
        Message::Slide(knob, knob.at_position(t))
    })
    .step(0.001_f32)
    .height(14);
    if editable {
        track = track.on_release(Message::SlideReleased);
    }
    let track = release_after_keys(track, Message::SlideReleased);
    column![
        row![
            text(spec.label).size(11).width(Fill),
            step("◂", -1),
            text(knob.format(value)).size(11).width(64).center(),
            step("▸", 1),
        ]
        .align_y(Alignment::Center),
        track,
    ]
    .spacing(1)
    .into()
}

fn rail_button<'a>(label: &str, message: Message, lit: Option<Color>) -> Element<'a, Message> {
    button(
        text(label.to_owned())
            .size(13)
            .color(lit.unwrap_or(style::TEXT))
            .center(),
    )
    .on_press(message)
    .width(RAIL_W - 6.0)
    .padding([3, 0])
    .style(style::flat)
    .into()
}

fn small_button<'a>(label: &str, message: Option<Message>) -> Element<'a, Message> {
    button(text(label.to_owned()).size(11))
        .on_press_maybe(message)
        .padding([2, 8])
        .style(style::secondary_small)
        .into()
}

fn hue_color(hue: f32) -> Color {
    let h = hue / 60.0;
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    let (r, g, b) = match h as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    Color::from_rgb(0.15 + 0.75 * r, 0.15 + 0.75 * g, 0.15 + 0.75 * b)
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}
