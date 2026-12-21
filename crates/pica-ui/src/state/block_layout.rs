//! Incremental virtual block height feedback and stable monotonic block identity
//! tracking driven by `pica_markdown::SyntaxTree::changed_blocks_since`.
//!
//! Instead of wiping measured heights or invalidating every memoized block below
//! an insertion point whenever Enter / Backspace changes `top_level_count()`,
//! both tables apply the exact O(1)-lineage `BlockChange` delta:
//! - Unchanged prefix blocks (`0..old.start`) keep their exact measured heights
//!   and monotonic block IDs.
//! - Only replaced blocks (`old.start..old.end`) are invalidated.
//! - Surviving suffix blocks (`old.end..`) shift in place to `new.end..` while
//!   preserving both their measured heights and stable IDs.

use std::collections::HashMap;

use pica_editor::{PaneId, ProjectionPolicy};
use pica_markdown::{SyntaxId, SyntaxTree};
use pica_workspace::DocumentId;

/// Layout environment stamp scoping measured virtual row heights so width,
/// theme, or projection changes automatically drop stale entries.
///
/// Intentionally excludes `block_count`: structural insertions and deletions
/// preserve surviving block heights incrementally via [`SyntaxTree::changed_blocks_since`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct HeightEnvStamp {
    pub width_bucket: i32,
    pub theme_epoch: u64,
    pub policy: ProjectionPolicy,
}

struct PaneHeightEntry {
    stamp: HeightEnvStamp,
    syntax_id: Option<SyntaxId>,
    topology_epoch: u64,
    heights: HashMap<usize, f32>,
}

struct DocStableIds {
    syntax_id: SyntaxId,
    next_id: u64,
    ids: Vec<u64>,
}

impl DocStableIds {
    fn fresh(syntax: &SyntaxTree) -> Self {
        let count = syntax.top_level_count();
        let ids: Vec<u64> = (1..=(count as u64)).collect();
        Self {
            syntax_id: syntax.id(),
            next_id: (count as u64).saturating_add(1),
            ids,
        }
    }

    fn sync(&mut self, syntax: &SyntaxTree) {
        if self.syntax_id == syntax.id() {
            return;
        }
        let target_len = syntax.top_level_count();
        if let Some(delta) = syntax.changed_blocks_since(self.syntax_id)
            && delta.old.end <= self.ids.len()
        {
            let old_len = delta.old.len();
            let new_len = delta.new.len();
            let reused = old_len.min(new_len);
            let mut replacement = Vec::with_capacity(new_len);
            replacement.extend_from_slice(&self.ids[delta.old.start..delta.old.start + reused]);
            for _ in reused..new_len {
                replacement.push(self.next_id);
                self.next_id = self.next_id.saturating_add(1);
            }
            self.ids.splice(delta.old, replacement);
            // Guard against unexpected length drift while preserving prefix/suffix.
            while self.ids.len() < target_len {
                self.ids.push(self.next_id);
                self.next_id = self.next_id.saturating_add(1);
            }
            self.ids.truncate(target_len);
        } else {
            self.ids.clear();
            self.ids.reserve(target_len);
            for _ in 0..target_len {
                self.ids.push(self.next_id);
                self.next_id = self.next_id.saturating_add(1);
            }
        }
        self.syntax_id = syntax.id();
    }
}

/// Per-`(document, pane)` measured virtual block height table paired with
/// per-document stable monotonic block IDs.
#[derive(Default)]
pub(crate) struct VirtualHeightTable {
    docs: HashMap<(DocumentId, PaneId), PaneHeightEntry>,
    stable_ids: HashMap<DocumentId, DocStableIds>,
}

impl VirtualHeightTable {
    /// Synchronizes monotonic stable block IDs for `doc` against `syntax`.
    pub(crate) fn sync_doc_ids(&mut self, doc: DocumentId, syntax: &SyntaxTree) {
        match self.stable_ids.get_mut(&doc) {
            Some(entry) => entry.sync(syntax),
            None => {
                self.stable_ids.insert(doc, DocStableIds::fresh(syntax));
            }
        }
    }

    /// Returns the stable monotonic ID of top-level block `index` in `doc`.
    #[must_use]
    pub(crate) fn stable_id(&self, doc: DocumentId, index: usize) -> u64 {
        self.stable_ids
            .get(&doc)
            .and_then(|entry| entry.ids.get(index).copied())
            .unwrap_or(index as u64)
    }

    /// Synchronizes both stable block IDs and `(doc, pane)` measured heights
    /// against `syntax` and `stamp`, returning the current `topology_epoch`.
    ///
    /// - Intra-block typing/wrapping (`old.len() == new.len()`): invalidates
    ///   only the edited block(s) and keeps `topology_epoch` unchanged.
    /// - Block split/insert/merge (`old.len() != new.len()`): shifts all
    ///   surviving measured suffix heights to their exact new indices and bumps
    ///   `topology_epoch` once so `VirtualList` adopts shifted heights cleanly.
    pub(crate) fn sync_syntax(
        &mut self,
        doc: DocumentId,
        pane: PaneId,
        stamp: HeightEnvStamp,
        syntax: &SyntaxTree,
    ) -> u64 {
        self.sync_doc_ids(doc, syntax);
        let entry = self
            .docs
            .entry((doc, pane))
            .or_insert_with(|| PaneHeightEntry {
                stamp,
                syntax_id: Some(syntax.id()),
                topology_epoch: 0,
                heights: HashMap::new(),
            });
        if entry.stamp != stamp {
            entry.stamp = stamp;
            entry.syntax_id = Some(syntax.id());
            entry.heights.clear();
            entry.topology_epoch = entry.topology_epoch.saturating_add(1);
            return entry.topology_epoch;
        }
        let Some(prev_id) = entry.syntax_id else {
            entry.syntax_id = Some(syntax.id());
            return entry.topology_epoch;
        };
        if prev_id == syntax.id() {
            return entry.topology_epoch;
        }
        if let Some(delta) = syntax.changed_blocks_since(prev_id) {
            let old_start = delta.old.start;
            let old_end = delta.old.end;
            let new_end = delta.new.end;
            if delta.old.len() == delta.new.len() {
                for idx in old_start..old_end {
                    entry.heights.remove(&idx);
                }
            } else {
                let mut shifted = HashMap::with_capacity(entry.heights.len());
                for (idx, h) in entry.heights.drain() {
                    if idx < old_start {
                        shifted.insert(idx, h);
                    } else if idx >= old_end {
                        shifted.insert(idx - old_end + new_end, h);
                    }
                }
                entry.heights = shifted;
                entry.topology_epoch = entry.topology_epoch.saturating_add(1);
            }
        } else {
            entry.heights.clear();
            entry.topology_epoch = entry.topology_epoch.saturating_add(1);
        }
        entry.syntax_id = Some(syntax.id());
        entry.topology_epoch
    }

    /// Records the measured logical height `height` for `block_index` of `(doc, pane)`
    /// under `stamp`. Resets the pane's entries if `stamp` changed.
    pub(crate) fn record(
        &mut self,
        doc: DocumentId,
        pane: PaneId,
        stamp: HeightEnvStamp,
        index: usize,
        height: f32,
    ) {
        if !height.is_finite() || height <= 0.0 {
            return;
        }
        let entry = self
            .docs
            .entry((doc, pane))
            .or_insert_with(|| PaneHeightEntry {
                stamp,
                syntax_id: None,
                topology_epoch: 0,
                heights: HashMap::new(),
            });
        if entry.stamp != stamp {
            entry.stamp = stamp;
            entry.heights.clear();
            entry.topology_epoch = entry.topology_epoch.saturating_add(1);
        }
        entry.heights.insert(index, height);
    }

    /// Returns the measured height for `(doc, pane, stamp, index)`, if already recorded.
    #[must_use]
    pub(crate) fn get(
        &self,
        doc: DocumentId,
        pane: PaneId,
        stamp: HeightEnvStamp,
        index: usize,
    ) -> Option<f32> {
        let entry = self.docs.get(&(doc, pane))?;
        (entry.stamp == stamp)
            .then(|| entry.heights.get(&index).copied())
            .flatten()
    }

    /// Drops cached heights and stable IDs for all panes of `doc`.
    pub(crate) fn remove_doc(&mut self, doc: DocumentId) {
        self.docs.retain(|&(d, _), _| d != doc);
        self.stable_ids.remove(&doc);
    }

    /// Number of measured block heights currently stored across all panes of `doc`.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn measured_count(&self, doc: DocumentId) -> usize {
        self.docs
            .iter()
            .filter(|&(&(d, _), _)| d == doc)
            .map(|(_, entry)| entry.heights.len())
            .sum()
    }
}
