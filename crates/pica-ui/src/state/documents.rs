//! Per-window document opening, tab activation, closing, and saving on [`WindowViewMut`].

use pica_editor::PaneId;
use pica_workbench::{WorkspacePane, WorkspacePaneError};
use pica_workspace::DocumentId;

use crate::workspace_search::OpenRequest;

use super::host::*;
use super::types::*;

impl WindowViewMut<'_> {
    pub(crate) fn report(&mut self, error: WorkbenchError) {
        self.window.status = Some(error.to_string());
    }

    /// Opens and activates a Markdown document inside this window.
    /// Reopening an already open document activates its existing tab.
    ///
    /// # Errors
    ///
    /// Returns an error when the path escapes the workspace, is not Markdown,
    /// or cannot be opened as a document.
    pub fn open_markdown(&mut self, relative: &str) -> Result<DocumentId, WorkbenchError> {
        self.ime_cancel();
        self.clear_vertical_goal();
        let id = self
            .window
            .pane
            .open_markdown(self.workspace, relative)
            .map_err(|error| match error {
                WorkspacePaneError::Workspace(error) => error.into(),
                WorkspacePaneError::NotMarkdown { path } => WorkbenchError::NotMarkdown { path },
            })?;
        self.window.status = None;
        let primary_pane_id = self.window.pane.pane(id);
        if let Some(pane) = self.window.sub.dock.active_mut() {
            if let Some(pid) = primary_pane_id {
                pane.editor_panes.entry(id).or_insert(pid);
            }
            pane.open_tab(crate::dock::PaneTab::Document(id), false, None);
        }
        self.window
            .sub
            .problems
            .set_active_document(Some(id), self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        if let (Some(rel), Some(doc)) = (
            self.workspace.document_path(id),
            self.workspace.document(id),
        ) {
            let rel_path = rel.as_str().to_owned();
            if self.window.sub.local_history.is_disk_backed() {
                self.window
                    .sub
                    .local_history
                    .ensure_baseline_rope_async(&rel_path, doc.text().clone());
            } else {
                let content = doc.text().to_string();
                self.window
                    .sub
                    .local_history
                    .ensure_baseline(&rel_path, &content);
            }
        }
        self.sync_table_menu(id);
        Ok(id)
    }

    /// Opens any valid UTF-8 plain-text or source file inside this window in `RawSource` mode.
    ///
    /// # Errors
    /// Returns workspace sandbox, I/O, or UTF-8 decoding errors.
    pub fn open_text_document(&mut self, relative: &str) -> Result<DocumentId, WorkbenchError> {
        self.ime_cancel();
        self.clear_vertical_goal();
        let id = self.window.pane.open_document(self.workspace, relative)?;
        self.window.status = None;
        let primary_pane_id = self.window.pane.pane(id);
        if let Some(pane) = self.window.sub.dock.active_mut() {
            if let Some(pid) = primary_pane_id {
                pane.editor_panes.entry(id).or_insert(pid);
            }
            pane.open_tab(crate::dock::PaneTab::Document(id), false, None);
        }
        self.window
            .sub
            .problems
            .set_active_document(Some(id), self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        self.sync_table_menu(id);
        Ok(id)
    }

    /// Attaches an already-open workspace document to a pane in this window.
    /// Does not modify `dock` tabs — callers such as `finish_attaching_markdown_doc`
    /// open the `PaneTab` with the requested `preview` flag.
    pub fn attach_open_document(&mut self, id: DocumentId) -> Result<DocumentId, WorkbenchError> {
        self.ime_cancel();
        self.clear_vertical_goal();
        let id = self.window.pane.attach_open_document(self.workspace, id)?;
        self.window.status = None;
        self.window
            .sub
            .problems
            .set_active_document(Some(id), self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        self.sync_table_menu(id);
        Ok(id)
    }

    /// Closes a tab unconditionally, discarding any unsaved edits after explicit user confirmation.
    pub fn force_close(&mut self, id: DocumentId) -> Option<DocumentId> {
        if !self.window.pane.tabs().contains(id) {
            return self.window.pane.tabs().active();
        }
        if let Some(rel) = self.document_path(id).cloned() {
            self.window
                .sub
                .recovery
                .discard(self.workspace.root(), &rel);
        }
        self.window.sub.autosave.clear_conflict(id);
        self.ime_cancel();
        self.clear_vertical_goal();
        let extra_panes: Vec<PaneId> = self
            .window
            .sub
            .dock
            .panes
            .values_mut()
            .filter_map(|p| {
                p.close_tab(&crate::dock::PaneTab::Document(id));
                p.editor_panes.remove(&id)
            })
            .collect();
        let primary = self.window.pane.pane(id);
        for pid in extra_panes {
            if Some(pid) != primary
                && let Some(doc) = self.workspace.document_mut(id)
            {
                doc.detach_pane(pid);
            }
        }
        self.window.sub.mermaid_zoom.remove_document(id);
        self.window.sub.toggled_callouts.retain(|(d, _)| *d != id);
        self.window
            .sub
            .toggled_custom_blocks
            .retain(|(d, _)| *d != id);
        self.window
            .sub
            .toggled_details_blocks
            .retain(|(d, _)| *d != id);
        if self
            .window
            .sub
            .code_lang_popover
            .as_ref()
            .is_some_and(|p| p.doc_id == id)
        {
            self.window.sub.code_lang_popover = None;
        }
        let last = WorkspacePane::is_last_pane(self.workspace, id);
        self.window.pane.detach_pane(self.workspace, id);
        if last {
            if let Some(highlight) = self.highlight {
                highlight.cancel_owner(id);
            }
            drop(self.workspace.close_document(id));
        }
        let active = self.window.pane.tabs().active();
        self.window.status = None;
        self.window
            .sub
            .problems
            .set_active_document(active, self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        if let Some(next_id) = active {
            self.sync_table_menu(next_id);
        } else {
            self.window.sub.table_menu.close();
            self.window.sub.table_menu.table_range = None;
            self.window.sub.table_menu.active_cell = None;
        }
        active
    }

    /// Opens a search hit or outline entry: activate its document and reveal
    /// the byte range it was captured at.
    ///
    /// The range was validated against the revision that produced it; the live
    /// document may have moved since, in which case the selection is rejected
    /// and the document simply opens with its caret untouched.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::open_markdown`].
    pub fn open_search_target(
        &mut self,
        request: &OpenRequest,
    ) -> Result<DocumentId, WorkbenchError> {
        let id = self.open_markdown(request.path.as_str())?;
        if let Some(range) = &request.range {
            self.select_buffer_range(range.clone(), false);
        }
        Ok(id)
    }

    /// Returns the active document, if any tab is open.
    #[must_use]
    pub fn active_document(&self) -> Option<DocumentId> {
        WorkbenchRead::active_document(self)
    }

    /// Activates an open document, returning `false` for an unknown tab.
    /// Any composition belongs to the previous pane and is cancelled.
    pub fn activate(&mut self, id: DocumentId) -> bool {
        let known = self.window.pane.tabs().contains(id);
        if known && self.window.pane.tabs().active() != Some(id) {
            self.ime_cancel();
            self.clear_vertical_goal();
        }
        let changed = self.window.pane.activate(id);
        if known {
            if let Some(dock_pane) = self.window.sub.dock.active_mut()
                && let Some(handle) = dock_pane.handle_of(&crate::dock::PaneTab::Document(id))
            {
                dock_pane.strip.activate(handle);
            }
            self.window
                .sub
                .problems
                .set_active_document(Some(id), self.workspace);
            self.sync_table_menu(id);
            self.window.media_player_focus_index = None;
        }
        changed
    }

    /// Closes a tab and returns the active document afterwards.
    ///
    /// Closing the active tab selects its right neighbour, or its left
    /// neighbour when there is no right neighbour. A dirty document remains
    /// open and returns [`WorkbenchError::UnsavedChanges`]. Closing an unknown
    /// tab is an idempotent no-op.
    ///
    /// # Errors
    ///
    /// Returns an error when the document has unsaved changes.
    pub fn close(&mut self, id: DocumentId) -> Result<Option<DocumentId>, WorkbenchError> {
        if !self.window.pane.tabs().contains(id) {
            return Ok(self.window.pane.tabs().active());
        }
        if self.document_is_dirty(id).unwrap_or(false)
            && let Some(path) = self.document_path(id).cloned()
        {
            let error = WorkbenchError::UnsavedChanges { path };
            self.window.status = Some(error.to_string());
            return Err(error);
        }

        self.ime_cancel();
        self.clear_vertical_goal();
        let extra_panes: Vec<PaneId> = self
            .window
            .sub
            .dock
            .panes
            .values_mut()
            .filter_map(|p| {
                p.close_tab(&crate::dock::PaneTab::Document(id));
                p.editor_panes.remove(&id)
            })
            .collect();
        let primary = self.window.pane.pane(id);
        for pid in extra_panes {
            if Some(pid) != primary
                && let Some(doc) = self.workspace.document_mut(id)
            {
                doc.detach_pane(pid);
            }
        }
        self.window.sub.mermaid_zoom.remove_document(id);
        self.window.sub.toggled_callouts.retain(|(d, _)| *d != id);
        self.window
            .sub
            .toggled_custom_blocks
            .retain(|(d, _)| *d != id);
        self.window
            .sub
            .toggled_details_blocks
            .retain(|(d, _)| *d != id);
        if self
            .window
            .sub
            .code_lang_popover
            .as_ref()
            .is_some_and(|p| p.doc_id == id)
        {
            self.window.sub.code_lang_popover = None;
        }
        let last = WorkspacePane::is_last_pane(self.workspace, id);
        self.window.pane.detach_pane(self.workspace, id);
        if last {
            if let Some(highlight) = self.highlight {
                highlight.cancel_owner(id);
            }
            drop(self.workspace.close_document(id));
        }
        let active = self.window.pane.tabs().active();
        debug_assert!(self.document_and_pane(id).is_none());
        self.window.status = None;
        self.window
            .sub
            .problems
            .set_active_document(active, self.workspace);
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        if let Some(next_id) = active {
            self.sync_table_menu(next_id);
        } else {
            self.window.sub.table_menu.close();
            self.window.sub.table_menu.table_range = None;
            self.window.sub.table_menu.active_cell = None;
        }
        Ok(active)
    }

    /// Starts a non-blocking atomic save of the active document through
    /// [`crate::persistence::SaveFlow`].
    ///
    /// Never executes `SavePlan::write`, `fsync`, or directory `sync_all` on
    /// the UI thread. When the active document is already clean with no pending
    /// conflict/error, immediately displays the saved flash without disk I/O.
    pub(crate) fn start_save_active(&mut self, tx: &mut rune::Tx) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let is_dirty_or_err = self
            .workspace
            .document(id)
            .is_some_and(pica_editor::DocumentSession::is_dirty)
            || self.window.sub.autosave.is_conflicted(id)
            || self.window.sub.save_errors.contains_key(&id);
        if !is_dirty_or_err {
            self.window.status = Some(format!("Saved {}", self.path_text(id)));
            let flash_until = tx.clock() + crate::workbench_host::DOC_FLASH_SECS;
            self.window
                .sub
                .toasts
                .dismiss_top_center(tx.clock(), Some(tx));
            self.window.sub.doc_flash = Some(crate::workbench_host::DocActionFlash {
                doc_id: id,
                kind: crate::workbench_host::DocFlashKind::Saved,
                expires_at: Some(flash_until),
            });
            tx.wake_at(flash_until);
            self.refresh_close_notice();
            return true;
        }
        match self.window.sub.save_flow.start(self.workspace, id) {
            Ok(_) => true,
            Err(error) => {
                let err_text = error.to_string();
                let path_str = self
                    .workspace
                    .document_path(id)
                    .map(|p| p.as_str().to_owned());
                self.window.status =
                    Some(format!("could not save {}: {error}", self.path_text(id)));
                self.window.sub.save_errors.insert(id, err_text.clone());
                self.window
                    .sub
                    .notifications
                    .show_document(pica_workbench::NoticeDraft {
                        document: Some(id),
                        kind: pica_workbench::NoticeKind::Save,
                        severity: pica_workbench::NoticeSeverity::Error,
                        path: path_str,
                        summary: crate::i18n::tr("save_state.failed"),
                        detail: err_text.clone(),
                    });
                self.window
                    .sub
                    .toasts
                    .push_error(err_text, tx.clock(), Some(tx));
                true
            }
        }
    }

    /// Saves the active document atomically through the workspace (test-only
    /// synchronous helper; all production interactive save paths use
    /// [`Self::start_save_active`] via non-blocking `SaveFlow`).
    ///
    /// # Errors
    ///
    /// Returns the workspace error when the file cannot be saved.
    #[cfg(test)]
    pub fn save_active(&mut self) -> Result<(), WorkbenchError> {
        let Some(id) = self.active_document() else {
            return Ok(());
        };
        if let Err(error) = self.workspace.save_document(id) {
            self.window.status = Some(format!("could not save {}: {error}", self.path_text(id)));
            return Err(error.into());
        }
        self.window.status = Some(format!("Saved {}", self.path_text(id)));
        let now = self.window.sub.toasts.last_clock();
        self.window.sub.toasts.dismiss_top_center(now, None);
        self.window.sub.doc_flash = Some(crate::workbench_host::DocActionFlash {
            doc_id: id,
            kind: crate::workbench_host::DocFlashKind::Saved,
            expires_at: None,
        });
        if let (Some(rel), Some(doc)) = (
            self.workspace.document_path(id),
            self.workspace.document(id),
        ) {
            let rel_path = rel.as_str().to_owned();
            let content = doc.text().to_string();
            self.window.sub.local_history.record(
                &rel_path,
                &content,
                crate::local_history::HistoryReason::Saved,
            );
            if let crate::workbench_host::WindowSessionMode::QuickNote {
                session_placeholders,
            } = &mut self.window.sub.session_mode
            {
                session_placeholders.remove(&rel_path);
                let root = self.workspace.root().to_path_buf();
                self.window.sub.inbox_panel.refresh_sync(&root);
            }
        }
        self.window
            .sub
            .files_panel
            .sync_open_documents(self.workspace);
        self.refresh_close_notice();
        Ok(())
    }

    /// Refreshes a refused close's warning in sync with this window's remaining dirty tabs.
    pub(crate) fn refresh_close_notice(&mut self) {
        if self.window.notice.is_none() {
            return;
        }
        let paths = self
            .tabs()
            .tabs()
            .iter()
            .copied()
            .filter(|&id| self.document_is_dirty(id).unwrap_or(false))
            .map(|id| self.path_text(id))
            .collect::<Vec<_>>();
        self.window.notice = (!paths.is_empty()).then(|| {
            format!(
                "Save unsaved changes in {} before closing this window.",
                paths.join(", ")
            )
        });
    }

    /// Clears the current status or error message.
    #[cfg(test)]
    pub fn clear_status(&mut self) {
        self.window.status = None;
    }
}
