use crema_core::Flag;

use crate::viewer::ZoomTo;
use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};

/// A key as the keymap names it. Characters are stored lowercase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeySpec {
    Char(char),
    Named(Named),
}

impl KeySpec {
    pub fn from_iced(key: &Key) -> Option<KeySpec> {
        match key {
            Key::Named(named) => Some(KeySpec::Named(*named)),
            Key::Character(text) => {
                let mut chars = text.chars();
                let c = chars.next()?;
                chars
                    .next()
                    .is_none()
                    .then(|| KeySpec::Char(c.to_ascii_lowercase()))
            }
            Key::Unidentified => None,
        }
    }

    /// `3`, `p`, `Right`, `Enter`, `Backspace`, as scripts and help text spell them.
    pub fn parse(text: &str) -> Option<KeySpec> {
        let mut chars = text.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return Some(KeySpec::Char(c.to_ascii_lowercase()));
        }
        NAMED
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(text))
            .map(|&(_, named)| KeySpec::Named(named))
    }

    pub fn label(self) -> String {
        match self {
            KeySpec::Char(c) => c.to_ascii_uppercase().to_string(),
            KeySpec::Named(named) => NAMED
                .iter()
                .find(|(_, n)| *n == named)
                .map_or_else(|| format!("{named:?}"), |(name, _)| (*name).to_string()),
        }
    }
}

const NAMED: &[(&str, Named)] = &[
    ("Left", Named::ArrowLeft),
    ("Right", Named::ArrowRight),
    ("Up", Named::ArrowUp),
    ("Down", Named::ArrowDown),
    ("Home", Named::Home),
    ("End", Named::End),
    ("PageUp", Named::PageUp),
    ("PageDown", Named::PageDown),
    ("Enter", Named::Enter),
    ("Escape", Named::Escape),
    ("Backspace", Named::Backspace),
    ("Delete", Named::Delete),
    ("Space", Named::Space),
];

/// Modifiers the keymap distinguishes. `command` is Cmd or Ctrl on macOS and Ctrl elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods {
    pub shift: bool,
    pub command: bool,
}

impl Mods {
    pub const NONE: Mods = Mods {
        shift: false,
        command: false,
    };
    pub const SHIFT: Mods = Mods {
        shift: true,
        command: false,
    };
    pub const COMMAND: Mods = Mods {
        shift: false,
        command: true,
    };
    pub const SHIFT_COMMAND: Mods = Mods {
        shift: true,
        command: true,
    };

    pub fn from_iced(modifiers: Modifiers) -> Mods {
        Mods {
            shift: modifiers.shift(),
            command: modifiers.control() || (cfg!(target_os = "macos") && modifiers.logo()),
        }
    }
}

/// Where a binding applies. `Browse` covers both the grid and the viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Grid,
    Viewer,
    Browse,
    Dialog,
}

impl Scope {
    fn covers(self, active: Scope) -> bool {
        self == active || (self == Scope::Browse && matches!(active, Scope::Grid | Scope::Viewer))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    First,
    Last,
}

/// What a key or a button asks for. Rating, flag, and trash act on the whole selection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Stars, 0 to 5.
    Rate(u8),
    SetFlag(Flag),
    /// Moves the focus and selects only it.
    Move(Step),
    /// Moves the focus and selects the range from the anchor to it.
    Extend(Step),
    SelectAll,
    Open,
    Close,
    Trash,
    Confirm,
    Cancel,
    Larger,
    Smaller,
    Undo,
    Redo,
    CopyEdits,
    PasteEdits,
    /// Shows the unedited picture while the key is held.
    ShowOriginal,
    Zoom(ZoomTo),
    ToggleClipping,
    ToggleInfo,
}

pub struct Binding {
    pub key: KeySpec,
    pub mods: Mods,
    pub scope: Scope,
    pub action: Action,
}

const fn bind(key: KeySpec, mods: Mods, scope: Scope, action: Action) -> Binding {
    Binding {
        key,
        mods,
        scope,
        action,
    }
}

const fn ch(c: char) -> KeySpec {
    KeySpec::Char(c)
}

const fn named(n: Named) -> KeySpec {
    KeySpec::Named(n)
}

pub const KEYMAP: &[Binding] = {
    use Action::*;
    use Mods as M;
    use Scope::*;
    &[
        bind(ch('0'), M::NONE, Browse, Rate(0)),
        bind(ch('1'), M::NONE, Browse, Rate(1)),
        bind(ch('2'), M::NONE, Browse, Rate(2)),
        bind(ch('3'), M::NONE, Browse, Rate(3)),
        bind(ch('4'), M::NONE, Browse, Rate(4)),
        bind(ch('5'), M::NONE, Browse, Rate(5)),
        bind(ch('p'), M::NONE, Browse, SetFlag(Flag::Picked)),
        bind(ch('x'), M::NONE, Browse, SetFlag(Flag::Rejected)),
        bind(ch('u'), M::NONE, Browse, SetFlag(Flag::None)),
        bind(named(Named::ArrowLeft), M::NONE, Browse, Move(Step::Left)),
        bind(named(Named::ArrowRight), M::NONE, Browse, Move(Step::Right)),
        bind(named(Named::ArrowUp), M::NONE, Grid, Move(Step::Up)),
        bind(named(Named::ArrowDown), M::NONE, Grid, Move(Step::Down)),
        bind(named(Named::PageUp), M::NONE, Grid, Move(Step::PageUp)),
        bind(named(Named::PageDown), M::NONE, Grid, Move(Step::PageDown)),
        bind(named(Named::Home), M::NONE, Browse, Move(Step::First)),
        bind(named(Named::End), M::NONE, Browse, Move(Step::Last)),
        bind(named(Named::ArrowLeft), M::SHIFT, Grid, Extend(Step::Left)),
        bind(
            named(Named::ArrowRight),
            M::SHIFT,
            Grid,
            Extend(Step::Right),
        ),
        bind(named(Named::ArrowUp), M::SHIFT, Grid, Extend(Step::Up)),
        bind(named(Named::ArrowDown), M::SHIFT, Grid, Extend(Step::Down)),
        bind(named(Named::Home), M::SHIFT, Grid, Extend(Step::First)),
        bind(named(Named::End), M::SHIFT, Grid, Extend(Step::Last)),
        bind(ch('a'), M::COMMAND, Grid, SelectAll),
        bind(named(Named::Enter), M::NONE, Grid, Open),
        bind(named(Named::Enter), M::NONE, Viewer, Close),
        bind(named(Named::Escape), M::NONE, Viewer, Close),
        bind(named(Named::Backspace), M::NONE, Browse, Trash),
        bind(named(Named::Delete), M::NONE, Browse, Trash),
        bind(named(Named::Backspace), M::COMMAND, Browse, Trash),
        bind(ch('='), M::COMMAND, Grid, Larger),
        bind(ch('-'), M::COMMAND, Grid, Smaller),
        bind(named(Named::Enter), M::NONE, Dialog, Confirm),
        bind(named(Named::Escape), M::NONE, Dialog, Cancel),
        bind(ch('z'), M::COMMAND, Viewer, Undo),
        bind(ch('z'), M::SHIFT_COMMAND, Viewer, Redo),
        bind(ch('c'), M::SHIFT_COMMAND, Browse, CopyEdits),
        bind(ch('v'), M::SHIFT_COMMAND, Browse, PasteEdits),
        bind(ch('\\'), M::NONE, Viewer, ShowOriginal),
        bind(ch('0'), M::COMMAND, Viewer, Zoom(ZoomTo::Fit)),
        bind(ch('1'), M::COMMAND, Viewer, Zoom(ZoomTo::Scale(1.0))),
        bind(ch('2'), M::COMMAND, Viewer, Zoom(ZoomTo::Scale(2.0))),
        bind(ch('='), M::COMMAND, Viewer, Zoom(ZoomTo::In)),
        bind(ch('-'), M::COMMAND, Viewer, Zoom(ZoomTo::Out)),
        bind(ch('j'), M::NONE, Viewer, ToggleClipping),
        bind(ch('i'), M::NONE, Viewer, ToggleInfo),
    ]
};

pub fn lookup(key: KeySpec, mods: Mods, scope: Scope) -> Option<Action> {
    KEYMAP
        .iter()
        .find(|b| b.key == key && b.mods == mods && b.scope.covers(scope))
        .map(|b| b.action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    use Mods as M;
    use Scope::*;

    fn overlap(a: Scope, b: Scope) -> bool {
        a.covers(b) || b.covers(a)
    }

    #[test]
    fn no_two_bindings_share_a_key_in_overlapping_scopes() {
        for (i, a) in KEYMAP.iter().enumerate() {
            for b in &KEYMAP[i + 1..] {
                assert!(
                    !(a.key == b.key && a.mods == b.mods && overlap(a.scope, b.scope)),
                    "{:?} {:?} is bound in {:?} and {:?}",
                    a.mods,
                    a.key,
                    a.scope,
                    b.scope
                );
            }
        }
    }

    #[test]
    fn every_rating_binding_is_a_valid_rating() {
        let mut stars: Vec<u8> = KEYMAP
            .iter()
            .filter_map(|b| match b.action {
                Rate(n) => Some(n),
                _ => None,
            })
            .collect();
        stars.sort_unstable();
        assert_eq!(stars, [0, 1, 2, 3, 4, 5]);
        assert!(stars.iter().all(|&n| crema_core::Rating::new(n).is_some()));
    }

    #[test]
    fn culling_keys_work_in_grid_and_viewer() {
        for scope in [Grid, Viewer] {
            assert_eq!(lookup(ch('3'), M::NONE, scope), Some(Rate(3)));
            assert_eq!(lookup(ch('p'), M::NONE, scope), Some(SetFlag(Flag::Picked)));
            assert_eq!(
                lookup(ch('x'), M::NONE, scope),
                Some(SetFlag(Flag::Rejected))
            );
            assert_eq!(lookup(ch('u'), M::NONE, scope), Some(SetFlag(Flag::None)));
            assert_eq!(
                lookup(named(Named::ArrowRight), M::NONE, scope),
                Some(Move(Step::Right))
            );
        }
        assert_eq!(
            lookup(ch('3'), M::NONE, Dialog),
            None,
            "a dialog swallows culling keys"
        );
        assert_eq!(lookup(ch('3'), M::COMMAND, Grid), None);
    }

    #[test]
    fn enter_depends_on_scope() {
        let enter = named(Named::Enter);
        assert_eq!(lookup(enter, M::NONE, Grid), Some(Open));
        assert_eq!(lookup(enter, M::NONE, Viewer), Some(Close));
        assert_eq!(lookup(enter, M::NONE, Dialog), Some(Confirm));
    }

    #[test]
    fn shift_extends_only_in_the_grid() {
        let right = named(Named::ArrowRight);
        assert_eq!(lookup(right, M::SHIFT, Grid), Some(Extend(Step::Right)));
        assert_eq!(lookup(right, M::SHIFT, Viewer), None);
    }

    #[test]
    fn command_is_ctrl_everywhere_and_cmd_on_macos() {
        assert_eq!(Mods::from_iced(Modifiers::CTRL), M::COMMAND);
        assert_eq!(
            Mods::from_iced(Modifiers::LOGO),
            if cfg!(target_os = "macos") {
                M::COMMAND
            } else {
                M::NONE
            }
        );
        assert_eq!(Mods::from_iced(Modifiers::SHIFT), M::SHIFT);
        assert_eq!(Mods::from_iced(Modifiers::ALT), M::NONE);
    }

    #[test]
    fn keys_parse_from_iced_and_from_text() {
        assert_eq!(
            KeySpec::from_iced(&Key::Character("P".into())),
            Some(ch('p'))
        );
        assert_eq!(
            KeySpec::from_iced(&Key::Named(Named::ArrowUp)),
            Some(named(Named::ArrowUp))
        );
        assert_eq!(KeySpec::from_iced(&Key::Character("ab".into())), None);
        assert_eq!(KeySpec::parse("3"), Some(ch('3')));
        assert_eq!(KeySpec::parse("X"), Some(ch('x')));
        assert_eq!(KeySpec::parse("right"), Some(named(Named::ArrowRight)));
        assert_eq!(KeySpec::parse("PageDown"), Some(named(Named::PageDown)));
        assert_eq!(KeySpec::parse("Nope"), None);
        for binding in KEYMAP {
            assert_eq!(
                KeySpec::parse(&binding.key.label()),
                Some(binding.key),
                "{:?} round-trips through its label",
                binding.key
            );
        }
    }
}
