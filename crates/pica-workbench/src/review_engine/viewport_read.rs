//! Scroll-proven viewport-read coverage tracking for document review.
//!
//! Rather than trusting rubber-stamped checkboxes, [`ViewportReadTracker`]
//! records which changed block/hunk indices (or line ranges) actually scrolled
//! into view, computes exact review coverage, and automatically resets to 0%
//! whenever the document's content fingerprint or revision changes.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use super::risk::normalize_workspace_path;

/// Computed viewport-read coverage snapshot for one document revision.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewportReadProgress {
    /// Number of distinct change blocks/units proven visible in the viewport.
    pub read_units: usize,
    /// Total number of change blocks/units tracked for this document revision.
    pub total_units: usize,
    /// Completion ratio in `[0.0, 1.0]` (`1.0` when `total_units == 0`).
    pub ratio: f32,
    /// `true` when every change block has been seen in the viewport.
    pub fully_read: bool,
    /// Sorted 0-based indices of change blocks that have not yet been viewed.
    pub unread_indices: Vec<usize>,
}

/// Tracks scroll-proven viewport coverage for one `(doc_path, content_fingerprint, total_change_blocks)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewportReadTracker {
    doc_path: String,
    content_fingerprint: String,
    revision: Option<u64>,
    total_units: usize,
    change_line_ranges: Option<Vec<Range<usize>>>,
    read_units: BTreeSet<usize>,
}

impl ViewportReadTracker {
    /// Creates a new tracker pinned to `(doc_path, content_fingerprint, total_change_blocks)`.
    #[must_use]
    pub fn new(
        doc_path: impl AsRef<str>,
        content_fingerprint: impl Into<String>,
        total_change_blocks: usize,
    ) -> Self {
        Self {
            doc_path: normalize_workspace_path(doc_path.as_ref()),
            content_fingerprint: content_fingerprint.into(),
            revision: None,
            total_units: total_change_blocks,
            change_line_ranges: None,
            read_units: BTreeSet::new(),
        }
    }

    /// Creates a tracker pinned to explicit per-block line ranges (0-based or 1-based half-open
    /// ranges consistent with [`Self::mark_line_range_read`]).
    #[must_use]
    pub fn from_line_ranges(
        doc_path: impl AsRef<str>,
        content_fingerprint: impl Into<String>,
        change_line_ranges: Vec<Range<usize>>,
    ) -> Self {
        let total_units = change_line_ranges.len();
        Self {
            doc_path: normalize_workspace_path(doc_path.as_ref()),
            content_fingerprint: content_fingerprint.into(),
            revision: None,
            total_units,
            change_line_ranges: Some(change_line_ranges),
            read_units: BTreeSet::new(),
        }
    }

    /// Attaches an opaque document revision number to this tracker.
    #[must_use]
    pub const fn with_revision(mut self, revision: Option<u64>) -> Self {
        self.revision = revision;
        self
    }

    /// Normalized workspace-relative document path.
    #[must_use]
    pub fn doc_path(&self) -> &str {
        &self.doc_path
    }

    /// Pinned content fingerprint for this coverage session.
    #[must_use]
    pub fn content_fingerprint(&self) -> &str {
        &self.content_fingerprint
    }

    /// Pinned document revision, if any.
    #[must_use]
    pub const fn revision(&self) -> Option<u64> {
        self.revision
    }

    /// Total number of tracked change blocks/units.
    #[must_use]
    pub const fn total_units(&self) -> usize {
        self.total_units
    }

    /// Records every changed block/hunk index in `visible_blocks` (`start..end`) as read,
    /// clamped to `0..total_units`.
    ///
    /// Returns the number of newly marked units.
    pub fn mark_visible_range(&mut self, visible_blocks: Range<usize>) -> usize {
        let start = visible_blocks.start.min(self.total_units);
        let end = visible_blocks.end.min(self.total_units);
        let mut added = 0_usize;
        for idx in start..end {
            if self.read_units.insert(idx) {
                added += 1;
            }
        }
        added
    }

    /// Marks one changed block/hunk index as read if `index < total_units`.
    ///
    /// Returns `true` if `index` transitioned from unread to read.
    pub fn mark_block_read(&mut self, index: usize) -> bool {
        if index < self.total_units {
            self.read_units.insert(index)
        } else {
            false
        }
    }

    /// Records viewport coverage for the visible line range `visible_lines` (`start_line..end_line`).
    ///
    /// - When created with [`Self::from_line_ranges`] (or configured via [`Self::sync_line_ranges`]),
    ///   marks every changed block whose line range intersects `visible_lines`.
    /// - Otherwise, treats `visible_lines` directly as unit indices clamped to `0..total_units`.
    ///
    /// Returns the number of newly marked units.
    pub fn mark_line_range_read(&mut self, visible_lines: Range<usize>) -> usize {
        let Some(ranges) = &self.change_line_ranges else {
            return self.mark_visible_range(visible_lines);
        };
        if visible_lines.start >= visible_lines.end {
            return 0;
        }
        let mut added = 0_usize;
        for (idx, block_range) in ranges.iter().enumerate() {
            if ranges_intersect(block_range, &visible_lines) && self.read_units.insert(idx) {
                added += 1;
            }
        }
        added
    }

    /// Synchronizes the tracker with the document's latest `(content_fingerprint, revision, total_change_blocks)`.
    ///
    /// If the content fingerprint, revision, or block count changed, all recorded progress
    /// is automatically cleared back to 0% and `true` is returned. Otherwise existing progress
    /// is preserved and `false` is returned.
    pub fn sync_document(
        &mut self,
        content_fingerprint: impl Into<String>,
        revision: Option<u64>,
        total_change_blocks: usize,
    ) -> bool {
        let next_fp = content_fingerprint.into();
        let revision_diverged = match (self.revision, revision) {
            (Some(old), Some(new)) => old != new,
            (None, Some(_)) | (Some(_), None) => false,
            (None, None) => false,
        };
        let changed = self.content_fingerprint != next_fp
            || revision_diverged
            || self.total_units != total_change_blocks
            || self.change_line_ranges.is_some();
        if changed {
            self.content_fingerprint = next_fp;
            self.revision = revision;
            self.total_units = total_change_blocks;
            self.change_line_ranges = None;
            self.read_units.clear();
            true
        } else {
            if self.revision.is_none() {
                self.revision = revision;
            }
            false
        }
    }

    /// Synchronizes the tracker with updated line-range change blocks, automatically
    /// resetting progress to 0% if the fingerprint, revision, or line ranges changed.
    pub fn sync_line_ranges(
        &mut self,
        content_fingerprint: impl Into<String>,
        revision: Option<u64>,
        change_line_ranges: Vec<Range<usize>>,
    ) -> bool {
        let next_fp = content_fingerprint.into();
        let revision_diverged = match (self.revision, revision) {
            (Some(old), Some(new)) => old != new,
            _ => false,
        };
        let ranges_changed = self.change_line_ranges.as_ref() != Some(&change_line_ranges);
        if self.content_fingerprint != next_fp || revision_diverged || ranges_changed {
            self.content_fingerprint = next_fp;
            self.revision = revision;
            self.total_units = change_line_ranges.len();
            self.change_line_ranges = Some(change_line_ranges);
            self.read_units.clear();
            true
        } else {
            if self.revision.is_none() {
                self.revision = revision;
            }
            false
        }
    }

    /// Clears all read progress without changing the pinned document metadata.
    pub fn reset(&mut self) {
        self.read_units.clear();
    }

    /// Computes the current [`ViewportReadProgress`] snapshot.
    #[must_use]
    pub fn progress(&self) -> ViewportReadProgress {
        if self.total_units == 0 {
            return ViewportReadProgress {
                read_units: 0,
                total_units: 0,
                ratio: 1.0,
                fully_read: true,
                unread_indices: Vec::new(),
            };
        }
        let read_units = self.read_units.len().min(self.total_units);
        let fully_read = read_units == self.total_units;
        let ratio = if fully_read {
            1.0
        } else {
            (read_units as f32 / self.total_units as f32).clamp(0.0, 1.0)
        };
        let unread_indices = (0..self.total_units)
            .filter(|idx| !self.read_units.contains(idx))
            .collect();
        ViewportReadProgress {
            read_units,
            total_units: self.total_units,
            ratio,
            fully_read,
            unread_indices,
        }
    }
}

fn ranges_intersect(block: &Range<usize>, visible: &Range<usize>) -> bool {
    if visible.start >= visible.end {
        return false;
    }
    if block.start >= block.end {
        // Zero-width marker (e.g. pure deletion anchor at line `block.start`).
        return block.start >= visible.start && block.start < visible.end;
    }
    block.start < visible.end && visible.start < block.end
}

/// Multi-document collection of [`ViewportReadTracker`]s keyed by normalized path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewportReadStore {
    trackers: BTreeMap<String, ViewportReadTracker>,
}

impl ViewportReadStore {
    /// Creates an empty [`ViewportReadStore`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            trackers: BTreeMap::new(),
        }
    }

    /// Returns a synchronized tracker for `doc_path`, creating one if absent or
    /// resetting it automatically if the fingerprint, revision, or block count changed.
    pub fn tracker_for(
        &mut self,
        doc_path: &str,
        content_fingerprint: &str,
        revision: Option<u64>,
        total_change_blocks: usize,
    ) -> &mut ViewportReadTracker {
        let key = normalize_workspace_path(doc_path);
        let tracker = self.trackers.entry(key.clone()).or_insert_with(|| {
            ViewportReadTracker::new(&key, content_fingerprint, total_change_blocks)
                .with_revision(revision)
        });
        tracker.sync_document(content_fingerprint, revision, total_change_blocks);
        tracker
    }

    /// Looks up the tracker for `doc_path`, if present.
    #[must_use]
    pub fn get(&self, doc_path: &str) -> Option<&ViewportReadTracker> {
        let key = normalize_workspace_path(doc_path);
        self.trackers.get(&key)
    }

    /// Removes the tracker for `doc_path`.
    pub fn remove(&mut self, doc_path: &str) -> Option<ViewportReadTracker> {
        let key = normalize_workspace_path(doc_path);
        self.trackers.remove(&key)
    }

    /// Computes aggregate read progress across all tracked documents.
    #[must_use]
    pub fn aggregate_progress(&self) -> ViewportReadProgress {
        let mut total_units = 0_usize;
        let mut read_units = 0_usize;
        for tracker in self.trackers.values() {
            let p = tracker.progress();
            total_units = total_units.saturating_add(p.total_units);
            read_units = read_units.saturating_add(p.read_units);
        }
        if total_units == 0 {
            return ViewportReadProgress {
                read_units: 0,
                total_units: 0,
                ratio: 1.0,
                fully_read: true,
                unread_indices: Vec::new(),
            };
        }
        let fully_read = read_units >= total_units;
        let ratio = if fully_read {
            1.0
        } else {
            (read_units as f32 / total_units as f32).clamp(0.0, 1.0)
        };
        ViewportReadProgress {
            read_units,
            total_units,
            ratio,
            fully_read,
            unread_indices: Vec::new(),
        }
    }
}
