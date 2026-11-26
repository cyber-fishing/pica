//! Opening, activating, saving and closing documents, and asking before
//! unsaved work is lost.

use std::ops::Range;

use gpui::{AppContext, Context, PathPromptOptions, PromptLevel, Window};
use pica_buffer::{BufferOffset, Selection, SelectionSet};
use pica_workspace::{DocumentId, WorkspacePath};

use super::{ShellError, WorkbenchView};
use crate::sidebar::SidebarPanel;

type Continuation = Box<dyn FnOnce(&mut WorkbenchView, &mut Window, &mut Context<WorkbenchView>)>;

impl WorkbenchView {
    /// Shows `message` in the status area, or in the empty state when no
    /// folder is open.
    pub fn report(&mut self, message: impl Into<gpui::SharedString>, cx: &mut Context<Self>) {
        let message = message.into();
        match &self.open {
            Some(open) => open
                .status
                .update(cx, |status, cx| status.show_notice(message, cx)),
            None => {
                self.error = Some(message);
                cx.notify();
            }
        }
    }

    pub(crate) fn open_or_report(
        &mut self,
        path: &WorkspacePath,
        selection: Option<Range<BufferOffset>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let outcome = if path.is_pdf() {
            self.open_pdf(path, window, cx).map(|_| None)
        } else {
            self.open_file(path, selection, window, cx).map(Some)
        };
        if let Err(error) = outcome {
            self.report(
                crate::i18n::text(
                    "documents.cannot_open",
                    &[
                        ("path".to_owned(), path.to_string()),
                        ("error".to_owned(), error.to_string()),
                    ],
                    &format!("Cannot open {path}: {error}"),
                ),
                cx,
            );
        }
    }

    /// Opens the file at the workspace-relative `path` in a tab (activating
    /// the tab it already has) and optionally selects `selection` in it.
    ///
    /// # Errors
    ///
    /// Returns [`ShellError::NoWorkspace`], or the workspace or editor error
    /// when the file cannot be opened.
    pub fn open_file(
        &mut self,
        path: &WorkspacePath,
        selection: Option<Range<BufferOffset>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<DocumentId, ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let model = open.model.clone();
        let doc = model.update(cx, |model, _| model.session_mut().open_document(path))?;
        let pane = open.active_pane;
        if !open.panes[pane].editors.contains_key(&doc) {
            self.attach_editor(doc, window, cx)?;
        }
        self.activate_in_pane(pane, doc, window, cx);
        if let Some(range) = selection {
            self.select_in_active(range, window, cx);
        }
        Ok(doc)
    }

    /// Opens a read-only PDF in the active pane.
    ///
    /// # Errors
    ///
    /// Returns [`ShellError::NoWorkspace`] when no folder is open. Parsing and
    /// rendering errors are reported asynchronously inside the PDF tab.
    pub fn open_pdf(
        &mut self,
        path: &WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        if !path.is_pdf() {
            return Err(ShellError::Path {
                path: path.as_str().into(),
                reason: "not a PDF file".to_owned(),
            });
        }
        let pane = self
            .open
            .as_ref()
            .ok_or(ShellError::NoWorkspace)?
            .active_pane;
        self.open_pdf_in_pane(pane, path, None, window, cx)
    }

    pub(crate) fn open_pdf_in_pane(
        &mut self,
        pane: usize,
        path: &WorkspacePath,
        page: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let id = {
            let open = self.open.as_mut().ok_or(ShellError::NoWorkspace)?;
            if pane >= open.panes.len() {
                return Err(ShellError::NoWorkspace);
            }
            if let Some(id) = open.pdf_paths.get(path) {
                *id
            } else {
                let id = super::PdfId(open.next_pdf_id);
                open.next_pdf_id = open.next_pdf_id.wrapping_add(1);
                open.pdf_paths.insert(path.clone(), id);
                id
            }
        };
        self.attach_pdf_in(pane, id, window, cx)?;
        let pdf = {
            let open = self.open.as_mut().ok_or(ShellError::NoWorkspace)?;
            open.active_pane = pane;
            open.panes[pane].open_pdf(id);
            open.panes[pane].pdfs.get(&id).cloned()
        };
        if let Some(page) = page
            && let Some(pdf) = pdf
        {
            pdf.update(cx, |pdf, cx| pdf.show_page(page, cx));
        }
        self.retarget(window, cx);
        Ok(())
    }

    /// Opens either supported workspace resource by its relative name.
    ///
    /// # Errors
    ///
    /// Returns path, workspace or editor errors.
    pub fn open_named(
        &mut self,
        relative: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let path = open.model.read(cx).session().resolve(relative)?;
        if path.is_pdf() {
            self.open_pdf(&path, window, cx)
        } else {
            self.open_file(&path, None, window, cx).map(|_| ())
        }
    }

    /// Opens the file at `relative`, a path inside the workspace.
    ///
    /// # Errors
    ///
    /// As [`WorkbenchView::open_file`], plus a rejected path.
    pub fn open_file_named(
        &mut self,
        relative: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<DocumentId, ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let path = open.model.read(cx).session().resolve(relative)?;
        self.open_file(&path, None, window, cx)
    }

    /// Handles a path forwarded by a secondary process. A different workspace
    /// is rejected rather than silently replacing one with unsaved documents.
    ///
    /// # Errors
    ///
    /// Returns path, workspace, or editor errors. The primary stays open.
    pub fn open_ipc_path(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let target = super::resolve_target(Some(path))?.ok_or_else(|| ShellError::Path {
            path: path.to_path_buf(),
            reason: "no path was supplied".to_owned(),
        })?;
        if let Some(open) = &self.open
            && open.model.read(cx).session().root() != target.root
        {
            return Err(ShellError::Path {
                path: path.to_path_buf(),
                reason: "the file belongs to another workspace; the running desktop does not replace an open workspace implicitly".to_owned(),
            });
        }
        if self.open.is_none() {
            self.open_folder(&target.root, window, cx)?;
        }
        if let Some(file) = target.file {
            self.open_named(&file, window, cx)?;
        }
        window.activate_window();
        Ok(())
    }

    /// Runs one Live-Attached MCP request against the open workbench model.
    ///
    /// # Errors
    ///
    /// Returns [`ShellError::NoWorkspace`] until a folder is open.
    pub fn handle_live_ipc(
        &mut self,
        session: u64,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<String>, ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let model = open.model.clone();
        if let Some((document, editor)) = open
            .active_document()
            .and_then(|document| open.active_editor().map(|editor| (document, editor)))
        {
            let (selections, visible) = editor.read_with(cx, |editor, cx| {
                (editor.selections(cx), editor.visible_line_range(cx))
            });
            model.update(cx, |model, _| {
                model.set_live_editor(document, &selections, visible);
            });
        } else {
            model.update(cx, |model, _| model.clear_live_editor());
        }
        let response = model.update(cx, |model, cx| {
            model.handle_live_session(session, message, cx)
        });
        if let Some(reveal) = model.update(cx, |model, _| model.take_reveal()) {
            self.open_file(&reveal.path, Some(reveal.offset..reveal.offset), window, cx)?;
            window.activate_window();
        }
        Ok(response)
    }

    /// Defers the immutable workspace-search portion of a Live call. Socket
    /// hosts await the returned job off the foreground thread.
    pub fn defer_live_ipc(
        &mut self,
        session: u64,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<pica_mcp::LiveMessage, ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let model = open.model.clone();
        self.capture_live_editor(cx);
        let response = model.update(cx, |model, cx| {
            model.defer_live_session(session, message, cx)
        });
        self.execute_live_reveal(window, cx)?;
        Ok(response)
    }

    fn capture_live_editor(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let model = open.model.clone();
        if let Some((document, editor)) = open
            .active_document()
            .and_then(|document| open.active_editor().map(|editor| (document, editor)))
        {
            let (selections, visible) = editor.read_with(cx, |editor, cx| {
                (editor.selections(cx), editor.visible_line_range(cx))
            });
            model.update(cx, |model, _| {
                model.set_live_editor(document, &selections, visible);
            });
        } else {
            model.update(cx, |model, _| model.clear_live_editor());
        }
    }

    fn execute_live_reveal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let Some(open) = self.open.as_ref() else {
            return Ok(());
        };
        let model = open.model.clone();
        if let Some(reveal) = model.update(cx, |model, _| model.take_reveal()) {
            self.open_file(&reveal.path, Some(reveal.offset..reveal.offset), window, cx)?;
            window.activate_window();
        }
        Ok(())
    }

    /// Releases only the disconnected client's protocol lifecycle.
    pub fn end_live_ipc(&mut self, session: u64, cx: &mut Context<Self>) {
        if let Some(open) = &self.open {
            open.model
                .update(cx, |model, _| model.end_live_session(session));
        }
    }

    /// Makes `doc` active, preferring its tab in the current pane.
    pub fn activate(&mut self, doc: DocumentId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let pane = if open.active().editors.contains_key(&doc) {
            open.active_pane
        } else if let Some(pane) = open
            .panes
            .iter()
            .position(|pane| pane.editors.contains_key(&doc))
        {
            pane
        } else {
            return;
        };
        self.activate_in_pane(pane, doc, window, cx);
    }

    /// Makes one pane and its document active.
    pub fn activate_in_pane(
        &mut self,
        pane: usize,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if !open
            .panes
            .get(pane)
            .is_some_and(|pane| pane.editors.contains_key(&doc))
        {
            return;
        }
        open.active_pane = pane;
        open.active_mut().open_document(doc);
        self.retarget(window, cx);
    }

    /// Focuses a pane without changing its active document.
    pub fn focus_pane(&mut self, pane: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if pane >= open.panes.len() {
            return;
        }
        open.active_pane = pane;
        self.retarget(window, cx);
        if self.active_editor().is_none() && self.active_pdf().is_none() && !self.settings_open() {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// Activates the settings tab in one pane, opening it there when needed.
    pub(crate) fn activate_settings_in_pane(
        &mut self,
        pane: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if pane >= open.panes.len() {
            return;
        }
        if open.panes[pane].all_tabs.contains(super::PaneTab::Settings) {
            open.active_pane = pane;
            open.panes[pane].all_tabs.activate(super::PaneTab::Settings);
            self.retarget(window, cx);
        } else {
            self.open_settings(window, cx);
        }
    }

    /// Opens the active Markdown document or PDF in a second horizontal pane.
    /// Markdown editors share their session; PDF views keep independent scroll
    /// positions.
    pub fn split_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let Some(tab) = open.active().all_tabs.active() else {
            return;
        };
        // The settings draft is a single window-level tab; splitting it would
        // only show the same form twice.
        if tab == super::PaneTab::Settings {
            return;
        }
        let pdf_path = match tab {
            super::PaneTab::Pdf(id) => open.pdf_path(id, cx),
            super::PaneTab::Document(_) | super::PaneTab::Settings => None,
        };
        if open.panes.len() >= 2 {
            let next = (open.active_pane + 1) % open.panes.len();
            self.focus_pane(next, window, cx);
            return;
        }
        let pane = open.active_pane + 1;
        if let Some(open) = self.open.as_mut() {
            open.panes.insert(pane, super::EditorPane::new());
        }
        let result = match tab {
            super::PaneTab::Document(doc) => self
                .attach_editor_in(pane, doc, window, cx)
                .map(|_| self.activate_in_pane(pane, doc, window, cx)),
            super::PaneTab::Pdf(_) => match pdf_path {
                Some(path) => self.open_pdf_in_pane(pane, &path, None, window, cx),
                None => Ok(()),
            },
            // Returned above; the settings tab is never split.
            super::PaneTab::Settings => return,
        };
        if let Err(error) = &result {
            if let Some(open) = self.open.as_mut() {
                open.panes.remove(pane);
                open.active_pane = pane.saturating_sub(1);
            }
            self.report(
                crate::i18n::text(
                    "documents.cannot_split",
                    &[("error".to_owned(), error.to_string())],
                    &format!("Cannot split the editor: {error}"),
                ),
                cx,
            );
        } else if let Some(open) = self.open.as_mut() {
            // New topology starts from equal shares, without replacing either
            // retained editor/PDF entity.
            open.pane_resize = cx.new(|_| crate::components::ResizableState::default());
        }
    }

    /// Moves keyboard focus to the other horizontal pane.
    pub fn focus_next_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        if open.panes.len() > 1 {
            let next = (open.active_pane + 1) % open.panes.len();
            self.focus_pane(next, window, cx);
        }
    }

    /// Points the panels, the find bar and the status bar at the active tab
    /// and focuses its editor, PDF view or settings page.
    pub(super) fn retarget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.retarget_panels(cx);
        if let Some(editor) = self.active_editor() {
            window.focus(&editor.read(cx).focus().clone(), cx);
        } else if let Some(pdf) = self.active_pdf() {
            window.focus(&pdf.read(cx).focus().clone(), cx);
        } else if self.settings_open() {
            let settings = self.settings.clone();
            settings.update(cx, |settings, cx| settings.focus(window, cx));
        }
    }

    /// Points the panels, the find bar and the status bar at the active tab,
    /// leaving the focus where it is.
    pub(super) fn retarget_panels(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let active = open.active_document();
        let editor = open.active_editor().cloned();
        let pdf = open.active_pdf().map(|(_, pdf)| pdf.clone());
        open.files
            .update(cx, |files, cx| files.set_active(active, cx));
        open.outline
            .update(cx, |outline, cx| outline.set_document(active, cx));
        open.problems
            .update(cx, |problems, cx| problems.set_document(active, cx));
        open.find
            .update(cx, |find, cx| find.set_target(editor.clone(), cx));
        open.status
            .update(cx, |status, cx| status.set_targets(editor, pdf, cx));
        cx.notify();
    }

    /// Selects `range` in the active editor, scrolls it into view and focuses
    /// the editor.
    pub(crate) fn select_in_active(
        &mut self,
        range: Range<BufferOffset>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor().cloned() else {
            return;
        };
        let selection = SelectionSet::single(Selection::new(range.start, range.end));
        editor.update(cx, |editor, cx| {
            editor.set_selections(selection, cx);
            editor.reveal(range.start, cx);
        });
        window.focus(&editor.read(cx).focus().clone(), cx);
    }

    /// Activates the next tab, wrapping around.
    pub fn next_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .open
            .as_mut()
            .and_then(|open| open.active_mut().step_tab(true))
            .is_some()
        {
            self.retarget(window, cx);
        }
    }

    /// Activates the previous tab, wrapping around.
    pub fn previous_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .open
            .as_mut()
            .and_then(|open| open.active_mut().step_tab(false))
            .is_some()
        {
            self.retarget(window, cx);
        }
    }

    /// Shows a sidebar panel; the Search panel also takes keyboard focus.
    pub fn show_panel(&mut self, panel: SidebarPanel, window: &mut Window, cx: &mut Context<Self>) {
        if self.layout.sidebar_collapsed {
            self.set_sidebar_collapsed(false, window, cx);
        }
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.panel = panel;
        if panel == SidebarPanel::Search {
            let search = open.search.clone();
            search.update(cx, |search, cx| search.focus(window, cx));
        }
        cx.notify();
    }

    /// Shows the find bar for the active editor and focuses its query field.
    pub fn show_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if open.active_document().is_none() {
            return;
        }
        open.find_visible = true;
        let find = open.find.clone();
        find.update(cx, |find, cx| find.focus(window, cx));
        cx.notify();
    }

    /// Hides the find bar and gives the focus back to the editor.
    pub fn hide_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.open.as_mut() {
            open.find_visible = false;
        }
        if let Some(editor) = self.active_editor() {
            window.focus(&editor.read(cx).focus().clone(), cx);
        }
        cx.notify();
    }

    /// Switches the active editor between Live and Source.
    pub fn toggle_projection(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.open.as_ref() {
            open.status
                .update(cx, |status, cx| status.toggle_projection(cx));
        }
    }

    /// The open documents with unsaved edits and their file names.
    pub(super) fn dirty_documents(&self, cx: &gpui::App) -> Vec<(DocumentId, String)> {
        let Some(open) = self.open.as_ref() else {
            return Vec::new();
        };
        let model = open.model.read(cx);
        open.documents()
            .into_iter()
            .filter(|&doc| model.document(doc).is_some_and(|d| d.is_dirty()))
            .filter_map(|doc| {
                let name = model.session().document_path(doc)?.file_name().to_owned();
                Some((doc, name))
            })
            .collect()
    }

    /// Closes a tab, asking first when closing its last view would lose
    /// unsaved edits. Closing one of two views of the same document needs no
    /// prompt because the shared buffer stays open in the other pane.
    pub fn close_tab(&mut self, doc: DocumentId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.tab_pane(doc) else {
            return;
        };
        self.close_tab_in_pane(pane, doc, window, cx);
    }

    pub(crate) fn close_tab_in_pane(
        &mut self,
        pane: usize,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if !open
            .panes
            .get(pane)
            .is_some_and(|pane| pane.tabs.contains(doc))
        {
            return;
        }
        open.active_pane = pane;
        let shared = open
            .panes
            .iter()
            .enumerate()
            .any(|(index, other)| index != pane && other.tabs.contains(doc));
        if shared {
            self.close_tab_now(doc, window, cx);
            return;
        }
        let Some((_, name)) = self
            .dirty_documents(cx)
            .into_iter()
            .find(|(id, _)| *id == doc)
        else {
            self.close_tab_now(doc, window, cx);
            return;
        };
        let title = crate::i18n::text(
            "documents.save_changes",
            &[("name".to_owned(), name.clone())],
            &format!("Save changes to {name}?"),
        );
        let detail = crate::i18n::tr("documents.save_changes_detail");
        let save = crate::i18n::tr("documents.save").to_string();
        let dont_save = crate::i18n::tr("documents.dont_save").to_string();
        let cancel = crate::i18n::tr("documents.cancel").to_string();
        let answer = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(&detail),
            &[save.as_str(), dont_save.as_str(), cancel.as_str()],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(choice) = answer.await else { return };
            this.update_in(cx, |this, window, cx| match choice {
                0 if this.save(doc, window, cx) => {
                    this.close_tab_in_pane_now(pane, doc, window, cx)
                }
                1 => this.close_tab_in_pane_now(pane, doc, window, cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Closes a PDF tab immediately. Read-only resources have no dirty prompt.
    pub(crate) fn close_pdf_in_pane(
        &mut self,
        pane: usize,
        id: super::PdfId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let Some(target) = open.panes.get_mut(pane) else {
            return;
        };
        if !target.pdfs.contains_key(&id) {
            return;
        }
        open.active_pane = pane;
        target.close_pdf(id);
        target.pdfs.remove(&id);
        target.pdf_events.remove(&id);
        self.retarget(window, cx);
    }

    /// Closes the active tab, asking first when it has unsaved edits.
    pub fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let pane = open.active_pane;
        match open.active().all_tabs.active() {
            Some(super::PaneTab::Document(doc)) => self.close_tab(doc, window, cx),
            Some(super::PaneTab::Pdf(id)) => self.close_pdf_in_pane(pane, id, window, cx),
            Some(super::PaneTab::Settings) => self.close_settings(window, cx),
            None => {}
        }
    }

    /// Closes the active horizontal pane. Dirty documents with no view in the
    /// remaining pane are protected by the same save/discard prompt.
    pub fn close_active_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        if open.panes.len() == 1 {
            return;
        }
        let pane = open.active_pane;
        self.close_pane(pane, window, cx);
    }

    pub(crate) fn close_pane(&mut self, pane: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if open.panes.len() <= 1 || pane >= open.panes.len() {
            return;
        }
        open.active_pane = pane;
        let unique: Vec<DocumentId> = open.panes[pane]
            .tabs
            .tabs()
            .iter()
            .copied()
            .filter(|doc| {
                open.panes
                    .iter()
                    .enumerate()
                    .all(|(index, other)| index == pane || !other.tabs.contains(*doc))
            })
            .collect();
        let dirty: Vec<(DocumentId, String)> = self
            .dirty_documents(cx)
            .into_iter()
            .filter(|(doc, _)| unique.contains(doc))
            .collect();
        if dirty.is_empty() {
            self.close_pane_now(pane, window, cx);
            return;
        }
        let names = dirty
            .iter()
            .map(|(_, name)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let documents: Vec<DocumentId> = dirty.into_iter().map(|(doc, _)| doc).collect();
        let title = crate::i18n::tr("documents.unsaved");
        let save_all = crate::i18n::tr("documents.save_all").to_string();
        let discard = crate::i18n::tr("documents.discard").to_string();
        let cancel = crate::i18n::tr("documents.cancel").to_string();
        let answer = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(&names),
            &[save_all.as_str(), discard.as_str(), cancel.as_str()],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(choice) = answer.await else { return };
            this.update_in(cx, |this, window, cx| match choice {
                0 => {
                    let mut saved = true;
                    for doc in documents {
                        saved = this.save(doc, window, cx) && saved;
                    }
                    if saved {
                        this.close_pane_now(pane, window, cx);
                    }
                }
                1 => this.close_pane_now(pane, window, cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn close_pane_now(&mut self, pane: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if open.panes.len() <= 1 || pane >= open.panes.len() {
            return;
        }
        let removed = open.panes.remove(pane);
        if removed.all_tabs.contains(super::PaneTab::Settings) {
            self.settings_manager.update(cx, |manager, cx| {
                manager.cancel_preview(cx);
            });
        }
        open.active_pane = if open.active_pane > pane {
            open.active_pane - 1
        } else {
            open.active_pane.min(open.panes.len() - 1)
        };
        let model = open.model.clone();
        let mut discarded = Vec::new();
        for doc in removed.tabs.tabs() {
            if !open.contains_document(*doc) {
                let was_dirty = model
                    .read(cx)
                    .document(*doc)
                    .is_some_and(|document| document.is_dirty());
                let identity = model
                    .read(cx)
                    .session()
                    .document_path(*doc)
                    .map(|path| (model.read(cx).session().root().to_path_buf(), path.clone()));
                model.update(cx, |model, cx| {
                    model.session_mut().close_document(*doc);
                    cx.notify();
                });
                if was_dirty && let Some((root, path)) = identity {
                    discarded.push((*doc, root, path));
                }
            }
        }
        for (doc, root, path) in discarded {
            self.clear_recovery_path(doc, root, path, cx);
        }
        if let Some(open) = self.open.as_mut() {
            open.pane_resize = cx.new(|_| crate::components::ResizableState::default());
        }
        self.retarget(window, cx);
    }

    /// Closes a tab and, when no other pane shows it, its document.
    pub fn close_tab_now(&mut self, doc: DocumentId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.tab_pane(doc) else {
            return;
        };
        self.close_tab_in_pane_now(pane, doc, window, cx);
    }

    fn close_tab_in_pane_now(
        &mut self,
        pane: usize,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let Some(target) = open.panes.get_mut(pane) else {
            return;
        };
        if !target.tabs.contains(doc) {
            return;
        }
        target.close_document(doc);
        target.editors.remove(&doc);
        target.editor_events.remove(&doc);
        let still_open = open.contains_document(doc);
        if !still_open {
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
            model.update(cx, |model, cx| {
                model.session_mut().close_document(doc);
                cx.notify();
            });
            if was_dirty && let Some((root, path)) = identity {
                self.clear_recovery_path(doc, root, path, cx);
            }
        }
        self.retarget(window, cx);
        cx.notify();
    }

    fn tab_pane(&self, doc: DocumentId) -> Option<usize> {
        let open = self.open.as_ref()?;
        if open.active().tabs.contains(doc) {
            Some(open.active_pane)
        } else {
            open.panes.iter().position(|pane| pane.tabs.contains(doc))
        }
    }

    /// Runs `then` once no document has unsaved edits: immediately when none
    /// has, otherwise after the user chose to save or discard them. Cancelling
    /// the question drops `then`.
    pub(crate) fn guard_dirty(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: Continuation,
    ) {
        let dirty = self.dirty_documents(cx);
        if dirty.is_empty() {
            then(self, window, cx);
            return;
        }
        let names: Vec<String> = dirty.into_iter().map(|(_, name)| name).collect();
        let title = crate::i18n::tr("documents.unsaved");
        let save_all = crate::i18n::tr("documents.save_all").to_string();
        let discard = crate::i18n::tr("documents.discard").to_string();
        let cancel = crate::i18n::tr("documents.cancel").to_string();
        let answer = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(&names.join(", ")),
            &[save_all.as_str(), discard.as_str(), cancel.as_str()],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(choice) = answer.await else { return };
            this.update_in(cx, |this, window, cx| match choice {
                0 if this.save_all(window, cx) => then(this, window, cx),
                1 => {
                    this.discard_dirty_recovery(cx);
                    then(this, window, cx);
                }
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Queues removal of the crash drafts of every document with unsaved
    /// edits, which the user just chose to discard. Their identities are
    /// taken now, while the documents are still open, so a quit, a closed
    /// window or a replaced workspace cannot lose them; the writer drains the
    /// queue in order, also on exit.
    fn discard_dirty_recovery(&mut self, cx: &mut Context<Self>) {
        let Some(model) = self.model().cloned() else {
            return;
        };
        let identities: Vec<_> = {
            let model = model.read(cx);
            let root = model.session().root().to_path_buf();
            self.dirty_documents(cx)
                .into_iter()
                .filter_map(|(doc, _)| {
                    let path = model.session().document_path(doc)?.clone();
                    Some((doc, root.clone(), path))
                })
                .collect()
        };
        for (doc, root, path) in identities {
            self.clear_recovery_path(doc, root, path, cx);
        }
    }

    /// The window's close button: lets the window close when nothing is
    /// unsaved, otherwise asks and closes it later.
    pub(crate) fn confirm_window_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.closing || self.dirty_documents(cx).is_empty() {
            return true;
        }
        self.guard_dirty(
            window,
            cx,
            Box::new(|this, window, _| {
                this.closing = true;
                window.remove_window();
            }),
        );
        false
    }

    /// Quits the application after asking about unsaved documents.
    pub fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.guard_dirty(window, cx, Box::new(|_, _, cx| super::quit::exit(cx)));
    }

    /// Asks for a folder and opens it, after asking about unsaved documents.
    pub fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::i18n::tr("shell.open_folder_title")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(root) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.guard_dirty(
                    window,
                    cx,
                    Box::new(move |this, window, cx| {
                        if let Err(error) = this.open_folder(&root, window, cx) {
                            this.report(
                                crate::i18n::text(
                                    "documents.cannot_open_folder",
                                    &[("error".to_owned(), error.to_string())],
                                    &format!("Cannot open the folder: {error}"),
                                ),
                                cx,
                            );
                        }
                    }),
                );
            })
            .ok();
        })
        .detach();
    }
}
