//! The pure stacks behind navigation: the back/forward history of places and
//! the stack of recently closed tabs (no gpui).

/// How many places the back/forward history keeps.
pub const HISTORY_CAP: usize = 100;

/// How many closed tabs can be reopened.
pub const CLOSED_CAP: usize = 20;

/// A place in the history.
pub trait Place: Clone {
    /// Whether `self` and `other` are the same place, so that moving from one
    /// to the other does not deserve an entry of its own.
    fn same_place(&self, other: &Self) -> bool;
}

/// Browser-style history: a list of places and the one the user is at.
///
/// The entry under the cursor always stands for the current place; its
/// position is refreshed as the user moves around inside it, so going back
/// to it later returns to where the user left it.
#[derive(Clone, Debug)]
pub struct History<L> {
    entries: Vec<L>,
    cursor: usize,
    cap: usize,
}

impl<L: Place> History<L> {
    /// Creates an empty history that keeps at most `cap` places, with a
    /// minimum capacity of one.
    pub fn new(cap: usize) -> Self {
        Self {
            entries: Vec::new(),
            cursor: 0,
            cap: cap.max(1),
        }
    }

    /// The place the user is at.
    pub fn current(&self) -> Option<&L> {
        self.entries.get(self.cursor)
    }

    /// The place immediately before the current one, if any.
    pub fn previous(&self) -> Option<&L> {
        self.cursor
            .checked_sub(1)
            .and_then(|idx| self.entries.get(idx))
    }

    /// Whether an earlier place exists.
    pub fn has_previous(&self) -> bool {
        self.cursor > 0
    }

    /// Whether a later place exists after navigating back.
    pub fn has_next(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }

    /// Replaces the current place with `place`: the user moved inside it.
    pub fn update_current(&mut self, place: L) {
        match self.entries.get_mut(self.cursor) {
            Some(current) => *current = place,
            None => self.entries.push(place),
        }
    }

    /// Makes `place` the current place. Arriving at the place already
    /// current only refreshes it; otherwise everything ahead of the cursor
    /// is dropped and `place` is added after the current one.
    pub fn visit(&mut self, place: L) {
        if self
            .current()
            .is_none_or(|current| current.same_place(&place))
        {
            self.update_current(place);
            return;
        }
        self.entries.truncate(self.cursor + 1);
        self.entries.push(place);
        if self.entries.len() > self.cap {
            self.entries.remove(0);
        }
        self.cursor = self.entries.len() - 1;
    }

    /// Moves to the nearest earlier `usable` place and returns it.
    pub fn back(&mut self, usable: impl Fn(&L) -> bool) -> Option<L> {
        let index = self.entries[..self.cursor.min(self.entries.len())]
            .iter()
            .rposition(usable)?;
        self.cursor = index;
        self.entries.get(index).cloned()
    }

    /// Moves to the nearest later `usable` place and returns it.
    pub fn forward(&mut self, usable: impl Fn(&L) -> bool) -> Option<L> {
        let index = self
            .entries
            .iter()
            .enumerate()
            .skip(self.cursor + 1)
            .find_map(|(index, place)| usable(place).then_some(index))?;
        self.cursor = index;
        self.entries.get(index).cloned()
    }

    /// Lets `edit` rewrite every place (a renamed file's new path).
    pub fn edit_places(&mut self, edit: impl FnMut(&mut L)) {
        self.entries.iter_mut().for_each(edit);
    }

    #[cfg(test)]
    fn places(&self) -> &[L] {
        &self.entries
    }
}

/// The most recently closed items, newest last.
#[derive(Clone, Debug)]
pub struct ClosedStack<T> {
    items: Vec<T>,
    cap: usize,
}

impl<T> ClosedStack<T> {
    /// Creates an empty stack that keeps at most `cap` items, with a minimum
    /// capacity of one.
    pub fn new(cap: usize) -> Self {
        Self {
            items: Vec::new(),
            cap: cap.max(1),
        }
    }

    /// Remembers a closed item, forgetting the oldest beyond the cap.
    pub fn push(&mut self, item: T) {
        self.items.push(item);
        if self.items.len() > self.cap {
            self.items.remove(0);
        }
    }

    /// The newest item for which `usable` holds. Newer items that are not
    /// usable are dropped on the way.
    pub fn pop_usable(&mut self, usable: impl Fn(&T) -> bool) -> Option<T> {
        while let Some(item) = self.items.pop() {
            if usable(&item) {
                return Some(item);
            }
        }
        None
    }

    /// Lets `edit` rewrite every remembered item.
    pub fn edit_items(&mut self, edit: impl FnMut(&mut T)) {
        self.items.iter_mut().for_each(edit);
    }

    /// The number of restorable items.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether anything is waiting to be reopened.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct At(&'static str, u32);

    impl Place for At {
        fn same_place(&self, other: &Self) -> bool {
            self.0 == other.0 && self.1 == other.1
        }
    }

    fn any(_: &At) -> bool {
        true
    }

    fn history(places: &[At]) -> History<At> {
        let mut history = History::new(HISTORY_CAP);
        for place in places {
            history.visit(place.clone());
        }
        history
    }

    #[test]
    fn visiting_the_current_place_only_refreshes_it() {
        let mut history = history(&[At("a", 1)]);
        history.visit(At("a", 1));
        assert_eq!(history.places(), [At("a", 1)]);
    }

    #[test]
    fn back_and_forward_walk_the_places() {
        let mut history = history(&[At("a", 1), At("b", 1), At("c", 1)]);
        assert_eq!(history.back(any), Some(At("b", 1)));
        assert_eq!(history.back(any), Some(At("a", 1)));
        assert_eq!(history.back(any), None);
        assert_eq!(history.forward(any), Some(At("b", 1)));
        assert_eq!(history.forward(any), Some(At("c", 1)));
        assert_eq!(history.forward(any), None);
    }

    #[test]
    fn moving_inside_a_place_is_remembered_for_the_way_back() {
        let mut history = history(&[At("a", 1)]);
        history.update_current(At("a", 7));
        history.visit(At("b", 1));
        assert_eq!(history.back(any), Some(At("a", 7)));
    }

    #[test]
    fn a_new_visit_drops_the_forward_places() {
        let mut history = history(&[At("a", 1), At("b", 1), At("c", 1)]);
        history.back(any);
        history.back(any);
        history.visit(At("d", 1));
        assert_eq!(history.places(), [At("a", 1), At("d", 1)]);
        assert_eq!(history.forward(any), None);
        assert_eq!(history.back(any), Some(At("a", 1)));
    }

    #[test]
    fn unusable_places_are_skipped_in_both_directions() {
        let mut history = history(&[At("a", 1), At("gone", 1), At("c", 1), At("gone", 2)]);
        let alive = |place: &At| place.0 != "gone";
        assert_eq!(history.back(alive), Some(At("c", 1)));
        assert_eq!(history.back(alive), Some(At("a", 1)));
        assert_eq!(history.back(alive), None);
        assert_eq!(history.forward(alive), Some(At("c", 1)));
        assert_eq!(history.forward(alive), None);
    }

    #[test]
    fn the_history_is_capped_at_its_oldest_end() {
        let mut history = History::new(3);
        for line in 0..5 {
            history.visit(At("a", line));
        }
        assert_eq!(history.places(), [At("a", 2), At("a", 3), At("a", 4)]);
        assert_eq!(history.current(), Some(&At("a", 4)));
    }

    #[test]
    fn an_empty_history_goes_nowhere() {
        let mut history = History::<At>::new(HISTORY_CAP);
        assert_eq!(history.back(any), None);
        assert_eq!(history.forward(any), None);
        assert_eq!(history.current(), None);
    }

    #[test]
    fn editing_places_rewrites_every_entry_without_moving_the_cursor() {
        let mut history = history(&[At("a", 1), At("b", 2), At("c", 3)]);
        history.back(any);
        history.edit_places(|place| place.1 += 10);
        assert_eq!(history.places(), [At("a", 11), At("b", 12), At("c", 13)]);
        assert_eq!(history.current(), Some(&At("b", 12)));
        assert_eq!(history.forward(any), Some(At("c", 13)));
    }

    #[test]
    fn the_closed_stack_reopens_newest_first_and_skips_the_unusable() {
        let mut closed = ClosedStack::new(CLOSED_CAP);
        for name in ["a", "b", "c"] {
            closed.push(name);
        }
        assert_eq!(closed.len(), 3);
        assert_eq!(closed.pop_usable(|name| *name != "c"), Some("b"));
        assert_eq!(closed.len(), 1);
        assert_eq!(closed.pop_usable(|_| true), Some("a"));
        assert_eq!(closed.pop_usable(|_| true), None);
        assert!(closed.is_empty());
    }

    #[test]
    fn the_closed_stack_forgets_the_oldest_beyond_its_cap() {
        let mut closed = ClosedStack::new(2);
        for n in 0..4 {
            closed.push(n);
        }
        assert_eq!(closed.pop_usable(|_| true), Some(3));
        assert_eq!(closed.pop_usable(|_| true), Some(2));
        assert_eq!(closed.pop_usable(|_| true), None);
    }

    #[test]
    fn editing_closed_items_rewrites_every_remembered_item() {
        let mut closed = ClosedStack::new(CLOSED_CAP);
        closed.push(At("a", 1));
        closed.push(At("b", 2));
        closed.edit_items(|place| place.1 += 10);
        assert_eq!(closed.pop_usable(|_| true), Some(At("b", 12)));
        assert_eq!(closed.pop_usable(|_| true), Some(At("a", 11)));
        assert!(closed.is_empty());
    }
}
