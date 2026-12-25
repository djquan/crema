//! The one-up viewer: left rail, image stage, edit, info, or keywords panel, and filmstrip.

use crema_core::{Asset, Flag, Format, MaskShape, Masks, Spots};
use crema_pipeline::{BAND_CENTERS, curve_values};
use iced::widget::text::Wrapping;
use iced::widget::tooltip::Position;
use iced::widget::{
    Column, Row, Space, button, canvas, center, checkbox, column, container, image, mouse_area,
    row, scrollable, slider, stack, text, text_input,
};
use iced::{Alignment, Color, ContentFit, Element, Fill, Point, Rectangle};

use crate::app::{
    App, CropEdit, FILM_H, MaskEdit, Message, PANEL_W, RAIL_W, STATUS_H, SpotEdit, TOOLBAR_H, Thumb,
};
use crate::canvas::{
    CropOverlay, CurveEditor, HistogramChart, MaskOverlay, SpotOverlay, Stage, Tool,
};
use crate::crop::{CropSession, Guides, MAX_ANGLE, Preset};
use crate::keymap::{self, Action, Scope};
use crate::mask::{self, Kind, Tip};
use crate::panel::{BANDS, Knob, MaskPart, Section};
use crate::spot;
use crate::style;
use crate::viewer::{
    Channel, Panel, Picker, Side, Source, Viewer, Zoom, ZoomTo, film_range, info_rows, shutter,
};
use crate::widget::release_after_keys;
use crema_pipeline::crop::Field;

use super::{action_button, hinted, small_button};

/// The height at which the rail shows all its buttons without scrolling.
const RAIL_H: f32 = 420.0;
/// The height at which the edit panel's sections have room to scroll under its histogram.
const PANEL_H: f32 = 440.0;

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
        let act = |label: &str, action: Action, lit: Option<Color>| {
            rail_button(label, keymap::tip(action), Message::Action(action), lit)
        };
        let star = |n: u8| {
            let lit = n <= stars;
            rail_button(
                if lit { "★" } else { "☆" },
                keymap::tip(Action::Rate(n)),
                Message::Action(Action::Rate(if n == stars { 0 } else { n })),
                lit.then_some(style::PICK),
            )
        };
        let mark = |label: &str, mark: Flag, color: Color| {
            let on = flag == mark;
            act(
                label,
                Action::SetFlag(if on { Flag::None } else { mark }),
                on.then_some(color),
            )
        };
        let roomy = self.viewer_height() >= RAIL_H;
        let gap = || Space::new().height(if roomy { Fill } else { 12.into() });
        let fit = (viewer.zoom == Zoom::Fit).then_some(style::HIGHLIGHT);
        let clipping = viewer.clipping.then_some(style::HIGHLIGHT);
        let mut items: Vec<Element<'_, Message>> = vec![
            act("＋", Action::Zoom(ZoomTo::In), None),
            act("－", Action::Zoom(ZoomTo::Out), None),
            act("Fit", Action::Zoom(ZoomTo::Fit), fit),
            act("1:1", Action::Zoom(ZoomTo::Scale(1.0)), None),
            act("2:1", Action::Zoom(ZoomTo::Scale(2.0)), None),
            gap().into(),
        ];
        items.extend((1..=5).map(star));
        items.push(mark("⚑", Flag::Picked, style::PICK));
        items.push(mark("✕", Flag::Rejected, style::REJECT));
        items.push(gap().into());
        items.push(act("◐", Action::ToggleClipping, clipping));
        if matches!(self.library.asset(viewer.asset), Some(Asset::Pair { .. })) {
            let label = match viewer.side {
                Side::Raw => "RAW",
                Side::Jpeg => "JPG",
            };
            items.push(act(label, Action::ToggleSide, Some(style::HIGHLIGHT)));
        } else {
            items.push(rail_gap());
        }
        let buttons = Column::with_children(items)
            .spacing(3)
            .align_x(Alignment::Center);
        let buttons: Element<'_, Message> = if roomy {
            buttons.into()
        } else {
            let thin = scrollable::Scrollbar::new().width(3).scroller_width(3);
            scrollable(buttons)
                .direction(scrollable::Direction::Vertical(thin))
                .into()
        };
        container(buttons)
            .width(RAIL_W)
            .height(Fill)
            .padding([10, 2])
            .style(style::fill(style::CHROME))
            .into()
    }

    /// How tall the rail, the stage, and the panel are.
    fn viewer_height(&self) -> f32 {
        self.window.height - TOOLBAR_H - STATUS_H - FILM_H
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
        let crop = viewer
            .crop
            .as_ref()
            .zip(viewer.crop_mapping(self.viewport(), k));
        let masked = viewer
            .selected_mask()
            .zip(viewer.screen(self.viewport(), k));
        let spots = self.spot_overlay(viewer);
        let zoomed = viewer.zoom != Zoom::Fit;
        let tool = match (&crop, viewer.picker, &masked) {
            (Some((session, mapping)), _, _) => Tool::Crop(mapping.rect(session.rect())),
            (None, Some(_), _) => Tool::Pick,
            (None, None, Some(((_, mask), screen))) => match &mask.shape {
                MaskShape::Brush(_) => Tool::Paint,
                shape => Tool::Mask {
                    handles: mask::handles(shape, screen)
                        .into_iter()
                        .map(|(_, (x, y))| Point::new(x, y))
                        .collect(),
                    zoomed,
                },
            },
            (None, None, None) => Tool::Pan { zoomed },
        };
        let tool = spots
            .as_ref()
            .map_or(tool, |s| Tool::Spots(s.grips().collect()));
        let stage = canvas(Stage {
            image: image.map(|(f, rect)| (&f.image, rect)),
            tool,
            pane: None,
        })
        .width(Fill)
        .height(Fill);
        let overlay: Element<'_, Message> = match (crop, masked) {
            (Some((session, mapping)), _) => canvas(CropOverlay {
                rect: mapping.rect(session.rect()),
                picture: session.canvas().corners().map(|p| {
                    let (x, y) = mapping.on_screen(p);
                    Point::new(x, y)
                }),
                guides: session.guides,
                pressed: session.grabbed().is_some(),
            })
            .width(Fill)
            .height(Fill)
            .into(),
            (None, Some(((_, mask), screen))) => canvas(match &mask.shape {
                MaskShape::Brush(_) => {
                    let tip = self.brush(viewer);
                    let radius = tip.radius * screen.long_side();
                    MaskOverlay::Brush {
                        radius,
                        core: radius * (1.0 - tip.feather),
                        erase: tip.erase,
                    }
                }
                shape => MaskOverlay::Shape(mask::outline(shape, &screen)),
            })
            .width(Fill)
            .height(Fill)
            .into(),
            (None, None) => match spots {
                Some(spots) => canvas(spots).width(Fill).height(Fill).into(),
                None => Space::new().into(),
            },
        };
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
        container(stack![stage, overlay, label])
            .width(Fill)
            .height(Fill)
            .clip(true)
            .style(style::fill(style::GRID_BG))
            .into()
    }

    fn panel<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let tab = |label: &'static str, panel: Panel| {
            button(text(label).size(12).center())
                .on_press_maybe((self.scope() == Scope::Viewer).then_some(Message::Panel(panel)))
                .width(Fill)
                .padding([4, 0])
                .style(style::segment(viewer.panel == panel))
        };
        let tabs = row![
            tab("Edit", Panel::Edit),
            tab("Info", Panel::Info),
            tab("Keywords", Panel::Keywords),
        ]
        .spacing(2);
        let body = match (&viewer.crop, viewer.panel) {
            (Some(session), _) => crop_panel(session),
            (None, _) if viewer.mask.is_some() => self.mask_panel(viewer),
            (None, _) if viewer.spotting.is_some() => self.spot_panel(viewer),
            (None, Panel::Edit) => self.edit_panel(viewer),
            (None, Panel::Info) => self.info_panel(viewer),
            (None, Panel::Keywords) => self.keywords_panel(),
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
        let blocked = self.edit_block(viewer);
        let editable = blocked.is_none();
        let mut sections: Vec<Element<'_, Message>> = Vec::new();
        for section in Section::ALL {
            sections.push(self.section(viewer, section, editable));
        }
        let footer = row![
            action_button("Copy", Action::CopyEdits, true),
            action_button("Paste", Action::PasteEdits, self.clipboard.is_some()),
            Space::new().width(Fill),
            action_button("↶", Action::Undo, editable && viewer.history().can_undo()),
            action_button("↷", Action::Redo, editable && viewer.history().can_redo()),
            small_button("Reset", editable.then_some(Message::ResetAll)),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        let why: Element<'_, Message> = match blocked {
            Some(why) => container(text(why).size(11).color(style::PICK))
                .padding([4, 6])
                .width(Fill)
                .style(style::fill(style::PANEL))
                .into(),
            None => Space::new().height(0).into(),
        };
        let top = column![
            self.exposure_header(viewer),
            why,
            self.histogram(viewer),
            row![
                button(
                    text(if viewer.auto_request.is_some() {
                        "Auto…"
                    } else {
                        "Auto"
                    })
                    .size(13)
                    .width(Fill)
                    .center()
                )
                .on_press_maybe(self.can_auto(viewer).then_some(Message::Auto))
                .width(Fill)
                .padding([7, 12])
                .style(style::primary),
                button(text("Presets…").size(13))
                    .on_press(Message::Action(Action::Presets))
                    .padding([7, 12])
                    .style(style::secondary),
            ]
            .spacing(6),
        ]
        .spacing(8);
        let sections = Column::with_children(sections).spacing(3);
        let clear_of_bar = iced::Padding::ZERO.right(12);
        if self.viewer_height() >= PANEL_H {
            let sections = scrollable(sections.padding(clear_of_bar)).height(Fill);
            column![top, sections, footer].spacing(8).into()
        } else {
            let all = column![top, sections].spacing(8).padding(clear_of_bar);
            column![scrollable(all).height(Fill), footer]
                .spacing(8)
                .into()
        }
    }

    fn exposure_header(&self, viewer: &Viewer) -> Element<'_, Message> {
        let format = self
            .library
            .asset(viewer.asset)
            .map(|a| a.primary().format());
        let mut parts: Vec<Element<'_, Message>> = vec![
            container(
                text(badge(format, viewer.side))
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
            cache: &viewer.histogram_cache,
        })
        .width(Fill)
        .height(84);
        let colors = [style::RED, style::GREEN, style::BLUE];
        let toggles = Row::with_children((0..3).map(|c| {
            let toggle = button(Space::new().width(14).height(14))
                .on_press(Message::HistogramChannel(c))
                .padding(0)
                .style(style::swatch(colors[c], viewer.histogram_channels[c]));
            let name = ["Red", "Green", "Blue"][c];
            hinted(toggle, format!("{name} in the histogram"), Position::Top)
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

    fn section<'a>(
        &'a self,
        viewer: &'a Viewer,
        section: Section,
        editable: bool,
    ) -> Element<'a, Message> {
        let edits = viewer.history().current();
        let open = viewer.expanded[section.index()];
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
            hinted(
                small_button("↺", editable.then_some(Message::ResetSection(section))),
                format!("Reset {}", section.title()),
                Position::Top,
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        let mut body: Vec<Element<'_, Message>> = vec![header.into()];
        if open {
            body.push(self.section_body(viewer, section, editable));
        }
        container(Column::with_children(body).spacing(4))
            .padding([2, 4])
            .style(style::fill(style::PANEL))
            .into()
    }

    fn section_body<'a>(
        &'a self,
        viewer: &'a Viewer,
        section: Section,
        editable: bool,
    ) -> Element<'a, Message> {
        let edits = viewer.history().current();
        let mut parts: Vec<Element<'_, Message>> = Vec::new();
        match section {
            Section::Crop => {
                let ready = editable && viewer.source_size().is_some();
                parts.push(
                    row![
                        small_button("Crop…", ready.then_some(Message::Action(Action::OpenCrop))),
                        Space::new().width(Fill),
                        action_button("⟲", Action::Rotate { clockwise: false }, editable),
                        action_button("⟳", Action::Rotate { clockwise: true }, editable),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into(),
                );
            }
            Section::Lens => {
                let line = viewer.lens.line();
                if !line.is_empty() {
                    parts.push(text(line).size(11).color(style::MUTED).into());
                }
            }
            Section::Noise => {
                let line = viewer.cleaned.line();
                if !line.is_empty() {
                    parts.push(text(line).size(11).color(style::MUTED).into());
                }
            }
            Section::Spots => {
                let ready = editable && viewer.source_size().is_some();
                parts.push(tool_row(
                    "Spots…",
                    ready.then_some(Action::OpenSpots),
                    edits.spots.params.list.len(),
                    "spot",
                ));
            }
            Section::Masks => {
                let ready = editable && viewer.source_size().is_some();
                parts.push(tool_row(
                    "Masks…",
                    ready.then_some(Action::OpenMasks),
                    edits.masks.params.list.len(),
                    "mask",
                ));
            }
            Section::WhiteBalance => parts.push(
                row![
                    small_button("Auto WB", editable.then_some(Message::AutoWhiteBalance)),
                    button(text("Eyedropper").size(11))
                        .on_press_maybe(editable.then_some(Message::Pick(Picker::WhiteBalance)))
                        .padding([4, 8])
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
                            .padding([4, 0])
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
                        let dot = button(Space::new().width(18).height(18))
                            .on_press(Message::HslBand(band))
                            .padding(0)
                            .style(style::swatch(
                                hue_color(BAND_CENTERS[band as usize] as f32),
                                viewer.hsl_band == band,
                            ));
                        hinted(dot, BANDS[band as usize].label.to_owned(), Position::Top)
                    })
                    .collect();
                dots.push(Space::new().width(Fill).into());
                let pick = button(text("⊕").size(13))
                    .on_press_maybe(editable.then_some(Message::Pick(Picker::HslBand)))
                    .padding([2, 6])
                    .style(style::segment(viewer.picker == Some(Picker::HslBand)));
                dots.push(hinted(
                    pick,
                    "Pick a color in the photo".to_owned(),
                    Position::Top,
                ));
                parts.push(
                    Row::with_children(dots)
                        .spacing(6)
                        .align_y(Alignment::Center)
                        .into(),
                );
                parts.push(
                    text(BANDS[viewer.hsl_band as usize].label)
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

    /// The mask tool's controls, in place of the edit panel while it is open.
    fn mask_panel<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let blocked = self.edit_block(viewer);
        let editable = blocked.is_none();
        let ask = |edit: MaskEdit| editable.then_some(Message::Mask(edit));
        let list = &viewer.history().current().masks.params.list;
        let selected = viewer.selected_mask();
        let room = editable && list.len() < Masks::MOST && viewer.source_size().is_some();
        let finding = viewer
            .mask
            .and_then(|tool| tool.finding)
            .map(|(of, _)| Kind::Area(of));
        let add = |kind: Kind| {
            let busy = finding == Some(kind);
            let waits = finding.is_some() && matches!(kind, Kind::Area(_));
            let words = if busy {
                "Looking…".to_owned()
            } else {
                format!("+ {}", kind.title())
            };
            button(text(words).size(11).center())
                .on_press_maybe((room && !waits).then_some(Message::Mask(MaskEdit::Add(kind))))
                .width(Fill)
                .padding([5, 0])
                .style(style::segment(false))
                .into()
        };
        let mut body = column![
            text("Masks").size(13),
            Row::with_children(Kind::DRAWN.map(add)).spacing(3),
            Row::with_children(Kind::FOUND.map(add)).spacing(3),
        ]
        .spacing(8)
        .padding([4, 6]);
        if let Some(why) = blocked {
            body = body.push(text(why).size(11).color(style::PICK));
        }
        if list.is_empty() {
            body = body.push(
                text("Add a mask to adjust one part of the picture.")
                    .size(11)
                    .color(style::MUTED),
            );
        }
        if !viewer.history().current().masks.enabled && !list.is_empty() {
            body = body.push(
                text("Masks are switched off here. Changing one switches them back on.")
                    .size(11)
                    .color(style::PICK),
            );
        }
        let rows = list
            .iter()
            .take(Masks::MOST)
            .enumerate()
            .map(|(index, mask)| {
                let title = format!("{} {}", Kind::of(&mask.shape).title(), index + 1);
                let color = if mask.enabled {
                    style::TEXT
                } else {
                    style::MUTED
                };
                let mut enable = checkbox(mask.enabled).size(13);
                if editable {
                    enable = enable.on_toggle(move |_| Message::Mask(MaskEdit::Toggle(index)));
                }
                row![
                    button(text(title).size(12).color(color))
                        .on_press(Message::Mask(MaskEdit::Select(index)))
                        .width(Fill)
                        .padding([5, 8])
                        .style(style::segment(selected.is_some_and(|(i, _)| i == index))),
                    hinted(
                        button(text("◩").size(12).center())
                            .on_press_maybe(ask(MaskEdit::Invert(index)))
                            .width(26)
                            .padding([4, 0])
                            .style(style::segment(mask.inverted)),
                        "Apply everywhere else instead".to_owned(),
                        Position::Top,
                    ),
                    hinted(
                        small_button("✕", ask(MaskEdit::Remove(index))),
                        "Delete this mask".to_owned(),
                        Position::Top,
                    ),
                    enable,
                ]
                .spacing(4)
                .align_y(Alignment::Center)
                .into()
            });
        body = body.push(Column::with_children(rows).spacing(3));
        if let Some(extra) = list.len().checked_sub(Masks::MOST).filter(|n| *n > 0) {
            body = body.push(
                text(format!(
                    "{extra} more past the {} a picture can use. They do nothing.",
                    Masks::MOST
                ))
                .size(11)
                .color(style::MUTED),
            );
        }
        if let Some((index, mask)) = selected {
            if let MaskShape::Brush(_) = mask.shape {
                body = body.push(brush_controls(viewer.tip, editable));
            }
            body = body.push(
                checkbox(viewer.show_mask)
                    .label("Show where it applies (O)")
                    .on_toggle(|on| Message::Mask(MaskEdit::Show(on)))
                    .text_size(11)
                    .size(13),
            );
            let edits = viewer.history().current();
            for part in MaskPart::of(mask) {
                let knob = Knob::Mask(index as u8, part);
                body = body.push(knob_row(knob, knob.get(edits), editable));
            }
            body = body.push(
                text(match mask.shape {
                    MaskShape::Linear(_) => {
                        "Drag the dots. The effect is full at one line and gone at the other."
                    }
                    MaskShape::Radial(_) => {
                        "Drag the middle to move, the edge to resize, the outer dot to turn."
                    }
                    MaskShape::Brush(_) => {
                        "Drag to paint. Hold Alt to erase. [ and ] size the brush."
                    }
                    MaskShape::Area(_) => {
                        "Found in the picture and fitted to its edges. ◩ takes all the rest instead."
                    }
                })
                .size(11)
                .color(style::MUTED),
            );
        }
        tool_panel(viewer, body, editable, Action::CloseMasks)
    }

    fn spot_overlay(&self, viewer: &Viewer) -> Option<SpotOverlay> {
        viewer.spotting?;
        let screen = viewer.screen(self.viewport(), self.scale_factor)?;
        let selected = viewer.selected_spot().map(|(index, _)| index);
        let list = &viewer.history().current().spots.params.list;
        let circles = list
            .iter()
            .take(Spots::MOST)
            .enumerate()
            .map(|(index, spot)| (spot, selected == Some(index)))
            .filter(|(_, selected)| *selected || viewer.spot_tip.circles)
            .filter_map(|(spot, selected)| Some((spot::circles(spot, &screen)?, selected)))
            .collect();
        Some(SpotOverlay {
            circles,
            radius: viewer.spot_tip.radius * screen.long_side(),
        })
    }

    /// The spot tool's controls, in place of the edit panel while it is open.
    fn spot_panel<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
        let blocked = self.edit_block(viewer);
        let editable = blocked.is_none();
        let spots = &viewer.history().current().spots;
        let held = spots.params.list.len();
        let selected = viewer.selected_spot();
        let muted = |words: String| text(words).size(11).color(style::MUTED);
        let mut body = column![text("Spot Removal").size(13)]
            .spacing(8)
            .padding([4, 6]);
        if let Some(why) = blocked {
            body = body.push(text(why).size(11).color(style::PICK));
        }
        body = body.push(muted(
            "Click dust, a blemish, or anything small to take it out. Choose a size a little \
             larger than the thing."
                .to_owned(),
        ));
        if !spots.enabled && held > 0 {
            body = body.push(
                text("Spots are switched off here. Changing one switches them back on.")
                    .size(11)
                    .color(style::PICK),
            );
        }
        let radius = selected.map_or(viewer.spot_tip.radius, |(_, spot)| spot.radius);
        let mut size = slider(0.0..=1.0, spot::size_position(radius), |t| {
            Message::Spot(SpotEdit::Size(spot::size_at(t)))
        })
        .step(0.005_f32)
        .height(14);
        if selected.is_some() {
            size = size.on_release(Message::SlideReleased);
        }
        body = body.push(
            column![
                row![
                    text("Size").size(11).width(Fill),
                    muted(format!("{:.1}", radius * 100.0))
                ],
                size
            ]
            .spacing(1),
        );
        body = body.push(
            checkbox(viewer.spot_tip.circles)
                .label("Show the circles (O)")
                .on_toggle(|on| Message::Spot(SpotEdit::Circles(on)))
                .text_size(11)
                .size(13),
        );
        let remove = selected
            .filter(|_| editable)
            .map(|(index, _)| Message::Spot(SpotEdit::Remove(index)));
        body = body.push(
            row![
                muted(counted(held, "spot")),
                Space::new().width(Fill),
                small_button("Delete Spot", remove),
            ]
            .align_y(Alignment::Center),
        );
        if let Some(extra) = held.checked_sub(Spots::MOST).filter(|n| *n > 0) {
            body = body.push(muted(format!(
                "{extra} more past the {} a picture can use. They do nothing.",
                Spots::MOST
            )));
        }
        if selected.is_some() {
            body = body.push(muted(
                "Drag the circle to move it. Drag the dashed one to choose what covers it. \
                 [ and ] change the size."
                    .to_owned(),
            ));
        }
        tool_panel(viewer, body, editable, Action::CloseSpots)
    }

    pub(super) fn filmstrip<'a>(&'a self, viewer: &'a Viewer) -> Element<'a, Message> {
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
            let tile = container(picture)
                .padding(3)
                .width(84)
                .height(64)
                .style(style::tile(id == viewer.asset));
            let tile: Element<'_, Message> = if self.pinned() == Some(id) {
                stack![tile, container(super::pin_badge()).padding(4)].into()
            } else {
                tile.into()
            };
            mouse_area(tile).on_press(Message::FilmPressed(id)).into()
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

/// The crop tool's controls, in place of the edit panel while it is open.
fn crop_panel(session: &CropSession) -> Element<'_, Message> {
    let heading = |label: &'static str| text(label).size(11).color(style::MUTED);
    let current = Preset::of(session.geometry.aspect);
    let presets = Row::with_children(Preset::ALL.iter().map(|&preset| {
        button(text(preset.label(session.portrait())).size(11))
            .on_press(Message::Crop(CropEdit::Preset(preset)))
            .padding([4, 7])
            .style(style::segment(preset == current))
            .into()
    }))
    .spacing(3)
    .wrap();
    let guides = Row::with_children(Guides::ALL.iter().map(|&guides| {
        button(text(guides.label()).size(11).center())
            .on_press(Message::Crop(CropEdit::Guides(guides)))
            .width(Fill)
            .padding([4, 0])
            .style(style::segment(session.guides == guides))
            .into()
    }))
    .spacing(2);
    let angle = session.geometry.straighten_deg;
    let step = |label: &'static str, by: f32| {
        stepper(label, Some(Message::Crop(CropEdit::Angle(angle + by))))
    };
    let slider = release_after_keys(
        slider(-MAX_ANGLE..=MAX_ANGLE, angle, |v| {
            Message::Crop(CropEdit::AngleSlid(v))
        })
        .step(0.1_f32)
        .on_release(Message::Crop(CropEdit::AngleReleased))
        .height(14),
        Message::Crop(CropEdit::AngleReleased),
    );
    let field = |field: Field, label: &'static str| {
        let index = Field::ALL.iter().position(|f| *f == field).unwrap_or(0);
        row![
            text(label).size(11).width(14),
            text_input("", &session.fields[index])
                .on_input(move |t| Message::Crop(CropEdit::Type(field, t)))
                .on_submit(Message::Crop(CropEdit::Submit(field)))
                .size(11)
                .padding([2, 6])
                .style(style::search),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
    };
    let body = column![
        text("Crop & Rotate").size(13),
        heading("Aspect Ratio"),
        presets,
        row![
            action_button("⇄ Swap", Action::SwapAspect, true),
            Space::new().width(Fill),
            action_button("⟲", Action::Rotate { clockwise: false }, true),
            action_button("⟳", Action::Rotate { clockwise: true }, true),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
        heading("Guides"),
        guides,
        column![
            row![
                text("Angle").size(11).width(Fill),
                step("◂", -0.1),
                text(format!("{angle:.2}°")).size(11).width(64).center(),
                step("▸", 0.1),
            ]
            .align_y(Alignment::Center),
            slider,
        ]
        .spacing(1),
        heading("Origin and Size"),
        row![field(Field::X, "X"), field(Field::Y, "Y")].spacing(8),
        row![field(Field::Width, "W"), field(Field::Height, "H")].spacing(8),
        text("Drag the dots to resize, inside to move, outside to straighten.")
            .size(11)
            .color(style::MUTED),
    ]
    .spacing(8)
    .padding([4, 6]);
    let finish = row![
        Space::new().width(Fill),
        small_button("Cancel", Some(Message::Action(Action::CancelCrop))),
        button(text("Done").size(11))
            .on_press(Message::Action(Action::FinishCrop))
            .padding([4, 12])
            .style(style::primary),
    ]
    .spacing(6)
    .padding([4, 6])
    .align_y(Alignment::Center);
    column![scrollable(body).height(Fill), finish].into()
}

/// A tool's controls over its Undo, Redo, and Done.
fn tool_panel<'a>(
    viewer: &Viewer,
    controls: Column<'a, Message>,
    editable: bool,
    close: Action,
) -> Element<'a, Message> {
    let finish = row![
        action_button("↶", Action::Undo, editable && viewer.history().can_undo()),
        action_button("↷", Action::Redo, editable && viewer.history().can_redo()),
        Space::new().width(Fill),
        button(text("Done").size(11))
            .on_press(Message::Action(close))
            .padding([4, 12])
            .style(style::primary),
    ]
    .spacing(6)
    .padding([4, 6])
    .align_y(Alignment::Center);
    let controls = controls.padding(iced::Padding::from([4, 6]).right(12));
    column![scrollable(controls).height(Fill), finish].into()
}

fn counted(held: usize, noun: &str) -> String {
    match held {
        0 => "None".to_owned(),
        1 => format!("1 {noun}"),
        n => format!("{n} {noun}s"),
    }
}

/// A section's button that opens a tool, and how many of its things the picture has.
fn tool_row<'a>(
    label: &'static str,
    open: Option<Action>,
    held: usize,
    noun: &'static str,
) -> Element<'a, Message> {
    row![
        small_button(label, open.map(Message::Action)),
        Space::new().width(Fill),
        text(counted(held, noun)).size(11).color(style::MUTED),
    ]
    .align_y(Alignment::Center)
    .into()
}

/// What the brush paints with: painting or erasing, its size, softness, and strength.
fn brush_controls<'a>(tip: Tip, editable: bool) -> Element<'a, Message> {
    let mode = |label: &'static str, erase: bool| {
        button(text(label).size(11).center())
            .on_press_maybe(editable.then_some(Message::Mask(MaskEdit::Tip(Tip { erase, ..tip }))))
            .width(Fill)
            .padding([4, 0])
            .style(style::segment(tip.erase == erase))
    };
    let control = |label: &'static str, position: f32, shown: String, at: fn(Tip, f32) -> Tip| {
        column![
            row![
                text(label).size(11).width(Fill),
                text(shown).size(11).color(style::MUTED)
            ],
            slider(0.0..=1.0, position, move |t| {
                Message::Mask(MaskEdit::Tip(at(tip, t)))
            })
            .step(0.005_f32)
            .height(14),
        ]
        .spacing(1)
    };
    let percent = |v: f32| format!("{:.0}", v * 100.0);
    column![
        row![mode("Paint", false), mode("Erase", true)].spacing(2),
        control(
            "Brush Size",
            tip.size_position(),
            format!("{:.1}", tip.radius * 100.0),
            Tip::sized,
        ),
        control(
            "Brush Feather",
            tip.feather,
            percent(tip.feather),
            |tip, feather| Tip { feather, ..tip },
        ),
        control(
            "Brush Strength",
            tip.strength,
            percent(tip.strength),
            |tip, strength| Tip { strength, ..tip },
        ),
    ]
    .spacing(6)
    .into()
}

/// What kind of file the viewer shows: a pair's JPEG side is a JPEG whatever its RAW is.
fn badge(format: Option<Format>, side: Side) -> &'static str {
    match (format, side) {
        (_, Side::Jpeg) | (Some(Format::Jpeg) | None, Side::Raw) => "JPEG",
        (Some(Format::Raw(_)), Side::Raw) => "RAW",
        (Some(Format::Png), Side::Raw) => "PNG",
        (Some(Format::Tiff), Side::Raw) => "TIFF",
        (Some(Format::Heic), Side::Raw) => "HEIC",
    }
}

/// Label, stepper, value, then the slider.
fn knob_row<'a>(knob: Knob, value: f32, editable: bool) -> Element<'a, Message> {
    let spec = knob.spec();
    let step = |label: &'static str, direction: i8| {
        stepper(label, editable.then_some(Message::Nudge(knob, direction)))
    };
    let mut track = slider(0.0..=1.0, knob.position(value), move |t| {
        Message::Slide(knob, knob.at_position(t))
    })
    .step(0.001_f32)
    .height(14);
    if editable {
        track = track.on_release(Message::SlideReleased);
    } else {
        track = track.style(|theme, status| {
            let mut style = slider::default(theme, status);
            style.rail.backgrounds = (style::TILE.into(), style::TILE.into());
            style.handle.background = style::MUTED.into();
            style
        });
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

/// One end of a slider's value: a click moves it a step.
fn stepper<'a>(label: &'a str, press: Option<Message>) -> Element<'a, Message> {
    button(text(label).size(11).color(style::MUTED).center())
        .on_press_maybe(press)
        .width(24)
        .padding([3, 0])
        .style(style::flat)
        .into()
}

fn rail_button<'a>(
    label: &str,
    tip: String,
    message: Message,
    lit: Option<Color>,
) -> Element<'a, Message> {
    let button = button(
        text(label.to_owned())
            .size(13)
            .color(lit.unwrap_or(style::TEXT))
            .width(Fill)
            .center(),
    )
    .on_press(message)
    .width(RAIL_W - 6.0)
    .padding([4, 0])
    .style(style::flat);
    hinted(button, tip, Position::Right)
}

/// As tall as a rail button, so the rail stays put from a pair to a single picture.
fn rail_gap<'a>() -> Element<'a, Message> {
    container(text(" ").size(13)).padding([4, 0]).into()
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

#[cfg(test)]
mod tests {
    use crema_core::RawKind;

    use super::*;

    #[test]
    fn the_badge_names_the_file_on_screen() {
        let raw = Some(Format::Raw(RawKind::Arw));
        assert_eq!(badge(raw, Side::Raw), "RAW");
        assert_eq!(badge(raw, Side::Jpeg), "JPEG", "a pair's JPEG side");
        assert_eq!(badge(Some(Format::Heic), Side::Raw), "HEIC");
        assert_eq!(badge(Some(Format::Png), Side::Raw), "PNG");
        assert_eq!(badge(Some(Format::Tiff), Side::Raw), "TIFF");
        assert_eq!(badge(Some(Format::Jpeg), Side::Raw), "JPEG");
    }
}
