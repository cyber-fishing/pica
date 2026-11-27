//! Keeping open documents honest about the files behind them: saving, and
//! noticing changes made outside the application.

use std::path::Path;
use std::time::UNIX_EPOCH;

use gpui::{Context, Window};
use pica_workspace::{DiskState, DocumentId, WorkspaceError};

use super::{ShellError, WorkbenchView};
use crate::model::ModelEvent;

#[derive(Clone, Debug)]
pub(crate) struct DiskConflict {
    pub(crate) name: String,
    key: Option<(u64, u128)>,
    pub(crate) acknowledged: bool,
}

/// The notice shown when a document could not be saved.
pub(super) fn save_notice(error: &WorkspaceError) -> String {
    let detail = error.to_string();
    let key = if matches!(error, WorkspaceError::DiskChanged { .. }) {
        "disk.not_saved_untouched"
    } else {
        "disk.not_saved"
    };
    crate::i18n::text(
        key,
        &[("error".to_owned(), detail.clone())],
        &format!("Not saved: {detail}. Your edits are kept."),
    )
    .to_string()
}

/// What comparing one open document with its file found.
#[derive(Debug)]
pub(super) enum Reconciled {
    /// Nothing to do: the file is as the document left it.
    Unchanged,
    /// The file changed and the clean document was reloaded in place.
    Reloaded,
    /// The file changed while the document has unsaved edits; the buffer was
    /// left alone.
    Conflict,
    /// The file could not be compared (removed, unreadable, not UTF-8).
    Failed(String),
}

impl WorkbenchView {
    /// Applies coalesced native events even while this window is inactive.
    /// The watcher never edits documents directly: it only triggers the same
    /// reconciliation used by activation, explicit reload and saving.
    /// Returns whether an event batch caused a refresh.
    pub fn poll_file_events(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(open) = self.open.as_ref() else {
            return false;
        };
        let update = open
            .model
            .update(cx, |model, _| model.session_mut().poll_file_events());
        let changed = update.changed;
        if let Some(reason) = update.degraded {
            self.report(
                crate::i18n::text(
                    "disk.watch_degraded",
                    &[("reason".to_owned(), reason.clone())],
                    &format!(
                        "Live file watching stopped: {reason}. Files will still be checked when \
                         this window becomes active."
                    ),
                )
                .to_string(),
                cx,
            );
        }
        if update.changed {
            self.refresh_from_disk(window, cx);
        }
        changed
    }

    /// Compares every open document with its file, and refreshes the Files
    /// panel. Clean documents whose file changed are reloaded; documents with
    /// unsaved edits are left alone and reported. The workbench calls this
    /// whenever its window becomes active.
    pub fn refresh_from_disk(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let files = open.files.clone();
        let pdfs: Vec<_> = open
            .panes
            .iter()
            .flat_map(|pane| pane.pdfs.values().cloned())
            .collect();
        for pdf in pdfs {
            pdf.update(cx, |pdf, cx| pdf.refresh(cx));
        }
        let mut notices = Vec::new();
        for doc in open.documents() {
            let name = self.file_name(doc, cx);
            let notice = match self.reconcile(doc, cx) {
                Reconciled::Unchanged => {
                    self.disk_conflicts.remove(&doc);
                    continue;
                }
                Reconciled::Reloaded => {
                    self.disk_conflicts.remove(&doc);
                    crate::i18n::text(
                        "disk.reloaded",
                        &[("name".to_owned(), name.clone())],
                        &format!("{name} reloaded from disk."),
                    )
                    .to_string()
                }
                Reconciled::Conflict => {
                    if !self.mark_conflict(doc, &name, cx) {
                        continue;
                    }
                    conflict_notice(&name)
                }
                Reconciled::Failed(error) => {
                    self.disk_conflicts.remove(&doc);
                    crate::i18n::text(
                        "disk.cannot_compare",
                        &[
                            ("name".to_owned(), name.clone()),
                            ("error".to_owned(), error.to_string()),
                        ],
                        &format!("{name}: cannot compare with the disk: {error}"),
                    )
                    .to_string()
                }
            };
            notices.push(notice);
        }
        files.update(cx, |files, cx| files.refresh(cx));
        if !notices.is_empty() {
            self.report(notices.join(" "), cx);
        }
    }

    pub(super) fn file_name(&self, doc: DocumentId, cx: &gpui::App) -> String {
        self.open
            .as_ref()
            .and_then(|open| open.model.read(cx).session().document_path(doc))
            .map(|path| path.file_name().to_owned())
            .unwrap_or_default()
    }

    pub(super) fn mark_conflict(
        &mut self,
        doc: DocumentId,
        name: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = self
            .open
            .as_ref()
            .and_then(|open| open.model.read(cx).session().document_path(doc))
            .and_then(|path| {
                self.open
                    .as_ref()
                    .and_then(|open| open.model.read(cx).session().sandboxed_real_path(path).ok())
            })
            .and_then(|path| std::fs::metadata(path).ok())
            .map(|metadata| {
                (
                    metadata.len(),
                    metadata
                        .modified()
                        .ok()
                        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                        .map_or(0, |duration| duration.as_nanos()),
                )
            });
        if self
            .disk_conflicts
            .get(&doc)
            .is_some_and(|old| old.key == key)
        {
            return false;
        }
        self.disk_conflicts.insert(
            doc,
            DiskConflict {
                name: name.to_owned(),
                key,
                acknowledged: false,
            },
        );
        cx.notify();
        true
    }

    /// Passes one document through `reconcile_with_disk`. A clean reload keeps
    /// the editor and every other pane attached to the same session; the model
    /// event makes them consume the transaction's updated text and anchors.
    pub(super) fn reconcile(&mut self, doc: DocumentId, cx: &mut Context<Self>) -> Reconciled {
        let Some(open) = self.open.as_ref() else {
            return Reconciled::Unchanged;
        };
        let model = open.model.clone();
        match model.update(cx, |model, cx| {
            let result = model.session_mut().reconcile_with_disk(doc);
            if matches!(result, Ok(DiskState::Reloaded(_))) {
                cx.emit(ModelEvent::DocumentChanged(doc));
                cx.notify();
            }
            result
        }) {
            Ok(DiskState::Unchanged) => Reconciled::Unchanged,
            Ok(DiskState::Reloaded(_)) => Reconciled::Reloaded,
            Ok(DiskState::Diverged) => Reconciled::Conflict,
            Err(error) => Reconciled::Failed(error.to_string()),
        }
    }

    /// Saves one document after checking it against its file. On failure the
    /// reason goes to the notice area; the buffer and the file on disk are
    /// left as they were. A document that changed on disk is never
    /// overwritten.
    pub fn save(&mut self, doc: DocumentId, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.file_name(doc, cx);
        match self.reconcile(doc, cx) {
            Reconciled::Reloaded => {
                self.report(format!("{name} reloaded from disk."), cx);
                return true;
            }
            Reconciled::Conflict => {
                self.mark_conflict(doc, &name, cx);
                self.report(conflict_notice(&name), cx);
                return false;
            }
            Reconciled::Unchanged | Reconciled::Failed(_) => {}
        }
        match self.write_document(doc, cx) {
            Ok(()) => {
                if let Some(open) = self.open.as_ref() {
                    open.status
                        .clone()
                        .update(cx, |status, cx| status.clear_notice(cx));
                }
                true
            }
            Err(error) => {
                self.report(save_notice(&error), cx);
                false
            }
        }
    }

    /// Writes one document through the session's atomic save and drops what
    /// the saved bytes made obsolete (the conflict mark, the crash draft).
    /// Quiet: reporting is the caller's decision.
    pub(super) fn write_document(
        &mut self,
        doc: DocumentId,
        cx: &mut Context<Self>,
    ) -> Result<(), WorkspaceError> {
        let Some(open) = self.open.as_ref() else {
            return Err(WorkspaceError::UnknownDocument(doc));
        };
        let identity = open
            .model
            .read(cx)
            .session()
            .document_path(doc)
            .map(|path| {
                (
                    open.model.read(cx).session().root().to_path_buf(),
                    path.clone(),
                )
            });
        let result = open.model.clone().update(cx, |model, cx| {
            let result = model.session_mut().save_document(doc);
            cx.notify();
            result
        });
        if result.is_ok() {
            self.disk_conflicts.remove(&doc);
            self.autosave.saved(doc);
            if let Some((root, path)) = identity {
                self.clear_recovery_path(doc, root, path, cx);
            }
        }
        result
    }

    /// Keeps the current buffer and acknowledges this exact disk version. A
    /// later external write creates a fresh, unacknowledged conflict.
    pub fn keep_editing(&mut self, doc: DocumentId, cx: &mut Context<Self>) {
        if let Some(conflict) = self.disk_conflicts.get_mut(&doc) {
            conflict.acknowledged = true;
            cx.notify();
        }
    }

    /// Loads the disk bytes after explicit user confirmation, replacing the
    /// dirty buffer through the same session and one broadcast transaction.
    /// The old recovery draft is then abandoned.
    ///
    /// # Errors
    ///
    /// Returns read/decode failures; the existing editor and its dirty buffer
    /// remain untouched on failure.
    pub fn load_disk_version(
        &mut self,
        doc: DocumentId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<DocumentId, ShellError> {
        let Some(open) = &self.open else {
            return Err(ShellError::NoWorkspace);
        };
        let model = open.model.clone();
        let was_dirty = model
            .read(cx)
            .document(doc)
            .is_some_and(|doc| doc.is_dirty());
        let identity = model
            .read(cx)
            .session()
            .document_path(doc)
            .map(|path| (model.read(cx).session().root().to_path_buf(), path.clone()));
        let result = model.update(cx, |model, cx| {
            let result = model.session_mut().reload_document_from_disk(doc);
            if result.is_ok() {
                cx.emit(ModelEvent::DocumentChanged(doc));
                cx.notify();
            }
            result
        });
        match result {
            Ok(new) => {
                self.disk_conflicts.remove(&doc);
                if was_dirty && let Some((root, path)) = identity {
                    self.clear_recovery_path(doc, root, path, cx);
                }
                self.report(crate::i18n::tr("disk.loaded_disk"), cx);
                Ok(new)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Opens the native Save As dialog for one document.
    pub fn save_as(&mut self, doc: DocumentId, window: &mut Window, cx: &mut Context<Self>) {
        let Some((root, name)) = self.open.as_ref().and_then(|open| {
            let model = open.model.read(cx);
            let path = model.session().document_path(doc)?;
            Some((
                model.session().root().to_path_buf(),
                path.file_name().to_owned(),
            ))
        }) else {
            return;
        };
        let picked = cx.prompt_for_new_path(&root, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            this.update_in(cx, |this, _, cx| {
                if let Err(error) = this.save_as_path(doc, &path, cx) {
                    this.report(
                        crate::i18n::text(
                            "disk.not_saved",
                            &[("error".to_owned(), error.to_string())],
                            &format!("Not saved: {error}. Your edits are kept."),
                        ),
                        cx,
                    );
                }
            })
            .ok();
        })
        .detach();
    }

    /// Saves to an explicit sandboxed destination. This synchronous helper is
    /// also used by dialog tests; the original file is never removed.
    ///
    /// # Errors
    ///
    /// Returns path, destination-conflict and atomic-write failures.
    pub fn save_as_path(
        &mut self,
        doc: DocumentId,
        destination: &Path,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let Some(open) = &self.open else {
            return Err(ShellError::NoWorkspace);
        };
        let model = open.model.clone();
        let files = open.files.clone();
        let (root, old_path) = {
            let model = model.read(cx);
            let session = model.session();
            (
                session.root().to_path_buf(),
                session
                    .document_path(doc)
                    .cloned()
                    .ok_or(WorkspaceError::UnknownDocument(doc))?,
            )
        };
        let raw = destination.to_str().ok_or_else(|| ShellError::Path {
            path: destination.to_path_buf(),
            reason: "the destination is not valid UTF-8".to_owned(),
        })?;
        let target = model.read(cx).session().resolve(raw)?;
        model.update(cx, |model, cx| {
            let result = model.session_mut().save_document_as(doc, &target);
            cx.notify();
            result
        })?;
        self.disk_conflicts.remove(&doc);
        // Both identities are left behind: the original keeps its bytes (and
        // so would accept a draft of the edits saved elsewhere), and a draft
        // stored under the target belonged to the file just replaced.
        self.clear_recovery_identity(root.clone(), old_path, cx);
        self.clear_recovery_identity(root, target.clone(), cx);
        files.update(cx, |files, cx| files.refresh(cx));
        self.report(
            crate::i18n::text(
                "disk.saved_as",
                &[("target".to_owned(), target.to_string())],
                &format!("Saved as {target}."),
            ),
            cx,
        );
        Ok(())
    }

    /// The current non-blocking conflict count, including acknowledged ones.
    #[must_use]
    pub fn disk_conflict_count(&self) -> usize {
        self.disk_conflicts.len()
    }

    /// Whether this document's current disk conflict still needs a decision.
    #[must_use]
    pub fn has_disk_conflict(&self, doc: DocumentId) -> bool {
        self.disk_conflicts
            .get(&doc)
            .is_some_and(|conflict| !conflict.acknowledged)
    }

    /// Saves the active document.
    pub fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_document() {
            self.save(doc, window, cx);
        }
    }

    /// Saves every document with unsaved edits; `false` if any failed.
    pub(super) fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let dirty = self.dirty_documents(cx);
        dirty
            .into_iter()
            .fold(true, |all, (doc, _)| self.save(doc, window, cx) && all)
    }
}

/// The notice for a document with unsaved edits whose file changed.
pub(super) fn conflict_notice(name: &str) -> String {
    format!(
        "{name} changed on disk while you have unsaved edits. Not saved: the file on disk and \
         your edits are both kept."
    )
}
