//! Exact, sequential human review state shared by every UI host.

use std::collections::VecDeque;

use pica_mcp::{McpError, ProposalId, ProposalManifest, ProposalPreviewPage};

/// A local review failure which must be detected before the server's apply gate.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum ReviewError {
    /// The reviewer has not reached the terminal page of this exact plan by
    /// following its continuation cursors sequentially.
    #[error("review every page of proposal {0:?} sequentially before accepting it")]
    ReviewIncomplete(ProposalId),
    /// The document revision changed after the proposal was captured.
    #[error("proposal {0:?} is stale; recreate it from the current revision")]
    Stale(ProposalId),
    /// The server's proposal, cursor, revision or disk gate rejected the action.
    #[error(transparent)]
    Mcp(#[from] McpError),
}

#[derive(Clone, Debug)]
struct ReviewCursor {
    number: usize,
    cursor: Option<String>,
}

/// The bounded browsing state for one selected proposal.
///
/// Only the current page and opaque cursors are retained. A terminal review is
/// valid exclusively for the `(ProposalId, plan_hash)` which produced it.
/// Hosts must supply pages returned by the MCP preview API in cursor order;
/// completion is recorded only by the navigation methods below.
#[derive(Clone, Debug, Default)]
pub struct ReviewSession {
    page: Option<ProposalPreviewPage>,
    history: VecDeque<ReviewCursor>,
    current: usize,
    terminal: Option<(ProposalId, String)>,
}

impl ReviewSession {
    /// Maximum number of opaque page positions retained for Previous/Next.
    pub const CURSOR_HISTORY_LIMIT: usize = 64;

    /// The current exact preview page, if a proposal is selected and loaded.
    #[must_use]
    pub fn page(&self) -> Option<&ProposalPreviewPage> {
        self.page.as_ref()
    }

    /// One-based position in the sequentially visited page stream.
    #[must_use]
    pub fn page_number(&self) -> Option<usize> {
        self.history.get(self.current).map(|entry| entry.number)
    }

    /// Number of retained opaque cursors, bounded by [`Self::CURSOR_HISTORY_LIMIT`].
    #[must_use]
    pub fn cursor_history_len(&self) -> usize {
        self.history.len()
    }

    /// Whether Previous can load an earlier exact page.
    #[must_use]
    pub fn has_previous(&self) -> bool {
        self.current > 0
    }

    /// Whether Next can load a later page or revisit a retained forward page.
    #[must_use]
    pub fn has_next(&self) -> bool {
        self.current + 1 < self.history.len()
            || self
                .page
                .as_ref()
                .is_some_and(|page| page.next_cursor.is_some())
    }

    /// Whether the terminal page was reached for this exact proposal and plan.
    #[must_use]
    pub fn is_complete_for(&self, id: ProposalId, plan_hash: &str) -> bool {
        self.terminal
            .as_ref()
            .is_some_and(|(reviewed, hash)| *reviewed == id && hash == plan_hash)
    }

    /// Starts a fresh sequential review at the first exact preview page.
    pub fn start(&mut self, page: ProposalPreviewPage) {
        self.history.clear();
        self.history.push_back(ReviewCursor {
            number: 1,
            cursor: None,
        });
        self.current = 0;
        self.terminal = None;
        self.page = Some(page);
        self.record_terminal();
    }

    fn record_terminal(&mut self) {
        if let Some(page) = self.page.as_ref().filter(|page| page.next_cursor.is_none()) {
            self.terminal = Some((page.manifest.id, page.manifest.plan_hash.clone()));
        }
    }

    /// Refreshes status metadata only when the proposal identity and exact
    /// plan hash still match the visible page.
    pub fn update_manifest(&mut self, manifest: &ProposalManifest) {
        if let Some(page) = self.page.as_mut().filter(|page| {
            page.manifest.id == manifest.id && page.manifest.plan_hash == manifest.plan_hash
        }) {
            page.manifest = manifest.clone();
        }
    }

    /// Returns the opaque cursor for Next, including a retained forward page.
    #[must_use]
    pub fn next_cursor(&self) -> Option<String> {
        self.history
            .get(self.current + 1)
            .and_then(|entry| entry.cursor.clone())
            .or_else(|| self.page.as_ref().and_then(|page| page.next_cursor.clone()))
    }

    /// Returns the cursor for Previous. The outer option reports whether a
    /// previous page exists; its inner `None` addresses the first page.
    #[must_use]
    pub fn previous_cursor(&self) -> Option<Option<String>> {
        self.current
            .checked_sub(1)
            .and_then(|previous| self.history.get(previous))
            .map(|entry| entry.cursor.clone())
    }

    /// Advances to the exact page returned for [`Self::next_cursor`].
    pub fn advance(&mut self, page: ProposalPreviewPage) {
        if self.current + 1 < self.history.len() {
            self.current += 1;
        } else {
            let number = self.page_number().unwrap_or(0) + 1;
            let cursor = self.page.as_ref().and_then(|page| page.next_cursor.clone());
            self.history.push_back(ReviewCursor { number, cursor });
            if self.history.len() > Self::CURSOR_HISTORY_LIMIT {
                self.history.pop_front();
            } else {
                self.current += 1;
            }
        }
        self.page = Some(page);
        self.record_terminal();
    }

    /// Restores the exact page returned for [`Self::previous_cursor`].
    pub fn go_back(&mut self, page: ProposalPreviewPage) {
        self.current = self.current.saturating_sub(1);
        self.page = Some(page);
    }
}

#[cfg(test)]
mod tests {
    use pica_mcp::PreviewStatus;

    use super::*;

    fn manifest(id: u64, hash: &str) -> ProposalManifest {
        ProposalManifest {
            id: ProposalId::new(id),
            client: "core-test".to_owned(),
            kind: "edits",
            paths: vec!["doc.md".to_owned()],
            skipped: Vec::new(),
            file_count: 1,
            edit_count: 1,
            plan_hash: hash.to_owned(),
            status: PreviewStatus::Ready,
        }
    }

    fn page(id: u64, hash: &str, next_cursor: Option<&str>) -> ProposalPreviewPage {
        ProposalPreviewPage {
            manifest: manifest(id, hash),
            hunks: Vec::new(),
            next_cursor: next_cursor.map(str::to_owned),
        }
    }

    #[test]
    fn completion_requires_the_terminal_page_of_the_exact_plan() {
        let id = ProposalId::new(7);
        let mut review = ReviewSession::default();
        assert!(!review.is_complete_for(id, "hash"));

        review.start(page(7, "hash", Some("second")));
        assert_eq!(review.page_number(), Some(1));
        assert!(review.has_next());
        assert!(!review.is_complete_for(id, "hash"));

        review.advance(page(7, "hash", None));
        assert_eq!(review.page_number(), Some(2));
        assert!(review.is_complete_for(id, "hash"));
        assert!(!review.is_complete_for(id, "other-hash"));
        assert!(!review.is_complete_for(ProposalId::new(8), "hash"));
        assert!(!review.has_next());
    }

    #[test]
    fn backward_and_forward_navigation_reuse_exact_opaque_cursors() {
        let id = ProposalId::new(7);
        let mut review = ReviewSession::default();
        review.start(page(7, "hash", Some("second")));
        review.advance(page(7, "hash", None));
        assert_eq!(review.previous_cursor(), Some(None));

        review.go_back(page(7, "hash", Some("second")));
        assert!(!review.has_previous());
        assert_eq!(review.next_cursor(), Some("second".to_owned()));
        assert!(review.is_complete_for(id, "hash"));

        review.advance(page(7, "hash", None));
        assert_eq!(review.page_number(), Some(2));
        assert!(review.is_complete_for(id, "hash"));
    }

    #[test]
    fn starting_another_review_clears_the_previous_completion() {
        let id = ProposalId::new(7);
        let mut review = ReviewSession::default();
        review.start(page(7, "hash", None));
        assert!(review.is_complete_for(id, "hash"));

        review.start(page(8, "new-hash", Some("next")));
        assert_eq!(review.cursor_history_len(), 1);
        assert_eq!(review.page_number(), Some(1));
        assert!(!review.is_complete_for(id, "hash"));
        assert!(!review.is_complete_for(ProposalId::new(8), "new-hash"));
    }

    #[test]
    fn cursor_history_stays_bounded_without_changing_page_numbers() {
        let mut review = ReviewSession::default();
        review.start(page(7, "hash", Some("page-1")));
        for index in 1..=80 {
            review.advance(page(7, "hash", Some(&format!("page-{}", index + 1))));
            assert!(review.cursor_history_len() <= ReviewSession::CURSOR_HISTORY_LIMIT);
        }
        assert_eq!(
            review.cursor_history_len(),
            ReviewSession::CURSOR_HISTORY_LIMIT
        );
        assert_eq!(review.page_number(), Some(81));
    }

    #[test]
    fn manifest_updates_never_cross_proposal_or_plan_identities() {
        let mut review = ReviewSession::default();
        review.start(page(7, "hash", None));
        let mut stale = manifest(7, "hash");
        stale.status = PreviewStatus::Stale { current: None };
        review.update_manifest(&stale);
        assert_eq!(
            review.page().map(|page| &page.manifest.status),
            Some(&PreviewStatus::Stale { current: None })
        );

        review.update_manifest(&manifest(7, "other-hash"));
        review.update_manifest(&manifest(8, "hash"));
        assert_eq!(
            review.page().map(|page| &page.manifest.status),
            Some(&PreviewStatus::Stale { current: None })
        );
    }
}
