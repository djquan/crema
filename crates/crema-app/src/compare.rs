//! Compare: two viewers side by side. The left one is pinned; the right one follows the
//! selection. Each is a whole viewer session with its own decode, renders, and edits, so
//! a render for one side never stands in for the other's.

use crate::viewer::Viewer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Left,
    Right,
}

impl Pane {
    pub fn other(self) -> Pane {
        match self {
            Pane::Left => Pane::Right,
            Pane::Right => Pane::Left,
        }
    }
}

/// Where leaving compare goes back to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    Grid,
    Viewer,
}

pub struct Compare {
    pub left: Viewer,
    pub right: Viewer,
    /// The side ratings, flags, and zoom keys act on.
    pub focus: Pane,
    /// Zoom and pan on one side move the other the same way.
    pub sync: bool,
    pub back: Back,
}

impl Compare {
    pub fn pane(&self, pane: Pane) -> &Viewer {
        match pane {
            Pane::Left => &self.left,
            Pane::Right => &self.right,
        }
    }

    pub fn pane_mut(&mut self, pane: Pane) -> &mut Viewer {
        match pane {
            Pane::Left => &mut self.left,
            Pane::Right => &mut self.right,
        }
    }

    pub fn focused(&self) -> &Viewer {
        self.pane(self.focus)
    }

    /// The side showing `session`, if either does.
    pub fn showing(&self, session: u64) -> Option<Pane> {
        [Pane::Left, Pane::Right]
            .into_iter()
            .find(|&p| self.pane(p).session == session)
    }

    pub fn swap(&mut self) {
        std::mem::swap(&mut self.left, &mut self.right);
    }

    /// Both sides have their decoded picture on screen at full quality.
    pub fn settled(&self) -> bool {
        self.left.settled() && self.right.settled()
    }
}

/// The pair compare opens on: the focused asset pinned on the left, and the next selected
/// one after it on the right, wrapping around. `None` without two selected.
pub fn pair<T: Copy + PartialEq>(selected: &[T], focus: Option<T>) -> Option<(T, T)> {
    if selected.len() < 2 {
        return None;
    }
    let at = focus
        .and_then(|f| selected.iter().position(|&id| id == f))
        .unwrap_or(0);
    Some((selected[at], selected[(at + 1) % selected.len()]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_focus_is_pinned_and_the_next_selected_is_compared() {
        let s = [1, 2, 3, 4];
        assert_eq!(pair(&s, Some(2)), Some((2, 3)));
        assert_eq!(pair(&s, Some(4)), Some((4, 1)), "wraps");
        assert_eq!(pair(&s, None), Some((1, 2)));
        assert_eq!(
            pair(&s, Some(9)),
            Some((1, 2)),
            "a focus not selected starts at the first"
        );
        assert_eq!(pair(&s[..1], Some(1)), None, "two at least");
        assert_eq!(pair::<u8>(&[], None), None);
        assert_eq!(Pane::Left.other(), Pane::Right);
    }
}
