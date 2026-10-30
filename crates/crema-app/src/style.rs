//! Colors and widget styles, sampled from the dark browser Crema is modeled on.

use iced::widget::{button, container, text_input};
use iced::{Background, Border, Color, Theme, color};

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
        color: color!(0x3c3b40),
        width: 1.0,
    };
    style.placeholder = MUTED;
    style.value = TEXT;
    style
}
