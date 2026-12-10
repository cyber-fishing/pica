//! Per-pane view state (docs §3).

use std::ops::Range;
use std::sync::OnceLock;

use pica_buffer::{BufferOffset, Rope, SelectionSet};
use pica_markdown::SyntaxTree;

use crate::find::FindState;
use crate::height::{HeightEstimator, HeightSumTree};
use crate::pixels::Pixels;
use crate::projection::ProjectionPolicy;
use crate::scroll::ScrollAnchor;
use crate::sync::estimate_blocks;

/// Lazy wrapper around [`HeightSumTree`] so panes that never query block heights
/// (for example Rune `pica-ui` panes that manage layout through `El::virtual_rows`)
/// allocate zero height-tree nodes and pay zero per-edit estimation or splice work.
///
/// The first call to [`PaneState::heights`], [`PaneState::set_block_measured`],
/// or [`PaneState::mark_heights_stale_except`] materializes the full
/// [`HeightSumTree`] on demand from the current CoW `(Rope, SyntaxTree, HeightEstimator)`
/// snapshot, maintaining 100% behavioral parity with eager construction.
#[derive(Debug)]
pub(crate) struct LazyHeights {
    tree: OnceLock<HeightSumTree>,
    /// Lightweight CoW snapshot kept only while `tree` is uninitialized.
    /// Updated in `O(1)` on commits so old document revisions are never retained.
    source: Option<(Rope, SyntaxTree, HeightEstimator)>,
}

impl Clone for LazyHeights {
    fn clone(&self) -> Self {
        if let Some(tree) = self.tree.get() {
            let cell = OnceLock::new();
            let _ = cell.set(tree.clone());
            Self {
                tree: cell,
                source: None,
            }
        } else {
            Self {
                tree: OnceLock::new(),
                source: self.source.clone(),
            }
        }
    }
}

impl LazyHeights {
    pub(crate) fn lazy(text: Rope, syntax: SyntaxTree, estimator: HeightEstimator) -> Self {
        Self {
            tree: OnceLock::new(),
            source: Some((text, syntax, estimator)),
        }
    }

    pub(crate) fn is_initialized(&self) -> bool {
        self.tree.get().is_some()
    }

    pub(crate) fn get(&self) -> &HeightSumTree {
        self.tree.get_or_init(|| match &self.source {
            Some((text, syntax, estimator)) => {
                let blocks = estimate_blocks(text, syntax, *estimator, 0..syntax.top_level_count());
                HeightSumTree::from_blocks(blocks)
            }
            None => HeightSumTree::new(),
        })
    }

    pub(crate) fn get_mut(&mut self) -> &mut HeightSumTree {
        let _ = self.get();
        self.source = None;
        self.tree.get_mut().unwrap_or_else(|| unreachable!())
    }

    pub(crate) fn get_mut_if_initialized(&mut self) -> Option<&mut HeightSumTree> {
        let tree = self.tree.get_mut()?;
        self.source = None;
        Some(tree)
    }

    pub(crate) fn update_source(
        &mut self,
        text: Rope,
        syntax: SyntaxTree,
        estimator: HeightEstimator,
    ) {
        if self.tree.get().is_none() {
            self.source = Some((text, syntax, estimator));
        }
    }

    pub(crate) fn set_estimator_if_uninitialized(&mut self, estimator: HeightEstimator) -> bool {
        if self.tree.get().is_none() {
            if let Some((_, _, current)) = &mut self.source {
                *current = estimator;
            }
            true
        } else {
            false
        }
    }
}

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
    pub(crate) heights: LazyHeights,
    pub(crate) scroll_anchor: ScrollAnchor,
    find: FindState,
}

impl PaneState {
    /// Creates a pane with a caret at the start of the document and a lazily
    /// initialized height tree.
    pub(crate) fn new(heights: LazyHeights) -> Self {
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

    /// Returns `true` if this pane has materialized its [`HeightSumTree`].
    #[must_use]
    pub fn is_heights_initialized(&self) -> bool {
        self.heights.is_initialized()
    }

    /// Returns the block heights, initializing the tree lazily on first use.
    #[must_use]
    pub fn heights(&self) -> &HeightSumTree {
        self.heights.get()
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
        self.heights
            .get_mut()
            .set_measured(index, height, width_epoch)
    }

    /// Marks measured heights of other width epochs stale. See
    /// [`HeightSumTree::mark_stale_except`].
    pub fn mark_heights_stale_except(&mut self, width_epoch: u64) {
        self.heights.get_mut().mark_stale_except(width_epoch);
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
