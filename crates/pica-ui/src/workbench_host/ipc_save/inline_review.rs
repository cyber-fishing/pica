//! Inline Agent review keep/revert actions, hunk navigation, and cross-window state sync.

use pica_workbench::notices::{NoticeDraft, NoticeKind, NoticeSeverity};
use pica_workbench::state_graph::g5_runtime::G5Event;
use pica_workspace::{DocumentId, WorkspaceError};
use rune::Tx;

use crate::agent_inline_review::InlineDiffViewMode;
use crate::state::{WindowHost as _, WorkbenchState};
use crate::workbench_host::open_workspace_path_for_reveal;

/// Canonical cleanup hook invoked whenever a document's `DocumentSession::tracked`
/// table is invalidated (disk reload via `replace_from_disk`, document close, etc.)
/// so no zombie review bars, stale proposal tracks, or 5-second ghost highlights
/// ever survive (#599 G2/G6/T3).
pub(crate) fn invalidate_tracked_dependents(state: &mut WorkbenchState, doc_id: DocumentId) {
    state
        .app
        .inline_review
        .clear_document(&mut state.workspace, doc_id);
    for window in state.windows.values_mut() {
        let doc = state.workspace.document_mut(doc_id);
        window.sub.agent_decorations.clear_for_doc(doc_id, doc);
    }
}

pub(in crate::workbench_host) fn sync_windows_after_inline_review(
    state: &mut WorkbenchState,
    touched: &[DocumentId],
) {
    let save_errors = state.app.inline_review.take_save_errors();
    for window in state.windows.values_mut() {
        for &doc_id in touched {
            let doc = state.workspace.document_mut(doc_id);
            window.sub.agent_decorations.clear_for_doc(doc_id, doc);
        }
        window.sub.files_panel.sync_open_documents(&state.workspace);
        for &doc_id in touched {
            window
                .sub
                .problems
                .notify_document_changed(Some(doc_id), &state.workspace);
        }
        for (doc_id, err) in &save_errors {
            let path_str = state
                .workspace
                .document_path(*doc_id)
                .map(|p| p.as_str().to_owned());
            if matches!(err, WorkspaceError::DiskChanged { .. }) {
                window.sub.autosave.mark_conflict(*doc_id);
            }
            window.sub.notifications.show_document(NoticeDraft {
                document: Some(*doc_id),
                kind: NoticeKind::Save,
                severity: NoticeSeverity::Error,
                path: path_str,
                summary: crate::i18n::tr("save_state.failed"),
                detail: err.to_string(),
            });
        }
    }
}

enum InlineReviewScope<'a> {
    Hunks(&'a [u64]),
    File(DocumentId),
    All,
}

fn apply_inline_review(
    state: &mut WorkbenchState,
    scope: InlineReviewScope<'_>,
    keep: bool,
) -> Result<usize, String> {
    if !keep
        && state.windows.values().any(|w| {
            w.window_focused
                && w.active_document_id().is_some_and(|id| {
                    w.active_pane_id(id)
                        .and_then(|pid| state.workspace.document(id)?.pane(pid))
                        .is_some_and(|p| p.projection().is_read_only())
                })
        })
    {
        return Ok(0);
    }
    let (count, touched) = match scope {
        InlineReviewScope::Hunks(ids) => {
            let mut order = ids.to_vec();
            if !keep {
                order.sort_unstable_by(|a, b| b.cmp(a));
            }
            let mut count = 0_usize;
            let mut touched = Vec::new();
            for id in order {
                let doc = if keep {
                    state.app.inline_review.keep_hunk(&mut state.workspace, id)
                } else {
                    let ts = state.next_timestamp();
                    state
                        .app
                        .inline_review
                        .revert_hunk(&mut state.workspace, id, ts)?
                };
                if let Some(doc_id) = doc {
                    count += 1;
                    if !touched.contains(&doc_id) {
                        touched.push(doc_id);
                    }
                }
            }
            (count, touched)
        }
        InlineReviewScope::File(doc_id) => {
            let count = if keep {
                state
                    .app
                    .inline_review
                    .keep_file(&mut state.workspace, doc_id)
            } else {
                let ts = state.next_timestamp();
                state
                    .app
                    .inline_review
                    .revert_file(&mut state.workspace, doc_id, ts)?
            };
            (count, vec![doc_id])
        }
        InlineReviewScope::All => {
            let docs: Vec<DocumentId> = state
                .app
                .inline_review
                .summary(&state.workspace, None)
                .files
                .into_iter()
                .map(|(id, _, _)| id)
                .collect();
            let count = if keep {
                state.app.inline_review.keep_all(&mut state.workspace)
            } else {
                let ts = state.next_timestamp();
                state
                    .app
                    .inline_review
                    .revert_all(&mut state.workspace, ts)?
            };
            (count, docs)
        }
    };
    if count > 0 {
        if state.app.inline_review.is_empty() {
            let g5_ev = if keep {
                G5Event::KeepAll
            } else {
                G5Event::RevertAll
            };
            let _ = state.app.step_g5(g5_ev, "user");
        }
        sync_windows_after_inline_review(state, &touched);
    }
    Ok(count)
}

/// Keeps one or more inline Agent hunks by ID, persisting approved edits when a
/// document has no remaining unconfirmed hunks.
pub(crate) fn inline_review_keep_hunks(state: &mut WorkbenchState, ids: &[u64]) -> usize {
    apply_inline_review(state, InlineReviewScope::Hunks(ids), true).unwrap_or(0)
}

/// Reverts one or more inline Agent hunks by ID in reverse chronological order.
pub(crate) fn inline_review_revert_hunks(
    state: &mut WorkbenchState,
    ids: &[u64],
) -> Result<usize, String> {
    apply_inline_review(state, InlineReviewScope::Hunks(ids), false)
}

/// Keeps all inline Agent hunks in `doc_id`.
pub(crate) fn inline_review_keep_file(state: &mut WorkbenchState, doc_id: DocumentId) -> usize {
    apply_inline_review(state, InlineReviewScope::File(doc_id), true).unwrap_or(0)
}

/// Reverts all inline Agent hunks in `doc_id`.
pub(crate) fn inline_review_revert_file(
    state: &mut WorkbenchState,
    doc_id: DocumentId,
) -> Result<usize, String> {
    apply_inline_review(state, InlineReviewScope::File(doc_id), false)
}

/// Keeps all pending inline Agent hunks across the entire workspace.
pub(crate) fn inline_review_keep_all(state: &mut WorkbenchState) -> usize {
    apply_inline_review(state, InlineReviewScope::All, true).unwrap_or(0)
}

/// Reverts all pending inline Agent hunks across the entire workspace in one action.
pub(crate) fn inline_review_revert_all(state: &mut WorkbenchState) -> Result<usize, String> {
    apply_inline_review(state, InlineReviewScope::All, false)
}

/// Resolves one in-editor multi-agent CoW merge conflict (`KeepOurs`, `TakeVariant`,
/// or `KeepBoth`) directly inside the live document.
pub(crate) fn inline_review_resolve_conflict(
    state: &mut WorkbenchState,
    conflict_id: u64,
    choice: pica_mcp::MergeChoice,
) -> Result<bool, String> {
    let ts = state.next_timestamp();
    let doc =
        state
            .app
            .inline_review
            .resolve_conflict(&mut state.workspace, conflict_id, choice, ts)?;
    if let Some(doc_id) = doc {
        sync_windows_after_inline_review(state, &[doc_id]);
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Merges all active Agent Copy-on-Write branches into the live editor's
/// unified inline review layer via 3-way/N-branch merge.
pub(crate) fn inline_review_merge_cow_branches(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) -> Result<pica_mcp::CowMergeReport, String> {
    let report = state
        .workspace
        .mcp_mut()
        .cow_merge_branches(None)
        .map_err(|err| err.message)?;
    super::save_effects::drain_live_workspace_effects(state, window_key, tx);
    Ok(report)
}

/// Discards all active Agent Copy-on-Write branches without touching live buffers or disk.
pub(crate) fn inline_review_discard_cow_branches(state: &mut WorkbenchState) -> usize {
    let discarded = state.workspace.mcp_mut().cow_discard_branches(None);
    discarded.len()
}

/// Accepts or rejects one staged proposal directly from the unified in-editor
/// review surface (inline proposal diff card or file-op strip).
pub(crate) fn inline_review_decide_proposal(
    state: &mut WorkbenchState,
    window_key: &str,
    proposal_id: u64,
    accept: bool,
    tx: &mut Tx,
) -> bool {
    let target_id = pica_mcp::ProposalId::new(proposal_id);
    let outcome: Result<(), String> = if accept {
        let plan_hash = state
            .workspace
            .mcp_mut()
            .review_manifests()
            .into_iter()
            .find(|m| m.id == target_id)
            .map(|m| m.plan_hash);
        match plan_hash {
            Some(hash) => state
                .workspace
                .mcp_mut()
                .accept_proposal(target_id, &hash)
                .map(|_| ())
                .map_err(|err| err.to_string()),
            None => Err(format!("Proposal #{proposal_id} is no longer pending")),
        }
    } else {
        state
            .workspace
            .mcp_mut()
            .reject_proposal(target_id)
            .map_err(|err| err.to_string())
    };
    match outcome {
        Ok(()) => {
            tx.instant();
            state
                .app
                .inline_review
                .note_proposal_resolved(Some(proposal_id));
            if let Some(doc_id) = state.active_doc_id(window_key) {
                for window in state.windows.values_mut() {
                    let doc = state.workspace.document_mut(doc_id);
                    window.sub.agent_decorations.clear_for_doc(doc_id, doc);
                }
            }
            super::save_effects::drain_live_workspace_effects_with_review(
                state, window_key, tx, !accept,
            );
            if state.workspace.mcp().proposals().next().is_none() {
                let ev = if accept {
                    G5Event::ApproveProposal
                } else {
                    G5Event::RejectProposal
                };
                let _ = state.app.step_g5(ev, "user");
            }
            true
        }
        Err(err) => {
            let label = crate::i18n::tr(if accept {
                "review.accept"
            } else {
                "review.reject"
            });
            state.toast_warning(window_key, format!("{label}: {err}"), tx);
            false
        }
    }
}

/// Accepts or rejects one edit (or one block sub-range) inside a staged proposal.
#[allow(clippy::too_many_arguments)]
pub(crate) fn inline_review_decide_proposal_edit(
    state: &mut WorkbenchState,
    window_key: &str,
    proposal_id: u64,
    edit_index: usize,
    accept: bool,
    sub_edit: Option<pica_buffer::TextEdit>,
    rejected_replacement: Option<String>,
    tx: &mut Tx,
) -> bool {
    let target_id = pica_mcp::ProposalId::new(proposal_id);
    let outcome: Result<bool, String> = if accept {
        state
            .workspace
            .mcp_mut()
            .accept_proposal_edit(target_id, edit_index, sub_edit)
            .map(|(_, resolved)| resolved)
            .map_err(|err| err.to_string())
    } else {
        state
            .workspace
            .mcp_mut()
            .reject_proposal_edit(target_id, edit_index, rejected_replacement)
            .map_err(|err| err.to_string())
    };
    match outcome {
        Ok(fully_resolved) => {
            tx.instant();
            if fully_resolved {
                state
                    .app
                    .inline_review
                    .note_proposal_resolved(Some(proposal_id));
            } else {
                state.app.inline_review.note_proposal_resolved(None);
            }
            if let Some(doc_id) = state.active_doc_id(window_key) {
                for window in state.windows.values_mut() {
                    let doc = state.workspace.document_mut(doc_id);
                    window.sub.agent_decorations.clear_for_doc(doc_id, doc);
                }
            }
            super::save_effects::drain_live_workspace_effects_with_review(
                state, window_key, tx, !accept,
            );
            if state.workspace.mcp().proposals().next().is_none() {
                let ev = if accept {
                    G5Event::ApproveProposal
                } else {
                    G5Event::RejectProposal
                };
                let _ = state.app.step_g5(ev, "user");
            }
            true
        }
        Err(err) => {
            let label = crate::i18n::tr(if accept {
                "review.accept_block"
            } else {
                "review.reject_block"
            });
            state.toast_warning(window_key, format!("{label}: {err}"), tx);
            false
        }
    }
}

pub(crate) fn inline_review_toggle_source_mode(
    state: &mut WorkbenchState,
    target: crate::agent_inline_review::ReviewNavTarget,
) {
    state.app.inline_review.toggle_source_mode(target);
}

pub(crate) fn inline_review_toggle_unchanged(
    state: &mut WorkbenchState,
    target: crate::agent_inline_review::ReviewNavTarget,
    hunk_idx: usize,
) {
    state.app.inline_review.toggle_unchanged(target, hunk_idx);
}

pub(crate) fn inline_review_toggle_overflow(
    state: &mut WorkbenchState,
    target: crate::agent_inline_review::ReviewNavTarget,
) {
    state.app.inline_review.toggle_overflow(target);
}

/// Accepts or rejects every pending structural proposal directly from the unified
/// in-editor review bar so users never have to hunt across a second review screen.
pub(crate) fn inline_review_decide_all_proposals(
    state: &mut WorkbenchState,
    window_key: &str,
    accept: bool,
    tx: &mut Tx,
) -> usize {
    let manifests = state.workspace.mcp_mut().review_manifests();
    let mut handled = 0usize;
    let mut first_err: Option<String> = None;
    for manifest in manifests {
        let res = if accept {
            state
                .workspace
                .mcp_mut()
                .accept_proposal(manifest.id, &manifest.plan_hash)
                .map(|_| ())
                .map_err(|err| err.to_string())
        } else {
            state
                .workspace
                .mcp_mut()
                .reject_proposal(manifest.id)
                .map_err(|err| err.to_string())
        };
        match res {
            Ok(()) => handled += 1,
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    if handled > 0 {
        tx.instant();
        state.app.inline_review.note_proposal_resolved(None);
        if let Some(doc_id) = state.active_doc_id(window_key) {
            for window in state.windows.values_mut() {
                let doc = state.workspace.document_mut(doc_id);
                window.sub.agent_decorations.clear_for_doc(doc_id, doc);
            }
        }
    }
    super::save_effects::drain_live_workspace_effects_with_review(state, window_key, tx, !accept);
    if let Some(err) = first_err {
        let label = crate::i18n::tr(if accept {
            "review.accept_all"
        } else {
            "review.reject_all"
        });
        state.toast_warning(window_key, format!("{label}: {err}"), tx);
    }
    if state.workspace.mcp().proposals().next().is_none() {
        let ev = if accept {
            G5Event::ApproveProposal
        } else {
            G5Event::RejectProposal
        };
        let _ = state.app.step_g5(ev, "user");
    }
    handled
}

fn block_anchor_first_hunk_id(
    state: &WorkbenchState,
    doc_id: DocumentId,
    target: crate::agent_inline_review::ReviewNavTarget,
    range: &std::ops::Range<pica_buffer::BufferOffset>,
) -> Option<u64> {
    let crate::agent_inline_review::ReviewNavTarget::Hunk(_) = target else {
        return None;
    };
    let doc = state.workspace.document(doc_id)?;
    let anchor = crate::view::range_anchor_block(doc, range);
    state
        .app
        .inline_review
        .snapshots_for_doc(doc_id, doc)
        .into_iter()
        .find(|h| crate::view::range_anchor_block(doc, &h.range) == anchor)
        .map(|h| h.id)
}

fn reveal_review_destination(
    state: &mut WorkbenchState,
    window_key: &str,
    dest: crate::agent_inline_review::ReviewNavDestination,
    tx: &mut Tx,
) {
    let clock = tx.clock();
    let active_doc = dest.document.or_else(|| state.active_doc_id(window_key));
    let clamped_range = active_doc
        .and_then(|id| state.workspace.document(id))
        .map_or_else(
            || dest.range.clone(),
            |doc| {
                crate::agent_inline_review::clamp_offset_range(dest.range.clone(), doc.text().end())
            },
        );
    let offset = clamped_range.start;
    let editable = state
        .route(window_key, |w| {
            w.select_buffer_range(offset..offset, false);
            let is_ro = w
                .active_document()
                .and_then(|id| {
                    let pid = w.window.active_pane_id(id)?;
                    w.workspace
                        .document(id)?
                        .pane(pid)
                        .map(|p| p.projection().is_read_only())
                })
                .unwrap_or(false);
            if !is_ro {
                w.window.editor_focused = true;
                w.touch_caret(clock);
            }
            !is_ro
        })
        .unwrap_or(false);
    if editable {
        tx.focus(state.active_editor_key(window_key), false);
    }
    let first_hunk_id = active_doc
        .and_then(|doc_id| block_anchor_first_hunk_id(state, doc_id, dest.target, &clamped_range));
    crate::view::scroll_to_review_target(
        state,
        window_key,
        Some((dest.target, clamped_range)),
        first_hunk_id,
        tx,
    );
}

/// Jumps to the next (`forward = true`) or previous pending inline Agent hunk,
/// multi-agent merge conflict, or staged proposal, opening its document tab
/// when navigating across multiple edited files and reliably centering the block.
pub(crate) fn inline_review_navigate(
    state: &mut WorkbenchState,
    window_key: &str,
    forward: bool,
    tx: &mut Tx,
) -> bool {
    let active_doc = state.active_doc_id(window_key);
    let Some(dest) = state
        .app
        .inline_review
        .navigate(&state.workspace, active_doc, forward)
    else {
        return false;
    };
    let is_create_proposal = matches!(dest.target, crate::agent_inline_review::ReviewNavTarget::ProposalFile(pid) if state.workspace.mcp().proposals().any(|p| p.id.get() == pid && matches!(p.action, pica_mcp::ProposalAction::Create { .. })));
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

/// Switches the inline diff presentation mode (`Inline` / `Split` / `Clean`) and
/// centers the active changed hunk in the middle of the viewport.
pub(crate) fn inline_review_set_mode_and_center(
    state: &mut WorkbenchState,
    window_key: &str,
    mode: InlineDiffViewMode,
    tx: &mut Tx,
) {
    state.app.inline_review.set_view_mode(mode);
    let Some(doc_id) = state
        .with_window(window_key, |w| w.active_document_id())
        .flatten()
    else {
        return;
    };
    if let Some((hunk_id, range)) = state
        .app
        .inline_review
        .active_hunk_in_doc(&state.workspace, doc_id)
    {
        state.route(window_key, |w| {
            let caret_in_hunk = w
                .workspace
                .document(doc_id)
                .and_then(|d| w.window.active_pane_id(doc_id).and_then(|pid| d.pane(pid)))
                .is_some_and(|p| {
                    let head = p.selections().primary().head;
                    head >= range.start && head <= range.end
                });
            if !caret_in_hunk {
                w.select_buffer_range(range.start..range.start, false);
            }
        });
        let target = crate::agent_inline_review::ReviewNavTarget::Hunk(hunk_id);
        let first_hunk_id = block_anchor_first_hunk_id(state, doc_id, target, &range);
        crate::view::scroll_to_review_target(
            state,
            window_key,
            Some((target, range)),
            first_hunk_id,
            tx,
        );
    } else if let Some(doc) = state.workspace.document(doc_id) {
        let proposals =
            crate::agent_inline_review::proposal_hunks_for_doc(&state.workspace, doc_id, doc);
        let active_target = state.app.inline_review.active_proposal_target();
        let chosen = active_target
            .and_then(|t| {
                proposals.iter().find(|p| {
                    t == crate::agent_inline_review::ReviewNavTarget::ProposalEdit {
                        proposal_id: p.proposal_id,
                        edit_index: p.edit_index,
                    }
                })
            })
            .or_else(|| proposals.first());
        if let Some(prop) = chosen {
            let target = crate::agent_inline_review::ReviewNavTarget::ProposalEdit {
                proposal_id: prop.proposal_id,
                edit_index: prop.edit_index,
            };
            crate::view::scroll_to_review_target(
                state,
                window_key,
                Some((target, prop.range.clone())),
                None,
                tx,
            );
        }
    }
}
