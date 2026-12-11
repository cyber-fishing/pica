//! Per-pane view state (docs §3).

use std::ops::Range;

use pica_buffer::{BufferOffset, SelectionSet};

use crate::find::FindState;
use crate::projection::ProjectionPolicy;

/// Identifies one pane attached to a [`DocumentSession`](crate::DocumentSession).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneId(u64);

impl PaneId {
    /// Wraps a raw id; only the session hands out ids.
    pub(crate) const fn new(value: u64) -> Self {
        Self(value)
    }
}

/// Everything one view of a document keeps for itself: selections, projection,
/// IME marked range and find state. All positions are buffer offsets, so the
/// owning session can keep them valid across edits made through other panes.
#[derive(Clone, Debug)]
pub struct PaneState {
    pub(crate) selections: SelectionSet,
    projection: ProjectionPolicy,
    pub(crate) marked_range: Option<Range<BufferOffset>>,
    find: FindState,
}

impl PaneState {
    /// Creates a pane with a caret at the start of the document.
    pub(crate) fn new() -> Self {
        Self {
            selections: SelectionSet::caret(BufferOffset::ZERO),
            projection: ProjectionPolicy::default(),
            marked_range: None,
            find: FindState::new(),
        }
    }

    /// Returns the selections.
    #[must_use]
    pub fn selections(&self) -> &SelectionSet {
        &self.selections
    }

    /// Replaces the selections. They must be valid for the document text.
    pub fn set_selections(&mut self, selections: SelectionSet) {
        self.selections = selections;
    }

    /// Returns the projection policy.
    #[must_use]
    pub fn projection(&self) -> ProjectionPolicy {
        self.projection
    }

    /// Switches the projection. Selections are untouched: positions stay
    /// anchored by buffer offset (docs §6.2).
    pub fn set_projection(&mut self, policy: ProjectionPolicy) {
        self.projection = policy;
    }

    /// Returns the IME composition range. While it is `Some`, the layers above
    /// freeze auto-pairing, Markdown shortcuts and delimiter folding.
    #[must_use]
    pub fn marked_range(&self) -> Option<Range<BufferOffset>> {
        self.marked_range.clone()
    }

    /// Sets or clears the IME composition range.
    pub fn set_marked_range(&mut self, range: Option<Range<BufferOffset>>) {
        self.marked_range = range;
    }

    /// Returns the find state.
    #[must_use]
    pub fn find(&self) -> &FindState {
        &self.find
    }

    /// Returns the find state for updating the query and results.
    pub fn find_mut(&mut self) -> &mut FindState {
        &mut self.find
    }
}
