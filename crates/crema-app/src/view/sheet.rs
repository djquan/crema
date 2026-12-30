//! The export sheet and the keyboard help overlay, both drawn as cards over the window.

use crema_io::Dpi;
use crema_library::{AfterExport, BorderWidth, ExportKind, MetadataPolicy};
use iced::widget::text::Wrapping;
use iced::widget::{
    Column, Row, Space, button, checkbox, column, container, pick_list, progress_bar, row,
    scrollable, slider, text, text_input,
};
use iced::{Alignment, Element, Fill};

use super::small_button;
use crate::app::{App, Message, Quit};
use crate::export::{
    self, BorderColor, Destination, ExportSheet, FormEdit, Phase, PresetChoice, Progress,
    ReportAction,
};
use crate::keymap::{self, Action, HelpSection};
use crate::style;
use crate::widget::clip_pick_list;

const LABEL_W: f32 = 104.0;
const SHOW_FILES: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else {
    "Show in Files"
};

impl App {
    pub(super) fn export_card<'a>(&'a self, sheet: &'a ExportSheet) -> Element<'a, Message> {
        let count = sheet.targets.len();
        let noun = if count == 1 { "Photo" } else { "Photos" };
        let body: Element<'_, Message> = match &sheet.phase {
            Phase::Editing => self.export_form(sheet, count, noun),
            Phase::Running {
                progress,
                cancelling,
            } => match self.quit() {
                Some(Quit::Export) => quit_question(progress),
                Some(Quit::StoppingExport) => stopping_to_quit(progress),
                _ => running(progress, *cancelling, noun),
            },
            Phase::Finished {
                progress,
                cancelled,
            } => finished(progress, *cancelled, &sheet.form.folder),
        };
        container(body)
            .padding(20)
            .width(480)
            .style(style::dialog)
            .into()
    }

    fn export_form<'a>(
        &'a self,
        sheet: &'a ExportSheet,
        count: usize,
        noun: &'static str,
    ) -> Element<'a, Message> {
        let form = &sheet.form;
        let format = segments(
            &[
                (ExportKind::Jpeg, "JPEG"),
                (ExportKind::Png, "PNG"),
                (ExportKind::Tiff16, "TIFF 16-bit"),
            ],
            form.kind,
            |k| edit(FormEdit::Kind(k)),
        );
        let quality: Element<'a, Message> = if form.kind == ExportKind::Jpeg {
            row![
                slider(1.0..=100.0, f32::from(form.quality), |v| {
                    edit(FormEdit::Quality(v.round() as u8))
                })
                .width(Fill),
                text(form.quality.to_string()).size(12).width(28),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        } else {
            muted("Lossless")
        };
        let size = row![
            checkbox(form.resize)
                .label("Long edge")
                .on_toggle(|on| edit(FormEdit::Resize(on)))
                .size(13)
                .text_size(12),
            text_input("2048", &form.long_edge)
                .on_input(|t| edit(FormEdit::LongEdge(t)))
                .on_submit(Message::Action(Action::Confirm))
                .size(12)
                .padding([3, 6])
                .width(70)
                .style(style::search),
            text("px").size(12).color(style::MUTED),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let metadata = Column::new()
            .spacing(6)
            .push(segments(
                &[
                    (MetadataPolicy::Keep, "Keep with GPS"),
                    (MetadataPolicy::WithoutGps, "Omit GPS"),
                    (MetadataPolicy::Strip, "Strip All"),
                ],
                form.metadata,
                |m| edit(FormEdit::Metadata(m)),
            ))
            .push(muted(match form.metadata {
                MetadataPolicy::Keep => "Keeps camera, date, GPS, rating, keywords and text.",
                MetadataPolicy::WithoutGps => {
                    "Removes GPS tags. Text and keywords can still name a place."
                }
                MetadataPolicy::Strip => {
                    "Keeps only export settings such as DPI and your copyright."
                }
            }));
        let mut border = Column::new().spacing(6).push(
            row![
                checkbox(form.bordered)
                    .label("Add")
                    .on_toggle(|on| edit(FormEdit::Bordered(on)))
                    .size(13)
                    .text_size(12),
                slider(
                    BorderWidth::MIN.permille()..=BorderWidth::MAX.permille(),
                    form.border_width.permille(),
                    |permille| edit(FormEdit::BorderWidth(
                        BorderWidth::new(permille).expect("the slider stays in range")
                    )),
                )
                .width(Fill),
                text(form.border_width.to_string()).size(12).width(40),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        if form.bordered {
            let mut colors = row![segments(
                &[
                    (BorderColor::Black, "Black"),
                    (BorderColor::White, "White"),
                    (BorderColor::Gray, "Gray"),
                    (BorderColor::Custom, "Custom"),
                ],
                form.border_color,
                |c| edit(FormEdit::BorderColor(c)),
            )]
            .spacing(8)
            .align_y(Alignment::Center);
            if form.border_color == BorderColor::Custom {
                colors = colors.push(
                    text_input("#rrggbb", &form.border_hex)
                        .on_input(|t| edit(FormEdit::BorderHex(t)))
                        .on_submit(Message::Action(Action::Confirm))
                        .size(12)
                        .padding([3, 6])
                        .width(76)
                        .style(style::search),
                );
            }
            border = border.push(colors);
        }
        let border = column![
            border,
            muted("Added outside the image, as a share of its long edge")
        ]
        .spacing(4);
        let dpi = row![
            clip_pick_list(
                pick_list(&Dpi::PRESETS[..], Some(form.dpi), |d| edit(FormEdit::Dpi(
                    d
                )))
                .text_size(12)
                .padding([3, 8])
            ),
            muted("Sets print size without changing the pixels."),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let copyright = column![
            text_input("© Your Name", &form.copyright)
                .on_input(|t| edit(FormEdit::Copyright(t)))
                .on_submit(Message::Action(Action::Confirm))
                .size(12)
                .padding([4, 6])
                .style(style::search),
            muted("Written to EXIF and XMP even with Strip All."),
        ]
        .spacing(4);
        let after = segments(
            &[
                (AfterExport::Nothing, "Do Nothing"),
                (AfterExport::Reveal, SHOW_FILES),
            ],
            form.after,
            |a| edit(FormEdit::After(a)),
        );

        let valid = form.validate();
        let first = sheet
            .targets
            .first()
            .and_then(|target| Some((target.number, target.photo(&self.library)?)));
        let preview =
            valid
                .as_ref()
                .ok()
                .zip(first)
                .and_then(|(defaults, (number, (asset, meta)))| {
                    let name =
                        export::preview_name(asset, meta, number, sheet.original_count, defaults);
                    Some(defaults.folder.as_ref()?.join(name).display().to_string())
                });
        let name = column![
            text_input("{name}", &form.pattern)
                .on_input(|t| edit(FormEdit::Pattern(t)))
                .on_submit(Message::Action(Action::Confirm))
                .size(12)
                .padding([4, 6])
                .style(style::search),
            muted("{name}  {folder}  {n}  {n:04}  {date}  {time}  {rating}"),
        ]
        .spacing(4);
        let status: Element<'a, Message> = match (&sheet.destination, &valid) {
            (Destination::Picking(_), _) => muted("Choosing a destination…"),
            (Destination::Failed(reason), _) => text(reason)
                .size(12)
                .wrapping(Wrapping::WordOrGlyph)
                .color(style::REJECT)
                .into(),
            (_, Err(e)) => text(e.to_string())
                .size(12)
                .wrapping(Wrapping::WordOrGlyph)
                .color(style::REJECT)
                .into(),
            (_, Ok(_)) => muted(&preview.map_or_else(String::new, |p| format!("First file: {p}"))),
        };
        let start = button(text(format!("Export {count} {noun}")).size(13))
            .on_press_maybe(
                (valid.is_ok() && sheet.destination == Destination::Ready)
                    .then_some(Message::Action(Action::Confirm)),
            )
            .padding([5, 14])
            .style(style::primary);
        let names = self.config.presets.iter().map(|p| Some(p.name.clone()));
        let presets: Vec<_> = std::iter::once(None)
            .chain(names)
            .map(PresetChoice)
            .collect();
        let chosen = PresetChoice(sheet.preset.clone());
        let preset = column![
            clip_pick_list(
                pick_list(presets, Some(chosen), |choice| Message::ExportPreset(
                    choice.0
                ))
                .text_size(12)
                .padding([3, 8])
            ),
            muted("Applies on top of your edits in exported copies only."),
        ]
        .spacing(4);
        let actions = row![
            text("Export Settings").size(15),
            Space::new().width(Fill),
            button(text("Cancel").size(13))
                .on_press(Message::Action(Action::Cancel))
                .padding([5, 14])
                .style(style::secondary),
            start,
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        let settings = column![
            field("Preset", preset.into()),
            field("Format", format),
            field("Quality", quality),
            field("Size", size.into()),
            field("Border", border.into()),
            field("Resolution", dpi.into()),
            field("Color", text("sRGB").size(12).into()),
            field("Metadata", metadata.into()),
            field("Copyright", copyright.into()),
            field(
                "Folder",
                row![
                    text_input("~/Pictures/Exports", &form.folder)
                        .on_input(|t| edit(FormEdit::Folder(t)))
                        .on_submit(Message::Action(Action::Confirm))
                        .size(12)
                        .padding([4, 6])
                        .style(style::search),
                    button(text("Choose…").size(12))
                        .on_press_maybe(
                            (!matches!(sheet.destination, Destination::Picking(_)))
                                .then_some(Message::PickExportFolder)
                        )
                        .padding([4, 8])
                        .style(style::secondary),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
            ),
            field("File name", name.into()),
            field("After export", after),
        ]
        .spacing(12)
        .padding(iced::Padding::default().right(14));
        // A long path or error must leave room to reach the field that needs changing.
        let preview = container(scrollable(status).height(iced::Shrink).spacing(4)).max_height(64);
        container(column![actions, preview, scrollable(settings).height(iced::Shrink)].spacing(12))
            .max_height((self.window.height - 72.0).max(180.0))
            .into()
    }

    pub(super) fn scan_warnings_card(&self, page: usize) -> Element<'_, Message> {
        let (warnings, navigation) =
            report_page(&self.scan_warnings, page, Message::ScanWarningPage);
        let rows = warnings.iter().map(|note| {
            let name = note.path.file_name().unwrap_or(note.path.as_os_str());
            column![
                text(name.to_string_lossy().into_owned()).size(12),
                text(note.text.clone()).size(11).color(style::MUTED),
            ]
            .spacing(1)
            .into()
        });
        container(
            column![
                row![
                    text("Files not read in full").size(15),
                    Space::new().width(Fill),
                    button(text("Done").size(13))
                        .on_press(Message::Action(Action::Cancel))
                        .padding([5, 14])
                        .style(style::secondary),
                ]
                .align_y(Alignment::Center),
                muted("Their tiles carry a ! badge and show what could be read."),
                navigation,
                scrollable(Column::with_children(rows).spacing(8)).height(iced::Shrink),
            ]
            .spacing(12),
        )
        .padding(20)
        .width(560)
        .max_height(self.window.height - 40.0)
        .style(style::dialog)
        .into()
    }

    pub(super) fn help_card(&self) -> Element<'_, Message> {
        let sections = keymap::help();
        let total: usize = sections.iter().map(|s| s.rows.len() + 2).sum();
        let mut columns: [Vec<Element<'_, Message>>; 2] = [Vec::new(), Vec::new()];
        let mut filled = 0;
        for section in sections {
            let side = usize::from(filled >= total / 2);
            filled += section.rows.len() + 2;
            columns[side].push(help_section(section));
        }
        let [left, right] = columns;
        let body = row![
            Column::with_children(left).spacing(16).width(Fill),
            Column::with_children(right).spacing(16).width(Fill),
        ]
        .spacing(28)
        .padding(iced::Padding::default().right(14));
        container(
            column![
                row![
                    text("Keyboard Shortcuts").size(15),
                    Space::new().width(Fill),
                    muted("? or Esc closes this"),
                    button(text("Done").size(13))
                        .on_press(Message::Action(Action::Help))
                        .padding([5, 14])
                        .style(style::secondary),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
                scrollable(body).id(super::HELP).height(iced::Shrink),
            ]
            .spacing(14),
        )
        .padding(20)
        .width(700)
        .max_height(self.window.height - 40.0)
        .style(style::dialog)
        .into()
    }
}

fn help_section<'a>(section: HelpSection) -> Element<'a, Message> {
    let rows = section.rows.into_iter().map(|row| {
        let keys = row
            .keys
            .iter()
            .map(|&(key, mods)| keymap::chord(key, mods))
            .collect::<Vec<_>>()
            .join("  ");
        Row::new()
            .push(
                text(keys)
                    .size(12)
                    .color(style::HIGHLIGHT)
                    .width(120)
                    .wrapping(Wrapping::WordOrGlyph),
            )
            .push(text(row.action.describe()).size(12))
            .spacing(10)
            .into()
    });
    column![
        text(section.scope.title()).size(12).color(style::MUTED),
        Column::with_children(rows).spacing(4),
    ]
    .spacing(6)
    .into()
}

fn running<'a>(progress: &Progress, cancelling: bool, noun: &str) -> Element<'a, Message> {
    let mut stop = button(text(if cancelling { "Stopping…" } else { "Stop" }).size(13))
        .padding([5, 14])
        .style(style::secondary);
    if !cancelling {
        stop = stop.on_press(Message::Action(Action::Cancel));
    }
    column![
        text(format!("Exporting {} {noun}", progress.total)).size(15),
        progress_bar(0.0..=progress.total.max(1) as f32, progress.done() as f32).girth(8),
        muted(&format!(
            "{} of {} done{}",
            progress.done(),
            progress.total,
            failures_note(progress)
        )),
        row![Space::new().width(Fill), stop],
    ]
    .spacing(12)
    .into()
}

/// A quit asked for during an export.
fn quit_question<'a>(progress: &Progress) -> Element<'a, Message> {
    column![
        text("Quit while exporting?").size(15),
        progress_bar(0.0..=progress.total.max(1) as f32, progress.done() as f32).girth(8),
        muted(&format!(
            "{} of {} done{}. Quitting stops the export; files already written stay.",
            progress.done(),
            progress.total,
            failures_note(progress)
        )),
        row![
            Space::new().width(Fill),
            button(text("Keep Exporting").size(13))
                .on_press(Message::KeepExporting)
                .padding([5, 14])
                .style(style::secondary),
            button(text("Cancel Export and Quit").size(13))
                .on_press(Message::StopExportAndQuit)
                .padding([5, 14])
                .style(style::danger),
        ]
        .spacing(8),
    ]
    .spacing(12)
    .into()
}

fn stopping_to_quit<'a>(progress: &Progress) -> Element<'a, Message> {
    column![
        text("Stopping the export…").size(15),
        progress_bar(0.0..=progress.total.max(1) as f32, progress.done() as f32).girth(8),
        muted("Crema quits once the files in progress are cleaned up."),
    ]
    .spacing(12)
    .into()
}

/// Limit layout to one page even if every file in a large folder failed.
fn report_page<T>(
    rows: &[T],
    page: usize,
    select: impl Fn(usize) -> Message,
) -> (&[T], Option<Element<'static, Message>>) {
    const PAGE: usize = 8;
    if rows.len() <= PAGE {
        return (rows, None);
    }
    let last = (rows.len() - 1) / PAGE;
    let page = page.min(last);
    let start = page * PAGE;
    let end = (start + PAGE).min(rows.len());
    let controls = row![
        text(format!("{} to {end} of {}", start + 1, rows.len()))
            .size(12)
            .color(style::MUTED),
        Space::new().width(Fill),
        small_button("First", (page != 0).then(|| select(0))),
        small_button("Previous", page.checked_sub(1).map(&select)),
        small_button("Next", (page < last).then(|| select(page + 1))),
        small_button("Last", (page < last).then(|| select(last))),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    (&rows[start..end], Some(controls.into()))
}

fn finished<'a>(progress: &Progress, cancelled: bool, folder: &str) -> Element<'a, Message> {
    let title = if cancelled {
        "Export Stopped"
    } else if progress.failed.is_empty() {
        "Export Complete"
    } else if progress.written.is_empty() {
        "Export Failed"
    } else {
        "Some Exports Failed"
    };
    let files = if progress.written.len() == 1 {
        "file"
    } else {
        "files"
    };
    let report = |action| Message::ExportReport {
        batch: progress.batch,
        action,
    };
    let (rows, navigation) = report_page(&progress.failed, progress.failure_page, |page| {
        report(ReportAction::Page(page))
    });
    let failures = rows
        .iter()
        .map(|failure| {
            text(failure.reason.clone())
                .size(11)
                .color(style::REJECT)
                .wrapping(Wrapping::WordOrGlyph)
                .into()
        })
        .collect::<Vec<Element<'a, Message>>>();
    let mut body = column![
        text(title).size(15),
        text(format!(
            "Wrote {} {files} to {folder}{}",
            progress.written.len(),
            failures_note(progress)
        ))
        .size(12)
        .wrapping(Wrapping::WordOrGlyph),
    ]
    .spacing(12);
    if !failures.is_empty() {
        if let Some(controls) = navigation {
            body = body.push(controls);
        }
        body = body.push(
            container(scrollable(Column::with_children(failures).spacing(4))).max_height(160),
        );
    }
    body.push(
        row![
            (!progress.written.is_empty())
                .then(|| small_button(SHOW_FILES, Some(report(ReportAction::Reveal)))),
            Space::new().width(Fill),
            (!progress.failed.is_empty())
                .then(|| small_button("Review Failed", Some(report(ReportAction::ReviewFailed)))),
            button(text("Done").size(13))
                .on_press(Message::Action(Action::Confirm))
                .padding([5, 14])
                .style(style::secondary),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .into()
}

fn edit(change: FormEdit) -> Message {
    Message::ExportForm(change)
}

fn failures_note(progress: &Progress) -> String {
    match progress.failed.len() {
        0 => String::new(),
        1 => "; 1 failed".into(),
        n => format!("; {n} failed"),
    }
}

fn field<'a>(label: &'static str, control: Element<'a, Message>) -> Element<'a, Message> {
    row![
        text(label).size(12).color(style::MUTED).width(LABEL_W),
        container(control).width(Fill),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn segments<'a, T: Copy + PartialEq + 'a>(
    options: &[(T, &'static str)],
    current: T,
    on: impl Fn(T) -> Message,
) -> Element<'a, Message> {
    Row::with_children(options.iter().map(|&(value, label)| {
        button(text(label).size(12))
            .on_press(on(value))
            .padding([3, 10])
            .style(style::segment(value == current))
            .into()
    }))
    .spacing(4)
    .into()
}

fn muted<'a>(label: &str) -> Element<'a, Message> {
    text(label.to_owned())
        .size(11)
        .wrapping(Wrapping::WordOrGlyph)
        .color(style::MUTED)
        .into()
}
