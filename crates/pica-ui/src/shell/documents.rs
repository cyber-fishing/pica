//! Opening, activating, saving and closing documents, and asking before
//! unsaved work is lost.

use std::ops::Range;

use gpui::{AppContext, Context, PathPromptOptions, PromptLevel, Window};
use pica_buffer::{BufferOffset, Selection, SelectionSet};
use pica_workspace::{DocumentId, WorkspacePath, WorkspaceSession};

use super::tab_ops::{PaneCloseTarget, SaveChoice};
use super::{NoticeDraft, NoticeKind, NoticeSeverity, PdfId, ShellError, WorkbenchView};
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

    /// Reports a persistent global warning or error without touching document
    /// failures already retained by the status bar.
    pub(crate) fn report_global(
        &mut self,
        kind: NoticeKind,
        severity: NoticeSeverity,
        message: impl Into<gpui::SharedString>,
        cx: &mut Context<Self>,
    ) {
        let message = message.into();
        match &self.open {
            Some(open) => open.status.update(cx, |status, cx| {
                status.show_global_notice(kind, severity, message, cx);
            }),
            None => {
                self.error = Some(message);
                cx.notify();
            }
        }
    }

    /// Retains one complete error under its document and operation identity.
    pub(crate) fn report_document(
        &mut self,
        doc: DocumentId,
        kind: NoticeKind,
        severity: NoticeSeverity,
        summary: String,
        detail: String,
        cx: &mut Context<Self>,
    ) {
        let path = self
            .open
            .as_ref()
            .and_then(|open| open.model.read(cx).session().document_path(doc))
            .map(|path| path.as_str().to_owned());
        match (&self.open, path) {
            (Some(open), Some(path)) => {
                open.status.update(cx, |status, cx| {
                    status.show_document_notice(
                        NoticeDraft::document(doc, kind, severity, path, summary, detail),
                        cx,
                    );
                });
            }
            (Some(open), None) => {
                // A queued recovery write can finish after its document closes.
                // Keep the failure visible instead of putting it in the empty-
                // workspace error slot, which an open workbench does not paint.
                open.status.update(cx, |status, cx| {
                    status.show_global_notice(kind, severity, summary, cx);
                });
            }
            (None, _) => {
                self.error = Some(summary.into());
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
        self.open_or_report_from(
            path,
            selection,
            super::resources::OpenSource::FileTree,
            window,
            cx,
        );
    }

    pub(crate) fn open_or_report_from(
        &mut self,
        path: &WorkspacePath,
        selection: Option<Range<BufferOffset>>,
        source: super::resources::OpenSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !path.is_markdown() && !path.is_pdf() {
            let Some(open) = self.open.as_ref() else {
                self.report(ShellError::NoWorkspace.to_string(), cx);
                return;
            };
            let pane = open.active_pane;
            if let Err(error) = self.open_resource_in_pane(
                pane,
                path,
                super::split::TabSlot::AfterActive,
                true,
                source,
                None,
                window,
                cx,
            ) {
                self.report_cannot_open(path, &error, cx);
            }
            return;
        }
        let outcome = if path.is_pdf() {
            self.open_pdf(path, window, cx)
        } else {
            let Some(pane) = self.active_pane_index() else {
                self.report(ShellError::NoWorkspace.to_string(), cx);
                return;
            };
            match self.open_staged(
                pane,
                path,
                super::staged_open::StagedIntent::Open(selection.clone()),
                window,
                cx,
            ) {
                // Opening in the background; it is noted when it finishes.
                Ok(true) => return,
                Ok(false) => self.open_file(path, selection, window, cx).map(|_| ()),
                Err(error) => Err(error),
            }
        };
        match outcome {
            Ok(()) => self.note_opened(path),
            Err(error) => self.report_cannot_open(path, &error, cx),
        }
    }

    /// Opens a Markdown file at the workspace-relative `path` in a tab
    /// (activating the tab it already has) and optionally selects `selection`.
    /// Generic source and media files use the asynchronous Resource Router;
    /// this synchronous `DocumentId` API deliberately rejects them.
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
        if !path.is_markdown() {
            return Err(ShellError::Path {
                path: path.as_str().into(),
                reason: "non-Markdown files require asynchronous resource classification"
                    .to_owned(),
            });
        }
        let arrived = self
            .current_location(cx)
            .is_none_or(|here| here.path != *path);
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let model = open.model.clone();
        let doc = model.update(cx, |model, _| model.session_mut().open_document(path))?;
        let pane = open.active_pane;
        if !open.panes[pane].editors.contains_key(&doc) {
            self.attach_editor(doc, window, cx)?;
        }
        self.keep_preview(pane, super::PaneTab::Document(doc), cx);
        self.activate_in_pane(pane, doc, window, cx);
        if let Some(range) = selection {
            self.select_opened(range, arrived, window, cx);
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
        crate::pdf::require_reader(cx)?;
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
        if let Some(id) = self
            .open
            .as_ref()
            .and_then(|open| open.pdf_paths.get(path))
            .copied()
        {
            self.keep_preview(pane, super::PaneTab::Pdf(id), cx);
        }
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
        let id = self.register_pdf(pane, path, cx)?;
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

    /// The identity of the PDF at `path`, registering it on first use.
    /// `pane` must exist.
    pub(super) fn register_pdf(
        &mut self,
        pane: usize,
        path: &WorkspacePath,
        cx: &gpui::App,
    ) -> Result<PdfId, ShellError> {
        crate::pdf::require_reader(cx)?;
        let open = self.open.as_mut().ok_or(ShellError::NoWorkspace)?;
        if pane >= open.panes.len() {
            return Err(ShellError::NoWorkspace);
        }
        if let Some(id) = open.pdf_paths.get(path) {
            return Ok(*id);
        }
        let id = PdfId(open.next_pdf_id);
        open.next_pdf_id = open.next_pdf_id.wrapping_add(1);
        open.pdf_paths.insert(path.clone(), id);
        Ok(id)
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
        let session = open.model.read(cx).session();
        let path = session.resolve(relative)?;
        if path.is_pdf() || path.is_markdown() {
            // Other files are checked by the resource router's classification.
            require_explicit_open(session, &path)?;
        }
        if path.is_pdf() {
            self.open_pdf(&path, window, cx)
        } else if path.is_markdown() {
            self.open_file(&path, None, window, cx).map(|_| ())
        } else {
            let pane = self
                .open
                .as_ref()
                .ok_or(ShellError::NoWorkspace)?
                .active_pane;
            self.open_resource_in_pane(
                pane,
                &path,
                super::split::TabSlot::AfterActive,
                true,
                super::resources::OpenSource::Ipc,
                None,
                window,
                cx,
            )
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
        let inside = self.open.as_ref().and_then(|open| {
            super::launch::file_within(open.model.read(cx).session().root(), &target)
        });
        if let Some(relative) = inside {
            self.open_named(&relative, window, cx)?;
            window.activate_window();
            return Ok(());
        }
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

    /// Retains a foreground IPC failure in Settings → MCP. With no workspace
    /// there is no model to retain it, so the empty workbench reports it.
    pub(crate) fn report_live_ipc_error(&mut self, message: &str, cx: &mut Context<Self>) {
        if let Some(open) = &self.open {
            open.model.update(cx, |model, cx| {
                model.report_live_error(message, cx);
            });
        } else {
            self.report(message, cx);
        }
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
        if !super::desktop_plugins::LIVE_MCP.enabled(cx) {
            return Err(ShellError::PluginDisabled(crate::i18n::tr(
                "settings.mcp_status_disabled",
            )));
        }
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
        agent: pica_mcp::LiveAgent,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<pica_mcp::LiveMessage, ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let model = open.model.clone();
        self.capture_live_editor(cx);
        let response = model.update(cx, |model, cx| {
            model.defer_live_session(session, agent, message, cx)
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
                .update(cx, |model, cx| model.end_live_session(session, cx));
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
        if self.active_editor().is_none()
            && self.active_pdf().is_none()
            && self.active_resource().is_none()
            && !self.settings_open()
            && !self.review_open()
            && !self.problems_open()
        {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// Activates a pane after a content click, preserving the focus granted by
    /// the clicked control. Editors and PDFs focus themselves on mouse down.
    pub(super) fn activate_pane_from_content(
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
        open.active_pane = pane;
        self.retarget_panels(cx);
        if self.active_editor().is_none()
            && self.active_pdf().is_none()
            && self.active_resource().is_none()
            && !self.settings_open()
            && !self.review_open()
            && !self.problems_open()
        {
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

    /// Activates an existing review/problems tab in `pane`, or opens the one
    /// window-level page in the active pane when it is not open yet.
    pub(super) fn activate_workspace_page_in_pane(
        &mut self,
        pane: usize,
        tab: super::PaneTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if pane < open.panes.len() && open.panes[pane].all_tabs.contains(tab) {
            open.active_pane = pane;
            open.panes[pane].all_tabs.activate(tab);
            self.retarget(window, cx);
        } else {
            self.open_workspace_page(tab, window, cx);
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
        } else if let Some(resource) = self.active_resource() {
            window.focus(&resource.read(cx).focus().clone(), cx);
        } else if self.settings_open() {
            let settings = self.settings.clone();
            settings.update(cx, |settings, cx| settings.focus(window, cx));
        } else if self.review_open()
            && let Some(open) = &self.open
        {
            open.review
                .update(cx, |review, cx| review.focus(window, cx));
        } else if self.problems_open()
            && let Some(open) = &self.open
        {
            open.problems
                .update(cx, |problems, cx| problems.focus(window, cx));
        } else if self.workspace_page_open(super::PaneTab::Folders)
            && let Some(open) = &self.open
        {
            open.folders
                .update(cx, |folders, cx| folders.focus(window, cx));
        }
    }

    /// Points the panels, the find bar and the status bar at the active tab,
    /// leaving the focus where it is.
    pub(super) fn retarget_panels(&mut self, cx: &mut Context<Self>) {
        self.sync_resource_visibility(cx);
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let active = open
            .active_document()
            .or_else(|| open.problems.read(cx).document());
        let editor = open.active_editor().cloned();
        let pdf = open.active_pdf().map(|(_, pdf)| pdf.clone());
        let resource = open.active_resource().map(|(_, resource)| resource.clone());
        let active_tab = open.active().all_tabs.active();
        let active_path = if active_tab == Some(super::PaneTab::Folders) {
            open.folders.read(cx).directory().cloned()
        } else {
            active_tab
                .and_then(|tab| self.tab_path(tab, cx))
                .or_else(|| {
                    active.and_then(|doc| open.model.read(cx).session().document_path(doc).cloned())
                })
        };
        open.files
            .update(cx, |files, cx| files.set_active(active_path, cx));
        open.outline
            .update(cx, |outline, cx| outline.set_document(active, cx));
        open.problems
            .update(cx, |problems, cx| problems.set_document(active, cx));
        open.find
            .update(cx, |find, cx| find.set_target(editor.clone(), cx));
        open.status.update(cx, |status, cx| {
            status.set_targets(editor, pdf, resource, cx)
        });
        self.sync_panel_visibility(cx);
        self.schedule_session_save(cx);
        self.on_active_tab_changed(cx);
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
        self.select_range(range, window, cx);
        self.note_jump(cx);
    }

    /// [`WorkbenchView::select_in_active`] without recording a place.
    pub(super) fn select_range(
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

    /// Shows a sidebar panel, or opens Review/Problems as a main-content page.
    pub fn show_panel(&mut self, panel: SidebarPanel, window: &mut Window, cx: &mut Context<Self>) {
        if !panel.available(cx) {
            return;
        }
        match panel {
            SidebarPanel::Review => {
                self.open_review(window, cx);
                return;
            }
            SidebarPanel::Problems => {
                self.open_problems(window, cx);
                return;
            }
            SidebarPanel::Files
            | SidebarPanel::Outline
            | SidebarPanel::Search
            | SidebarPanel::Git
            | SidebarPanel::Publish => {}
        }
        if self.layout.sidebar_collapsed {
            self.set_sidebar_collapsed(false, window, cx);
        }
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.panel = panel;
        self.sync_panel_visibility(cx);
        let Some(open) = self.open.as_ref() else {
            return;
        };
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

    /// The tabs whose shared document would have no visible editor elsewhere.
    pub(super) fn exclusive_documents(&self, cx: &gpui::App) -> Vec<DocumentId> {
        let Some(open) = self.open.as_ref() else {
            return Vec::new();
        };
        open.documents()
            .into_iter()
            .filter(|doc| {
                !Self::document_visible_in_another_window(self.entity_id, &open.model, *doc, cx)
            })
            .collect()
    }

    /// Releases buffers owned only by this window before dropping or replacing it.
    pub(super) fn release_exclusive_documents(&mut self, cx: &mut Context<Self>) {
        let docs = self.exclusive_documents(cx);
        if let Some(open) = &self.open {
            open.model.update(cx, |model, cx| {
                for doc in docs {
                    model.close_document(doc);
                }
                cx.notify();
            });
        }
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
        let Some(target) = PaneCloseTarget::capture(open, pane) else {
            return;
        };
        open.active_pane = pane;
        self.autosave_before_prompt(&[doc], cx);
        let Some(name) = self.unsaved_name(pane, doc, cx) else {
            self.close_tab_now(doc, window, cx);
            return;
        };
        self.hold_autosave(&[doc]);
        let answer = super::tab_ops::ask_save_changes(&name, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let choice = SaveChoice::from_answer(answer.await);
            this.update_in(cx, |this, window, cx| {
                let Some(open) = target.workspace(this) else {
                    return;
                };
                if let Some(pane) = open.pane_index(target.pane_id)
                    && open.panes[pane].tabs.contains(doc)
                {
                    match choice {
                        SaveChoice::Save if this.save(doc, window, cx) => {
                            this.close_tab_in_pane_now(pane, doc, window, cx)
                        }
                        SaveChoice::Discard => this.close_tab_in_pane_now(pane, doc, window, cx),
                        SaveChoice::Save | SaveChoice::Cancel => {}
                    }
                }
                this.release_autosave(&[doc], cx);
            })
            .ok();
        })
        .detach();
    }

    /// Retires all PDF views while retaining other tabs and their edits.
    pub(crate) fn close_pdf_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let tabs: Vec<_> = open
            .panes
            .iter()
            .flat_map(|pane| {
                pane.all_tabs.tabs().iter().filter_map(|tab| match tab {
                    super::PaneTab::Pdf(id) => Some((pane.id, *id)),
                    _ => None,
                })
            })
            .collect();
        for (pane, id) in tabs {
            if let Some(index) = self.open.as_ref().and_then(|open| open.pane_index(pane)) {
                self.close_pdf_in_pane(index, id, window, cx);
            }
        }
        if let Some(open) = &mut self.open {
            open.pdf_paths.clear();
        }
        cx.notify();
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
        let focused =
            open.active_pane == pane && target.all_tabs.active() == Some(super::PaneTab::Pdf(id));
        self.remember_closed(pane, super::PaneTab::Pdf(id), cx);
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let target = &mut open.panes[pane];
        target.close_pdf(id);
        target.pdfs.remove(&id);
        target.pdf_events.remove(&id);
        if focused {
            self.retarget(window, cx);
        } else {
            self.retarget_panels(cx);
        }
        self.close_pane_if_empty(pane, window, cx);
    }

    /// Closes the active tab, asking first when it has unsaved edits.
    pub fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let pane = open.active_pane;
        let active = open.active().all_tabs.active();
        self.cancel_tree_previews(pane, None, cx);
        match active {
            Some(super::PaneTab::Document(doc)) => self.close_tab(doc, window, cx),
            Some(super::PaneTab::Pdf(id)) => self.close_pdf_in_pane(pane, id, window, cx),
            Some(super::PaneTab::Resource(id)) => self.close_resource_in_pane(pane, id, window, cx),
            Some(super::PaneTab::Settings) => self.close_settings(window, cx),
            Some(
                tab @ (super::PaneTab::Review | super::PaneTab::Folders | super::PaneTab::Problems),
            ) => self.close_workspace_page(tab, window, cx),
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
        if open.panes.len() <= 1 {
            return;
        }
        let Some(target) = PaneCloseTarget::capture(open, pane) else {
            return;
        };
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
                    && !Self::document_visible_in_another_window(
                        self.entity_id,
                        &open.model,
                        *doc,
                        cx,
                    )
            })
            .collect();
        self.autosave_before_prompt(&unique, cx);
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
        self.hold_autosave(&documents);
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
            let choice = SaveChoice::from_answer(answer.await);
            let task = this
                .update_in(cx, |this, window, cx| {
                    let open = target.workspace(this)?;
                    let Some(pane) = open.pane_index(target.pane_id) else {
                        this.release_autosave(&documents, cx);
                        return None;
                    };
                    match choice {
                        SaveChoice::Save => {
                            return Some(this.save_documents(documents.clone(), cx));
                        }
                        SaveChoice::Discard => this.close_pane_now(pane, window, cx),
                        SaveChoice::Cancel => {}
                    }
                    this.release_autosave(&documents, cx);
                    None
                })
                .ok()
                .flatten();
            if let Some(task) = task {
                let saved = task.await == super::save_batch::BatchOutcome::Saved;
                let _ = this.update_in(cx, |this, window, cx| {
                    let Some(open) = target.workspace(this) else {
                        return;
                    };
                    let pane = open.pane_index(target.pane_id);
                    this.release_autosave(&documents, cx);
                    if saved && let Some(pane) = pane {
                        this.close_pane(pane, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn close_pane_now(
        &mut self,
        pane: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .open
            .as_ref()
            .is_none_or(|open| open.panes.len() <= 1 || pane >= open.panes.len())
        {
            return;
        }
        self.remember_pane_closed(pane, cx);
        let pane_id = self
            .open
            .as_ref()
            .and_then(|open| open.panes.get(pane))
            .map(|pane| pane.id);
        if let Some(pane_id) = pane_id {
            self.cancel_resource_opens_for_pane(pane_id, cx);
        }
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let focused = open.active_pane == pane;
        let removed = open.panes.remove(pane);
        if removed.all_tabs.contains(super::PaneTab::Settings) {
            let owner = self.settings.entity_id();
            self.settings_manager.update(cx, |manager, cx| {
                manager.cancel_preview(owner, cx);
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
            if !open.contains_document(*doc)
                && !Self::document_visible_in_another_window(self.entity_id, &model, *doc, cx)
            {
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
                    model.close_document(*doc);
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
        if focused {
            self.retarget(window, cx);
        } else {
            self.retarget_panels(cx);
        }
    }

    /// Closes a tab and, when no other pane shows it, its document.
    pub fn close_tab_now(&mut self, doc: DocumentId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self.tab_pane(doc) else {
            return;
        };
        self.close_tab_in_pane_now(pane, doc, window, cx);
    }

    /// Closes a tab, and the pane too when that was its last tab and other
    /// panes remain.
    pub(super) fn close_tab_in_pane_now(
        &mut self,
        pane: usize,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remember_closed(pane, super::PaneTab::Document(doc), cx);
        self.remove_tab_from_pane(pane, doc, window, cx);
        self.close_pane_if_empty(pane, window, cx);
    }

    /// Takes `doc` out of `pane`, closing the document when no other pane
    /// shows it. The pane stays, even when it ends up empty.
    pub(super) fn remove_tab_from_pane(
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
        let focused = open.active_pane == pane
            && target.all_tabs.active() == Some(super::PaneTab::Document(doc));
        target.close_document(doc);
        target.editors.remove(&doc);
        target.editor_events.remove(&doc);
        let still_open = open.contains_document(doc);
        let model = open.model.clone();
        if !still_open && !Self::document_visible_in_another_window(self.entity_id, &model, doc, cx)
        {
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
                model.close_document(doc);
                cx.notify();
            });
            if was_dirty && let Some((root, path)) = identity {
                self.clear_recovery_path(doc, root, path, cx);
            }
        }
        if focused {
            self.retarget(window, cx);
        } else {
            self.retarget_panels(cx);
        }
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
        let docs = self.exclusive_documents(cx);
        self.autosave_before_prompt(&docs, cx);
        let dirty = self
            .dirty_documents(cx)
            .into_iter()
            .filter(|(doc, _)| docs.contains(doc))
            .collect();
        self.ask_about_dirty(dirty, window, cx, then);
    }

    /// [`WorkbenchView::guard_dirty`] for callers that already autosaved.
    fn ask_about_dirty(
        &mut self,
        dirty: Vec<(DocumentId, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: Continuation,
    ) {
        if dirty.is_empty() {
            then(self, window, cx);
            return;
        }
        let held: Vec<DocumentId> = dirty.iter().map(|(doc, _)| *doc).collect();
        self.hold_autosave(&held);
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
        let model = self.model().map(gpui::Entity::downgrade);
        cx.spawn_in(window, async move |this, cx| {
            let choice = answer.await.unwrap_or(2);
            if choice != 0 {
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.model() != model.as_ref().and_then(gpui::WeakEntity::upgrade).as_ref() {
                        return;
                    }
                    this.release_autosave(&held, cx);
                    if choice == 1 {
                        this.discard_dirty_recovery(&held, cx);
                        then(this, window, cx);
                    }
                });
                return;
            }
            let task = this
                .update_in(cx, |this, _, cx| {
                    (this.model() == model.as_ref().and_then(gpui::WeakEntity::upgrade).as_ref())
                        .then(|| this.save_documents(held.clone(), cx))
                })
                .ok()
                .flatten();
            let Some(task) = task else { return };
            let saved = task.await == super::save_batch::BatchOutcome::Saved;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.model() != model.as_ref().and_then(gpui::WeakEntity::upgrade).as_ref() {
                    return;
                }
                this.release_autosave(&held, cx);
                if saved {
                    this.guard_dirty(window, cx, then);
                }
            });
        })
        .detach();
    }

    /// Queues removal of the crash drafts of every document with unsaved
    /// edits, which the user just chose to discard. Their identities are
    /// taken now, while the documents are still open, so a quit, a closed
    /// window or a replaced workspace cannot lose them; the writer drains the
    /// queue in order, also on exit.
    pub(super) fn discard_dirty_recovery(&mut self, docs: &[DocumentId], cx: &mut Context<Self>) {
        let Some(model) = self.model().cloned() else {
            return;
        };
        let identities: Vec<_> = {
            let model = model.read(cx);
            let root = model.session().root().to_path_buf();
            docs.iter()
                .copied()
                .filter_map(|doc| {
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
        self.save_session(cx);
        self.wait_for_all_writes(cx);
        let docs = self.exclusive_documents(cx);
        self.autosave_before_prompt(&docs, cx);
        let dirty: Vec<_> = self
            .dirty_documents(cx)
            .into_iter()
            .filter(|(doc, _)| docs.contains(doc))
            .collect();
        if self.closing || dirty.is_empty() {
            self.release_exclusive_documents(cx);
            self.hand_off_workspace_tasks(cx);
            return true;
        }
        self.ask_about_dirty(
            dirty,
            window,
            cx,
            Box::new(|this, window, cx| {
                this.closing = true;
                this.release_exclusive_documents(cx);
                this.hand_off_workspace_tasks(cx);
                window.remove_window();
            }),
        );
        false
    }

    /// Quits the application after asking about unsaved documents.
    pub fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if super::quit::other_workbenches(self.entity_id, cx).is_empty() {
            self.save_session(cx);
            self.guard_dirty(window, cx, Box::new(|_, _, cx| super::quit::exit(cx)));
            return;
        }
        let current = window.window_handle().window_id();
        gpui::App::defer(cx, move |cx| super::quit::quit_all(current, cx));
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
                        } else {
                            this.browse_empty_workspace(window, cx);
                        }
                    }),
                );
            })
            .ok();
        })
        .detach();
    }
}

/// Refuses a file that an explicit open may not reach: hidden, ignored, or
/// inside `.git` or a `.pica-*` directory, the rule a Markdown link follows.
/// A path that is not an existing file is left to the route that opens it,
/// which reports it as missing in its own words.
///
/// # Errors
///
/// [`ShellError::Hidden`] for such a file, or the workspace error when the
/// path cannot be checked, for example because it leaves the workspace.
pub(super) fn require_explicit_open(
    session: &WorkspaceSession,
    path: &WorkspacePath,
) -> Result<(), ShellError> {
    if !session.absolute(path).is_file() || session.is_explicit_open_target(path)? {
        Ok(())
    } else {
        Err(ShellError::Hidden { path: path.clone() })
    }
}
