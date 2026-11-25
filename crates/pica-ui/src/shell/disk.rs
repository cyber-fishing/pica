//! Keeping open documents honest about the files behind them: saving, and
//! noticing changes made outside the application.

use gpui::{Context, Window};
use pica_workspace::{DiskState, DocumentId, WorkspaceError};

use super::WorkbenchView;

/// The notice shown when a document could not be saved.
fn save_notice(error: &WorkspaceError) -> String {
    match error {
        WorkspaceError::DiskChanged { .. } => format!(
            "Not saved: {error}. The file on disk was left untouched and your edits are kept."
        ),
        _ => format!("Not saved: {error}. Your edits are kept."),
    }
}

/// What comparing one open document with its file found.
#[derive(Debug)]
enum Reconciled {
    /// Nothing to do: the file is as the document left it.
    Unchanged,
    /// The file changed and the clean document was replaced by a fresh one.
    Reloaded,
    /// The file changed while the document has unsaved edits; the buffer was
    /// left alone.
    Conflict,
    /// The file could not be compared (removed, unreadable, not UTF-8).
    Failed(String),
}

impl WorkbenchView {
    /// Compares every open document with its file, and refreshes the Files
    /// panel. Clean documents whose file changed are reloaded; documents with
    /// unsaved edits are left alone and reported. The workbench calls this
    /// whenever its window becomes active.
    pub fn refresh_from_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let files = open.files.clone();
        let mut notices = Vec::new();
        for doc in open.documents() {
            let name = self.file_name(doc, cx);
            let notice = match self.reconcile(doc, window, cx) {
                Reconciled::Unchanged => continue,
                Reconciled::Reloaded => format!("{name} reloaded from disk."),
                Reconciled::Conflict => conflict_notice(&name),
                Reconciled::Failed(error) => {
                    format!("{name}: cannot compare with the disk: {error}")
                }
            };
            notices.push(notice);
        }
        files.update(cx, |files, cx| files.refresh(cx));
        if !notices.is_empty() {
            self.report(notices.join(" "), cx);
        }
    }

    fn file_name(&self, doc: DocumentId, cx: &gpui::App) -> String {
        self.open
            .as_ref()
            .and_then(|open| open.model.read(cx).session().document_path(doc))
            .map(|path| path.file_name().to_owned())
            .unwrap_or_default()
    }

    /// Passes one document through `reconcile_with_disk`.
    ///
    /// The workspace only reloads a document that has no panes, and an editor
    /// is a pane. So when the file changed under a clean document, the editor
    /// is let go, the document reloaded under a new id, and a new editor
    /// opened in the same tab.
    fn reconcile(
        &mut self,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Reconciled {
        let Some(open) = self.open.as_ref() else {
            return Reconciled::Unchanged;
        };
        let model = open.model.clone();
        let check = |cx: &mut Context<Self>| {
            model.update(cx, |model, _| model.session_mut().reconcile_with_disk(doc))
        };
        match check(cx) {
            Ok(DiskState::Unchanged) => Reconciled::Unchanged,
            Ok(DiskState::Reloaded(new)) => {
                let focused = self.drop_editor(doc, window, cx);
                self.swap_document(doc, new, focused, window, cx);
                Reconciled::Reloaded
            }
            Ok(DiskState::Diverged) => {
                if model.read(cx).document(doc).is_some_and(|d| d.is_dirty()) {
                    return Reconciled::Conflict;
                }
                let focused = self.drop_editor(doc, window, cx);
                match check(cx) {
                    Ok(DiskState::Reloaded(new)) => {
                        self.swap_document(doc, new, focused, window, cx);
                        Reconciled::Reloaded
                    }
                    Ok(_) => {
                        self.swap_document(doc, doc, focused, window, cx);
                        Reconciled::Unchanged
                    }
                    Err(error) => {
                        self.swap_document(doc, doc, focused, window, cx);
                        Reconciled::Failed(error.to_string())
                    }
                }
            }
            Err(error) => Reconciled::Failed(error.to_string()),
        }
    }

    /// Opens an editor for `new` in the tab of `old` (the same document when
    /// the reload did not happen), after `old`'s editor was dropped, and gives
    /// it the focus when the dropped one had it.
    fn swap_document(
        &mut self,
        old: DocumentId,
        new: DocumentId,
        focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets: Vec<usize> = self.open.as_ref().map_or_else(Vec::new, |open| {
            open.panes
                .iter()
                .enumerate()
                .filter_map(|(index, pane)| pane.tabs.contains(old).then_some(index))
                .collect()
        });
        for pane in targets {
            if self.attach_editor_in(pane, new, window, cx).is_err() {
                return;
            }
            if let Some(open) = self.open.as_mut() {
                open.panes[pane].tabs.replace(old, new);
            }
        }
        self.retarget_panels(cx);
        if let (true, Some(editor)) = (focused, self.editor(new)) {
            window.focus(&editor.read(cx).focus().clone(), cx);
        }
    }

    /// Saves one document after checking it against its file. On failure the
    /// reason goes to the notice area; the buffer and the file on disk are
    /// left as they were. A document that changed on disk is never
    /// overwritten.
    pub fn save(&mut self, doc: DocumentId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.file_name(doc, cx);
        match self.reconcile(doc, window, cx) {
            Reconciled::Reloaded => {
                self.report(format!("{name} reloaded from disk."), cx);
                return true;
            }
            Reconciled::Conflict => {
                self.report(conflict_notice(&name), cx);
                return false;
            }
            Reconciled::Unchanged | Reconciled::Failed(_) => {}
        }
        let Some(open) = self.open.as_ref() else {
            return false;
        };
        let result = open.model.update(cx, |model, cx| {
            let result = model.session_mut().save_document(doc);
            cx.notify();
            result
        });
        match result {
            Ok(()) => {
                open.status.update(cx, |status, cx| status.clear_notice(cx));
                true
            }
            Err(error) => {
                self.report(save_notice(&error), cx);
                false
            }
        }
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
fn conflict_notice(name: &str) -> String {
    format!(
        "{name} changed on disk while you have unsaved edits. Not saved: the file on disk and \
         your edits are both kept."
    )
}
