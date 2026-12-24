//! The write gate (docs §6.1): every `Write` tool passes through [`submit`]
//! before its effect runs, and [`apply`] is the one place effects happen.

use pica_buffer::{TextEdit, TextSource as _, Transaction, TransactionOrigin, UndoPolicy};
use serde_json::{Value, json};

use crate::clock;
use crate::error::{ErrorCode, ToolError, ToolFailure};
use crate::gate::{DocGate, missing_document, revision_conflict};
use pica_workspace::{RenameReferences, WorkspacePath};

use crate::preview::{PreviewStatus, ProposalPreviewPage};
use crate::proposal::{
    PendingAgentProposal, ProposalAction, ProposalId, ProposalOutcome, ProposalReview,
    RenameUpdateOutcome,
};
use crate::revision::RevisionToken;
use crate::server::WriteMode;
use crate::tools::ToolContext;

/// Runs a write request under the server's [`WriteMode`].
///
/// `prepare` resolves the request against the workspace through the document
/// gate, validates it completely and returns what would be done. It runs only
/// when the mode allows writes. In `review_required` mode the action is stored
/// as a proposal; in `auto_apply` mode it is applied immediately.
pub(crate) fn submit(
    ctx: &mut ToolContext<'_>,
    prepare: impl FnOnce(&mut DocGate<'_>) -> Result<ProposalAction, ToolFailure>,
) -> Result<Value, ToolError> {
    if ctx.dry_run {
        let action = prepare(&mut ctx.gate)?;
        let _ = ctx.gate.take_used_cow_snapshot();
        let review = ProposalReview::capture(&mut ctx.gate, &action)?;
        let synthetic = PendingAgentProposal {
            id: ProposalId::new(0),
            client: ctx.client.to_owned(),
            action,
            owner: ctx.owner.clone(),
            review,
        };
        let page = ProposalPreviewPage::build(&synthetic, PreviewStatus::Ready, None)
            .map_err(|err| ToolFailure::new(ErrorCode::Internal, err.to_string()))?;
        let mut preview = page.to_value(&synthetic);
        if let Some(obj) = preview.as_object_mut() {
            obj.remove("proposal_id");
            obj.insert("dry_run".to_owned(), Value::Bool(true));
            obj.insert("applied".to_owned(), Value::Bool(false));
            obj.insert("saved".to_owned(), Value::Bool(false));
        }
        return Ok(preview);
    }
    if ctx.mode == WriteMode::ReadOnly {
        return Err(write_forbidden().into());
    }

    // Explicit Copy-on-Write branch staging (`cow: true` or active `cow_begin` branch):
    // fork & mutate only the Agent's private replica; never touch live buffers or disk.
    let active_cow_branch = if ctx.cow_requested {
        Some(ctx.cow.begin_branch(ctx.client, None, false))
    } else {
        ctx.cow.active_branch_for(ctx.client)
    };
    if let Some(branch_id) = active_cow_branch {
        let action = prepare(&mut ctx.gate)?;
        let used_snapshot = ctx.gate.take_used_cow_snapshot();
        return stage_action_in_cow(ctx, branch_id, action, used_snapshot);
    }

    match ctx.mode {
        WriteMode::ReadOnly => Err(write_forbidden().into()),
        WriteMode::InlineReview => {
            let action = prepare(&mut ctx.gate)?;
            let used_snapshot = ctx.gate.take_used_cow_snapshot();
            match &action {
                ProposalAction::Edits {
                    path,
                    base_revision,
                    edits,
                } => {
                    if used_snapshot
                        && let Some((rev, merged)) = ctx.cow.auto_merge_concurrent_edits(
                            &mut ctx.gate,
                            ctx.client,
                            path,
                            *base_revision,
                            edits,
                            ctx.agent_changes,
                            ctx.new_base_snapshots,
                            false,
                        )?
                    {
                        return Ok(json!({
                            "status": if merged.clean {
                                "cow_auto_merged"
                            } else {
                                "cow_merged_with_conflicts"
                            },
                            "path": path.as_str(),
                            "revision": rev.get(),
                            "merged_from_revision": base_revision.get(),
                            "saved": false,
                            "inline_review": true,
                            "auto_merged_hunks": merged.hunks.len(),
                            "conflicts": merged.conflicts,
                            "clean": merged.clean,
                        }));
                    }
                    // Record pre-Agent canonical text before committing so concurrent
                    // Agents that read `base_revision` can auto-merge via 3-way merge.
                    // Skip copying the entire document when this `(path, base_revision)`
                    // snapshot is already recorded (#599 L4).
                    let already_recorded =
                        ctx.gate.cow_base_snapshot(path, *base_revision).is_some()
                            || ctx
                                .new_base_snapshots
                                .iter()
                                .any(|(p, r, _)| p == path && r == base_revision);
                    if !already_recorded
                        && let Ok(opened) = ctx.gate.open(path.as_str())
                        && let Ok(doc) = ctx.gate.session(opened.id)
                    {
                        ctx.new_base_snapshots.push((
                            path.clone(),
                            *base_revision,
                            doc.text().to_string(),
                        ));
                    }
                    let outcome = apply_inner(
                        &mut ctx.gate,
                        ctx.client,
                        &action,
                        ctx.agent_changes,
                        false,
                        true,
                    )?;
                    let mut val = outcome.to_value();
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("saved".to_owned(), Value::Bool(false));
                        obj.insert("inline_review".to_owned(), Value::Bool(true));
                    }
                    Ok(val)
                }
                ProposalAction::Create { .. } => {
                    let outcome = apply_inner(
                        &mut ctx.gate,
                        ctx.client,
                        &action,
                        ctx.agent_changes,
                        true,
                        false,
                    )?;
                    Ok(outcome.to_value())
                }
                ProposalAction::Rename { .. } | ProposalAction::Export(_) => {
                    let review = ProposalReview::capture(&mut ctx.gate, &action)?;
                    let id = ctx
                        .proposals
                        .add(ctx.client, ctx.owner.clone(), action, review)?;
                    Ok(json!({ "status": "pending_review", "proposal_id": id.get() }))
                }
            }
        }
        WriteMode::ReviewRequired => {
            let action = prepare(&mut ctx.gate)?;
            let _ = ctx.gate.take_used_cow_snapshot();
            let review = ProposalReview::capture(&mut ctx.gate, &action)?;
            let id = ctx
                .proposals
                .add(ctx.client, ctx.owner.clone(), action, review)?;
            Ok(json!({ "status": "pending_review", "proposal_id": id.get() }))
        }
        WriteMode::AutoApply => {
            let action = prepare(&mut ctx.gate)?;
            let used_snapshot = ctx.gate.take_used_cow_snapshot();
            if let ProposalAction::Edits {
                path,
                base_revision,
                edits,
            } = &action
            {
                let persist = !ctx.defer_auto_apply_save;
                if used_snapshot
                    && let Some((rev, merged)) = ctx.cow.auto_merge_concurrent_edits(
                        &mut ctx.gate,
                        ctx.client,
                        path,
                        *base_revision,
                        edits,
                        ctx.agent_changes,
                        ctx.new_base_snapshots,
                        persist,
                    )?
                {
                    return Ok(json!({
                        "status": if merged.clean {
                            "cow_auto_merged"
                        } else {
                            "cow_merged_with_conflicts"
                        },
                        "path": path.as_str(),
                        "revision": rev.get(),
                        "merged_from_revision": base_revision.get(),
                        "saved": persist && merged.clean,
                        "auto_merged_hunks": merged.hunks.len(),
                        "conflicts": merged.conflicts,
                        "clean": merged.clean,
                    }));
                }
                let already_recorded = ctx.gate.cow_base_snapshot(path, *base_revision).is_some()
                    || ctx
                        .new_base_snapshots
                        .iter()
                        .any(|(p, r, _)| p == path && r == base_revision);
                if !already_recorded
                    && let Ok(opened) = ctx.gate.open(path.as_str())
                    && let Ok(doc) = ctx.gate.session(opened.id)
                {
                    ctx.new_base_snapshots.push((
                        path.clone(),
                        *base_revision,
                        doc.text().to_string(),
                    ));
                }
            }
            let outcome = apply_inner(
                &mut ctx.gate,
                ctx.client,
                &action,
                ctx.agent_changes,
                !ctx.defer_auto_apply_save,
                false,
            )?;
            Ok(outcome.to_value())
        }
    }
}

/// Stages a validated [`ProposalAction`] into an Agent's isolated CoW branch
/// without modifying the canonical buffer or on-disk files.
fn stage_action_in_cow(
    ctx: &mut ToolContext<'_>,
    branch_id: crate::cow::CowBranchId,
    action: ProposalAction,
    used_snapshot: bool,
) -> Result<Value, ToolError> {
    match action {
        ProposalAction::Edits {
            path,
            base_revision,
            edits,
        } => {
            let base_text = if used_snapshot {
                ctx.gate
                    .cow_base_snapshot(&path, base_revision)
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        ToolFailure::new(
                            ErrorCode::RevisionConflict,
                            "CoW base snapshot is no longer available",
                        )
                    })?
            } else {
                let opened = ctx.gate.open(path.as_str())?;
                ctx.gate.session(opened.id)?.text().to_string()
            };
            let (edit_count, cow_bytes) =
                ctx.cow
                    .stage_edits(branch_id, path.clone(), base_revision, &base_text, &edits)?;
            Ok(json!({
                "status": "cow_staged",
                "cow": true,
                "branch_id": branch_id.get(),
                "client": ctx.client,
                "path": path.as_str(),
                "base_revision": base_revision.get(),
                "edit_count": edit_count,
                "cow_bytes": cow_bytes,
                "saved": false,
                "applied": false,
            }))
        }
        ProposalAction::Create { path, content } => {
            ctx.gate.check_new_target(&path)?;
            ctx.cow.stage_create(branch_id, path.clone(), content)?;
            Ok(json!({
                "status": "cow_staged",
                "cow": true,
                "branch_id": branch_id.get(),
                "client": ctx.client,
                "path": path.as_str(),
                "kind": "create",
                "saved": false,
                "applied": false,
            }))
        }
        ProposalAction::Rename { from, to, .. } => {
            ctx.gate.check_existing_source(&from)?;
            ctx.gate.check_new_target(&to)?;
            ctx.cow.stage_rename(branch_id, from.clone(), to.clone())?;
            Ok(json!({
                "status": "cow_staged",
                "cow": true,
                "branch_id": branch_id.get(),
                "client": ctx.client,
                "from": from.as_str(),
                "to": to.as_str(),
                "kind": "rename",
                "saved": false,
                "applied": false,
            }))
        }
        ProposalAction::Export(_) => {
            let review = ProposalReview::capture(&mut ctx.gate, &action)?;
            let id = ctx
                .proposals
                .add(ctx.client, ctx.owner.clone(), action, review)?;
            Ok(json!({ "status": "pending_review", "proposal_id": id.get() }))
        }
    }
}

/// The failure of a write attempted in `read_only` mode.
pub(crate) fn write_forbidden() -> ToolFailure {
    ToolFailure::new(
        ErrorCode::WriteForbidden,
        "the server runs in read_only mode; writes are disabled",
    )
}

/// The transaction an agent's edits are committed as: one undo step,
/// attributed to the agent `client`.
fn agent_transaction(client: &str, edits: &[TextEdit]) -> Transaction {
    Transaction::new(edits.to_vec())
        .with_undo_policy(UndoPolicy::Boundary)
        .with_origin(TransactionOrigin::Agent {
            client: client.to_owned(),
        })
}

/// Performs `action` for the agent `client`: the single code path behind
/// `auto_apply` and a human's accept.
///
/// The document is passed through the gate again, so a file that changed or a
/// document that was closed and reopened since the proposal was made is a
/// revision conflict. Edits are committed as one agent transaction and then
/// saved atomically. A commit that succeeded stands: when only the save fails
/// the outcome carries `save_error` and the document stays dirty in memory.
///
/// # Errors
///
/// Returns the failure of the underlying operation; nothing has been changed
/// then.
pub(crate) fn apply(
    gate: &mut DocGate<'_>,
    client: &str,
    action: &ProposalAction,
    agent_changes: &mut Vec<crate::AgentChange>,
) -> Result<ProposalOutcome, ToolFailure> {
    apply_inner(gate, client, action, agent_changes, true, false)
}

fn apply_inner(
    gate: &mut DocGate<'_>,
    client: &str,
    action: &ProposalAction,
    agent_changes: &mut Vec<crate::AgentChange>,
    persist_to_disk: bool,
    in_memory_only: bool,
) -> Result<ProposalOutcome, ToolFailure> {
    match action {
        ProposalAction::Edits {
            path,
            base_revision,
            edits,
        } => {
            let opened = gate.open_expecting(path.as_str(), *base_revision)?;
            let transaction = agent_transaction(client, edits);
            let document = gate
                .workspace
                .document_mut(opened.id)
                .ok_or_else(missing_document)?;
            let was_dirty_before = document.is_dirty();
            let before_slices: Vec<String> = edits
                .iter()
                .map(|edit| document.text().slice(edit.range.clone()).into_owned())
                .collect();
            let current = document.revision();
            let change = document.commit(None, &transaction, Some(current), clock::now())?;
            let revision = gate.ledger.token(opened.id, change.revision);
            let save_error = if persist_to_disk {
                gate.workspace
                    .save_document(opened.id)
                    .err()
                    .map(ToolFailure::from)
            } else {
                None
            };
            let saved = persist_to_disk && save_error.is_none();
            agent_changes.push(crate::AgentChange::committed_with_saved(
                opened.id,
                path.clone(),
                &change,
                edits,
                before_slices,
                in_memory_only,
                saved,
                was_dirty_before,
                crate::activity::save_error(save_error.as_ref()),
            ));
            Ok(ProposalOutcome::Edited {
                path: path.clone(),
                revision,
                save_error,
            })
        }
        ProposalAction::Create { path, content } => {
            gate.check_new_target(path)?;
            gate.workspace.create_file(path, content, false)?;
            Ok(ProposalOutcome::Created { path: path.clone() })
        }
        ProposalAction::Export(action) => crate::tools::apply_export(gate, action),
        ProposalAction::Rename {
            from,
            to,
            references,
        } => apply_rename(gate, client, from, to, references.as_ref(), agent_changes),
    }
}

/// Moves `from` to `to` and applies the reference plan, reporting every
/// referencing document separately. A late failure is a partial outcome that
/// carries the unapplied remainder, never an error that hides what moved.
fn apply_rename(
    gate: &mut DocGate<'_>,
    client: &str,
    from: &WorkspacePath,
    to: &WorkspacePath,
    references: Option<&RenameReferences>,
    agent_changes: &mut Vec<crate::AgentChange>,
) -> Result<ProposalOutcome, ToolFailure> {
    let resumed = references.is_some_and(RenameReferences::is_resumed);
    if !resumed {
        gate.check_existing_source(from)?;
        gate.check_new_target(to)?;
        gate.open(from.as_str())?;
    }
    let Some(plan) = references else {
        gate.workspace.rename(from, to)?;
        return Ok(ProposalOutcome::Renamed {
            from: from.clone(),
            to: to.clone(),
            updates: Vec::new(),
            remaining: None,
            retry: None,
        });
    };
    // Reconcile and compare every open document before the rename. Only
    // opaque tokens are exposed if one is stale.
    for update in plan.updates() {
        if update.revision.is_none() {
            continue;
        }
        let current_path = if resumed {
            update
                .path
                .rebase(from, to)
                .unwrap_or_else(|| update.path.clone())
        } else {
            update.path.clone()
        };
        let opened = gate.open(current_path.as_str())?;
        let current = gate.session(opened.id)?.revision();
        if Some(current) != update.revision {
            return Err(revision_conflict(opened.revision));
        }
    }
    // Capture pre-edit slices for open referencing documents before the rename applies.
    let mut rename_before_slices: Vec<Vec<String>> = Vec::with_capacity(plan.updates().len());
    for update in plan.updates() {
        let mut slices = Vec::new();
        if update.revision.is_some() {
            let current_path = if resumed {
                update
                    .path
                    .rebase(from, to)
                    .unwrap_or_else(|| update.path.clone())
            } else {
                update.path.clone()
            };
            if let Some(id) = gate.workspace.find_open(&current_path)
                && let Some(doc) = gate.workspace.document(id)
            {
                slices = update
                    .edits
                    .iter()
                    .map(|edit| doc.text().slice(edit.range.clone()).into_owned())
                    .collect();
            }
        }
        rename_before_slices.push(slices);
    }
    let report = gate.workspace.apply_rename_references_report(
        plan.clone(),
        pica_buffer::TransactionOrigin::Agent {
            client: client.to_owned(),
        },
    )?;
    let mut updates = Vec::with_capacity(report.files.len());
    for ((update, result), before_slices) in plan
        .updates()
        .iter()
        .zip(report.files)
        .zip(rename_before_slices)
    {
        let mut outcome = RenameUpdateOutcome {
            path: result.path,
            revision: None,
            save_error: None,
            apply_error: result.error.map(ToolFailure::from),
        };
        if update.revision.is_some() && outcome.apply_error.is_none() {
            match saved_revision(gate, &outcome.path) {
                Ok((revision, save_error)) => {
                    outcome.revision = Some(revision);
                    outcome.save_error = save_error;
                }
                Err(error) => outcome.save_error = Some(error),
            }
        }
        if update.revision.is_some()
            && outcome.apply_error.is_none()
            && let Some(id) = gate.workspace.find_open(&outcome.path)
            && let Some(document) = gate.workspace.document(id)
        {
            agent_changes.push(crate::AgentChange::renamed(
                id,
                outcome.path.clone(),
                document.revision(),
                pica_buffer::TransactionOrigin::Agent {
                    client: client.to_owned(),
                },
                &update.edits,
                before_slices,
                crate::activity::save_error(outcome.save_error.as_ref()),
            ));
        }
        updates.push(outcome);
    }
    Ok(ProposalOutcome::Renamed {
        from: from.clone(),
        to: to.clone(),
        updates,
        remaining: report.remaining,
        retry: None,
    })
}

/// Saves an open document updated by a rename and returns its new token and
/// the save failure, if any; the committed edit is never rolled back.
fn saved_revision(
    gate: &mut DocGate<'_>,
    path: &WorkspacePath,
) -> Result<(RevisionToken, Option<ToolFailure>), ToolFailure> {
    let id = gate.workspace.find_open(path).ok_or_else(|| {
        ToolFailure::new(
            ErrorCode::Internal,
            format!("updated document is not open after rename: {path}"),
        )
    })?;
    let current = gate.session(id)?.revision();
    let revision = gate.ledger.token(id, current);
    let save_error = gate
        .workspace
        .save_document(id)
        .err()
        .map(ToolFailure::from);
    Ok((revision, save_error))
}

#[cfg(test)]
mod tests {
    use pica_buffer::BufferOffset;

    use super::*;

    #[test]
    fn agent_edits_are_committed_as_one_attributed_undo_step() {
        let edit = TextEdit::insert(BufferOffset::ZERO, "x");
        let transaction = agent_transaction("claude-desktop", std::slice::from_ref(&edit));
        assert_eq!(
            transaction.origin,
            TransactionOrigin::Agent {
                client: "claude-desktop".to_owned()
            }
        );
        assert_eq!(transaction.edits, [edit]);
        assert_eq!(transaction.undo_policy, UndoPolicy::Boundary);
    }
}
