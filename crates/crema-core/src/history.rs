use std::sync::Arc;

use crate::EditParams;

/// Undo history as a list of snapshots. A slider drag sends `preview` on every move and
/// `commit` on release, so the whole drag becomes one entry.
///
/// ```text
/// states:  [s0, s1, s2, s3]      pending: Some(p)
///                    ^ cursor
/// current() = p.   commit() drops s3, appends p, and moves the cursor to it.
/// ```
#[derive(Clone, Debug)]
pub struct History {
    states: Vec<Arc<EditParams>>,
    cursor: usize,
    pending: Option<EditParams>,
}

impl History {
    pub fn new(initial: EditParams) -> History {
        History {
            states: vec![Arc::new(initial)],
            cursor: 0,
            pending: None,
        }
    }

    pub fn current(&self) -> &EditParams {
        self.pending.as_ref().unwrap_or(&self.states[self.cursor])
    }

    /// The entry under the cursor, without any pending preview: where a drag started.
    pub fn recorded(&self) -> &EditParams {
        &self.states[self.cursor]
    }

    /// Shows `edits` without recording an entry. Replaces any earlier preview.
    pub fn preview(&mut self, edits: EditParams) {
        self.pending = Some(edits);
    }

    /// Fills in what `current` leaves open, as no change of the user's: nothing is recorded.
    pub fn fill_in(&mut self, edits: EditParams) {
        if self.pending.is_some() {
            self.pending = Some(edits);
        } else {
            self.states[self.cursor] = Arc::new(edits);
        }
    }

    /// Records the pending preview as one entry.
    pub fn commit(&mut self) {
        if let Some(edits) = self.pending.take() {
            self.push(edits);
        }
    }

    /// Records `edits` as a new entry and discards the redo tail. A value equal to the
    /// current entry records nothing. Any pending preview is dropped.
    pub fn push(&mut self, edits: EditParams) {
        self.pending = None;
        if edits == *self.states[self.cursor] {
            return;
        }
        self.states.truncate(self.cursor + 1);
        self.states.push(Arc::new(edits));
        self.cursor += 1;
    }

    /// Reverts an uncommitted preview if there is a visible one, otherwise steps back one
    /// entry. Returns whether `current` changed.
    pub fn undo(&mut self) -> bool {
        if let Some(pending) = self.pending.take()
            && pending != *self.states[self.cursor]
        {
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        true
    }

    /// Steps forward one entry. Does nothing while a preview is pending, since committing
    /// it would discard the redo tail anyway. Returns whether `current` changed.
    pub fn redo(&mut self) -> bool {
        if self.pending.is_some() || self.cursor + 1 == self.states.len() {
            return false;
        }
        self.cursor += 1;
        true
    }

    pub fn can_undo(&self) -> bool {
        self.cursor > 0 || self.pending.as_ref().is_some_and(|p| p != self.recorded())
    }

    pub fn can_redo(&self) -> bool {
        self.pending.is_none() && self.cursor + 1 < self.states.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exposure(ev: f32) -> EditParams {
        let mut edits = EditParams::default();
        edits.tone.enabled = true;
        edits.tone.params.exposure_ev = ev;
        edits
    }

    fn ev(history: &History) -> f32 {
        history.current().tone.params.exposure_ev
    }

    #[test]
    fn starts_at_the_initial_state_with_nothing_to_undo_or_redo() {
        let mut history = History::new(exposure(0.5));
        assert_eq!(history.current(), &exposure(0.5));
        assert!(!history.can_undo());
        assert!(!history.can_redo());
        assert!(!history.undo());
        assert!(!history.redo());
        assert_eq!(history.current(), &exposure(0.5));
    }

    #[test]
    fn recorded_is_the_entry_under_a_pending_preview() {
        let mut history = History::new(exposure(0.5));
        history.preview(exposure(1.5));
        assert_eq!(ev(&history), 1.5);
        assert_eq!(history.recorded(), &exposure(0.5));
        history.commit();
        assert_eq!(history.recorded(), &exposure(1.5));
    }

    #[test]
    fn undo_and_redo_walk_the_entries() {
        let mut history = History::new(EditParams::default());
        history.push(exposure(1.0));
        history.push(exposure(2.0));
        assert_eq!(ev(&history), 2.0);

        assert!(history.undo());
        assert_eq!(ev(&history), 1.0);
        assert!(history.undo());
        assert_eq!(history.current(), &EditParams::default());
        assert!(!history.undo());
        assert!(!history.can_undo());

        assert!(history.redo());
        assert_eq!(ev(&history), 1.0);
        assert!(history.redo());
        assert_eq!(ev(&history), 2.0);
        assert!(!history.redo());
        assert!(!history.can_redo());
    }

    #[test]
    fn push_after_undo_truncates_the_redo_tail() {
        let mut history = History::new(EditParams::default());
        history.push(exposure(1.0));
        history.push(exposure(2.0));
        history.push(exposure(3.0));
        history.undo();
        history.undo();
        history.push(exposure(9.0));

        assert_eq!(ev(&history), 9.0);
        assert!(!history.can_redo());
        assert!(!history.redo());
        assert!(history.undo());
        assert_eq!(ev(&history), 1.0);
        assert!(history.redo());
        assert_eq!(ev(&history), 9.0, "the old 2.0 and 3.0 entries are gone");
    }

    #[test]
    fn pushing_the_current_value_records_nothing() {
        let mut history = History::new(EditParams::default());
        history.push(exposure(1.0));
        history.push(exposure(1.0));
        assert!(history.undo());
        assert_eq!(history.current(), &EditParams::default());
        assert!(!history.can_undo());
    }

    #[test]
    fn pushing_the_current_value_keeps_the_redo_tail() {
        let mut history = History::new(EditParams::default());
        history.push(exposure(1.0));
        history.undo();
        history.push(EditParams::default());
        assert!(history.redo());
        assert_eq!(ev(&history), 1.0);
    }

    #[test]
    fn a_drag_coalesces_into_one_entry() {
        let mut history = History::new(EditParams::default());
        for step in 1..=10 {
            history.preview(exposure(step as f32 / 10.0));
            assert_eq!(ev(&history), step as f32 / 10.0);
        }
        history.commit();
        assert_eq!(ev(&history), 1.0);

        assert!(history.undo());
        assert_eq!(
            history.current(),
            &EditParams::default(),
            "one undo reverts the whole drag"
        );
        assert!(!history.can_undo());
        assert!(history.redo());
        assert_eq!(ev(&history), 1.0);
    }

    #[test]
    fn commit_without_preview_does_nothing() {
        let mut history = History::new(EditParams::default());
        history.push(exposure(1.0));
        history.commit();
        assert!(history.undo());
        assert!(!history.can_undo());
    }

    #[test]
    fn a_drag_back_to_the_start_records_nothing() {
        let mut history = History::new(EditParams::default());
        history.preview(exposure(0.5));
        history.preview(EditParams::default());
        history.commit();
        assert!(!history.can_undo());
    }

    #[test]
    fn committing_a_drag_truncates_the_redo_tail() {
        let mut history = History::new(EditParams::default());
        history.push(exposure(1.0));
        history.push(exposure(2.0));
        history.undo();
        history.preview(exposure(5.0));
        assert!(!history.can_redo(), "no redo while a drag is pending");
        assert!(!history.redo());
        assert_eq!(ev(&history), 5.0);
        history.commit();
        assert!(!history.can_redo());
        assert!(history.undo());
        assert_eq!(ev(&history), 1.0);
    }

    #[test]
    fn undo_during_a_drag_reverts_the_preview_only() {
        let mut history = History::new(EditParams::default());
        history.push(exposure(1.0));
        history.preview(exposure(4.0));
        assert!(history.can_undo());
        assert!(history.undo());
        assert_eq!(ev(&history), 1.0);
        history.commit();
        assert_eq!(
            ev(&history),
            1.0,
            "the reverted preview is not committed later"
        );
        assert!(history.undo());
        assert_eq!(history.current(), &EditParams::default());
    }

    #[test]
    fn undo_with_an_unchanged_preview_steps_back() {
        let mut history = History::new(EditParams::default());
        history.push(exposure(1.0));
        history.preview(exposure(1.0));
        assert!(history.undo());
        assert_eq!(history.current(), &EditParams::default());
    }

    #[test]
    fn push_drops_a_pending_preview() {
        let mut history = History::new(EditParams::default());
        history.preview(exposure(4.0));
        history.push(exposure(2.0));
        history.commit();
        assert_eq!(ev(&history), 2.0);
        assert!(history.undo());
        assert_eq!(history.current(), &EditParams::default());
    }
}
