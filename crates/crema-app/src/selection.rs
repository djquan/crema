use std::collections::HashSet;

use crema_core::AssetId;

/// The selected assets, the focused one (the cursor arrows move), and the anchor a shift
/// range extends from. Whenever there is a focus, it is selected.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    focus: Option<AssetId>,
    anchor: Option<AssetId>,
    set: HashSet<AssetId>,
}

impl Selection {
    pub fn focus(&self) -> Option<AssetId> {
        self.focus
    }

    /// Where an arrow moves from: the focus, or the cell a click just took out of the
    /// selection.
    pub fn cursor(&self) -> Option<AssetId> {
        self.focus.or(self.anchor)
    }

    pub fn contains(&self, id: AssetId) -> bool {
        self.set.contains(&id)
    }

    pub fn len(&self) -> usize {
        self.set.len()
    }

    /// The selected ids in `order`, skipping ids `order` does not hold.
    pub fn in_order(&self, order: &[AssetId]) -> Vec<AssetId> {
        order
            .iter()
            .copied()
            .filter(|id| self.set.contains(id))
            .collect()
    }

    /// A plain click or arrow move.
    pub fn select_only(&mut self, id: AssetId) {
        self.set.clear();
        self.set.insert(id);
        self.focus = Some(id);
        self.anchor = Some(id);
    }

    /// Moves the focus to `id`, which must be selected, keeping the selection.
    pub fn refocus(&mut self, id: AssetId) {
        if self.set.contains(&id) {
            self.focus = Some(id);
            self.anchor = Some(id);
        }
    }

    /// A Cmd or Ctrl click: flips `id` in or out without touching the rest.
    pub fn toggle(&mut self, id: AssetId) {
        self.anchor = Some(id);
        if self.set.remove(&id) {
            if self.focus == Some(id) {
                self.focus = None;
            }
        } else {
            self.set.insert(id);
            self.focus = Some(id);
        }
    }

    /// A shift click or shift arrow: selects everything in `order` from the anchor to `id`
    /// and focuses `id`. With no anchor in `order`, `id` becomes the anchor.
    pub fn extend_to(&mut self, id: AssetId, order: &[AssetId]) {
        let Some(to) = order.iter().position(|&x| x == id) else {
            return;
        };
        let from = self
            .anchor
            .and_then(|anchor| order.iter().position(|&x| x == anchor))
            .unwrap_or(to);
        let range = from.min(to)..=from.max(to);
        self.set = order[range].iter().copied().collect();
        self.anchor = Some(order[from]);
        self.focus = Some(id);
    }

    /// Has `new` be all that `old` was.
    pub fn replace(&mut self, old: AssetId, new: AssetId) {
        if self.set.remove(&old) {
            self.set.insert(new);
        }
        for id in [&mut self.focus, &mut self.anchor].into_iter().flatten() {
            if *id == old {
                *id = new;
            }
        }
    }

    /// Invert only the visible photos, anchoring the next range on the first new one.
    pub fn invert(&mut self, order: &[AssetId]) {
        let mut selected = order
            .iter()
            .copied()
            .filter(|id| !self.set.contains(id))
            .peekable();
        self.focus = selected.peek().copied();
        self.anchor = self.focus;
        self.set = selected.collect();
    }

    pub fn select_all(&mut self, order: &[AssetId]) {
        self.set = order.iter().copied().collect();
        if self.focus.is_none_or(|f| !self.set.contains(&f)) {
            self.focus = order.first().copied();
            self.anchor = self.focus;
        }
    }

    pub fn clear(&mut self) {
        *self = Selection::default();
    }

    /// Drops hidden ids. A focus that went away moves to the asset now at its old
    /// position, `fallback`, so culling under a filter walks on to the next one.
    pub fn retain(
        &mut self,
        position: impl Fn(AssetId) -> Option<usize>,
        fallback: Option<AssetId>,
    ) {
        self.set.retain(|id| position(*id).is_some());
        if self.anchor.is_some_and(|a| position(a).is_none()) {
            self.anchor = None;
        }
        if self.focus.is_some_and(|f| position(f).is_none()) {
            self.focus = None;
            if self.set.is_empty() {
                if let Some(next) = fallback {
                    self.select_only(next);
                }
            } else {
                self.focus = self.set.iter().copied().min_by_key(|&id| position(id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crema_core::group_into_assets;
    use std::path::PathBuf;

    fn ids(n: usize) -> Vec<AssetId> {
        let paths = (0..n).map(|i| PathBuf::from(format!("/p/{i:03}.jpg")));
        group_into_assets(paths).iter().map(|a| a.id()).collect()
    }

    #[test]
    fn select_only_replaces_and_focuses() {
        let order = ids(5);
        let mut s = Selection::default();
        s.select_only(order[1]);
        s.select_only(order[3]);
        assert_eq!(s.in_order(&order), [order[3]]);
        assert_eq!(s.focus(), Some(order[3]));
    }

    #[test]
    fn refocus_moves_the_focus_within_the_selection_only() {
        let order = ids(5);
        let mut s = Selection::default();
        s.select_only(order[0]);
        s.toggle(order[2]);
        s.refocus(order[0]);
        assert_eq!(s.focus(), Some(order[0]));
        assert_eq!(
            s.in_order(&order),
            [order[0], order[2]],
            "the selection stays"
        );
        s.refocus(order[4]);
        assert_eq!(s.focus(), Some(order[0]), "not onto an unselected item");
        s.extend_to(order[3], &order);
        assert_eq!(
            s.in_order(&order),
            [order[0], order[1], order[2], order[3]],
            "it anchors"
        );
    }

    #[test]
    fn toggle_adds_and_removes_without_touching_the_rest() {
        let order = ids(5);
        let mut s = Selection::default();
        s.select_only(order[0]);
        s.toggle(order[2]);
        s.toggle(order[4]);
        assert_eq!(s.in_order(&order), [order[0], order[2], order[4]]);
        assert_eq!(s.focus(), Some(order[4]));
        s.toggle(order[4]);
        assert_eq!(s.in_order(&order), [order[0], order[2]]);
        assert_eq!(s.focus(), None, "the focus left with the toggled-off item");
    }

    #[test]
    fn shift_range_runs_from_the_anchor_in_either_direction() {
        let order = ids(8);
        let mut s = Selection::default();
        s.select_only(order[3]);
        s.extend_to(order[6], &order);
        assert_eq!(s.in_order(&order), order[3..=6]);
        assert_eq!(s.focus(), Some(order[6]));
        s.extend_to(order[1], &order);
        assert_eq!(s.in_order(&order), order[1..=3], "the anchor stays put");
        assert_eq!(s.focus(), Some(order[1]));
    }

    #[test]
    fn shift_range_after_toggle_anchors_on_the_toggled_item() {
        let order = ids(8);
        let mut s = Selection::default();
        s.select_only(order[0]);
        s.toggle(order[5]);
        s.extend_to(order[7], &order);
        assert_eq!(s.in_order(&order), order[5..=7]);
    }

    #[test]
    fn shift_range_with_no_anchor_selects_one() {
        let order = ids(4);
        let mut s = Selection::default();
        s.extend_to(order[2], &order);
        assert_eq!(s.in_order(&order), [order[2]]);
    }

    #[test]
    fn select_all_keeps_a_focus() {
        let order = ids(4);
        let mut s = Selection::default();
        s.select_all(&order);
        assert_eq!(s.len(), 4);
        assert_eq!(s.focus(), Some(order[0]));
        s.select_only(order[2]);
        s.select_all(&order);
        assert_eq!(s.focus(), Some(order[2]));
    }

    #[test]
    fn retain_moves_a_vanished_focus_to_the_fallback() {
        let order = ids(5);
        let mut s = Selection::default();
        s.select_only(order[2]);
        let remaining: Vec<AssetId> = order.iter().copied().filter(|&id| id != order[2]).collect();
        s.retain(|id| remaining.iter().position(|&r| r == id), Some(order[3]));
        assert_eq!(s.in_order(&remaining), [order[3]]);
        assert_eq!(s.focus(), Some(order[3]));
    }

    #[test]
    fn retain_keeps_the_survivors_of_a_multi_selection() {
        let order = ids(5);
        let mut s = Selection::default();
        s.select_only(order[1]);
        s.extend_to(order[3], &order);
        let remaining = vec![order[0], order[2], order[4]];
        s.retain(|id| remaining.iter().position(|&r| r == id), Some(order[4]));
        assert_eq!(s.in_order(&remaining), [order[2]]);
        assert_eq!(s.focus(), Some(order[2]));
    }
}
