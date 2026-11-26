//! The ordered set of open tabs and which one is active (no gpui).

/// Open tabs in display order plus the active one. `T` is the tab key, in the
/// workbench a `DocumentId`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabStrip<T> {
    tabs: Vec<T>,
    active: Option<T>,
}

impl<T> Default for TabStrip<T> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active: None,
        }
    }
}

impl<T: Copy + PartialEq> TabStrip<T> {
    /// An empty strip.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The tabs in display order.
    #[must_use]
    pub fn tabs(&self) -> &[T] {
        &self.tabs
    }

    /// The active tab.
    #[must_use]
    pub fn active(&self) -> Option<T> {
        self.active
    }

    /// Whether `tab` is open.
    #[must_use]
    pub fn contains(&self, tab: T) -> bool {
        self.tabs.contains(&tab)
    }

    /// Whether no tab is open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Activates `tab`, opening it right after the active tab when it is not
    /// open yet. Returns whether a tab was added.
    pub fn open(&mut self, tab: T) -> bool {
        let added = !self.contains(tab);
        if added {
            let at = self
                .active
                .and_then(|active| self.tabs.iter().position(|&t| t == active))
                .map_or(self.tabs.len(), |index| index + 1);
            self.tabs.insert(at, tab);
        }
        self.active = Some(tab);
        added
    }

    /// Activates an open tab; `false` (and no change) when it is not open.
    pub fn activate(&mut self, tab: T) -> bool {
        let known = self.contains(tab);
        if known {
            self.active = Some(tab);
        }
        known
    }

    /// Closes `tab`. When it was the active one, the tab that slides into its
    /// place (its right neighbour, else its left one) becomes active. Returns
    /// the active tab afterwards.
    pub fn close(&mut self, tab: T) -> Option<T> {
        let Some(index) = self.tabs.iter().position(|&t| t == tab) else {
            return self.active;
        };
        self.tabs.remove(index);
        if self.active == Some(tab) {
            self.active = self
                .tabs
                .get(index)
                .or_else(|| index.checked_sub(1).and_then(|left| self.tabs.get(left)))
                .copied();
        }
        self.active
    }

    /// Puts `new` in the place of `old`, keeping its position and whether it
    /// was the active tab. Returns `false` (and changes nothing) when `old` is
    /// not open or `new` already is.
    pub fn replace(&mut self, old: T, new: T) -> bool {
        if self.contains(new) {
            return false;
        }
        let Some(slot) = self.tabs.iter_mut().find(|tab| **tab == old) else {
            return false;
        };
        *slot = new;
        if self.active == Some(old) {
            self.active = Some(new);
        }
        true
    }

    /// Moves `tab` to sit right before `before`, or to the end when `before`
    /// is `None`. The active tab does not change. Returns whether the order
    /// changed; `false` when `tab` is not open, `before` is not open, or the
    /// tab would stay where it is.
    pub fn move_before(&mut self, tab: T, before: Option<T>) -> bool {
        let Some((from, at)) = self.move_plan(tab, before) else {
            return false;
        };
        self.tabs.remove(from);
        self.tabs.insert(at, tab);
        true
    }

    /// Whether [`move_before`](Self::move_before) would change the order.
    #[must_use]
    pub fn would_move(&self, tab: T, before: Option<T>) -> bool {
        self.move_plan(tab, before).is_some()
    }

    /// The tab's current index and the index it would be re-inserted at.
    fn move_plan(&self, tab: T, before: Option<T>) -> Option<(usize, usize)> {
        let from = self.tabs.iter().position(|&t| t == tab)?;
        let target = match before {
            Some(before) if before == tab => return None,
            Some(before) => self.tabs.iter().position(|&t| t == before)?,
            None => self.tabs.len(),
        };
        if target == from + 1 {
            return None;
        }
        Some((from, if target > from { target - 1 } else { target }))
    }

    /// Opens `tab` right before `before` (or at the end) and activates it.
    /// A tab that is already open is moved there instead.
    pub fn open_before(&mut self, tab: T, before: Option<T>) {
        if self.contains(tab) {
            self.move_before(tab, before);
        } else {
            let at = before
                .and_then(|before| self.tabs.iter().position(|&t| t == before))
                .unwrap_or(self.tabs.len());
            self.tabs.insert(at, tab);
        }
        self.active = Some(tab);
    }

    /// The first tab after `tab`, if any.
    #[must_use]
    pub fn next_after(&self, tab: T) -> Option<T> {
        let index = self.tabs.iter().position(|&t| t == tab)?;
        self.tabs.get(index + 1).copied()
    }

    /// Every tab except `tab`, in display order (empty when `tab` is not open).
    #[must_use]
    pub fn others(&self, tab: T) -> Vec<T> {
        if !self.contains(tab) {
            return Vec::new();
        }
        self.tabs.iter().copied().filter(|&t| t != tab).collect()
    }

    /// The tabs after `tab`, in display order.
    #[must_use]
    pub fn right_of(&self, tab: T) -> Vec<T> {
        self.tabs
            .iter()
            .position(|&t| t == tab)
            .map_or_else(Vec::new, |index| self.tabs[index + 1..].to_vec())
    }

    /// Activates the tab after the active one, wrapping around.
    pub fn activate_next(&mut self) -> Option<T> {
        self.step(1)
    }

    /// Activates the tab before the active one, wrapping around.
    pub fn activate_previous(&mut self) -> Option<T> {
        self.step(self.tabs.len().saturating_sub(1))
    }

    fn step(&mut self, by: usize) -> Option<T> {
        let current = self
            .active
            .and_then(|active| self.tabs.iter().position(|&t| t == active))?;
        let target = self.tabs.get((current + by) % self.tabs.len()).copied()?;
        self.active = Some(target);
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(ids: &[u32]) -> TabStrip<u32> {
        let mut strip = TabStrip::new();
        for &id in ids {
            strip.open(id);
        }
        strip
    }

    #[test]
    fn opening_activates_and_reopening_does_not_duplicate() {
        let mut tabs = strip(&[1, 2]);
        assert_eq!(tabs.active(), Some(2));
        assert!(!tabs.open(1));
        assert_eq!(tabs.tabs(), &[1, 2]);
        assert_eq!(tabs.active(), Some(1));
    }

    #[test]
    fn a_new_tab_opens_next_to_the_active_one() {
        let mut tabs = strip(&[1, 2, 3]);
        tabs.activate(1);
        tabs.open(4);
        assert_eq!(tabs.tabs(), &[1, 4, 2, 3]);
    }

    #[test]
    fn closing_the_active_tab_activates_the_right_then_left_neighbour() {
        let mut tabs = strip(&[1, 2, 3]);
        tabs.activate(2);
        assert_eq!(tabs.close(2), Some(3));
        assert_eq!(tabs.close(3), Some(1));
        assert_eq!(tabs.close(1), None);
        assert!(tabs.is_empty());
    }

    #[test]
    fn closing_another_tab_keeps_the_active_one() {
        let mut tabs = strip(&[1, 2, 3]);
        assert_eq!(tabs.close(1), Some(3));
        assert_eq!(tabs.close(9), Some(3));
        assert_eq!(tabs.tabs(), &[2, 3]);
    }

    #[test]
    fn next_and_previous_wrap() {
        let mut tabs = strip(&[1, 2, 3]);
        assert_eq!(tabs.activate_next(), Some(1));
        assert_eq!(tabs.activate_previous(), Some(3));
        assert_eq!(tabs.activate_previous(), Some(2));
        assert_eq!(TabStrip::<u32>::new().activate_next(), None);
    }

    #[test]
    fn replacing_a_tab_keeps_its_position_and_active_state() {
        let mut tabs = strip(&[1, 2, 3]);
        tabs.activate(2);
        assert!(tabs.replace(2, 9));
        assert_eq!((tabs.tabs(), tabs.active()), (&[1, 9, 3][..], Some(9)));
        assert!(tabs.replace(1, 8));
        assert_eq!((tabs.tabs(), tabs.active()), (&[8, 9, 3][..], Some(9)));
        assert!(!tabs.replace(5, 6), "unknown tab");
        assert!(!tabs.replace(8, 3), "target already open");
        assert_eq!(tabs.tabs(), &[8, 9, 3]);
    }

    #[test]
    fn activate_ignores_unknown_tabs() {
        let mut tabs = strip(&[1]);
        assert!(!tabs.activate(5));
        assert_eq!(tabs.active(), Some(1));
    }

    #[test]
    fn move_before_reorders_without_touching_the_active_tab() {
        let mut tabs = strip(&[1, 2, 3, 4]);
        tabs.activate(2);
        assert!(tabs.move_before(4, Some(2)));
        assert_eq!(tabs.tabs(), &[1, 4, 2, 3]);
        assert!(tabs.move_before(1, None));
        assert_eq!(tabs.tabs(), &[4, 2, 3, 1]);
        assert!(tabs.move_before(4, Some(1)));
        assert_eq!(tabs.tabs(), &[2, 3, 4, 1]);
        assert_eq!(tabs.active(), Some(2));
    }

    #[test]
    fn move_before_reports_no_ops() {
        let mut tabs = strip(&[1, 2, 3]);
        assert!(!tabs.move_before(2, Some(2)), "onto itself");
        assert!(!tabs.move_before(2, Some(3)), "already right before it");
        assert!(!tabs.move_before(3, None), "already last");
        assert!(!tabs.move_before(9, Some(1)), "unknown tab");
        assert!(!tabs.move_before(1, Some(9)), "unknown anchor");
        assert_eq!(tabs.tabs(), &[1, 2, 3]);
    }

    #[test]
    fn would_move_matches_move_before() {
        let tabs = strip(&[1, 2, 3]);
        for tab in [1, 2, 3, 9] {
            for before in [None, Some(1), Some(2), Some(3), Some(9)] {
                let mut copy = tabs.clone();
                assert_eq!(tabs.would_move(tab, before), copy.move_before(tab, before));
            }
        }
    }

    #[test]
    fn open_before_inserts_activates_or_moves() {
        let mut tabs = strip(&[1, 2]);
        tabs.open_before(7, Some(2));
        assert_eq!((tabs.tabs(), tabs.active()), (&[1, 7, 2][..], Some(7)));
        tabs.open_before(8, None);
        assert_eq!((tabs.tabs(), tabs.active()), (&[1, 7, 2, 8][..], Some(8)));
        tabs.open_before(1, None);
        assert_eq!((tabs.tabs(), tabs.active()), (&[7, 2, 8, 1][..], Some(1)));
    }

    #[test]
    fn close_target_lists_follow_display_order() {
        let tabs = strip(&[1, 2, 3, 4]);
        assert_eq!(tabs.others(2), vec![1, 3, 4]);
        assert_eq!(tabs.right_of(2), vec![3, 4]);
        assert!(tabs.right_of(4).is_empty());
        assert!(tabs.others(9).is_empty());
        assert!(tabs.right_of(9).is_empty());
        assert_eq!(tabs.next_after(2), Some(3));
        assert_eq!(tabs.next_after(4), None);
    }
}
