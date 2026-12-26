//! Per-window `ZoomPan` controller map and Mermaid block-offset collector.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ZoomOwner {
    doc: DocumentId,
    pane: PaneId,
    offset: usize,
}

struct ZoomEntry {
    state: ZoomPan,
    owner: Option<ZoomOwner>,
    used: u64,
}

/// Per-window storage of [`ZoomPan`] controllers for wide Mermaid diagrams.
///
/// Kept separate from [`MermaidStore`] so each Rune window (and each split pane
/// within a window) owns independent pan/zoom viewports while sharing the
/// thread-safe asynchronous diagram cache. Entries carry document/pane ownership
/// so closing documents, detaching split panes, replacing preview tabs, or
/// editing away diagram offsets prunes unreachable state, bounded by an LRU cap.
#[derive(Default)]
pub(crate) struct MermaidZoomMap {
    states: HashMap<String, ZoomEntry>,
    clock: u64,
}

impl MermaidZoomMap {
    /// Creates an empty zoom map.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Canonical Rune element and zoom-map key for a Mermaid diagram in `(doc, pane)` at `offset`.
    #[must_use]
    pub(crate) fn diagram_key(doc: DocumentId, pane: PaneId, offset: usize) -> String {
        format!("mermaid-{doc:?}-{pane:?}-{offset}")
    }

    /// Invalidate only the block containing the changed diagram.
    pub(crate) fn interaction_epoch(
        &self,
        doc: DocumentId,
        offsets: std::ops::Range<usize>,
    ) -> u64 {
        self.states
            .values()
            .filter(|entry| {
                entry
                    .owner
                    .is_some_and(|o| o.doc == doc && offsets.contains(&o.offset))
            })
            .map(|entry| entry.used)
            .max()
            .unwrap_or_default()
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    fn evict_if_needed(&mut self, protect_key: &str) {
        while self.states.len() > MAX_ZOOM_ENTRIES {
            let oldest = self
                .states
                .iter()
                .filter(|(k, _)| k.as_str() != protect_key)
                .min_by_key(|(_, entry)| entry.used)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(key) => {
                    self.states.remove(&key);
                }
                None => break,
            }
        }
    }

    /// Reads the [`ZoomPan`] state for `diagram_key`, if one was created.
    #[must_use]
    pub(crate) fn get(&self, diagram_key: &str) -> Option<&ZoomPan> {
        self.states.get(diagram_key).map(|entry| &entry.state)
    }

    /// Returns or initializes the [`ZoomPan`] state for `diagram_key`.
    #[cfg(test)]
    pub(crate) fn get_mut(&mut self, diagram_key: &str) -> &mut ZoomPan {
        let used = self.tick();
        if !self.states.contains_key(diagram_key) {
            self.states.insert(
                diagram_key.to_owned(),
                ZoomEntry {
                    state: ZoomPan::new(),
                    owner: None,
                    used,
                },
            );
            self.evict_if_needed(diagram_key);
        } else if let Some(entry) = self.states.get_mut(diagram_key) {
            entry.used = used;
        }
        &mut self
            .states
            .entry(diagram_key.to_owned())
            .or_insert_with(|| ZoomEntry {
                state: ZoomPan::new(),
                owner: None,
                used,
            })
            .state
    }

    /// Returns or initializes the [`ZoomPan`] state owned by `(doc, pane)` at `offset`.
    pub(crate) fn get_mut_for(
        &mut self,
        doc: DocumentId,
        pane: PaneId,
        offset: usize,
    ) -> &mut ZoomPan {
        let key = Self::diagram_key(doc, pane, offset);
        let owner = ZoomOwner { doc, pane, offset };
        let used = self.tick();
        if let Some(entry) = self.states.get_mut(&key) {
            entry.owner = Some(owner);
            entry.used = used;
        } else {
            self.states.insert(
                key.clone(),
                ZoomEntry {
                    state: ZoomPan::new(),
                    owner: Some(owner),
                    used,
                },
            );
            self.evict_if_needed(&key);
        }
        &mut self
            .states
            .entry(key)
            .or_insert_with(|| ZoomEntry {
                state: ZoomPan::new(),
                owner: Some(owner),
                used,
            })
            .state
    }

    /// Returns `true` when at least one zoom entry is currently owned by `doc`.
    #[must_use]
    pub(crate) fn has_document(&self, doc: DocumentId) -> bool {
        !self.states.is_empty()
            && self
                .states
                .values()
                .any(|entry| entry.owner.is_some_and(|o| o.doc == doc))
    }

    /// Removes all zoom viewports owned by `doc` (for example on document close).
    pub(crate) fn remove_document(&mut self, doc: DocumentId) -> usize {
        if self.states.is_empty() {
            return 0;
        }
        let before = self.states.len();
        self.states
            .retain(|_, entry| entry.owner.is_none_or(|o| o.doc != doc));
        before.saturating_sub(self.states.len())
    }

    /// Removes all zoom viewports owned by `(doc, pane)` without disturbing sibling split panes.
    pub(crate) fn remove_pane(&mut self, doc: DocumentId, pane: PaneId) -> usize {
        if self.states.is_empty() {
            return 0;
        }
        let before = self.states.len();
        self.states
            .retain(|_, entry| entry.owner.is_none_or(|o| o.doc != doc || o.pane != pane));
        before.saturating_sub(self.states.len())
    }

    /// Removes zoom viewports for `doc` whose diagram start offset no longer exists in `live_offsets`.
    pub(crate) fn prune_document_offsets(
        &mut self,
        doc: DocumentId,
        live_offsets: &HashSet<usize>,
    ) -> usize {
        if self.states.is_empty() {
            return 0;
        }
        let before = self.states.len();
        self.states.retain(|_, entry| {
            entry
                .owner
                .is_none_or(|o| o.doc != doc || live_offsets.contains(&o.offset))
        });
        before.saturating_sub(self.states.len())
    }

    /// Number of stored diagram zoom viewports.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.states.len()
    }
}

/// Collects the buffer start offsets of every Mermaid `FencedCodeBlock` in `syntax`.
#[must_use]
pub(crate) fn collect_mermaid_block_offsets(
    syntax: &pica_markdown::SyntaxTree,
    text: &pica_buffer::Rope,
) -> HashSet<usize> {
    use pica_buffer::TextSource as _;
    use pica_markdown::SyntaxKind;

    let mut offsets = HashSet::new();
    let root = syntax.root();
    let mut blocks = root.child_nodes();
    let mut stack = Vec::new();
    while let Some(node) = stack.pop().or_else(|| blocks.next()) {
        if node.kind() == SyntaxKind::FencedCodeBlock {
            if let Some(info) = node
                .child_nodes()
                .find(|child| child.kind() == SyntaxKind::InfoString)
            {
                let raw = text.slice(info.range());
                let first_word = raw.split_whitespace().next().unwrap_or("");
                if is_mermaid_language(first_word) {
                    offsets.insert(node.range().start.get());
                }
            }
            continue;
        }
        if matches!(
            node.kind(),
            SyntaxKind::List
                | SyntaxKind::ListItem
                | SyntaxKind::BlockQuote
                | SyntaxKind::Callout
                | SyntaxKind::FootnoteDefinition
        ) {
            stack.extend(node.child_nodes());
        }
    }
    offsets
}
