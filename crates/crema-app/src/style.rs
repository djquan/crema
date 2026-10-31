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
pub const SELECT_BORDER: Color = color!(0x8db3ee);
pub const SIDEBAR_SELECTED: Color = color!(0x5d5c61);
pub const TEXT: Color = color!(0xd8d8d8);
pub const MUTED: Color = color!(0x8e8e8e);
pub const LABEL: Color = color!(0xb8b8b8);
pub const BADGE: Color = color!(0xf2f2f2);
pub const BADGE_TEXT: Color = color!(0x1c1c1c);
pub const REJECT: Color = color!(0xd9534f);
pub const PICK: Color = color!(0xe8a33d);
pub const ACCENT: Color = color!(0x4c84d8);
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
            danger: REJECT,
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
                SELECT_BORDER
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
            button::Status::Disabled => MUTED,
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

pub fn danger(_: &Theme, status: button::Status) -> button::Style {
    let base = match status {
        button::Status::Hovered | button::Status::Pressed => color!(0xe2625e),
        _ => REJECT,
    };
    button::Style {
        background: Some(Background::Color(base)),
        text_color: Color::WHITE,
        border: Border {
            radius: 5.0.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}

pub fn secondary(_: &Theme, status: button::Status) -> button::Style {
    let base = match status {
        button::Status::Hovered | button::Status::Pressed => color!(0x5a5a5e),
        _ => color!(0x4a4a4e),
    };
    button::Style {
        background: Some(Background::Color(base)),
        text_color: TEXT,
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
            ACCENT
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
                button::Status::Disabled => MUTED,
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

pub fn secondary_small(theme: &Theme, status: button::Status) -> button::Style {
    let mut style = secondary(theme, status);
    if status == button::Status::Disabled {
        style.text_color = MUTED;
        style.background = Some(color!(0x3a3a3e).into());
    }
    style.border.radius = 4.0.into();
    style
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
        assert_eq!(focused.border.color, ACCENT);
        assert_ne!(idle.border.color, focused.border.color);
        assert_eq!(focused.background, idle.background);
        assert_eq!(focused.value, TEXT);
        assert_eq!(focused.placeholder, MUTED);
        assert_eq!(focused.border.width, idle.border.width);
    }
}
