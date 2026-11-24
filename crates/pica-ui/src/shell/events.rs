//! Owning the editors of the open tabs and reacting to what they announce.

use gpui::{Context, Entity, Window};
use pica_workspace::DocumentId;

use super::{ShellError, WorkbenchView};
use crate::editor::{EditorEvent, EditorView};

impl WorkbenchView {
    /// Opens an editor for `doc`, an open document without one, and listens
    /// to it until [`WorkbenchView::drop_editor`].
    pub(super) fn attach_editor(
        &mut self,
        doc: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let editor = EditorView::open(&open.model, doc, window, cx)?;
        let subscription = cx.subscribe_in(
            &editor,
            window,
            |this, editor, event: &EditorEvent, window, cx| {
                this.on_editor_event(editor, event, window, cx);
            },
        );
        if let Some(open) = self.open.as_mut() {
            open.editors.insert(doc, editor);
            open.editor_events.insert(doc, subscription);
        }
        Ok(())
    }

    /// Forgets the editor of `doc` and releases its pane in the document.
    /// Returns whether the editor had the keyboard focus.
    pub(super) fn drop_editor(
        &mut self,
        doc: DocumentId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(open) = self.open.as_mut() else {
            return false;
        };
        open.editor_events.remove(&doc);
        let Some(editor) = open.editors.remove(&doc) else {
            return false;
        };
        let view = editor.read(cx);
        let (pane, focused) = (view.pane_id(), view.focus().is_focused(window));
        open.model.update(cx, |model, _| {
            model.configure_document(doc, |document| document.detach_pane(pane));
        });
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
            EditorEvent::LinkActivated { destination } => {
                self.open_link(destination, window, cx);
            }
        }
    }
}
