//! Visible-block-prioritized spell/grammar check planning for large documents.
//!
//! Builds revision-stamped, per-block CST skip ranges and checkable spans
//! bounded to the visible viewport plus an overscan margin, so 1M-word
//! documents never stall UI frames or background spellcheck workers.

use std::ops::Range;

use pica_buffer::Revision;
use pica_markdown::{
    BlockSpellRanges, SpellRangeOptions, extract_block_spell_ranges, merge_byte_ranges,
};

use crate::DocumentSession;

/// Default number of neighboring top-level blocks to pre-warm on each side of
/// the visible viewport.
pub const DEFAULT_SPELL_OVERSCAN_BLOCKS: usize = 8;

/// Default maximum number of top-level blocks scheduled in one viewport-scoped
/// spellcheck pass.
pub const DEFAULT_SPELL_MAX_BLOCKS: usize = 64;

/// Configuration for building a visible-block-prioritized [`SpellCheckPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellCheckWindow {
    /// Range of top-level CST block indices currently visible in the viewport.
    pub visible_blocks: Range<usize>,
    /// Number of neighboring blocks before and after `visible_blocks` to check
    /// immediately after visible blocks.
    pub overscan_blocks: usize,
    /// Hard cap on the number of top-level blocks included in one plan pass.
    pub max_blocks: usize,
    /// When `true`, any remaining capacity below `max_blocks` after visible and
    /// overscan blocks is filled outward with [`BlockCheckPriority::Background`]
    /// blocks. Defaults to `false`.
    pub include_background: bool,
}

impl SpellCheckWindow {
    /// Creates a window centered on `visible_blocks` with default overscan and
    /// block budget.
    #[must_use]
    pub const fn new(visible_blocks: Range<usize>) -> Self {
        Self {
            visible_blocks,
            overscan_blocks: DEFAULT_SPELL_OVERSCAN_BLOCKS,
            max_blocks: DEFAULT_SPELL_MAX_BLOCKS,
            include_background: false,
        }
    }

    /// Sets the number of neighboring blocks to pre-warm on each side of the
    /// viewport.
    #[must_use]
    pub const fn with_overscan(mut self, overscan_blocks: usize) -> Self {
        self.overscan_blocks = overscan_blocks;
        self
    }

    /// Sets the maximum number of top-level blocks scheduled in this plan.
    #[must_use]
    pub const fn with_max_blocks(mut self, max_blocks: usize) -> Self {
        self.max_blocks = max_blocks;
        self
    }

    /// Configures whether blocks beyond the overscan margin are scheduled as
    /// [`BlockCheckPriority::Background`] up to `max_blocks`.
    #[must_use]
    pub const fn with_include_background(mut self, include_background: bool) -> Self {
        self.include_background = include_background;
        self
    }
}

/// Scheduling priority for a top-level CST block inside [`SpellCheckPlan`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BlockCheckPriority {
    /// Block is currently inside the visible viewport.
    Visible,
    /// Block is inside the overscan margin immediately around the viewport.
    Nearby,
    /// Block lies outside both the visible viewport and overscan margin.
    Background,
}

/// One scheduled top-level CST block and its extracted skip/checkable ranges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedSpellBlock {
    /// Scheduling priority bucket.
    pub priority: BlockCheckPriority,
    /// Extracted CST skip ranges and checkable spans for this block.
    pub ranges: BlockSpellRanges,
}

/// Revision-stamped, visible-block-prioritized spell/grammar check plan for a
/// [`DocumentSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellCheckPlan {
    /// Document revision this plan was built from (for stale-result fencing).
    pub revision: Revision,
    /// Total number of top-level CST blocks in the document.
    pub total_blocks: usize,
    /// Scheduled blocks ordered by priority: [`BlockCheckPriority::Visible`] in
    /// document order, then [`BlockCheckPriority::Nearby`] expanding outward
    /// from the viewport, then optional [`BlockCheckPriority::Background`].
    pub blocks: Vec<PlannedSpellBlock>,
    /// `true` when additional top-level blocks exist outside this bounded plan.
    pub truncated: bool,
}

impl SpellCheckPlan {
    /// Builds a viewport-prioritized spellcheck plan for `session`.
    ///
    /// Complexity is proportional only to the selected blocks (bounded by
    /// `window.max_blocks`), never the total document length.
    #[must_use]
    pub fn build(
        session: &DocumentSession,
        window: &SpellCheckWindow,
        options: &SpellRangeOptions<'_>,
    ) -> Self {
        let revision = session.revision();
        let syntax = session.syntax();
        let total_blocks = syntax.top_level_count();

        if total_blocks == 0 || window.max_blocks == 0 {
            return Self {
                revision,
                total_blocks,
                blocks: Vec::new(),
                truncated: total_blocks > 0,
            };
        }

        let vis_start = window.visible_blocks.start.min(total_blocks);
        let vis_end = window.visible_blocks.end.clamp(vis_start, total_blocks);
        let budget = window.max_blocks.min(total_blocks);

        let mut schedule: Vec<(usize, BlockCheckPriority)> = Vec::with_capacity(budget);

        // 1. Visible blocks first, in ascending document order.
        for block_idx in vis_start..vis_end {
            if schedule.len() >= budget {
                break;
            }
            schedule.push((block_idx, BlockCheckPriority::Visible));
        }

        // 2. Overscan blocks expanding outward symmetrically from the viewport.
        let max_expand = if window.include_background {
            total_blocks
        } else {
            window.overscan_blocks
        };
        for dist in 1..=max_expand {
            if schedule.len() >= budget {
                break;
            }
            let priority = if dist <= window.overscan_blocks {
                BlockCheckPriority::Nearby
            } else {
                BlockCheckPriority::Background
            };
            let mut progressed = false;

            if let Some(before) = vis_start.checked_sub(dist) {
                progressed = true;
                schedule.push((before, priority));
                if schedule.len() >= budget {
                    break;
                }
            }
            let after = vis_end.saturating_add(dist - 1);
            if after < total_blocks {
                progressed = true;
                schedule.push((after, priority));
            }
            if !progressed {
                break;
            }
        }

        let reader = session.text().reader();
        let mut blocks = Vec::with_capacity(schedule.len());
        for (block_idx, priority) in schedule {
            if let Some(ranges) = extract_block_spell_ranges(syntax, &reader, block_idx, options) {
                blocks.push(PlannedSpellBlock { priority, ranges });
            }
        }

        let truncated = blocks.len() < total_blocks;
        Self {
            revision,
            total_blocks,
            blocks,
            truncated,
        }
    }

    /// Builds a full-document spellcheck plan covering every top-level block in
    /// document order.
    #[must_use]
    pub fn full(session: &DocumentSession, options: &SpellRangeOptions<'_>) -> Self {
        let total = session.syntax().top_level_count();
        let window = SpellCheckWindow::new(0..total)
            .with_overscan(0)
            .with_max_blocks(total);
        Self::build(session, &window, options)
    }

    /// Returns `true` when this plan still matches `session.revision()`.
    #[must_use]
    pub fn is_fresh(&self, session: &DocumentSession) -> bool {
        self.revision == session.revision()
    }

    /// Looks up a planned block by its top-level CST block index.
    #[must_use]
    pub fn block(&self, block_index: usize) -> Option<&PlannedSpellBlock> {
        self.blocks
            .iter()
            .find(|b| b.ranges.block_index == block_index)
    }

    /// Returns document-coordinate skip ranges for `block_index`, if planned.
    #[must_use]
    pub fn skip_ranges_for_block(&self, block_index: usize) -> Option<&[Range<usize>]> {
        self.block(block_index)
            .map(|b| b.ranges.skip_ranges.as_slice())
    }

    /// Returns block-relative (0-based) skip ranges for `block_index`, ready to
    /// pass directly into `El::spellcheck_skip`.
    #[must_use]
    pub fn block_relative_skip_ranges(&self, block_index: usize) -> Option<Vec<Range<usize>>> {
        self.block(block_index)
            .map(|b| b.ranges.block_relative_skip_ranges())
    }

    /// Returns all checkable natural-language spans across planned blocks in
    /// priority order (visible blocks first, then overscan).
    #[must_use]
    pub fn prioritized_checkable_spans(&self) -> Vec<Range<usize>> {
        let mut spans = Vec::new();
        for block in &self.blocks {
            spans.extend(block.ranges.checkable_spans.iter().cloned());
        }
        spans
    }

    /// Returns all checkable natural-language spans across planned blocks sorted
    /// in ascending document byte order.
    #[must_use]
    pub fn document_ordered_checkable_spans(&self) -> Vec<Range<usize>> {
        let mut ordered: Vec<&BlockSpellRanges> = self.blocks.iter().map(|b| &b.ranges).collect();
        ordered.sort_by_key(|b| b.block_index);
        let mut spans = Vec::new();
        for block in ordered {
            spans.extend(block.checkable_spans.iter().cloned());
        }
        spans
    }

    /// Returns the sorted, merged union of skip ranges across all planned
    /// blocks.
    #[must_use]
    pub fn merged_skip_ranges(&self) -> Vec<Range<usize>> {
        let mut all = Vec::new();
        for block in &self.blocks {
            all.extend(block.ranges.skip_ranges.iter().cloned());
        }
        merge_byte_ranges(all)
    }
}
