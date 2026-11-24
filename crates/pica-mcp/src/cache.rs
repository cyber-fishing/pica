//! The document cache: the server closes the documents it opened itself once
//! too many are held, and drops state about documents that are gone.

use pica_workspace::DocumentId;

use crate::proposal::ProposalStore;
use crate::server::McpServer;

/// The documents the server opened (not ones already open when it asked), in
/// least-recently-used order.
#[derive(Debug, Default)]
pub(crate) struct DocumentCache {
    /// Oldest use first.
    order: Vec<DocumentId>,
}

impl DocumentCache {
    /// Starts tracking a document the server just opened.
    pub(crate) fn track(&mut self, id: DocumentId) {
        self.order.retain(|known| *known != id);
        self.order.push(id);
    }

    /// Marks `id` as the most recently used, if it is tracked.
    pub(crate) fn touch(&mut self, id: DocumentId) {
        if let Some(index) = self.order.iter().position(|known| *known == id) {
            let id = self.order.remove(index);
            self.order.push(id);
        }
    }

    /// Hands the tracking of `old` to `new` (a reloaded document).
    pub(crate) fn replace(&mut self, old: DocumentId, new: DocumentId) {
        if let Some(slot) = self.order.iter_mut().find(|known| **known == old) {
            *slot = new;
        }
    }
}

impl McpServer {
    /// Housekeeping after a request: forgets closed documents, closes the
    /// least recently used server-opened documents beyond the configured
    /// limit, and drops revision tokens of documents that are no longer open.
    ///
    /// Only a document that is clean, has no attached pane and is not
    /// referenced by a pending proposal is closed, and never the most
    /// recently used one; documents the host opened are never tracked and so
    /// never closed.
    pub(crate) fn tidy(&mut self) {
        let workspace = &self.workspace;
        self.cache
            .order
            .retain(|id| workspace.document(*id).is_some());
        let limit = self.config.max_cached_documents;
        while self.cache.order.len() > limit {
            // The most recently used document is spared: it is the one the
            // agent is working on, and closing it would turn the token it
            // just received into a conflict even when pinned documents alone
            // exceed the limit.
            let spared = self.cache.order.len().saturating_sub(1);
            let victim = self
                .cache
                .order
                .iter()
                .take(spared)
                .position(|id| is_evictable(&self.workspace, &self.proposals, *id));
            let Some(index) = victim else { break };
            let id = self.cache.order.remove(index);
            self.workspace.close_document(id);
        }
        let workspace = &self.workspace;
        self.ledger
            .retain_open(|id| workspace.document(id).is_some());
    }
}

/// Whether closing `id` loses nothing: no unsaved edits, no panes, and no
/// pending proposal addressed to it.
fn is_evictable(
    workspace: &pica_workspace::WorkspaceSession,
    proposals: &ProposalStore,
    id: DocumentId,
) -> bool {
    let (Some(document), Some(path)) = (workspace.document(id), workspace.document_path(id)) else {
        return false;
    };
    !document.is_dirty()
        && document.pane_ids().next().is_none()
        && !proposals
            .iter()
            .any(|proposal| proposal.action.touches(path))
}
