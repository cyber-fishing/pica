//! Per-pane view state (docs §3).

use std::ops::Range;

use pica_buffer::{BufferOffset, SelectionSet};

use crate::find::FindState;
use crate::height::HeightSumTree;
use crate::pixels::Pixels;
use crate::projection::ProjectionPolicy;
use crate::scroll::ScrollAnchor;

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
/// scroll anchor, block heights and find state. All positions are buffer
/// offsets, so the owning session can keep them valid across edits made
/// through other panes.
#[derive(Clone, Debug)]
pub struct PaneState {
    pub(crate) selections: SelectionSet,
    projection: ProjectionPolicy,
    pub(crate) marked_range: Option<Range<BufferOffset>>,
    pub(crate) heights: HeightSumTree,
    pub(crate) scroll_anchor: ScrollAnchor,
    find: FindState,
}

impl PaneState {
    /// Creates a pane with a caret at the start of the document.
    pub(crate) fn new(heights: HeightSumTree) -> Self {
        Self {
            selections: SelectionSet::caret(BufferOffset::ZERO),
            projection: ProjectionPolicy::default(),
            marked_range: None,
            heights,
            scroll_anchor: ScrollAnchor::top(),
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

    /// Switches the projection. Selections and the scroll anchor's offset are
    /// untouched: positions stay anchored by buffer offset (docs §6.2).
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

    /// Returns the block heights.
    #[must_use]
    pub fn heights(&self) -> &HeightSumTree {
        &self.heights
    }

    /// Records a measured height for top-level block `index` at
    /// `width_epoch` and returns the signed height change, or `None` when
    /// there is no such block. See [`HeightSumTree::set_measured`].
    pub fn set_block_measured(
        &mut self,
        index: usize,
        height: Pixels,
        width_epoch: u64,
    ) -> Option<Pixels> {
        self.heights.set_measured(index, height, width_epoch)
    }

    /// Marks measured heights of other width epochs stale. See
    /// [`HeightSumTree::mark_stale_except`].
    pub fn mark_heights_stale_except(&mut self, width_epoch: u64) {
        self.heights.mark_stale_except(width_epoch);
    }

    /// Returns the scroll anchor.
    #[must_use]
    pub fn scroll_anchor(&self) -> ScrollAnchor {
        self.scroll_anchor
    }

    /// Replaces the scroll anchor.
    pub fn set_scroll_anchor(&mut self, anchor: ScrollAnchor) {
        self.scroll_anchor = anchor;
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
