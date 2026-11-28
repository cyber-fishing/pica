//! Keeping open documents honest about the files behind them: saving, and
//! noticing changes made outside the application.

use std::path::Path;
use std::time::UNIX_EPOCH;

use gpui::{Context, Window};
use pica_workspace::{DiskState, DocumentId, RecoveryBase, RecoveryDraft, WorkspaceError};

use super::save_flow::Origin;
use super::{NoticeKind, NoticeSeverity, ShellError, WorkbenchView};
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
        for doc in open.documents() {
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
        files.update(cx, |files, cx| files.refresh(cx));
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
        if self.saves.is_saving(doc) {
            // The file is being replaced by our own write; its fingerprint is
            // recorded when the write is.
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

    /// Compares `doc` with its file before a save. `Some(saved)` when that
    /// already settled it: the clean document was reloaded (`true`) or the file
    /// changed under unsaved edits (`false`); both are reported.
    fn settle_before_save(&mut self, doc: DocumentId, cx: &mut Context<Self>) -> Option<bool> {
        let name = self.file_name(doc, cx);
        match self.reconcile(doc, cx) {
            Reconciled::Reloaded => {
                self.report(
                    crate::i18n::text(
                        "disk.reloaded",
                        &[("name".to_owned(), name.clone())],
                        &format!("{name} reloaded from disk."),
                    ),
                    cx,
                );
                Some(true)
            }
            Reconciled::Conflict => {
                self.mark_conflict(doc, &name, cx);
                let notice = conflict_notice(&name);
                self.report_document(
                    doc,
                    NoticeKind::Conflict,
                    NoticeSeverity::Warning,
                    notice.clone(),
                    notice,
                    cx,
                );
                Some(false)
            }
            Reconciled::Unchanged | Reconciled::Failed(_) => None,
        }
    }

    /// Saves one document after checking it against its file, and waits for
    /// the write. On failure the reason goes to the notice area; the buffer
    /// and the file on disk are left as they were. A document that changed on
    /// disk is never overwritten. Used where the caller acts on the answer
    /// (closing after saving); the save command uses
    /// [`WorkbenchView::save_in_background`].
    pub fn save(&mut self, doc: DocumentId, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(written) = self.wait_for_write(doc, cx)
            && let Err(error) = written.result
        {
            self.report_write_failure(doc, written.origin, &error, cx);
        }
        if let Some(saved) = self.settle_before_save(doc, cx) {
            return saved;
        }
        match self.write_document(doc, cx) {
            Ok(()) => true,
            Err(error) => {
                self.report_document(
                    doc,
                    NoticeKind::Save,
                    NoticeSeverity::Error,
                    save_notice(&error),
                    error.to_string(),
                    cx,
                );
                false
            }
        }
    }

    /// The save command: the same checks and the same write as
    /// [`WorkbenchView::save`], but the write runs in the background and the
    /// tab shows Saving until it is recorded. Typing, undo and tab switches
    /// stay live meanwhile; edits made meanwhile remain unsaved.
    pub(super) fn save_in_background(&mut self, doc: DocumentId, cx: &mut Context<Self>) {
        if self.saves.is_saving(doc) {
            self.saves.save_again(doc);
            return;
        }
        if self.settle_before_save(doc, cx).is_some() {
            return;
        }
        if let Err(error) = self.launch_write(doc, Origin::Explicit, cx) {
            self.report_write_failure(doc, Origin::Explicit, &error, cx);
        }
    }

    /// Writes one document through the session's atomic save and waits for it,
    /// dropping what the saved bytes made obsolete (the conflict mark, the
    /// crash draft). Quiet: reporting is the caller's decision.
    pub(super) fn write_document(
        &mut self,
        doc: DocumentId,
        cx: &mut Context<Self>,
    ) -> Result<(), WorkspaceError> {
        self.launch_write(doc, Origin::Explicit, cx)?;
        self.wait_for_write(doc, cx)
            .map_or(Err(WorkspaceError::UnknownDocument(doc)), |written| {
                written.result
            })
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
        .open(window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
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

    /// Saves the active document.
    pub fn save_active(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_document() {
            self.save_in_background(doc, cx);
        }
    }

    /// Saves every document with unsaved edits and waits; `false` if any
    /// failed.
    pub(super) fn save_all(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let dirty = self.dirty_documents(cx);
        dirty
            .into_iter()
            .fold(true, |all, (doc, _)| self.save(doc, window, cx) && all)
    }
}

/// The notice for a document with unsaved edits whose file changed.
pub(super) fn conflict_notice(name: &str) -> String {
    crate::i18n::text(
        "disk.conflict",
        &[("name".to_owned(), name.to_owned())],
        &format!(
            "{name} changed on disk while you have unsaved edits. Not saved: the file on disk and \
             your edits are both kept."
        ),
    )
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_full_details_keep_the_complete_cjk_path_and_error() {
        let error = WorkspaceError::Io {
            path: "目录🚀/非常长的中文路径/笔记🙂.md".into(),
            source: std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "simulated disk full: 磁盘已满 🙂",
            ),
        };
        let notice = save_notice(&error);
        assert!(
            notice.contains("目录🚀/非常长的中文路径/笔记🙂.md"),
            "{notice}"
        );
        assert!(
            notice.contains("simulated disk full: 磁盘已满 🙂"),
            "{notice}"
        );
    }
}
