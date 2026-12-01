//! Saving commands: the synchronous save the close and quit prompts wait on,
//! the background save command, and the notices that explain a refusal.

use gpui::{Context, Window};
use pica_workspace::{DocumentId, WorkspaceError};

use super::disk::Reconciled;
use super::save_flow::Origin;
use super::{NoticeKind, NoticeSeverity, WorkbenchView};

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

impl WorkbenchView {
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
        // Only the outcome matters: whatever kept the earlier write from
        // landing shows again, once, when this save looks at the file.
        self.wait_for_write(doc, cx);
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
        if self.workspace_io.saves.borrow().is_saving(doc) {
            self.workspace_io
                .saves
                .borrow_mut()
                .save_again(doc, Origin::Explicit);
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
        self.save_documents(dirty.into_iter().map(|(doc, _)| doc), window, cx)
    }

    pub(super) fn save_documents(
        &mut self,
        docs: impl IntoIterator<Item = DocumentId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut saved = true;
        for doc in docs {
            saved &= self.save(doc, window, cx);
        }
        saved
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
