//! Owning the editors of the open panes and reacting to what they announce.

use gpui::{AppContext, Context, Entity, Window};
use pica_workspace::DocumentId;

use super::{PdfId, ShellError, WorkbenchView};
use crate::components::{ToastKind, toast_with_action};
use crate::editor::{EditorEvent, EditorView};
use crate::i18n;
use crate::pdf::{PdfEvent, PdfView};

impl WorkbenchView {
    /// Opens an editor for `doc` in the active pane and listens to it until
    /// the editor is dropped. Each pane owns a distinct session `PaneId`.
    pub(super) fn attach_editor(
        &mut self,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let pane = self
            .open
            .as_ref()
            .ok_or(ShellError::NoWorkspace)?
            .active_pane;
        self.attach_editor_in(pane, doc, window, cx)
    }

    pub(super) fn attach_editor_in(
        &mut self,
        pane: usize,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        if open
            .panes
            .get(pane)
            .is_some_and(|pane| pane.editors.contains_key(&doc))
        {
            return Ok(());
        }
        let source = open
            .panes
            .iter()
            .filter_map(|pane| pane.editors.get(&doc))
            .next()
            .cloned();
        let shared_map = source
            .as_ref()
            .and_then(|editor| editor.read(cx).display_map_for_new_pane());
        let editor = match source {
            Some(source) => {
                let pane = source.read(cx).pane_id();
                EditorView::open_split(&open.model, doc, pane, window, cx)?
            }
            None => EditorView::open(&open.model, doc, window, cx)?,
        };
        let tasks = open.status.read(cx).tasks().downgrade();
        editor.update(cx, |editor, _| {
            editor.task_center = Some(tasks);
            if let Some(map) = shared_map {
                editor.adopt_display_map(map);
            }
        });
        let subscription = cx.subscribe_in(
            &editor,
            window,
            |this, editor, event: &EditorEvent, window, cx| {
                this.on_editor_event(editor, event, window, cx);
            },
        );
        if let Some(open) = self.open.as_mut() {
            let pane = &mut open.panes[pane];
            pane.editors.insert(doc, editor);
            pane.editor_events.insert(doc, subscription);
        }
        Ok(())
    }

    /// Opens an independent PDF view in `pane` and follows its page changes.
    pub(super) fn attach_pdf_in(
        &mut self,
        pane: usize,
        id: PdfId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        crate::pdf::require_reader(cx)?;
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        if open
            .panes
            .get(pane)
            .is_some_and(|pane| pane.pdfs.contains_key(&id))
        {
            return Ok(());
        }
        let path = open
            .pdf_paths
            .iter()
            .find_map(|(path, candidate)| (*candidate == id).then_some(path.clone()))
            .ok_or_else(|| ShellError::Path {
                path: std::path::PathBuf::from("<unknown PDF>"),
                reason: "the PDF is not registered in this workspace".to_owned(),
            })?;
        let root = open.model.read(cx).session().root().to_path_buf();
        let tasks = open
            .model
            .read(cx)
            .task_center()
            .map(|tasks| tasks.downgrade());
        let pdf = cx.new(|cx| PdfView::open_with_tasks(&root, path, tasks, cx));
        let subscription = cx.subscribe_in(&pdf, window, |this, pdf, event: &PdfEvent, _, cx| {
            match event {
                PdfEvent::Changed => {}
                PdfEvent::Jumped { from } => this.note_pdf_jump(pdf, *from, cx),
                PdfEvent::OpenUrl(uri) => this.open_pdf_uri(uri, cx),
            }
            if this.active_pdf() == Some(pdf)
                && let Some(open) = this.open.as_ref()
            {
                open.status.update(cx, |status, cx| status.refresh(cx));
            }
        });
        if let Some(open) = self.open.as_mut() {
            let pane = &mut open.panes[pane];
            pane.pdfs.insert(id, pdf);
            pane.pdf_events.insert(id, subscription);
        }
        Ok(())
    }

    /// The reaction to one editor event. The tab's dirty dot, the window title
    /// and the outline follow the workspace model, which every text change
    /// goes through; what only the editor knows is its caret.
    fn on_editor_event(
        &mut self,
        editor: &Entity<EditorView>,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Edited | EditorEvent::SelectionChanged => {
                if matches!(event, EditorEvent::SelectionChanged) {
                    self.note_caret_moved(editor, cx);
                }
                if self.active_editor() == Some(editor)
                    && let Some(open) = self.open.as_ref()
                {
                    open.status.update(cx, |status, cx| status.refresh(cx));
                }
            }
            EditorEvent::OperationFailed { message } | EditorEvent::Notice { message } => {
                self.report(message.clone(), cx);
            }
            EditorEvent::ImportStarted { cancel } => {
                let cancel = cancel.clone();
                toast_with_action(
                    window,
                    cx,
                    ToastKind::Info,
                    i18n::tr("editor.importing_large"),
                    i18n::tr("editor.cancel_import"),
                    move |_, _| cancel.cancel(),
                );
            }
            EditorEvent::LinkActivated { destination } => {
                if let Some(pane) = self.pane_of_editor(editor) {
                    open_link_from_pane(self, pane, destination, window, cx);
                }
            }
            EditorEvent::FilesDropped { paths } => {
                if let Some(pane) = self.pane_of_editor(editor) {
                    self.open_external_paths(paths, pane, window, cx);
                }
            }
        }
    }

    /// The index of the pane that holds `editor`.
    fn pane_of_editor(&self, editor: &Entity<EditorView>) -> Option<usize> {
        self.open
            .as_ref()?
            .panes
            .iter()
            .position(|pane| pane.editors.values().any(|candidate| candidate == editor))
    }
}

fn open_link_from_pane(
    this: &mut WorkbenchView,
    pane: usize,
    destination: &str,
    window: &mut Window,
    cx: &mut Context<WorkbenchView>,
) {
    if let Some(open) = this.open.as_mut() {
        open.active_pane = pane;
    }
    this.retarget_panels(cx);
    this.open_link(destination, window, cx);
}
