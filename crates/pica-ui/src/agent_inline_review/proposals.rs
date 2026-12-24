//! Read-only projection of staged `ProposalAction`s into the unified in-editor
//! review layer so `review-required` text edits and file operations render and
//! jump inside the live editor with the exact same UX as inline hunks.

use std::collections::HashMap;
use std::ops::Range;

use pica_buffer::{BufferOffset, TextSource as _};
use pica_editor::{DocumentSession, TrackId};
use pica_mcp::ProposalAction;
use pica_workbench::review_engine::AgentAttribution;
use pica_workspace::{DocumentId, WorkspacePath};

use crate::ipc_mcp_host::LiveWorkspace;

use super::{ReviewNavDestination, ReviewNavTarget};

/// Immutable per-frame snapshot of one staged `ProposalAction::Edits` text edit
/// anchored onto a live open document block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InlineProposalHunkSnapshot {
    pub proposal_id: u64,
    pub edit_index: usize,
    pub client: String,
    pub path: WorkspacePath,
    /// Clamped live UTF-8 byte range in the open document.
    pub range: Range<BufferOffset>,
    /// Current live document text in `range`.
    pub before_text: String,
    /// Proposed replacement text from the Agent.
    pub after_text: String,
    /// Enclosing complete top-level CST block range for rich visual rendering.
    pub block_range: Range<BufferOffset>,
    /// Complete enclosing block(s) Markdown before this edit.
    pub block_before: String,
    /// Complete enclosing block(s) Markdown after this edit.
    pub block_after: String,
    /// Byte offset of `range.start` relative to `block_range.start`.
    pub edit_prefix_bytes: usize,
}

/// Immutable per-frame snapshot of one file-level staged proposal
/// (`Create` / `Rename` / `Export`) rendered as an inline action strip beneath
/// the unified editor review bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StagedFileProposalSnapshot {
    pub proposal_id: u64,
    pub client: String,
    pub kind: &'static str,
    pub summary: String,
    /// Existing workspace file to jump to (`None` for brand-new `Create`).
    pub jump_path: Option<WorkspacePath>,
}

/// Clamps `range` safely to `[0, limit]`.
#[must_use]
pub(crate) fn clamp_offset_range(
    range: Range<BufferOffset>,
    limit: BufferOffset,
) -> Range<BufferOffset> {
    let start = range.start.min(limit);
    let end = range.end.min(limit).max(start);
    start..end
}

/// Snapshots every staged `ProposalAction::Edits` edit targeting `doc_id`,
/// sorted by document byte offset.
#[must_use]
pub(crate) fn proposal_hunks_for_doc(
    workspace: &LiveWorkspace,
    doc_id: DocumentId,
    document: &DocumentSession,
) -> Vec<InlineProposalHunkSnapshot> {
    proposal_hunks_for_doc_with_tracks(workspace, doc_id, document, &HashMap::new())
}

/// Like [`proposal_hunks_for_doc`], resolving each staged edit's live byte span
/// via its `DocumentSession::track` anchor when present so intervening edits
/// shift staged proposals cleanly (#599 G3).
#[must_use]
pub(super) fn proposal_hunks_for_doc_with_tracks(
    workspace: &LiveWorkspace,
    doc_id: DocumentId,
    document: &DocumentSession,
    tracked: &HashMap<(u64, usize), (DocumentId, TrackId)>,
) -> Vec<InlineProposalHunkSnapshot> {
    let Some(doc_path) = workspace.document_path(doc_id) else {
        return Vec::new();
    };
    let end = document.text().end();
    let mut out = Vec::new();
    for proposal in workspace.mcp().proposals() {
        let ProposalAction::Edits { path, edits, .. } = &proposal.action else {
            continue;
        };
        if path != doc_path {
            continue;
        }
        let pid = proposal.id.get();
        let client = AgentAttribution::from_client(&proposal.client).display_name;
        for (edit_index, edit) in edits.iter().enumerate() {
            let live_range = tracked
                .get(&(pid, edit_index))
                .filter(|(did, _)| *did == doc_id)
                .and_then(|(_, tid)| document.tracked(*tid))
                .map(|s| s.primary().range())
                .unwrap_or_else(|| edit.range.clone());
            let clamped = clamp_offset_range(live_range, end);
            let before_text = document.text().slice(clamped.clone()).into_owned();
            let (block_range, block_before, block_after, edit_prefix_bytes) =
                super::block_diff::expand_to_block_context(document, &clamped, &edit.replacement);
            out.push(InlineProposalHunkSnapshot {
                proposal_id: pid,
                edit_index,
                client: client.clone(),
                path: path.clone(),
                range: clamped,
                before_text,
                after_text: edit.replacement.clone(),
                block_range,
                block_before,
                block_after,
                edit_prefix_bytes,
            });
        }
    }
    out.sort_by_key(|h| (h.range.start, h.proposal_id, h.edit_index));
    out
}

/// Snapshots every non-inline file-level staged proposal (`Create`, `Rename`, `Export`)
/// across the workspace for compact inline review directly beneath the editor bar.
#[must_use]
pub(crate) fn staged_file_proposals(workspace: &LiveWorkspace) -> Vec<StagedFileProposalSnapshot> {
    let mut out = Vec::new();
    for proposal in workspace.mcp().proposals() {
        let client = AgentAttribution::from_client(&proposal.client).display_name;
        match &proposal.action {
            ProposalAction::Edits { .. } => {}
            ProposalAction::Create { path, .. } => {
                out.push(StagedFileProposalSnapshot {
                    proposal_id: proposal.id.get(),
                    client,
                    kind: "create",
                    summary: format!("+ {}", path.as_str()),
                    jump_path: None,
                });
            }
            ProposalAction::Rename { from, to, .. } => {
                out.push(StagedFileProposalSnapshot {
                    proposal_id: proposal.id.get(),
                    client,
                    kind: "rename",
                    summary: format!("{} → {}", from.as_str(), to.as_str()),
                    jump_path: Some(from.clone()),
                });
            }
            ProposalAction::Export(action) => {
                out.push(StagedFileProposalSnapshot {
                    proposal_id: proposal.id.get(),
                    client,
                    kind: "export",
                    summary: format!("{} → {}", action.path.as_str(), action.output_path.as_str()),
                    jump_path: Some(action.path.clone()),
                });
            }
        }
    }
    out.sort_by_key(|p| p.proposal_id);
    out
}

/// Fast change-detection signature over pending proposals targeting `doc_id`
/// plus the active review navigation cursor so block memoization updates immediately.
#[must_use]
pub(crate) fn proposals_signature_for_doc(
    workspace: &LiveWorkspace,
    doc_id: DocumentId,
    active_target: Option<ReviewNavTarget>,
) -> u64 {
    let doc_path = workspace.document_path(doc_id);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |acc: &mut u64, v: u64| {
        *acc ^= v;
        *acc = acc.wrapping_mul(0x0100_0000_01b3);
    };
    if let Some(ReviewNavTarget::ProposalEdit {
        proposal_id,
        edit_index,
    }) = active_target
    {
        mix(&mut h, proposal_id);
        mix(&mut h, edit_index as u64 ^ 0x55aa);
    }
    for proposal in workspace.mcp().proposals() {
        let ProposalAction::Edits { path, edits, .. } = &proposal.action else {
            continue;
        };
        if doc_path != Some(path) {
            continue;
        }
        mix(&mut h, proposal.id.get());
        mix(&mut h, edits.len() as u64);
        for b in proposal.plan_hash().as_bytes().iter().take(16) {
            mix(&mut h, u64::from(*b));
        }
    }
    h
}

/// Collects navigation destinations for every staged proposal across the workspace
/// using dynamically tracked `DocumentSession::track` ranges when available (#599 G3).
pub(super) fn collect_proposal_nav_entries_with_tracks(
    workspace: &LiveWorkspace,
    tracked: &HashMap<(u64, usize), (DocumentId, TrackId)>,
) -> Vec<ReviewNavDestination> {
    let mut out = Vec::new();
    for proposal in workspace.mcp().proposals() {
        let pid = proposal.id.get();
        match &proposal.action {
            ProposalAction::Edits { path, edits, .. } => {
                let doc_id = workspace.find_open(path);
                let doc = doc_id.and_then(|id| workspace.document(id));
                let doc_end = doc.map(|d| d.text().end());
                for (edit_index, edit) in edits.iter().enumerate() {
                    let live_range = doc_id
                        .zip(doc)
                        .and_then(|(did, d)| {
                            tracked
                                .get(&(pid, edit_index))
                                .filter(|(td, _)| *td == did)
                                .and_then(|(_, tid)| d.tracked(*tid))
                                .map(|s| s.primary().range())
                        })
                        .unwrap_or_else(|| edit.range.clone());
                    let range = match doc_end {
                        Some(end) => clamp_offset_range(live_range, end),
                        None => live_range,
                    };
                    out.push(ReviewNavDestination {
                        target: ReviewNavTarget::ProposalEdit {
                            proposal_id: pid,
                            edit_index,
                        },
                        document: doc_id,
                        path: path.clone(),
                        range,
                    });
                }
            }
            ProposalAction::Rename { from, .. } => {
                out.push(ReviewNavDestination {
                    target: ReviewNavTarget::ProposalFile(pid),
                    document: workspace.find_open(from),
                    path: from.clone(),
                    range: BufferOffset::ZERO..BufferOffset::ZERO,
                });
            }
            ProposalAction::Export(action) => {
                out.push(ReviewNavDestination {
                    target: ReviewNavTarget::ProposalFile(pid),
                    document: workspace.find_open(&action.path),
                    path: action.path.clone(),
                    range: BufferOffset::ZERO..BufferOffset::ZERO,
                });
            }
            ProposalAction::Create { path, .. } => {
                out.push(ReviewNavDestination {
                    target: ReviewNavTarget::ProposalFile(pid),
                    document: None,
                    path: path.clone(),
                    range: BufferOffset::ZERO..BufferOffset::ZERO,
                });
            }
        }
    }
    out
}
