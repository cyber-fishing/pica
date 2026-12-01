//! Keeping open documents honest about the files behind them: saving, and
//! noticing changes made outside the application.

use std::path::Path;
use std::time::UNIX_EPOCH;

use gpui::{Context, Window};
use pica_workspace::{
    DiskState, DocumentId, FileChanges, RecoveryBase, RecoveryDraft, WorkspaceError,
};

use super::save_commands::conflict_notice;
use super::{NoticeKind, NoticeSeverity, ShellError, WorkbenchView};
use crate::model::ModelEvent;

#[derive(Clone, Debug)]
pub(crate) struct DiskConflict {
    pub(crate) name: String,
    key: Option<(u64, u128)>,
    pub(crate) acknowledged: bool,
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
    /// reconciliation used by activation, explicit reload and saving, and only
    /// for what the changed paths touch. A rescan request refreshes everything.
    /// Returns whether an event batch caused a refresh.
    pub fn poll_file_events(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(open) = self.open.as_ref() else {
            return false;
        };
        let update = open
            .model
            .update(cx, |model, _| model.session_mut().poll_file_events());
        if let Some(reason) = update.degraded {
            self.report_global(
                NoticeKind::Watch,
                NoticeSeverity::Warning,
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
        match &update.changes {
            FileChanges::None => false,
            FileChanges::Rescan => {
                self.refresh_from_disk(window, cx);
                self.share_file_changes(&FileChanges::Rescan, cx);
                true
            }
            changes => {
                self.refresh_changes(changes, window, cx);
                self.share_file_changes(changes, cx);
                true
            }
        }
    }

    /// Compares every open document with its file, and refreshes the Files
    /// panel. Clean documents whose file changed are reloaded; documents with
    /// unsaved edits are left alone and reported. The workbench calls this
    /// whenever its window becomes active.
    pub fn refresh_from_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_changes(&FileChanges::Rescan, window, cx);
    }

    /// Reconciles the open documents, PDFs and resources `changes` touches and
    /// updates the Files panel for just those paths.
    pub(super) fn refresh_changes(
        &mut self,
        changes: &FileChanges,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        open.folders
            .update(cx, |browser, cx| browser.changed(changes, cx));
        let files = open.files.clone();
        let model = open.model.clone();
        open.git.update(cx, |git, cx| git.refresh(cx));
        let pdfs: Vec<_> = open
            .panes
            .iter()
            .flat_map(|pane| pane.pdfs.values().cloned())
            .collect();
        for pdf in pdfs {
            if changes.affects(pdf.read(cx).path()) {
                pdf.update(cx, |pdf, cx| pdf.refresh(cx));
            }
        }
        let resources: Vec<_> = open
            .panes
            .iter()
            .flat_map(|pane| pane.resources.values().cloned())
            .collect();
        for resource in resources {
            if changes.affects(resource.read(cx).path()) {
                resource.update(cx, |resource, cx| resource.refresh(cx));
            }
        }
        let touched: Vec<DocumentId> = open
            .documents()
            .into_iter()
            .filter(|doc| model.read(cx).session().document_touched_by(*doc, changes))
            .collect();
        for doc in touched {
            let (source_text, dirty, saving, changed) = {
                let session = model.read(cx).session();
                (
                    session
                        .document_path(doc)
                        .is_some_and(|path| !path.is_markdown()),
                    session
                        .document(doc)
                        .is_some_and(|document| document.is_dirty()),
                    session.is_saving(doc),
                    session.document_stat_changed(doc),
                )
            };
            if source_text && !dirty && !saving {
                match changed {
                    Ok(false) => continue,
                    Ok(true) => {
                        self.reclassify_document(doc, window, cx);
                        continue;
                    }
                    Err(_) => {}
                }
            }
            self.refresh_document(doc, cx);
        }
        files.update(cx, |files, cx| files.refresh_changes(changes, cx));
    }

    /// Compares one open document with its file and reports what it found. A
    /// document being written is compared when the write is recorded instead.
    pub(super) fn refresh_document(&mut self, doc: DocumentId, cx: &mut Context<Self>) {
        if self.workspace_io.saves.borrow().is_saving(doc) {
            self.workspace_io.saves.borrow_mut().recheck(doc);
            return;
        }
        let name = self.file_name(doc, cx);
        match self.reconcile(doc, cx) {
            Reconciled::Unchanged => {
                self.disk_conflicts.remove(&doc);
            }
            Reconciled::Reloaded => {
                self.disk_conflicts.remove(&doc);
                self.report(
                    crate::i18n::text(
                        "disk.reloaded",
                        &[("name".to_owned(), name.clone())],
                        &format!("{name} reloaded from disk."),
                    ),
                    cx,
                );
            }
            Reconciled::Conflict => {
                if self.mark_conflict(doc, &name, cx) {
                    let notice = conflict_notice(&name);
                    self.report_document(
                        doc,
                        NoticeKind::Conflict,
                        NoticeSeverity::Warning,
                        notice.clone(),
                        notice,
                        cx,
                    );
                }
            }
            Reconciled::Failed(error) => {
                self.disk_conflicts.remove(&doc);
                let summary = crate::i18n::text(
                    "disk.cannot_compare",
                    &[
                        ("name".to_owned(), name.clone()),
                        ("error".to_owned(), error.clone()),
                    ],
                    &format!("{name}: cannot compare with the disk: {error}"),
                )
                .to_string();
                self.report_document(
                    doc,
                    NoticeKind::Compare,
                    NoticeSeverity::Error,
                    summary,
                    error,
                    cx,
                );
            }
        }
    }

    pub(super) fn file_name(&self, doc: DocumentId, cx: &gpui::App) -> String {
        self.open
            .as_ref()
            .and_then(|open| open.model.read(cx).session().document_path(doc))
            .map(|path| path.file_name().to_owned())
            .unwrap_or_default()
    }

    pub(super) fn save_notice_generations(&self, doc: DocumentId, cx: &gpui::App) -> (u64, u64) {
        self.open.as_ref().map_or((0, 0), |open| {
            let status = open.status.read(cx);
            (
                status.notice_generation(doc, NoticeKind::Save),
                status.notice_generation(doc, NoticeKind::Conflict),
            )
        })
    }

    pub(super) fn clear_saved_notices(
        &self,
        doc: DocumentId,
        generations: (u64, u64),
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        open.status.update(cx, |status, cx| {
            status.clear_document_notice(doc, NoticeKind::Save, generations.0, cx);
            status.clear_document_notice(doc, NoticeKind::Conflict, generations.1, cx);
        });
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
        if self.workspace_io.saves.borrow().is_saving(doc) {
            // The file is being replaced by our own write; its fingerprint is
            // recorded when the write is, and the document is compared again
            // then.
            self.workspace_io.saves.borrow_mut().recheck(doc);
            return Reconciled::Unchanged;
        }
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

    /// Keeps the current buffer and acknowledges this exact disk version. A
    /// later external write creates a fresh, unacknowledged conflict.
    pub fn keep_editing(&mut self, doc: DocumentId, cx: &mut Context<Self>) {
        if let Some(conflict) = self.disk_conflicts.get_mut(&doc) {
            conflict.acknowledged = true;
            cx.notify();
        }
    }

    /// Asks before replacing the dirty buffer. The disk fingerprint is captured
    /// now, not when the answer arrives, so a second external edit rejects the
    /// confirmation instead of silently replacing a version nobody approved.
    pub fn confirm_load_disk(
        &mut self,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let model = open.model.clone();
        let expected = match model.read(cx).session().disk_base(doc) {
            Ok(expected) => expected,
            Err(error) => {
                self.report_load_disk_error(doc, &error, cx);
                return;
            }
        };
        self.confirm_disk_snapshot(doc, expected, window, cx);
    }

    pub(super) fn confirm_disk_snapshot(
        &mut self,
        doc: DocumentId,
        expected: RecoveryBase,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(model) = self.model().cloned() else {
            return;
        };
        let Some(revision) = model
            .read(cx)
            .session()
            .document(doc)
            .map(|document| document.revision())
        else {
            return;
        };
        let name = self.file_name(doc, cx);
        let this = cx.weak_entity();
        crate::components::ConfirmDialog::new(
            crate::i18n::text(
                "shell.load_disk_title",
                &[("name".to_owned(), name.clone())],
                &format!("Load the disk version of {name}?"),
            ),
            crate::i18n::text(
                "shell.load_disk_confirm",
                &[("name".to_owned(), name)],
                "Replace the unsaved edits in every pane? A restorable recovery copy of the \
                 current edits will be kept. Save As is the non-destructive alternative.",
            ),
        )
        .confirm_label(crate::i18n::tr("shell.load_disk"))
        .danger()
        .on_cancel({
            let back = this.clone();
            let original = model.clone();
            move |w, cx| {
                let (back, original) = (back.clone(), original.clone());
                w.defer(cx, move |w, cx| {
                    let _ = back.update(cx, |owner, cx| {
                        if owner.model() == Some(&original) {
                            owner.compare_conflict(doc, w, cx);
                        }
                    });
                });
            }
        })
        .open(window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
                if this.model() != Some(&model) {
                    return;
                }
                if model
                    .read(cx)
                    .session()
                    .document(doc)
                    .is_none_or(|d| d.revision() != revision)
                {
                    let back = cx.weak_entity();
                    window.defer(cx, move |w, cx| {
                        let _ = back.update(cx, |owner, cx| owner.compare_conflict(doc, w, cx));
                    });
                    return;
                }
                if let Err(error) = this.load_disk_version_if_matches(doc, expected, window, cx) {
                    this.report_load_disk_error(doc, &error, cx);
                }
            })
            .ok();
        });
        cx.notify();
    }

    fn report_load_disk_error(
        &mut self,
        doc: DocumentId,
        error: &impl std::fmt::Display,
        cx: &mut Context<Self>,
    ) {
        let detail = error.to_string();
        let summary = crate::i18n::text(
            "shell.load_disk_failed",
            &[("error".to_owned(), detail.clone())],
            &format!("Cannot load disk version: {detail}"),
        )
        .to_string();
        self.report_document(
            doc,
            NoticeKind::Recovery,
            NoticeSeverity::Error,
            summary,
            detail,
            cx,
        );
    }

    /// Loads the disk bytes for tests and internal callers that have already
    /// made the destructive decision. The banner uses [`Self::confirm_load_disk`].
    ///
    /// # Errors
    ///
    /// Returns read/decode failures; the existing editor and its dirty buffer
    /// remain untouched on failure.
    pub fn load_disk_version(
        &mut self,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<DocumentId, ShellError> {
        let Some(open) = &self.open else {
            return Err(ShellError::NoWorkspace);
        };
        let expected = open.model.read(cx).session().disk_base(doc)?;
        self.load_disk_version_if_matches(doc, expected, window, cx)
    }

    fn load_disk_version_if_matches(
        &mut self,
        doc: DocumentId,
        expected: RecoveryBase,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<DocumentId, ShellError> {
        let Some(open) = &self.open else {
            return Err(ShellError::NoWorkspace);
        };
        let model = open.model.clone();
        let result = model.update(cx, |model, cx| {
            // Capture before replacement, but publish only after the guarded
            // reload succeeds. A rejected confirmation has no recovery effect.
            let local = RecoveryDraft::capture(model.session(), doc, 0)?;
            let loaded = model
                .session_mut()
                .reload_document_from_disk_if_matches(doc, expected)?;
            cx.emit(ModelEvent::DocumentChanged(doc));
            cx.notify();
            Ok::<_, WorkspaceError>((loaded, local))
        });
        match result {
            Ok((new, local)) => {
                self.disk_conflicts.remove(&doc);
                let preserved = if let Some(draft) = local {
                    let has_bom = model
                        .read(cx)
                        .document(doc)
                        .is_some_and(|document| document.metadata().has_bom);
                    self.preserve_rebased_recovery(doc, draft, expected, has_bom, cx)
                } else {
                    false
                };
                self.report(
                    if preserved {
                        crate::i18n::tr("disk.loaded_disk_preserved")
                    } else {
                        crate::i18n::tr("disk.loaded_disk")
                    },
                    cx,
                );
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
                    let detail = error.to_string();
                    let summary = crate::i18n::text(
                        "disk.not_saved",
                        &[("error".to_owned(), detail.clone())],
                        &format!("Not saved: {detail}. Your edits are kept."),
                    )
                    .to_string();
                    this.report_document(
                        doc,
                        NoticeKind::Save,
                        NoticeSeverity::Error,
                        summary,
                        detail,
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
        // A write in flight would race the new file; settle it first.
        self.wait_for_write(doc, cx);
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
        let generations = self.save_notice_generations(doc, cx);
        model.update(cx, |model, cx| {
            let result = model.session_mut().save_document_as(doc, &target);
            cx.notify();
            result
        })?;
        self.clear_saved_notices(doc, generations, cx);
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
}
