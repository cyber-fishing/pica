//! Streaming Agent review flow helpers (#585 §3 & §5):
//! - Focus / escape navigation control,
//! - Auto-advance to the next remaining change (same file or cross-file) after
//!   accepting/discarding any hunk, conflict, or proposal,
//! - Keyboard-driven single-item Accept (`Alt+Enter`) / Discard (`Alt+Backspace`),
//! - Unified single-click global and per-file Accept / Discard across hunks,
//!   conflicts, staged proposals, and CoW branches,
//! - Change List dropdown navigation.

use std::ops::Range;

use pica_buffer::BufferOffset;
use pica_workspace::{DocumentId, WorkspacePath};
use rune::Tx;

use crate::agent_inline_review::ReviewNavTarget;
use crate::state::WorkbenchState;
use crate::workbench_host::open_workspace_path_for_reveal;

use super::inline_review::{
    inline_review_decide_all_proposals, inline_review_decide_proposal,
    inline_review_discard_cow_branches, inline_review_keep_all, inline_review_keep_file,
    inline_review_keep_hunks, inline_review_merge_cow_branches, inline_review_resolve_conflict,
    inline_review_revert_all, inline_review_revert_file, inline_review_revert_hunks,
    reveal_review_destination,
};

/// Focuses one review target in-place (e.g. clicking an inactive pending block).
pub(crate) fn inline_review_focus_target(state: &mut WorkbenchState, target: ReviewNavTarget) {
    state.app.inline_review.focus_target(target);
}

/// Toggles the per-block "Compare original" expansion (`HeavyRewriteClean` or
/// on-demand comparison on light prose edits).
pub(crate) fn inline_review_toggle_compare_expanded(
    state: &mut WorkbenchState,
    target: ReviewNavTarget,
) {
    state.app.inline_review.toggle_compare_expanded(target);
}

/// Exits review navigation focus (`Esc`) while preserving all pending items
/// and returning keyboard focus to the active editor (#585 §5.2).
pub(crate) fn inline_review_exit_nav_focus(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) -> bool {
    let exited = state.app.inline_review.exit_nav_focus();
    if exited {
        tx.instant();
        tx.focus(state.active_editor_key(window_key), false);
    }
    exited
}

/// Smoothly advances focus and viewport scroll to the next remaining pending
/// review item after a decision, crossing into the next pending file when the
/// current document is complete, or returning focus to the editor when `0`
/// pending items remain (#585 §5.1).
pub(crate) fn inline_review_advance_after_decision(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) -> bool {
    let active_doc = state.active_doc_id(window_key);
    let Some(dest) = state
        .app
        .inline_review
        .advance_to_next_remaining(&state.workspace, active_doc)
    else {
        state.with_window_mut(window_key, |w| {
            w.sub.review_changes_menu_open = false;
        });
        tx.focus(state.active_editor_key(window_key), false);
        return false;
    };
    jump_to_destination(state, window_key, dest, tx)
}

fn jump_to_destination(
    state: &mut WorkbenchState,
    window_key: &str,
    dest: crate::agent_inline_review::ReviewNavDestination,
    tx: &mut Tx,
) -> bool {
    let is_create_proposal = matches!(dest.target, ReviewNavTarget::ProposalFile(pid) if state.workspace.mcp().proposals().any(|p| p.id.get() == pid && matches!(p.action, pica_mcp::ProposalAction::Create { .. })));
    if is_create_proposal {
        if state.active_doc_id(window_key).is_some() {
            state.with_window_mut(window_key, |w| {
                w.sub.active_surface = crate::workbench_host::ActiveSurface::Document;
            });
            return true;
        }
        return false;
    }
    let already_showing = dest.document.is_some()
        && state.with_window(window_key, |w| {
            w.sub.active_surface == crate::workbench_host::ActiveSurface::Document
                && w.active_document_id() == dest.document
        }) == Some(true);
    if already_showing {
        reveal_review_destination(state, window_key, dest, tx);
        return true;
    }
    let path = dest.path.clone();
    open_workspace_path_for_reveal(
        state,
        window_key,
        path.as_str(),
        tx,
        move |state, window_key, tx| {
            reveal_review_destination(state, window_key, dest, tx);
        },
    )
    .is_ok()
}

/// Accepts (`采纳`) one or more hunks and automatically advances to the next pending item.
pub(crate) fn inline_review_keep_hunks_and_advance(
    state: &mut WorkbenchState,
    window_key: &str,
    ids: &[u64],
    tx: &mut Tx,
) -> usize {
    let count = inline_review_keep_hunks(state, ids);
    if count > 0 {
        tx.instant();
        let _ = inline_review_advance_after_decision(state, window_key, tx);
    }
    count
}

/// Discards (`放弃`) one or more hunks and automatically advances to the next pending item.
pub(crate) fn inline_review_revert_hunks_and_advance(
    state: &mut WorkbenchState,
    window_key: &str,
    ids: &[u64],
    tx: &mut Tx,
) -> Result<usize, String> {
    let count = inline_review_revert_hunks(state, ids)?;
    if count > 0 {
        tx.instant();
        let _ = inline_review_advance_after_decision(state, window_key, tx);
    }
    Ok(count)
}

/// Resolves one in-place multi-agent conflict and automatically advances to the next item.
pub(crate) fn inline_review_resolve_conflict_and_advance(
    state: &mut WorkbenchState,
    window_key: &str,
    conflict_id: u64,
    choice: pica_mcp::MergeChoice,
    tx: &mut Tx,
) -> Result<bool, String> {
    let resolved = inline_review_resolve_conflict(state, conflict_id, choice)?;
    if resolved {
        tx.instant();
        let _ = inline_review_advance_after_decision(state, window_key, tx);
    }
    Ok(resolved)
}

/// Decides one staged proposal and automatically advances to the next pending item.
pub(crate) fn inline_review_decide_proposal_and_advance(
    state: &mut WorkbenchState,
    window_key: &str,
    proposal_id: u64,
    accept: bool,
    tx: &mut Tx,
) -> bool {
    let ok = inline_review_decide_proposal(state, window_key, proposal_id, accept, tx);
    if ok {
        let _ = inline_review_advance_after_decision(state, window_key, tx);
    }
    ok
}

/// Keyboard shortcut handler (`Alt+Enter` = accept, `Alt+Backspace` = discard):
/// decides the currently active review target (or the first pending target in
/// the active document if none is explicitly focused yet) and auto-advances (#585 §5.2).
pub(crate) fn inline_review_decide_active_and_advance(
    state: &mut WorkbenchState,
    window_key: &str,
    accept: bool,
    tx: &mut Tx,
) -> bool {
    let target = state.app.inline_review.active_target().or_else(|| {
        let active_doc = state.active_doc_id(window_key);
        state
            .app
            .inline_review
            .advance_to_next_remaining(&state.workspace, active_doc)
            .map(|d| d.target)
    });
    let Some(target) = target else {
        return false;
    };
    match target {
        ReviewNavTarget::Hunk(id) => {
            if accept {
                inline_review_keep_hunks_and_advance(state, window_key, &[id], tx) > 0
            } else {
                inline_review_revert_hunks_and_advance(state, window_key, &[id], tx).unwrap_or(0)
                    > 0
            }
        }
        ReviewNavTarget::Conflict(cid) => {
            let choice = if accept {
                state
                    .app
                    .inline_review
                    .all_conflict_snapshots(&state.workspace)
                    .into_iter()
                    .find(|c| c.id == cid)
                    .and_then(|c| c.variants.first().map(|v| v.branch_id))
                    .map_or(pica_mcp::MergeChoice::KeepOurs, |branch_id| {
                        pica_mcp::MergeChoice::TakeVariant { branch_id }
                    })
            } else {
                pica_mcp::MergeChoice::KeepOurs
            };
            inline_review_resolve_conflict_and_advance(state, window_key, cid, choice, tx)
                .unwrap_or(false)
        }
        ReviewNavTarget::ProposalEdit { proposal_id, .. }
        | ReviewNavTarget::ProposalFile(proposal_id) => {
            inline_review_decide_proposal_and_advance(state, window_key, proposal_id, accept, tx)
        }
    }
}

/// Unified global `全部采纳` (`accept = true`) / `全部放弃` (`accept = false`)
/// covering ALL pending inline hunks, staged proposals, and any open CoW branches
/// in one single mental-model action (#585 §3).
pub(crate) fn inline_review_decide_all_unified(
    state: &mut WorkbenchState,
    window_key: &str,
    accept: bool,
    tx: &mut Tx,
) {
    tx.instant();
    if state.workspace.mcp().cow_branch_count() > 0 {
        if accept {
            let _ = inline_review_merge_cow_branches(state, window_key, tx);
        } else {
            let _ = inline_review_discard_cow_branches(state);
        }
    }
    if accept {
        let _ = inline_review_keep_all(state);
    } else {
        let _ = inline_review_revert_all(state);
    }
    if state.workspace.mcp().proposals().next().is_some() {
        let _ = inline_review_decide_all_proposals(state, window_key, accept, tx);
    }
    state.with_window_mut(window_key, |w| {
        w.sub.review_changes_menu_open = false;
    });
}

/// Unified per-file `采纳` / `放弃` triggered from the Change List dropdown (#585 §3).
pub(crate) fn inline_review_decide_file_unified(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: Option<DocumentId>,
    proposal_ids: &[u64],
    accept: bool,
    tx: &mut Tx,
) {
    tx.instant();
    if let Some(id) = doc_id {
        if accept {
            let _ = inline_review_keep_file(state, id);
        } else {
            let _ = inline_review_revert_file(state, id);
        }
    }
    for &pid in proposal_ids {
        let _ = inline_review_decide_proposal(state, window_key, pid, accept, tx);
    }
    let _ = inline_review_advance_after_decision(state, window_key, tx);
}

/// Jumps directly to a file selected from the Change List dropdown, opening its
/// tab, focusing its first pending change, and closing the dropdown (#585 §3).
pub(crate) fn inline_review_jump_to_file(
    state: &mut WorkbenchState,
    window_key: &str,
    path: WorkspacePath,
    doc_id: Option<DocumentId>,
    first_target: ReviewNavTarget,
    first_range: Range<BufferOffset>,
    tx: &mut Tx,
) {
    tx.instant();
    state.with_window_mut(window_key, |w| {
        w.sub.review_changes_menu_open = false;
    });
    state.app.inline_review.focus_target(first_target);
    let dest = crate::agent_inline_review::ReviewNavDestination {
        target: first_target,
        document: doc_id,
        path,
        range: first_range,
    };
    let _ = jump_to_destination(state, window_key, dest, tx);
}
