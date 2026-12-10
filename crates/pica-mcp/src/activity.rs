//! Range-only metadata about Agent transactions that actually committed.
//!
//! This is a foreground handoff, not a persistent presence protocol. Replacement
//! text stays in the transaction/undo history and is never copied into activity.

use std::ops::Range;

use pica_buffer::{BufferOffset, Revision, TextEdit, TransactionOrigin};
use pica_editor::DocumentChange;
use pica_workspace::{DocumentId, WorkspacePath};

/// The before and after coordinates (and exact mutated slice text) of one edit
/// in a committed Agent transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentEditRange {
    /// The replaced range in the transaction's pre-edit coordinates.
    pub before: Range<BufferOffset>,
    /// The inserted range after every edit in the same transaction was applied.
    /// This is empty for a deletion and marks the deletion's position.
    pub after: Range<BufferOffset>,
    /// Exact pre-edit UTF-8 text replaced by this edit (empty for pure insertions).
    pub before_text: String,
    /// Exact post-edit UTF-8 text inserted by this edit (empty for pure deletions).
    pub after_text: String,
}

/// One open-document transaction committed by an Agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentChange {
    /// The shared open document that changed.
    pub document: DocumentId,
    /// Its workspace path after the operation (relevant to renames).
    pub path: WorkspacePath,
    /// The document revision immediately after this transaction.
    pub revision: Revision,
    /// The actual transaction origin, including the client display name.
    pub origin: TransactionOrigin,
    /// Exact range & diff slice metadata for every non-noop edit, in transaction order.
    pub edits: Vec<AgentEditRange>,
    /// Whether the committed revision was saved to disk immediately.
    pub saved: bool,
    /// Whether this edit was applied in-memory-only awaiting inline Keep/Revert confirmation.
    pub in_memory_only: bool,
    /// Whether the target buffer already had unsaved user edits before this Agent transaction.
    pub was_dirty_before: bool,
    /// A visible post-commit save failure. The transaction remains in memory.
    pub save_error: Option<String>,
}

impl AgentChange {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn committed(
        document: DocumentId,
        path: WorkspacePath,
        change: &DocumentChange,
        edits: &[TextEdit],
        before_slices: Vec<String>,
        in_memory_only: bool,
        was_dirty_before: bool,
        save_error: Option<String>,
    ) -> Self {
        Self {
            document,
            path,
            revision: change.revision,
            origin: change.origin.clone(),
            edits: edit_ranges(edits, before_slices),
            saved: !in_memory_only && save_error.is_none(),
            in_memory_only,
            was_dirty_before,
            save_error,
        }
    }

    pub(crate) fn renamed(
        document: DocumentId,
        path: WorkspacePath,
        revision: Revision,
        origin: TransactionOrigin,
        edits: &[TextEdit],
        before_slices: Vec<String>,
        save_error: Option<String>,
    ) -> Self {
        Self {
            document,
            path,
            revision,
            origin,
            edits: edit_ranges(edits, before_slices),
            saved: save_error.is_none(),
            in_memory_only: false,
            was_dirty_before: false,
            save_error,
        }
    }

    /// The originating client name, or `None` for a non-Agent origin.
    #[must_use]
    pub fn client(&self) -> Option<&str> {
        match &self.origin {
            TransactionOrigin::Agent { client } => Some(client),
            TransactionOrigin::User | TransactionOrigin::Plugin { .. } => None,
        }
    }
}

/// Converts sorted pre-edit coordinates to exact post-transaction coordinates,
/// attaching each non-noop edit's pre-edit and inserted slice for inline review.
pub(crate) fn edit_ranges(edits: &[TextEdit], before_slices: Vec<String>) -> Vec<AgentEditRange> {
    let mut removed = 0usize;
    let mut inserted = 0usize;
    let mut slices = before_slices.into_iter();
    edits
        .iter()
        .filter_map(|edit| {
            let before_text = slices.next().unwrap_or_default();
            if edit.is_noop() {
                return None;
            }
            let after_start = edit.range.start.saturating_sub(removed) + inserted;
            let after = after_start..after_start + edit.inserted_len();
            removed = removed.saturating_add(edit.removed_len());
            inserted = inserted.saturating_add(edit.inserted_len());
            Some(AgentEditRange {
                before: edit.range.clone(),
                after,
                before_text,
                after_text: edit.replacement.clone(),
            })
        })
        .collect()
}

pub(crate) fn save_error(error: Option<&crate::ToolFailure>) -> Option<String> {
    error.map(|error| format!("{}: {}", error.code.as_str(), error.message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_use_post_transaction_cjk_and_emoji_byte_coordinates() {
        let edits = vec![
            TextEdit::replace(BufferOffset::new(1)..BufferOffset::new(4), "你🙂"),
            TextEdit::insert(BufferOffset::new(8), "好"),
            TextEdit::delete(BufferOffset::new(12)..BufferOffset::new(15)),
        ];
        let ranges = edit_ranges(
            &edits,
            vec!["abc".to_owned(), String::new(), "xyz".to_owned()],
        );
        assert_eq!(ranges[0].before, BufferOffset::new(1)..BufferOffset::new(4));
        assert_eq!(ranges[0].after, BufferOffset::new(1)..BufferOffset::new(8));
        assert_eq!(ranges[0].before_text, "abc");
        assert_eq!(ranges[0].after_text, "你🙂");
        assert_eq!(
            ranges[1].after,
            BufferOffset::new(12)..BufferOffset::new(15)
        );
        assert_eq!(ranges[1].before_text, "");
        assert_eq!(ranges[1].after_text, "好");
        assert_eq!(
            ranges[2].after,
            BufferOffset::new(19)..BufferOffset::new(19)
        );
        assert_eq!(ranges[2].before_text, "xyz");
        assert_eq!(ranges[2].after_text, "");
    }

    #[test]
    fn noop_edits_do_not_create_phantom_activity_ranges() {
        let edits = vec![
            TextEdit::insert(BufferOffset::ZERO, ""),
            TextEdit::insert(BufferOffset::new(2), "x"),
        ];
        let ranges = edit_ranges(&edits, vec![String::new(), String::new()]);
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].after, BufferOffset::new(2)..BufferOffset::new(3));
    }
}
