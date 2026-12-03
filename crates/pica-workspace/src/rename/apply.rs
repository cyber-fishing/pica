//! Applying a reference plan and reporting exactly what happened per file.
//!
//! A rename is not a cross-file transaction. Once the entry has moved, every
//! referencing document is attempted independently; a failure is recorded, not
//! hidden, and the unapplied remainder is handed back as a resumable plan.

use std::collections::BTreeSet;

use pica_buffer::{Timestamp, Transaction, TransactionOrigin};

use super::{ReferenceUpdate, RenameReferences, session_error};
use crate::atomic::write_atomic;
use crate::error::WorkspaceError;
use crate::path::WorkspacePath;
use crate::registry::file_id;
use crate::session::{DocumentId, WorkspaceSession, shown};

/// The result of updating one referencing document.
#[derive(Debug)]
pub struct ReferenceResult {
    /// The document's path after the rename.
    pub path: WorkspacePath,
    /// Why this document was not updated; `None` means it is up to date.
    pub error: Option<WorkspaceError>,
}

/// What [`WorkspaceSession::apply_rename_references_report`] did. The entry
/// has been renamed whenever a report exists.
#[derive(Debug)]
pub struct RenameReport {
    /// Open documents that moved or were edited, so hosts can invalidate views.
    pub changed: Vec<DocumentId>,
    /// One result per planned reference update, in plan order.
    pub files: Vec<ReferenceResult>,
    /// The updates that failed, as a plan that skips the rename. Applying it
    /// is idempotent: updates that already landed are not repeated.
    pub remaining: Option<RenameReferences>,
}

impl RenameReport {
    /// Whether the rename happened but some reference updates did not.
    #[must_use]
    pub fn is_partial(&self) -> bool {
        self.remaining.is_some()
    }

    /// The first failure, for callers that only want an all-or-error answer.
    fn into_result(self) -> Result<Vec<DocumentId>, WorkspaceError> {
        match self.files.into_iter().find_map(|file| file.error) {
            Some(error) => Err(error),
            None => Ok(self.changed),
        }
    }
}

impl WorkspaceSession {
    /// Renames an entry and applies a previously computed reference plan.
    /// Open documents keep their ids and receive one undoable user
    /// `Transaction`; disk-only documents are atomically replaced with their
    /// original BOM and line endings. The returned ids include moved or edited
    /// open documents so UI hosts can invalidate their views.
    ///
    /// All known revisions and disk bytes are checked before the rename. This
    /// is not a cross-file transaction: an I/O failure after the rename can
    /// leave earlier updates applied and is returned rather than hidden; use
    /// [`WorkspaceSession::apply_rename_references_report`] for the per-file
    /// state.
    ///
    /// # Errors
    ///
    /// Returns rename, revision-conflict, external-disk-change, sandbox and I/O
    /// errors, and [`WorkspaceError::IncompleteRenamePlan`] for an unaccepted
    /// incomplete plan. A late error does not imply that earlier changes were
    /// rolled back.
    pub fn apply_rename_references(
        &mut self,
        plan: RenameReferences,
    ) -> Result<Vec<DocumentId>, WorkspaceError> {
        self.apply_rename_references_with_origin(plan, TransactionOrigin::User)
    }

    /// Applies a reference plan with an explicit transaction origin. MCP uses
    /// this to make every open-document edit an attributed, undoable agent step.
    ///
    /// # Errors
    ///
    /// Has the same preflight and non-transactional multi-file semantics as
    /// [`WorkspaceSession::apply_rename_references`].
    pub fn apply_rename_references_with_origin(
        &mut self,
        plan: RenameReferences,
        origin: TransactionOrigin,
    ) -> Result<Vec<DocumentId>, WorkspaceError> {
        self.apply_rename_references_report(plan, origin)?
            .into_result()
    }

    /// Applies a plan and reports every referencing document's outcome.
    /// Preflight failures change nothing and are returned as `Err`. After the
    /// entry has moved, each update failure is recorded in the report and the
    /// rest are still applied; the failed updates come back as
    /// [`RenameReport::remaining`], which can be applied again without
    /// renaming twice or rewriting a document that already holds the update.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceError::IncompleteRenamePlan`] for an incomplete plan
    /// that was not accepted with [`RenameReferences::allow_incomplete`], and
    /// the rename and preflight errors of [`WorkspaceSession::check_rename`].
    pub fn apply_rename_references_report(
        &mut self,
        mut plan: RenameReferences,
        origin: TransactionOrigin,
    ) -> Result<RenameReport, WorkspaceError> {
        if !plan.is_complete() && !plan.incomplete_allowed {
            return Err(WorkspaceError::IncompleteRenamePlan {
                skipped: plan.skipped.iter().map(shown).collect(),
            });
        }
        if plan.resumed {
            std::fs::symlink_metadata(self.absolute(&plan.to))
                .map_err(|error| WorkspaceError::from_io(shown(&plan.to), error))?;
        } else {
            self.check_rename(&plan.from, &plan.to)?;
        }
        self.preflight_references(&plan)?;
        if !plan.resumed {
            plan.moved_documents = self
                .registry
                .iter()
                .filter_map(|(id, document)| document.path.rebase(&plan.from, &plan.to).map(|_| id))
                .collect();
            self.rename(&plan.from, &plan.to)?;
        }

        let RenameReferences {
            from,
            to,
            updates,
            moved_documents,
            skipped,
            incomplete_allowed,
            ..
        } = plan;
        let mut changed: BTreeSet<DocumentId> = moved_documents.into_iter().collect();
        let mut files = Vec::with_capacity(updates.len());
        let mut failed = Vec::new();
        for update in updates {
            let path = update
                .path
                .rebase(&from, &to)
                .unwrap_or_else(|| update.path.clone());
            match self.apply_update(&update, &path, &origin) {
                Ok(id) => {
                    changed.extend(id);
                    files.push(ReferenceResult { path, error: None });
                }
                Err(error) => {
                    files.push(ReferenceResult {
                        path,
                        error: Some(error),
                    });
                    failed.push(update);
                }
            }
        }
        let remaining = (!failed.is_empty()).then(|| RenameReferences {
            from,
            to,
            updates: failed,
            moved_documents: Vec::new(),
            skipped,
            incomplete_allowed,
            resumed: true,
        });
        Ok(RenameReport {
            changed: changed.into_iter().collect(),
            files,
            remaining,
        })
    }

    /// Plans and applies reference updates for a file or directory rename.
    ///
    /// # Errors
    ///
    /// See [`WorkspaceSession::plan_rename_references`] and
    /// [`WorkspaceSession::apply_rename_references`].
    pub fn rename_with_references(
        &mut self,
        from: &WorkspacePath,
        to: &WorkspacePath,
    ) -> Result<Vec<DocumentId>, WorkspaceError> {
        let plan = self.plan_rename_references(from, to)?;
        self.apply_rename_references(plan)
    }

    /// Updates one document at its post-rename `path`. Returns the id of an
    /// open document that was edited; `None` for a disk-only document.
    fn apply_update(
        &mut self,
        update: &ReferenceUpdate,
        path: &WorkspacePath,
        origin: &TransactionOrigin,
    ) -> Result<Option<DocumentId>, WorkspaceError> {
        if let Some(id) = update.id {
            let document = self
                .registry
                .get_mut(id)
                .ok_or(WorkspaceError::UnknownDocument(id))?;
            document
                .session
                .commit(
                    None,
                    &Transaction::new(update.edits.clone()).with_origin(origin.clone()),
                    update.revision,
                    Timestamp::default(),
                )
                .map_err(|error| session_error(path, error))?;
            return Ok(Some(id));
        }
        let real = self.checked_real(path)?;
        let bytes =
            std::fs::read(&real).map_err(|error| WorkspaceError::from_io(shown(path), error))?;
        if bytes == update.updated_bytes {
            return Ok(None);
        }
        if update.original_bytes.as_deref() != Some(bytes.as_slice()) {
            return Err(WorkspaceError::DiskChanged { path: shown(path) });
        }
        write_atomic(&real, &update.updated_bytes)?;
        Ok(None)
    }

    fn preflight_references(&self, plan: &RenameReferences) -> Result<(), WorkspaceError> {
        for update in &plan.updates {
            if let Some(id) = update.id {
                let document = self
                    .registry
                    .get(id)
                    .ok_or(WorkspaceError::UnknownDocument(id))?;
                let current = document.session.revision();
                if Some(current) != update.revision {
                    return Err(WorkspaceError::RevisionConflict {
                        path: shown(&update.path),
                        expected: update.revision.unwrap_or_default(),
                        current,
                    });
                }
            } else {
                let path = if plan.resumed {
                    update
                        .path
                        .rebase(&plan.from, &plan.to)
                        .unwrap_or_else(|| update.path.clone())
                } else {
                    update.path.clone()
                };
                let real = self.checked_real(&path)?;
                let metadata = std::fs::metadata(&real)
                    .map_err(|error| WorkspaceError::from_io(shown(&path), error))?;
                if self.registry.lookup(&real, file_id(&metadata)).is_some() {
                    return Err(WorkspaceError::DocumentOpen { path: shown(&path) });
                }
                let bytes = std::fs::read(&real)
                    .map_err(|error| WorkspaceError::from_io(shown(&path), error))?;
                if bytes == update.updated_bytes {
                    continue;
                }
                if metadata.permissions().readonly() {
                    return Err(WorkspaceError::ReadOnly { path: shown(&path) });
                }
                if update.original_bytes.as_deref() != Some(bytes.as_slice()) {
                    return Err(WorkspaceError::DiskChanged { path: shown(&path) });
                }
            }
        }
        Ok(())
    }
}
