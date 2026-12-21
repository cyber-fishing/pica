//! Copy-on-Write (CoW) multi-agent session store and automatic 3-way merge
//! coordinator.

use std::collections::{BTreeMap, HashMap};

use pica_buffer::{
    BufferOffset, TextEdit, TextSource as _, Transaction, TransactionOrigin, UndoPolicy,
};
use pica_workspace::{DocumentId, WorkspacePath};

use crate::activity::AgentChange;
use crate::clock;
use crate::cow_types::{apply_text_edits_to_string, diff_text_edits};
use crate::error::{ErrorCode, ToolFailure};
use crate::gate::{DocGate, missing_document};
use crate::merge::{AgentBranchInput, MultiMergeResult, multi_branch_merge};
use crate::revision::RevisionToken;

pub use crate::cow_types::{
    CowBaseHistory, CowBranch, CowBranchId, CowBranchSummary, CowDocumentReplica, CowMergeReport,
    CowMergedFileReport, PendingMergeConflict,
};

/// Process-local Copy-on-Write session store embedded inside [`crate::McpServer`].
#[derive(Debug, Default)]
pub struct CowSessionStore {
    next_branch_id: u64,
    branches: BTreeMap<CowBranchId, CowBranch>,
    client_active: HashMap<String, CowBranchId>,
    pending_conflicts: Vec<PendingMergeConflict>,
}

impl CowSessionStore {
    /// Number of currently open Copy-on-Write branches.
    #[must_use]
    pub fn branch_count(&self) -> usize {
        self.branches.len()
    }

    /// Returns the active CoW branch ID for `client`, if one is open.
    #[must_use]
    pub fn active_branch_for(&self, client: &str) -> Option<CowBranchId> {
        let id = *self.client_active.get(client)?;
        self.branches.contains_key(&id).then_some(id)
    }

    /// Returns an immutable reference to branch `id`.
    #[must_use]
    pub fn branch(&self, id: CowBranchId) -> Option<&CowBranch> {
        self.branches.get(&id)
    }

    /// Starts a fresh CoW branch (or reuses `client`'s active branch when
    /// `force_new` is `false`).
    pub fn begin_branch(
        &mut self,
        client: &str,
        label: Option<String>,
        force_new: bool,
    ) -> CowBranchId {
        if !force_new && let Some(existing) = self.active_branch_for(client) {
            if let Some(lbl) = label
                && let Some(branch) = self.branches.get_mut(&existing)
            {
                branch.label = Some(lbl);
            }
            return existing;
        }
        self.next_branch_id = self.next_branch_id.saturating_add(1);
        let id = CowBranchId::new(self.next_branch_id);
        self.branches.insert(
            id,
            CowBranch {
                id,
                client: client.to_owned(),
                label,
                documents: BTreeMap::new(),
                created_files: BTreeMap::new(),
                renames: Vec::new(),
            },
        );
        self.client_active.insert(client.to_owned(), id);
        id
    }

    /// Discards branch `id` (or all branches when `id` is `None`), leaving
    /// canonical buffers and disk untouched. Returns the discarded branch IDs.
    pub fn discard(&mut self, id: Option<CowBranchId>) -> Vec<u64> {
        match id {
            Some(bid) => {
                if let Some(removed) = self.branches.remove(&bid) {
                    if self.client_active.get(&removed.client) == Some(&bid) {
                        self.client_active.remove(&removed.client);
                    }
                    vec![bid.get()]
                } else {
                    Vec::new()
                }
            }
            None => {
                let ids: Vec<u64> = self.branches.keys().map(|id| id.get()).collect();
                self.branches.clear();
                self.client_active.clear();
                ids
            }
        }
    }

    /// Lists summaries of all open CoW branches.
    #[must_use]
    pub fn summaries(&self) -> Vec<CowBranchSummary> {
        self.branches
            .values()
            .map(|b| CowBranchSummary {
                branch_id: b.id.get(),
                client: b.client.clone(),
                label: b.label.clone(),
                paths: b.documents.keys().map(|p| p.as_str().to_owned()).collect(),
                created_paths: b
                    .created_files
                    .keys()
                    .map(|p| p.as_str().to_owned())
                    .collect(),
                renames: b
                    .renames
                    .iter()
                    .map(|(from, to)| (from.as_str().to_owned(), to.as_str().to_owned()))
                    .collect(),
                edit_count: b.documents.values().map(|d| d.edit_count).sum(),
            })
            .collect()
    }

    /// Drains newly generated multi-agent merge conflicts for the desktop UI.
    pub fn take_pending_conflicts(&mut self) -> Vec<PendingMergeConflict> {
        std::mem::take(&mut self.pending_conflicts)
    }

    /// Stages edits onto `branch_id`'s private Copy-on-Write replica of `path`.
    pub fn stage_edits(
        &mut self,
        branch_id: CowBranchId,
        path: WorkspacePath,
        base_revision: RevisionToken,
        base_text: &str,
        edits: &[TextEdit],
    ) -> Result<(usize, usize), ToolFailure> {
        let candidate = apply_text_edits_to_string(base_text, edits)?;
        let branch = self.branches.get_mut(&branch_id).ok_or_else(|| {
            ToolFailure::new(
                ErrorCode::InvalidArgument,
                format!("CoW branch {} does not exist", branch_id.get()),
            )
        })?;
        let replica = branch
            .documents
            .entry(path.clone())
            .or_insert_with(|| CowDocumentReplica {
                path,
                base_revision,
                base_text: base_text.to_owned(),
                working_text: base_text.to_owned(),
                edit_count: 0,
            });
        if replica.edit_count == 0 {
            replica.working_text = candidate;
        } else {
            let composed = multi_branch_merge(
                &replica.base_text,
                &replica.working_text,
                &[AgentBranchInput {
                    branch_id: branch_id.get(),
                    client: &branch.client,
                    text: &candidate,
                }],
            );
            replica.working_text = if composed.clean {
                composed.merged_text
            } else {
                candidate
            };
        }
        replica.edit_count = replica.edit_count.saturating_add(1);
        Ok((replica.edit_count, replica.working_text.len()))
    }

    /// Stages a new file creation inside `branch_id`.
    pub fn stage_create(
        &mut self,
        branch_id: CowBranchId,
        path: WorkspacePath,
        content: String,
    ) -> Result<(), ToolFailure> {
        let branch = self.branches.get_mut(&branch_id).ok_or_else(|| {
            ToolFailure::new(
                ErrorCode::InvalidArgument,
                format!("CoW branch {} does not exist", branch_id.get()),
            )
        })?;
        branch.created_files.insert(path, content);
        Ok(())
    }

    /// Stages a file rename inside `branch_id`.
    pub fn stage_rename(
        &mut self,
        branch_id: CowBranchId,
        from: WorkspacePath,
        to: WorkspacePath,
    ) -> Result<(), ToolFailure> {
        let branch = self.branches.get_mut(&branch_id).ok_or_else(|| {
            ToolFailure::new(
                ErrorCode::InvalidArgument,
                format!("CoW branch {} does not exist", branch_id.get()),
            )
        })?;
        branch.renames.push((from, to));
        Ok(())
    }

    /// Runs a dry-run conflict preview across open CoW branches without mutating
    /// any document or consuming branches.
    #[must_use]
    pub(crate) fn preview_merge(&self, gate: &DocGate<'_>) -> Vec<CowMergedFileReport> {
        let grouped = self.group_branches_by_path(None);
        let mut reports = Vec::new();
        for (path, entries) in grouped {
            let Some(common_base) = entries.first().map(|(_, _, r)| r.base_text.as_str()) else {
                continue;
            };
            let live_text = gate
                .workspace
                .find_open(&path)
                .and_then(|id| gate.workspace.document(id))
                .map(|doc| doc.text().to_string())
                .unwrap_or_else(|| common_base.to_owned());
            let inputs: Vec<AgentBranchInput<'_>> = entries
                .iter()
                .map(|(bid, client, rep)| AgentBranchInput {
                    branch_id: bid.get(),
                    client,
                    text: &rep.working_text,
                })
                .collect();
            let res = multi_branch_merge(common_base, &live_text, &inputs);
            reports.push(CowMergedFileReport {
                path: path.as_str().to_owned(),
                revision: None,
                merged_hunks: res.hunks.len(),
                clean: res.clean,
                conflicts: res.conflicts,
                branches: entries.iter().map(|(bid, _, _)| bid.get()).collect(),
            });
        }
        reports
    }

    /// Merges selected CoW branches (or all open branches when `branch_ids` is
    /// `None`) into the canonical live `WorkspaceSession` via 3-way/N-branch merge.
    pub(crate) fn merge_branches(
        &mut self,
        gate: &mut DocGate<'_>,
        branch_ids: Option<&[CowBranchId]>,
        agent_changes: &mut Vec<AgentChange>,
        new_base_snapshots: &mut Vec<(WorkspacePath, RevisionToken, String)>,
        persist_to_disk: bool,
    ) -> Result<CowMergeReport, ToolFailure> {
        let selected_ids: Vec<CowBranchId> = match branch_ids {
            Some(ids) => ids
                .iter()
                .copied()
                .filter(|id| self.branches.contains_key(id))
                .collect(),
            None => self.branches.keys().copied().collect(),
        };
        if selected_ids.is_empty() {
            return Ok(CowMergeReport {
                merged_branches: Vec::new(),
                files: Vec::new(),
                created_files: Vec::new(),
                renamed_files: Vec::new(),
                total_conflicts: 0,
                clean: true,
            });
        }

        struct OwnedMergeGroup {
            path: WorkspacePath,
            common_base: String,
            branches: Vec<(u64, String, String)>,
        }
        let grouped_owned: Vec<OwnedMergeGroup> = self
            .group_branches_by_path(Some(&selected_ids))
            .into_iter()
            .map(|(path, entries)| {
                let common_base = entries[0].2.base_text.clone();
                let branches = entries
                    .into_iter()
                    .map(|(bid, client, rep)| {
                        (bid.get(), client.to_owned(), rep.working_text.clone())
                    })
                    .collect();
                OwnedMergeGroup {
                    path,
                    common_base,
                    branches,
                }
            })
            .collect();
        let mut file_reports = Vec::new();
        let mut total_conflicts = 0usize;

        for OwnedMergeGroup {
            path,
            common_base,
            branches: branch_owned,
        } in grouped_owned
        {
            let opened = gate.open(path.as_str())?;
            let live_text = gate.session(opened.id)?.text().to_string();
            let inputs: Vec<AgentBranchInput<'_>> = branch_owned
                .iter()
                .map(|(bid, client, text)| AgentBranchInput {
                    branch_id: *bid,
                    client: client.as_str(),
                    text: text.as_str(),
                })
                .collect();
            let merged = multi_branch_merge(&common_base, &live_text, &inputs);
            let new_rev = self.commit_merge_result(
                gate,
                opened.id,
                &path,
                &live_text,
                &merged,
                agent_changes,
                new_base_snapshots,
                persist_to_disk,
            )?;
            total_conflicts += merged.conflicts.len();
            file_reports.push(CowMergedFileReport {
                path: path.as_str().to_owned(),
                revision: new_rev.map(RevisionToken::get),
                merged_hunks: merged.hunks.len(),
                clean: merged.clean,
                conflicts: merged.conflicts,
                branches: branch_owned.iter().map(|(bid, _, _)| *bid).collect(),
            });
        }

        let mut created_files = Vec::new();
        let mut renamed_files = Vec::new();
        for bid in &selected_ids {
            if let Some(branch) = self.branches.get(bid) {
                for (path, content) in &branch.created_files {
                    gate.check_new_target(path)?;
                    gate.workspace.create_file(path, content, false)?;
                    created_files.push(path.as_str().to_owned());
                }
                for (from, to) in &branch.renames {
                    gate.check_existing_source(from)?;
                    gate.check_new_target(to)?;
                    gate.workspace.rename(from, to)?;
                    renamed_files.push((from.as_str().to_owned(), to.as_str().to_owned()));
                }
            }
        }

        for bid in &selected_ids {
            let _ = self.discard(Some(*bid));
        }

        Ok(CowMergeReport {
            merged_branches: selected_ids.iter().map(|id| id.get()).collect(),
            files: file_reports,
            created_files,
            renamed_files,
            total_conflicts,
            clean: total_conflicts == 0,
        })
    }

    /// Automatically merges a concurrent Agent's edits submitted against a
    /// previously recorded `base_revision` into the live document using 3-way merge.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn auto_merge_concurrent_edits(
        &mut self,
        gate: &mut DocGate<'_>,
        client: &str,
        path: &WorkspacePath,
        base_revision: RevisionToken,
        edits: &[TextEdit],
        agent_changes: &mut Vec<AgentChange>,
        new_base_snapshots: &mut Vec<(WorkspacePath, RevisionToken, String)>,
        persist_to_disk: bool,
    ) -> Result<Option<(RevisionToken, MultiMergeResult)>, ToolFailure> {
        let Some(base_text) = gate
            .cow_base_snapshot(path, base_revision)
            .map(str::to_owned)
        else {
            return Ok(None);
        };
        let candidate = apply_text_edits_to_string(&base_text, edits)?;
        let opened = gate.open(path.as_str())?;
        let live_text = gate.session(opened.id)?.text().to_string();
        let branch_id = self.next_branch_id.saturating_add(1);
        self.next_branch_id = branch_id;
        let merged = multi_branch_merge(
            &base_text,
            &live_text,
            &[AgentBranchInput {
                branch_id,
                client,
                text: &candidate,
            }],
        );
        let rev = self
            .commit_merge_result(
                gate,
                opened.id,
                path,
                &live_text,
                &merged,
                agent_changes,
                new_base_snapshots,
                persist_to_disk,
            )?
            .unwrap_or(opened.revision);
        Ok(Some((rev, merged)))
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_merge_result(
        &mut self,
        gate: &mut DocGate<'_>,
        doc_id: DocumentId,
        path: &WorkspacePath,
        live_text: &str,
        merged: &MultiMergeResult,
        agent_changes: &mut Vec<AgentChange>,
        new_base_snapshots: &mut Vec<(WorkspacePath, RevisionToken, String)>,
        persist_to_disk: bool,
    ) -> Result<Option<RevisionToken>, ToolFailure> {
        for conflict in &merged.conflicts {
            self.pending_conflicts.push(PendingMergeConflict {
                document: doc_id,
                path: path.clone(),
                conflict: conflict.clone(),
            });
        }

        if merged.merged_text == live_text {
            return Ok(None);
        }

        let mut live_edits = diff_text_edits(live_text, &merged.merged_text);
        if live_edits.is_empty() {
            return Ok(None);
        }
        live_edits.sort_by_key(|e| (e.range.start, e.range.end));

        let primary_client = merged
            .hunks
            .first()
            .map_or("agent", |h| h.client.as_str())
            .to_owned();
        let document = gate
            .workspace
            .document_mut(doc_id)
            .ok_or_else(missing_document)?;
        let was_dirty_before = document.is_dirty();
        let before_slices: Vec<String> = live_edits
            .iter()
            .map(|e| document.text().slice(e.range.clone()).into_owned())
            .collect();
        let current = document.revision();
        let tx = Transaction::new(live_edits.clone())
            .with_undo_policy(UndoPolicy::Boundary)
            .with_origin(TransactionOrigin::Agent {
                client: primary_client,
            });
        let change = document.commit(None, &tx, Some(current), clock::now())?;
        let revision = gate.ledger.token(doc_id, change.revision);
        let save_error = if persist_to_disk {
            gate.workspace
                .save_document(doc_id)
                .err()
                .map(ToolFailure::from)
        } else {
            None
        };

        if merged.hunks.len() > 1
            && merged
                .hunks
                .iter()
                .any(|h| h.client != merged.hunks[0].client)
        {
            for hunk in &merged.hunks {
                let edit_range = crate::activity::AgentEditRange {
                    before: BufferOffset::new(hunk.base_byte_range.start)
                        ..BufferOffset::new(hunk.base_byte_range.end),
                    after: BufferOffset::new(hunk.merged_byte_range.start)
                        ..BufferOffset::new(hunk.merged_byte_range.end),
                    before_text: hunk.before_text.clone(),
                    after_text: hunk.after_text.clone(),
                };
                agent_changes.push(AgentChange {
                    document: doc_id,
                    path: path.clone(),
                    revision: change.revision,
                    origin: TransactionOrigin::Agent {
                        client: hunk.client.clone(),
                    },
                    edits: vec![edit_range],
                    saved: persist_to_disk && save_error.is_none(),
                    in_memory_only: !persist_to_disk,
                    was_dirty_before,
                    save_error: crate::activity::save_error(save_error.as_ref()),
                });
            }
        } else {
            agent_changes.push(AgentChange::committed(
                doc_id,
                path.clone(),
                &change,
                &live_edits,
                before_slices,
                !persist_to_disk,
                was_dirty_before,
                crate::activity::save_error(save_error.as_ref()),
            ));
        }

        new_base_snapshots.push((path.clone(), revision, merged.merged_text.clone()));
        Ok(Some(revision))
    }

    fn group_branches_by_path(
        &self,
        filter: Option<&[CowBranchId]>,
    ) -> BTreeMap<WorkspacePath, Vec<(CowBranchId, &str, &CowDocumentReplica)>> {
        let mut grouped: BTreeMap<WorkspacePath, Vec<(CowBranchId, &str, &CowDocumentReplica)>> =
            BTreeMap::new();
        for (bid, branch) in &self.branches {
            if let Some(ids) = filter
                && !ids.contains(bid)
            {
                continue;
            }
            for (path, replica) in &branch.documents {
                grouped.entry(path.clone()).or_default().push((
                    *bid,
                    branch.client.as_str(),
                    replica,
                ));
            }
        }
        grouped
    }
}
