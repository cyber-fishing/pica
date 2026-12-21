//! Media demand follows each pane's mounted rows. A small margin allows the next
//! images to load before they enter view without fetching the whole document.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use pica_editor::{DocumentSession, PaneId, ProjectionPolicy};
use pica_workspace::DocumentId;

use super::{MediaEmbed, MediaIslandStore, detect};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct MediaRequest {
    pub doc: DocumentId,
    pub pane: PaneId,
    pub revision: u64,
    pub policy: ProjectionPolicy,
    pub width_bits: u32,
    pub rows: Range<usize>,
}

impl MediaRequest {
    fn same_pane(&self, other: &Self) -> bool {
        self.doc == other.doc
            && self.pane == other.pane
            && self.policy == other.policy
            && self.width_bits == other.width_bits
    }

    pub fn same_view(&self, other: &Self) -> bool {
        self.same_pane(other) && self.rows == other.rows
    }

    pub fn same_document(&self, other: &Self) -> bool {
        self.same_pane(other) && self.revision == other.revision
    }
}

#[derive(Default)]
pub(crate) struct MediaViewports {
    rows: BTreeMap<(DocumentId, PaneId), Range<usize>>,
    previous: BTreeMap<DocumentId, Vec<MediaEmbed>>,
}

/// Initial pre-layout row window (~2 viewports) loaded immediately on document open.
pub(crate) const INITIAL_MEDIA_ROWS: usize = 40;
/// Number of top-level blocks prefetched ahead of the visible viewport (~1.5–2 screens).
const LOOKAHEAD_BLOCKS: usize = 32;
/// Number of top-level blocks retained behind the visible viewport (~1 screen).
const LOOKBEHIND_BLOCKS: usize = 20;
/// Quantization step so small scroll movements reuse the same prefetch band.
const STEP: usize = 8;

impl MediaViewports {
    pub fn observe(&mut self, id: DocumentId, pane: PaneId, range: Range<usize>) -> bool {
        if range.is_empty() {
            return false;
        }
        let start = range.start.saturating_sub(LOOKBEHIND_BLOCKS) / STEP * STEP;
        let end = range.end.saturating_add(LOOKAHEAD_BLOCKS).div_ceil(STEP) * STEP;
        let next = start..end;
        if self.rows.get(&(id, pane)) == Some(&next) {
            return false;
        }
        self.rows.insert((id, pane), next);
        true
    }

    pub fn range(&self, id: DocumentId, pane: PaneId, count: usize) -> Range<usize> {
        if count <= crate::view::VIRTUALIZE_BLOCK_THRESHOLD {
            return 0..count;
        }
        // Before the virtual list reports its first visible range, warm ~2 screens ahead.
        let rows = self
            .rows
            .get(&(id, pane))
            .cloned()
            .unwrap_or(0..INITIAL_MEDIA_ROWS);
        if rows.start >= count {
            return 0..count.min(INITIAL_MEDIA_ROWS);
        }
        rows.start..rows.end.min(count)
    }

    pub fn retain(&mut self, visible: &[(DocumentId, PaneId)]) {
        self.rows.retain(|key, _| visible.contains(key));
        self.previous
            .retain(|doc, _| visible.iter().any(|(id, _)| id == doc));
    }

    /// Preserve loaded players while scrolling. If the user edits the note,
    /// recheck the destination against the new syntax tree before retaining it.
    pub fn sync_document(
        &mut self,
        id: DocumentId,
        doc: &DocumentSession,
        path: &str,
        store: &MediaIslandStore,
        ranges: &[(ProjectionPolicy, Range<usize>)],
    ) -> &[MediaEmbed] {
        let previous = self.previous.entry(id).or_default();
        let mut embeds = Vec::new();
        for (policy, range) in ranges {
            embeds.extend(detect::detect_in_range(doc, *policy, range.clone()));
        }
        if !ranges.is_empty() && !previous.is_empty() {
            let mut offscreen = store.loaded_players(path);
            for embed in &embeds {
                offscreen.remove(&embed.destination);
            }
            if !offscreen.is_empty() {
                let candidates = if previous[0].revision == doc.revision() {
                    std::mem::take(previous)
                } else {
                    detect::detect_for_projection(doc, ProjectionPolicy::Reading)
                };
                embeds.extend(
                    candidates
                        .into_iter()
                        .filter(|e| offscreen.remove(&e.destination)),
                );
            }
        }
        *previous = embeds;
        previous
    }
}

impl MediaIslandStore {
    fn loaded_players(&self, path: &str) -> BTreeSet<String> {
        let inner = crate::rich_islands::async_store::lock(&self.shared.inner);
        inner
            .slots
            .iter()
            .filter(|(key, entry)| {
                key.document == path
                    && matches!(entry.state, super::store::EntryState::PlayerReady { .. })
            })
            .map(|(key, _)| key.destination.clone())
            .collect()
    }
}
