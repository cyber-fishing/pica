//! Revision tokens: the `revision` clients see.
//!
//! A session's own [`Revision`] is a per-open counter that starts at 0, so a
//! path that is re-bound to another document (rename and create, close and
//! reopen, an external-change reload) would reuse numbers and a stale
//! `expected_revision` could pass against different text. The ledger hides
//! session revisions behind tokens drawn from one server-wide, strictly
//! increasing counter. `DocumentId`s are never reused, so a document that is
//! reopened, reloaded or recreated always gets a fresh token.

use std::collections::HashMap;

use pica_buffer::Revision;
use pica_workspace::DocumentId;

/// The opaque revision of a document as sent to and received from clients.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RevisionToken(u64);

impl RevisionToken {
    /// Wraps a raw token received from a client.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// The raw token, as sent to clients in `revision`.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Maps `(document, session revision)` to tokens.
#[derive(Debug, Default)]
pub(crate) struct RevisionLedger {
    last: u64,
    entries: HashMap<DocumentId, (Revision, RevisionToken)>,
}

impl RevisionLedger {
    /// The token of `id` at `revision`: the stored one while the revision is
    /// unchanged, otherwise the next value of the server-wide counter
    /// (starting at 1).
    pub(crate) fn token(&mut self, id: DocumentId, revision: Revision) -> RevisionToken {
        if let Some(&(known, token)) = self.entries.get(&id) {
            if known == revision {
                return token;
            }
        }
        self.last = self.last.saturating_add(1);
        let token = RevisionToken(self.last);
        self.entries.insert(id, (revision, token));
        token
    }

    /// Drops the entries of documents `is_open` rejects.
    pub(crate) fn retain_open(&mut self, is_open: impl Fn(DocumentId) -> bool) {
        self.entries.retain(|id, _| is_open(*id));
    }

    /// The number of documents with a stored token.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    use super::*;

    /// Two distinct document ids; the registry never reuses one.
    fn ids() -> (DocumentId, DocumentId) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.md"), "a").unwrap();
        std::fs::write(dir.path().join("b.md"), "b").unwrap();
        let mut workspace = WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).unwrap();
        let a = workspace.resolve("a.md").unwrap();
        let b = workspace.resolve("b.md").unwrap();
        (
            workspace.open_document(&a).unwrap(),
            workspace.open_document(&b).unwrap(),
        )
    }

    #[test]
    fn tokens_are_stable_per_revision_and_strictly_increasing() {
        let (a, b) = ids();
        let mut ledger = RevisionLedger::default();
        let first = ledger.token(a, Revision::new(0));
        assert_eq!(first.get(), 1, "the counter starts at 1");
        assert_eq!(ledger.token(a, Revision::new(0)), first);
        let second = ledger.token(b, Revision::new(0));
        assert!(second > first, "documents never share a token");
        let third = ledger.token(a, Revision::new(7));
        assert!(third > second);
        // Returning to an earlier session revision still mints a new token.
        let fourth = ledger.token(a, Revision::new(0));
        assert!(fourth > third);
    }

    #[test]
    fn closed_documents_are_dropped() {
        let (a, b) = ids();
        let mut ledger = RevisionLedger::default();
        ledger.token(a, Revision::new(0));
        ledger.token(b, Revision::new(0));
        ledger.retain_open(|id| id == b);
        assert_eq!(ledger.len(), 1);
    }
}
