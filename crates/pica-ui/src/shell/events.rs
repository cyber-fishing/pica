//! Owning the editors of the open panes and reacting to what they announce.

use gpui::{AppContext, Context, Entity, Window};
use pica_workspace::DocumentId;

use super::{PdfId, ShellError, WorkbenchView};
use crate::editor::{EditorEvent, EditorView};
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
        if let Some(map) = shared_map {
            editor.update(cx, |editor, _| editor.adopt_display_map(map));
        }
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
        let pdf = cx.new(|cx| PdfView::open(&root, path, window, cx));
        let subscription = cx.subscribe_in(&pdf, window, |this, pdf, _: &PdfEvent, _, cx| {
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

    /// Forgets every editor of `doc` and releases their panes in the shared
    /// document. Returns whether any dropped editor had keyboard focus.
    pub(super) fn drop_editor(
        &mut self,
        doc: DocumentId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(open) = self.open.as_mut() else {
            return false;
        };
        let model = open.model.clone();
        let editors: Vec<_> = open
            .panes
            .iter_mut()
            .filter_map(|pane| {
                pane.editor_events.remove(&doc);
                pane.editors.remove(&doc)
            })
            .collect();
        let mut focused = false;
        for editor in editors {
            let view = editor.read(cx);
            let pane = view.pane_id();
            focused |= view.focus().is_focused(window);
            model.update(cx, |model, _| {
                model.configure_document(doc, |document| document.detach_pane(pane));
            });
        }
        focused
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
                if self.active_editor() == Some(editor) {
                    if let Some(open) = self.open.as_ref() {
                        open.status.update(cx, |status, cx| status.refresh(cx));
                    }
                }
            }
            EditorEvent::OperationFailed { message } | EditorEvent::Notice { message } => {
                self.report(message.clone(), cx);
            }
            EditorEvent::LinkActivated { destination } => {
                if let Some(pane) = self.open.as_ref().and_then(|open| {
                    open.panes
                        .iter()
                        .position(|pane| pane.editors.values().any(|candidate| candidate == editor))
                }) {
                    open_link_from_pane(self, pane, destination, window, cx);
                }
            }
        }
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
