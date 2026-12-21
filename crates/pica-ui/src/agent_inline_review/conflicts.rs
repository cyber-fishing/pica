//! Unified in-editor multi-agent CoW merge conflict store & one-click resolver.
//!
//! Conflicting hunks emitted by `pica_mcp::multi_branch_merge` track their live
//! UTF-8 span in `DocumentSession` via [`TrackId`] and resolve in-place without
//! raw git conflict markers or a separate Review Center panel.

use std::ops::Range;

use pica_buffer::{
    BufferOffset, Selection, SelectionSet, TextEdit, TextSource as _, Timestamp, Transaction,
    TransactionOrigin, UndoPolicy,
};
use pica_editor::{DocumentSession, TrackId};
use pica_mcp::{MergeChoice, PendingMergeConflict, resolve_conflict_text};
use pica_workbench::review_engine::AgentAttribution;
use pica_workspace::{DocumentId, WorkspacePath, WorkspaceSession};

/// One competing Agent proposal inside an in-editor merge conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineConflictVariant {
    pub branch_id: u64,
    pub client: String,
    pub text: String,
}

/// Live tracked multi-agent merge conflict inside an open [`DocumentSession`].
#[derive(Clone, Debug)]
struct InlineConflictHunk {
    id: u64,
    document: DocumentId,
    path: WorkspacePath,
    track: TrackId,
    base_text: String,
    ours_text: String,
    variants: Vec<InlineConflictVariant>,
}

/// Immutable per-frame snapshot of one pending in-editor merge conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineConflictSnapshot {
    pub id: u64,
    pub document: DocumentId,
    pub path: WorkspacePath,
    pub range: Range<BufferOffset>,
    pub base_text: String,
    pub ours_text: String,
    pub variants: Vec<InlineConflictVariant>,
}

/// Store of unresolved multi-agent CoW merge conflicts attached to open documents.
#[derive(Debug, Default)]
pub(crate) struct InlineConflictStore {
    next_id: u64,
    items: Vec<InlineConflictHunk>,
}

impl InlineConflictStore {
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[must_use]
    pub(crate) fn total_count(&self) -> usize {
        self.items.len()
    }

    #[must_use]
    pub(crate) fn count_for_doc(&self, doc_id: DocumentId) -> usize {
        self.items.iter().filter(|c| c.document == doc_id).count()
    }

    /// Returns the first pending conflict's `(document, path, byte_offset)` for unified navigation.
    #[must_use]
    pub(crate) fn first_location(
        &self,
        workspace: &WorkspaceSession,
    ) -> Option<(DocumentId, WorkspacePath, BufferOffset)> {
        let first = self.items.first()?;
        let doc = workspace.document(first.document)?;
        let start = doc.tracked(first.track)?.primary().range().start;
        let path = workspace
            .document_path(first.document)
            .cloned()
            .unwrap_or_else(|| first.path.clone());
        Some((first.document, path, start))
    }

    /// Records structured merge conflicts emitted by `McpServer` into tracked
    /// in-editor spans. Returns `true` when at least one conflict was added.
    pub(crate) fn record_conflicts(
        &mut self,
        workspace: &mut WorkspaceSession,
        conflicts: &[PendingMergeConflict],
    ) -> bool {
        let mut added = false;
        for pending in conflicts {
            let Some(doc) = workspace.document_mut(pending.document) else {
                continue;
            };
            let doc_len = doc.text().len();
            let raw = &pending.conflict.merged_byte_range;
            let start = raw.start.min(doc_len);
            let end = raw.end.min(doc_len).max(start);
            let track = doc.track(SelectionSet::single(Selection::new(
                BufferOffset::new(start),
                BufferOffset::new(end),
            )));
            let variants = pending
                .conflict
                .variants
                .iter()
                .map(|v| InlineConflictVariant {
                    branch_id: v.branch_id,
                    client: AgentAttribution::from_client(&v.client).display_name,
                    text: v.text.clone(),
                })
                .collect();
            self.next_id = self.next_id.saturating_add(1);
            self.items.push(InlineConflictHunk {
                id: self.next_id,
                document: pending.document,
                path: pending.path.clone(),
                track,
                base_text: pending.conflict.base_text.clone(),
                ours_text: pending.conflict.ours_text.clone(),
                variants,
            });
            added = true;
        }
        added
    }

    /// Snapshots all pending conflicts inside `doc_id`, sorted by offset.
    #[must_use]
    pub(crate) fn snapshots_for_doc(
        &self,
        doc_id: DocumentId,
        document: &DocumentSession,
    ) -> Vec<InlineConflictSnapshot> {
        let mut out: Vec<InlineConflictSnapshot> = self
            .items
            .iter()
            .filter(|c| c.document == doc_id)
            .filter_map(|c| {
                let range = document.tracked(c.track)?.primary().range();
                let live_ours = document.text().slice(range.clone()).into_owned();
                Some(InlineConflictSnapshot {
                    id: c.id,
                    document: c.document,
                    path: c.path.clone(),
                    range,
                    base_text: c.base_text.clone(),
                    ours_text: if live_ours.is_empty() && !c.ours_text.is_empty() {
                        c.ours_text.clone()
                    } else {
                        live_ours
                    },
                    variants: c.variants.clone(),
                })
            })
            .collect();
        out.sort_by_key(|c| (c.range.start, c.id));
        out
    }

    /// Snapshots every pending conflict across the workspace.
    #[must_use]
    pub(crate) fn all_snapshots(
        &self,
        workspace: &WorkspaceSession,
    ) -> Vec<InlineConflictSnapshot> {
        let mut out: Vec<InlineConflictSnapshot> = self
            .items
            .iter()
            .filter_map(|c| {
                let doc = workspace.document(c.document)?;
                let range = doc.tracked(c.track)?.primary().range();
                let path = workspace
                    .document_path(c.document)
                    .cloned()
                    .unwrap_or_else(|| c.path.clone());
                Some(InlineConflictSnapshot {
                    id: c.id,
                    document: c.document,
                    path,
                    range: range.clone(),
                    base_text: c.base_text.clone(),
                    ours_text: doc.text().slice(range).into_owned(),
                    variants: c.variants.clone(),
                })
            })
            .collect();
        out.sort_by(|a, b| {
            a.path
                .as_str()
                .cmp(b.path.as_str())
                .then_with(|| a.range.start.cmp(&b.range.start))
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// Resolves `conflict_id` in-place under `choice`, returning the mutated document ID.
    pub(crate) fn resolve(
        &mut self,
        workspace: &mut WorkspaceSession,
        conflict_id: u64,
        choice: MergeChoice,
        ts: Timestamp,
    ) -> Result<Option<DocumentId>, String> {
        let Some(pos) = self.items.iter().position(|c| c.id == conflict_id) else {
            return Ok(None);
        };
        let item = self.items.remove(pos);
        let Some(doc) = workspace.document_mut(item.document) else {
            return Ok(None);
        };
        let range = doc
            .tracked(item.track)
            .map(|sel| sel.primary().range())
            .unwrap_or(BufferOffset::ZERO..BufferOffset::ZERO);
        doc.untrack(item.track);

        if choice == MergeChoice::KeepOurs {
            return Ok(Some(item.document));
        }

        let live_ours = doc.text().slice(range.clone()).into_owned();
        let synthetic = pica_mcp::MergeConflict {
            id: item.id,
            base_byte_range: 0..item.base_text.len(),
            merged_byte_range: range.start.get()..range.end.get(),
            base_text: item.base_text,
            ours_text: live_ours,
            variants: item
                .variants
                .iter()
                .map(|v| pica_mcp::ConflictVariant {
                    branch_id: v.branch_id,
                    client: v.client.clone(),
                    text: v.text.clone(),
                })
                .collect(),
        };
        let Some(replacement) = resolve_conflict_text(&synthetic, choice) else {
            return Err(format!("invalid conflict choice {choice:?}"));
        };
        let origin_client = match choice {
            MergeChoice::TakeVariant { branch_id } => item
                .variants
                .iter()
                .find(|v| v.branch_id == branch_id)
                .map_or("agent", |v| v.client.as_str())
                .to_owned(),
            MergeChoice::KeepBoth | MergeChoice::KeepOurs => "merge".to_owned(),
        };
        let current = doc.revision();
        let tx = Transaction::new(vec![TextEdit::replace(range, replacement)])
            .with_undo_policy(UndoPolicy::Boundary)
            .with_origin(TransactionOrigin::Agent {
                client: origin_client,
            });
        doc.commit(None, &tx, Some(current), ts)
            .map_err(|err| err.to_string())?;
        Ok(Some(item.document))
    }

    /// Releases tracked conflict spans for a document being closed.
    pub(crate) fn clear_document(
        &mut self,
        workspace: &mut WorkspaceSession,
        doc_id: DocumentId,
    ) -> bool {
        let before = self.items.len();
        let mut remaining = Vec::with_capacity(self.items.len());
        for item in self.items.drain(..) {
            if item.document == doc_id {
                if let Some(doc) = workspace.document_mut(doc_id) {
                    doc.untrack(item.track);
                }
            } else {
                remaining.push(item);
            }
        }
        self.items = remaining;
        self.items.len() != before
    }
}
