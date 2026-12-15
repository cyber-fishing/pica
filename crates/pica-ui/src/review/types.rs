use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_export::CancelToken;
use pica_mcp::{
    ExportApprovalResult, ProposalId, ProposalManifest, ProposalOutcome, ProposalPreviewPage,
};
use pica_workbench::review_engine::{ReviewVerdict, RiskAssessment};

use crate::diff_ui::{DiffLayoutMode, VirtualDiffFile};
use crate::i18n::tr_fmt;

/// Host effects emitted by the Agent Review Center.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReviewAction {
    /// A proposal was accepted or rejected; host should refresh tabs and announce it.
    Resolved {
        id: ProposalId,
        outcome: Option<ProposalOutcome>,
    },
    /// Opens a Ready hunk's exact workspace path and UTF-8 range (triggers 5 s Agent highlight).
    RevealHunk {
        client: String,
        path: String,
        range: Range<BufferOffset>,
    },
    /// Opens a workspace-relative document path in the editor (e.g. from a queued re-review).
    OpenDocument(String),
    /// Informational or error notice for the workbench status/toast host.
    Notice(String),
}

/// Interactive UI commands dispatched from [`view`] into [`ReviewState::handle_command`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReviewCommand {
    /// Select a pending proposal and load its first exact preview page.
    Select(ProposalId),
    /// Load the previous exact page through bounded cursor history.
    PreviousPage,
    /// Load the next exact page using the hash-bound continuation cursor.
    NextPage,
    /// Accept the proposal (spawns background worker for exports, applies edits immediately).
    Accept(ProposalId),
    /// Reject the proposal without modifying document text or disk files.
    Reject(ProposalId),
    /// Accept every currently ready non-export pending proposal in one batch.
    AcceptAll,
    /// Reject every pending proposal in one batch without modifying files.
    RejectAll,
    /// Jump to a Ready hunk by index within the current [`ProposalPreviewPage`].
    RevealHunk(usize),
    /// Switch the virtual diff viewer between Unified and Split layouts.
    SetDiffMode(DiffLayoutMode),
    /// Toggle soft line wrapping in the Myers diff viewer.
    ToggleDiffWrap,
    /// Expand or collapse technical metadata (proposal ID, plan hash, revisions).
    ToggleTechnicalDetails,
    /// Dismiss the last rename-update reference summary banner.
    DismissRenameSummary,
    /// Dismiss the active multi-agent collision alert banner in the review detail header (#535).
    DismissCollision { path: String, fingerprint: String },
    /// Record a revision-pinned review verdict (`Approved` / `Dismissed`) on the selected proposal.
    MarkVerdict(ReviewVerdict),
    /// Record a revision-pinned review verdict on a queued standalone re-review item.
    MarkRereviewVerdict {
        path: String,
        verdict: ReviewVerdict,
    },
    /// Open a queued standalone re-review document in the editor.
    OpenRereview(String),
    /// Remove a queued standalone re-review item from the review queue.
    RemoveRereview(String),
}

/// Cached live content/revision snapshot for a workspace document in the review queue.
#[derive(Clone, Debug)]
pub(super) struct DocReviewSnapshot {
    pub(super) fingerprint: String,
    pub(super) revision: Option<u64>,
}

/// Standalone document or published artifact queued for explicit human re-review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QueuedRereviewItem {
    /// Normalized workspace-relative path.
    pub path: String,
    /// Display title (artifact title or filename).
    pub title: String,
    /// Optional `#425` artifact identifier.
    pub artifact_id: Option<String>,
    /// Optional `#425` artifact version number.
    pub version: Option<u32>,
    /// Content SHA-256 fingerprint captured when queued or refreshed.
    pub content_fingerprint: String,
    /// Optional live document revision captured when queued or refreshed.
    pub revision: Option<u64>,
    /// Path risk classification (`High` / `Medium` / `Normal`).
    pub risk: RiskAssessment,
}

/// Summary of referencing-document updates after accepting a rename proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenameUpdateSummary {
    /// Source path before the move.
    pub from: String,
    /// Target path after the move.
    pub to: String,
    /// Total planned referencing documents.
    pub total: usize,
    /// Referencing documents whose link edits committed cleanly.
    pub applied: usize,
    /// Referencing documents whose link edits failed to apply (`path`, reason).
    pub failed: Vec<(String, String)>,
    /// Referencing documents that committed in memory but failed to save (`path`, reason).
    pub save_failed: Vec<(String, String)>,
    /// Queued retry proposal for remaining failed link updates, if any.
    pub retry_id: Option<ProposalId>,
    /// Whether any referencing updates still remain unapplied.
    pub has_remaining: bool,
}

impl RenameUpdateSummary {
    /// Extracts a rename reference-update summary from `outcome`, if it was a rename.
    #[must_use]
    pub(crate) fn from_outcome(outcome: &ProposalOutcome) -> Option<Self> {
        let ProposalOutcome::Renamed {
            from,
            to,
            updates,
            remaining,
            retry,
        } = outcome
        else {
            return None;
        };
        let mut applied = 0usize;
        let mut failed = Vec::new();
        let mut save_failed = Vec::new();
        for update in updates {
            if let Some(error) = &update.apply_error {
                failed.push((update.path.as_str().to_owned(), error.to_string()));
            } else {
                applied += 1;
                if let Some(error) = &update.save_error {
                    save_failed.push((update.path.as_str().to_owned(), error.to_string()));
                }
            }
        }
        Some(Self {
            from: from.as_str().to_owned(),
            to: to.as_str().to_owned(),
            total: updates.len(),
            applied,
            failed,
            save_failed,
            retry_id: *retry,
            has_remaining: remaining.is_some(),
        })
    }
}

/// Human-readable notice naming reference updates that failed after a rename moved the file.
#[must_use]
pub(crate) fn partial_rename_notice(outcome: &ProposalOutcome) -> Option<String> {
    let ProposalOutcome::Renamed {
        updates,
        remaining: Some(_),
        ..
    } = outcome
    else {
        return None;
    };
    let failed: Vec<&str> = updates
        .iter()
        .filter(|u| u.apply_error.is_some())
        .map(|u| u.path.as_str())
        .collect();
    Some(tr_fmt!(
        "review.rename_partial",
        failed => failed.len(),
        total => updates.len(),
        paths => failed.join(", ")
    ))
}

/// Warning shown when a rename plan could not scan some Markdown files.
#[must_use]
pub(crate) fn skipped_rename_notice(manifest: &ProposalManifest) -> Option<String> {
    if manifest.skipped.is_empty() {
        return None;
    }
    let paths = manifest.skipped.join(", ");
    Some(tr_fmt!("review.rename_skipped", paths => paths))
}

/// Converts each [`PreviewHunk`] in `page` into a [`VirtualDiffFile`] with word/CJK-level
/// change spans (pure `Send`, zero `rune_kit::diff::FileDiff::between`).
#[must_use]
pub(crate) fn file_diffs_for_page(page: &ProposalPreviewPage) -> Vec<VirtualDiffFile> {
    page.hunks
        .iter()
        .map(|hunk| VirtualDiffFile::from_texts(hunk.path.clone(), &hunk.before, &hunk.after, 3))
        .collect()
}

pub(super) struct CompletedExportApproval {
    pub(super) id: ProposalId,
    pub(super) cancel: CancelToken,
    pub(super) result: ExportApprovalResult,
}
