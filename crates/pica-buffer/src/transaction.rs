//! Atomic, attributable units of document change (docs §3.1, §4.2).

use serde::{Deserialize, Serialize};

use crate::edit::TextEdit;
use crate::error::TransactionError;
use crate::rope::Rope;
use crate::selection::SelectionSet;

/// How a transaction enters the undo history.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum UndoPolicy {
    /// Merge into the previous undo step when that step was also coalescing
    /// and recent enough (typing a word, for example).
    Coalesce,
    /// Always start a new undo step, and never let a later edit coalesce
    /// into it.
    #[default]
    Boundary,
    /// Fold the change into the current undo step without starting a new
    /// one (for example intermediate IME composition updates). A step is
    /// open once an edit was recorded since the start of the history, the
    /// last save, undo or redo; with no open step the change behaves like
    /// [`UndoPolicy::Boundary`], so the previous state can always be restored.
    Ignore,
}

/// Who produced a transaction.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TransactionOrigin {
    /// The local user, through an editor pane.
    #[default]
    User,
    /// An AI agent, typically through the MCP server.
    Agent {
        /// A label identifying the agent client, for review and attribution.
        client: String,
    },
    /// A sandboxed Layer 1 plugin proposing structured edits against a snapshot revision.
    Plugin {
        /// Stable plugin identifier (e.g. `pica.example.heading-normalizer`).
        plugin_id: String,
    },
}

/// An atomic text change plus the selection and history metadata that go
/// with it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Transaction {
    /// The edits, sorted ascending, non-overlapping, in pre-edit coordinates.
    pub edits: Vec<TextEdit>,
    /// The selection after the change, or `None` to map the current
    /// selection through `edits`.
    pub selection: Option<SelectionSet>,
    /// How the change enters the undo history.
    pub undo_policy: UndoPolicy,
    /// Who made the change.
    pub origin: TransactionOrigin,
}

impl Transaction {
    /// Creates a user transaction with [`UndoPolicy::Boundary`] that maps the
    /// current selection through `edits`.
    #[must_use]
    pub fn new(edits: Vec<TextEdit>) -> Self {
        Self {
            edits,
            ..Self::default()
        }
    }

    /// Sets the selection after the change.
    #[must_use]
    pub fn with_selection(mut self, selection: SelectionSet) -> Self {
        self.selection = Some(selection);
        self
    }

    /// Sets the undo policy.
    #[must_use]
    pub fn with_undo_policy(mut self, undo_policy: UndoPolicy) -> Self {
        self.undo_policy = undo_policy;
        self
    }

    /// Sets the origin.
    #[must_use]
    pub fn with_origin(mut self, origin: TransactionOrigin) -> Self {
        self.origin = origin;
        self
    }

    /// Applies the transaction to `text`, whose current selection is
    /// `selection`, and returns the new text and selection. `text` itself is
    /// not modified; the result shares structure with it.
    ///
    /// # Errors
    ///
    /// Returns [`TransactionError::Edit`] for an invalid edit batch and
    /// [`TransactionError::Selection`] when the resulting selection is not
    /// valid for the new text.
    pub fn apply(
        &self,
        text: &Rope,
        selection: &SelectionSet,
    ) -> Result<(Rope, SelectionSet), TransactionError> {
        let mut new_text = text.clone();
        new_text.apply_edits(&self.edits)?;
        let new_selection = match &self.selection {
            Some(explicit) => explicit.clone(),
            None => selection.transform(&self.edits),
        };
        // A mapped selection is valid whenever `selection` was valid for
        // `text`; checking the result also catches a stale input selection.
        new_selection.check(&new_text)?;
        Ok((new_text, new_selection))
    }
}
