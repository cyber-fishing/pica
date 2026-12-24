//! Incremental virtual block height feedback and stable monotonic block identity
//! tracking driven by `pica_markdown::SyntaxTree::changed_blocks_since`.
//!
//! Instead of wiping measured heights or invalidating every memoized block below
//! an insertion point whenever Enter / Backspace changes `top_level_count()`,
//! both tables apply the exact O(1)-lineage `BlockChange` delta:
//! - Unchanged prefix blocks (`0..old.start`) keep their exact measured heights
//!   and monotonic block IDs.
//! - Only replaced blocks (`old.start..old.end`) are invalidated; replaced rich
//!   islands (Math / Mermaid) whose content fingerprint changed mint fresh IDs so
//!   stale bitmaps never flash in place of updated formulas or diagrams (#599 G5).
//! - Surviving suffix blocks (`old.end..`) shift in place to `new.end..` while
//!   preserving both their measured heights and stable IDs.

use std::collections::HashMap;

use pica_buffer::{Rope, TextSource as _};
use pica_editor::{PaneId, ProjectionPolicy};
use pica_markdown::{SyntaxId, SyntaxKind, SyntaxTree};
use pica_workspace::DocumentId;

/// Layout environment stamp scoping measured virtual row heights so width,
/// theme, projection, or attached review-card state automatically drops stale entries.
///
/// Intentionally excludes `block_count`: structural insertions and deletions
/// preserve surviving block heights incrementally via [`SyntaxTree::changed_blocks_since`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct HeightEnvStamp {
    pub width_bucket: i32,
    pub theme_epoch: u64,
    pub policy: ProjectionPolicy,
    pub inline_review_gen: u64,
    pub proposal_sig: u64,
    pub diff_mode_tag: u8,
}

struct PaneHeightEntry {
    stamp: HeightEnvStamp,
    syntax_id: Option<SyntaxId>,
    topology_epoch: u64,
    heights: HashMap<usize, f32>,
}

#[derive(Clone, Copy, Debug)]
struct StableBlockSlot {
    id: u64,
    kind: Option<SyntaxKind>,
    rich_fingerprint: Option<u64>,
}

fn fast_hash_slice(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn rich_island_fingerprint(syntax: &SyntaxTree, text: Option<&Rope>, index: usize) -> Option<u64> {
    let kind = syntax.top_level_kind(index)?;
    let is_math = kind == SyntaxKind::MathBlock;
    let is_fence = kind == SyntaxKind::FencedCodeBlock;
    if !is_math && !is_fence {
        return None;
    }
    let range = syntax.top_level_range(index)?;
    let Some(rope) = text else {
        return Some(range.end.get().saturating_sub(range.start.get()) as u64);
    };
    let raw = rope.slice(range);
    if is_math {
        return Some(fast_hash_slice(raw.as_bytes()));
    }
    // Only fingerprint Mermaid fences so regular code blocks keep stale-while-revalidate
    // highlight continuity while editing, while Mermaid diagrams never flash stale SVGs.
    let first_line = raw.lines().next().unwrap_or("").trim_start();
    let info = first_line
        .trim_start_matches('`')
        .trim_start_matches('~')
        .split_whitespace()
        .next()
        .unwrap_or("");
    if crate::rich_islands::is_mermaid_language(info) {
        Some(fast_hash_slice(raw.as_bytes()))
    } else {
        None
    }
}

struct DocStableIds {
    syntax_id: SyntaxId,
    next_id: u64,
    slots: Vec<StableBlockSlot>,
}

impl DocStableIds {
    fn fresh(syntax: &SyntaxTree, text: Option<&Rope>) -> Self {
        let count = syntax.top_level_count();
        let slots: Vec<StableBlockSlot> = (0..count)
            .map(|idx| StableBlockSlot {
                id: (idx as u64).saturating_add(1),
                kind: syntax.top_level_kind(idx),
                rich_fingerprint: rich_island_fingerprint(syntax, text, idx),
            })
            .collect();
        Self {
            syntax_id: syntax.id(),
            next_id: (count as u64).saturating_add(1),
            slots,
        }
    }

    fn alloc_slot(
        &mut self,
        syntax: &SyntaxTree,
        text: Option<&Rope>,
        index: usize,
    ) -> StableBlockSlot {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        StableBlockSlot {
            id,
            kind: syntax.top_level_kind(index),
            rich_fingerprint: rich_island_fingerprint(syntax, text, index),
        }
    }

    fn sync(&mut self, syntax: &SyntaxTree, text: Option<&Rope>) {
        if self.syntax_id == syntax.id() {
            return;
        }
        let target_len = syntax.top_level_count();
        if let Some(delta) = syntax.changed_blocks_since(self.syntax_id)
            && delta.old.end <= self.slots.len()
        {
            let old_len = delta.old.len();
            let new_len = delta.new.len();
            let mut replacement = Vec::with_capacity(new_len);
            if old_len == new_len {
                for offset in 0..new_len {
                    let old_slot = self.slots[delta.old.start + offset];
                    let new_idx = delta.new.start + offset;
                    let new_kind = syntax.top_level_kind(new_idx);
                    let new_fp = rich_island_fingerprint(syntax, text, new_idx);
                    // Preserve stable ID on in-place edits of the same block kind,
                    // EXCEPT when a Math/Mermaid rich island's content fingerprint changed
                    // (minting a fresh ID prevents stale-while-revalidate from flashing the
                    // old formula or Mermaid bitmap before the new render lands, #599 G5).
                    let can_reuse = old_slot.kind == new_kind
                        && match (old_slot.rich_fingerprint, new_fp) {
                            (Some(a), Some(b)) => a == b,
                            (None, None) => true,
                            _ => false,
                        };
                    if can_reuse {
                        replacement.push(StableBlockSlot {
                            id: old_slot.id,
                            kind: new_kind,
                            rich_fingerprint: new_fp,
                        });
                    } else {
                        replacement.push(self.alloc_slot(syntax, text, new_idx));
                    }
                }
            } else {
                // Structural insert/split/delete: untouched prefix and suffix keep their exact
                // stable IDs, while every block inside the replaced delta gets a fresh ID so
                // Rune `VirtualList` never reuses an old block's measured height for a shifted one.
                for offset in 0..new_len {
                    replacement.push(self.alloc_slot(syntax, text, delta.new.start + offset));
                }
            }
            self.slots.splice(delta.old, replacement);
            while self.slots.len() < target_len {
                let idx = self.slots.len();
                let slot = self.alloc_slot(syntax, text, idx);
                self.slots.push(slot);
            }
            self.slots.truncate(target_len);
        } else {
            self.slots.clear();
            self.slots.reserve(target_len);
            for idx in 0..target_len {
                let slot = self.alloc_slot(syntax, text, idx);
                self.slots.push(slot);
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
    /// Synchronizes monotonic stable block IDs for `doc` against `syntax` and `text`.
    pub(crate) fn sync_doc_ids_with_text(
        &mut self,
        doc: DocumentId,
        syntax: &SyntaxTree,
        text: &Rope,
    ) {
        match self.stable_ids.get_mut(&doc) {
            Some(entry) => entry.sync(syntax, Some(text)),
            None => {
                self.stable_ids
                    .insert(doc, DocStableIds::fresh(syntax, Some(text)));
            }
        }
    }

    /// Returns the stable monotonic ID of top-level block `index` in `doc`.
    #[must_use]
    pub(crate) fn stable_id(&self, doc: DocumentId, index: usize) -> u64 {
        self.stable_ids
            .get(&doc)
            .and_then(|entry| entry.slots.get(index).map(|s| s.id))
            .unwrap_or((index as u64).saturating_add(1))
    }

    /// Resolves a `stable_id` back to its current top-level `block_index` in `doc`.
    #[must_use]
    pub(crate) fn block_index_of(&self, doc: DocumentId, stable_id: u64) -> Option<usize> {
        self.stable_ids
            .get(&doc)?
            .slots
            .iter()
            .position(|slot| slot.id == stable_id)
    }

    /// Synchronizes both stable block IDs and `(doc, pane)` measured heights
    /// against `syntax`, `text`, and `stamp`, returning the current `topology_epoch`.
    pub(crate) fn sync_syntax(
        &mut self,
        doc: DocumentId,
        pane: PaneId,
        stamp: HeightEnvStamp,
        syntax: &SyntaxTree,
        text: &Rope,
    ) -> u64 {
        self.sync_doc_ids_with_text(doc, syntax, text);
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
