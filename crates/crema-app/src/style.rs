//! Colors and widget styles, sampled from the dark browser Crema is modeled on.

use iced::widget::{button, container, text_input};
use iced::{Background, Border, Color, Theme, color};

use crate::app::Severity;

pub const GRID_BG: Color = color!(0x1f1f21);
pub const CHROME: Color = color!(0x282828);
pub const FILTER_BAR: Color = color!(0x161519);
pub const STATUS_BAR: Color = color!(0x0e0e0e);
pub const DIVIDER: Color = color!(0x1a1a1c);
pub const TILE: Color = color!(0x2a2a2a);
pub const TILE_SELECTED: Color = color!(0x3b3b3e);
pub const SIDEBAR_SELECTED: Color = color!(0x5d5c61);
pub const TEXT: Color = color!(0xd8d8d8);
pub const MUTED: Color = color!(0xa8a8a8);
/// The line between groups of a menu.
pub const MENU_RULE: Color = color!(0x55555a);
/// Words on a button that does nothing now.
pub const DISABLED: Color = color!(0x7c7c80);
pub const LABEL: Color = color!(0xb8b8b8);
pub const BADGE: Color = color!(0xf2f2f2);
pub const BADGE_TEXT: Color = color!(0x1c1c1c);
/// Red words and marks on a dark background.
pub const REJECT: Color = color!(0xf28b86);
/// A red background under white words.
pub const DANGER: Color = color!(0xc4403c);
/// An amber mark on a dark background, or a background under `BADGE_TEXT`.
pub const PICK: Color = color!(0xe8a33d);
/// Blue words, marks, and borders on a dark background.
pub const HIGHLIGHT: Color = color!(0x8db3ee);
/// A blue background under white words.
pub const ACCENT: Color = color!(0x3f72c4);
/// Compare's pinned picture.
pub const COMPARE: Color = color!(0x5cc8a8);
/// The caption of compare's focused side.
pub const FOCUSED: Color = color!(0x2f4f7f);
pub const PANEL: Color = color!(0x323234);
pub const RED: Color = color!(0xe05050);
pub const GREEN: Color = color!(0x50c060);
pub const BLUE: Color = color!(0x5080f0);

/// The color a notice of this severity is written in.
pub fn severity(severity: Severity) -> Color {
    match severity {
        Severity::Info => LABEL,
        Severity::Warning => PICK,
        Severity::Error => REJECT,
    }
}

pub fn theme() -> Theme {
    Theme::custom(
        "Crema",
        iced::theme::Palette {
            background: CHROME,
            text: TEXT,
            primary: ACCENT,
            success: color!(0x5aa469),
            warning: PICK,
            danger: DANGER,
        },
    )
}

pub fn fill(background: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(background.into()),
        text_color: Some(TEXT),
        ..container::Style::default()
    }
}

pub fn tile(selected: bool) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(if selected { TILE_SELECTED } else { TILE }.into()),
        border: Border {
            color: if selected {
                HIGHLIGHT
            } else {
                Color::TRANSPARENT
            },
            width: if selected { 2.0 } else { 0.0 },
            radius: 5.0.into(),
        },
        ..container::Style::default()
    }
}

pub fn badge(background: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(background.into()),
        border: Border {
            radius: 3.0.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

pub fn tooltip(_: &Theme) -> container::Style {
    container::Style {
        background: Some(color!(0x3a3a3c).into()),
        text_color: Some(TEXT),
        border: Border {
            radius: 4.0.into(),
            color: color!(0x55555a),
            width: 1.0,
        },
        ..container::Style::default()
    }
}

pub fn backdrop(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Color::from_rgba8(0, 0, 0, 0.55).into()),
        ..container::Style::default()
    }
}

pub fn dialog(_: &Theme) -> container::Style {
    container::Style {
        background: Some(color!(0x323234).into()),
        text_color: Some(TEXT),
        border: Border {
            radius: 8.0.into(),
            color: color!(0x4a4a4e),
            width: 1.0,
        },
        ..container::Style::default()
    }
}

/// A toolbar button: no chrome until hovered.
pub fn flat(_: &Theme, status: button::Status) -> button::Style {
    let background = match status {
        button::Status::Hovered | button::Status::Pressed => Some(color!(0x3c3c3e).into()),
        _ => None,
    };
    button::Style {
        background,
        text_color: match status {
            button::Status::Disabled => DISABLED,
            _ => TEXT,
        },
        border: Border {
            radius: 4.0.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}

/// A sidebar row, highlighted when it is the open folder.
pub fn folder(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme, status| {
        let mut style = flat(theme, status);
        if selected {
            style.background = Some(SIDEBAR_SELECTED.into());
        }
        style
    }
}

/// The button that does what a dialog is for.
pub fn primary(_: &Theme, status: button::Status) -> button::Style {
    solid(status, ACCENT, color!(0x3465b4), Color::WHITE)
}

pub fn danger(_: &Theme, status: button::Status) -> button::Style {
    solid(status, DANGER, color!(0xb23632), Color::WHITE)
}

pub fn secondary(_: &Theme, status: button::Status) -> button::Style {
    solid(status, color!(0x4a4a4e), color!(0x5a5a5e), TEXT)
}

fn solid(status: button::Status, idle: Color, hovered: Color, words: Color) -> button::Style {
    let (background, text_color) = match status {
        button::Status::Active => (idle, words),
        button::Status::Hovered | button::Status::Pressed => (hovered, words),
        button::Status::Disabled => (color!(0x3a3a3e), DISABLED),
    };
    button::Style {
        background: Some(Background::Color(background)),
        text_color,
        border: Border {
            radius: 5.0.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}

pub fn search(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let mut style = text_input::default(theme, status);
    style.background = color!(0x2c2b30).into();
    style.border = Border {
        radius: 5.0.into(),
        color: if matches!(status, text_input::Status::Focused { .. }) {
            HIGHLIGHT
        } else {
            color!(0x3c3b40)
        },
        width: 1.0,
    };
    style.placeholder = MUTED;
    style.value = TEXT;
    style
}

/// One of a set of mutually exclusive buttons: tabs, channels, presets.
pub fn segment(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        let background = match (selected, status) {
            (true, _) => color!(0x5d5c61),
            (false, button::Status::Hovered | button::Status::Pressed) => color!(0x45454a),
            (false, _) => color!(0x3a3a3e),
        };
        button::Style {
            background: Some(background.into()),
            text_color: match status {
                button::Status::Disabled => DISABLED,
                _ => TEXT,
            },
            border: Border {
                radius: 4.0.into(),
                ..Border::default()
            },
            ..button::Style::default()
        }
    }
}

/// A round color chip, ringed when on.
pub fn swatch(fill: Color, on: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, _| button::Style {
        background: Some(if on { fill } else { fill.scale_alpha(0.35) }.into()),
        border: Border {
            radius: 8.0.into(),
            color: if on { Color::WHITE } else { Color::TRANSPARENT },
            width: 1.5,
        },
        ..button::Style::default()
    }
}

/// A keyword shown as a removable pill.
pub fn chip(_: &Theme) -> container::Style {
    container::Style {
        background: Some(color!(0x45444a).into()),
        text_color: Some(TEXT),
        border: Border {
            radius: 10.0.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_focus_has_an_accent_border_and_keeps_input_contrast() {
        let idle = search(&Theme::Dark, text_input::Status::Active);
        let focused = search(
            &Theme::Dark,
            text_input::Status::Focused { is_hovered: false },
        );
        assert_eq!(focused.border.color, HIGHLIGHT);
        assert_ne!(idle.border.color, focused.border.color);
        assert_eq!(focused.background, idle.background);
        assert_eq!(focused.value, TEXT);
        assert_eq!(focused.placeholder, MUTED);
        assert_eq!(focused.border.width, idle.border.width);
    }

    /// WCAG's contrast ratio, 1 to 21.
    fn contrast(a: Color, b: Color) -> f32 {
        let [a, b] = [a, b].map(|color| color.relative_luminance() + 0.05);
        a.max(b) / a.min(b)
    }

    fn background(style: button::Style) -> Color {
        match style.background {
            Some(Background::Color(color)) => color,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn words_stand_out_from_what_they_are_written_on() {
        let dialog = dialog(&Theme::Dark).background;
        let tooltip = tooltip(&Theme::Dark).background;
        let [
            Some(Background::Color(dialog)),
            Some(Background::Color(tooltip)),
        ] = [dialog, tooltip]
        else {
            panic!("dialogs and tooltips are filled");
        };
        let surfaces = [
            GRID_BG, CHROME, FILTER_BAR, STATUS_BAR, TILE, PANEL, dialog, tooltip,
        ];
        for on in surfaces {
            for (name, words) in [
                ("text", TEXT),
                ("label", LABEL),
                ("muted", MUTED),
                ("reject", REJECT),
                ("pick", PICK),
                ("highlight", HIGHLIGHT),
            ] {
                let ratio = contrast(words, on);
                assert!(ratio >= 4.5, "{name} on {on:?}: {ratio:.2}");
            }
        }
        for (words, on) in [
            (TEXT, SIDEBAR_SELECTED),
            (TEXT, FOCUSED),
            (LABEL, TILE_SELECTED),
            (BADGE_TEXT, BADGE),
            (BADGE_TEXT, PICK),
            (BADGE_TEXT, COMPARE),
            (Color::WHITE, DANGER),
        ] {
            let ratio = contrast(words, on);
            assert!(ratio >= 4.5, "{words:?} on {on:?}: {ratio:.2}");
        }
    }

    #[test]
    fn buttons_are_readable_in_every_state_they_can_be_pressed_in() {
        for style in [primary, danger, secondary] {
            for status in [
                button::Status::Active,
                button::Status::Hovered,
                button::Status::Pressed,
            ] {
                let drawn = style(&Theme::Dark, status);
                let ratio = contrast(drawn.text_color, background(drawn));
                assert!(ratio >= 4.5, "{status:?}: {ratio:.2}");
            }
            let idle = background(style(&Theme::Dark, button::Status::Active));
            let disabled = style(&Theme::Dark, button::Status::Disabled);
            assert_ne!(background(disabled), idle, "a disabled button looks it");
        }
    }
}
