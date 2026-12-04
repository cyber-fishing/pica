//! The "Hide/Show Current Document on Website" command (#231): the same toggle
//! as the Files context menu, for the document of the active tab.

use gpui::{Context, Window};
use pica_workspace::EntryKind;

use super::WorkbenchView;

impl WorkbenchView {
    /// Toggles the standard draft field of the active document. The editor
    /// reports malformed or ambiguous metadata through its ordinary event.
    pub(super) fn toggle_active_draft(&mut self, cx: &mut Context<Self>) {
        if !super::desktop_plugins::WORKSPACE_TOOLS.enabled(cx) {
            return;
        }
        let Some(editor) = self.active_editor().cloned() else {
            return;
        };
        editor.update(cx, |editor, cx| {
            let _ = editor.toggle_draft(cx);
        });
    }

    /// Hides the active document from the website, or shows it again.
    pub(super) fn toggle_active_site_visibility(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !super::site_publish::PLUGIN.enabled(cx) {
            return;
        }
        let (Some(open), Some(document)) = (&self.open, self.active_document()) else {
            return;
        };
        let Some(path) = open
            .model
            .read(cx)
            .session()
            .document_path(document)
            .cloned()
        else {
            return;
        };
        let files = open.files.clone();
        files.update(cx, |files, cx| {
            files.toggle_site_visibility(&path, EntryKind::Markdown, window, cx);
        });
    }
}
