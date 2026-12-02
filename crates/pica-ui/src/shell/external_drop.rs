//! Finder files dropped on a pane body, or on a plain-source document, that
//! has no Markdown editor to take them: workspace files open through the shared resource router, anything
//! else is reported, so the drop is never silently ignored.

use std::path::{Path, PathBuf};

use gpui::{Context, Window};
use pica_workspace::WorkspacePath;

use super::WorkbenchView;
use super::split::TabSlot;
use crate::i18n;

impl WorkbenchView {
    /// Opens every dropped regular file that lies inside the workspace in the
    /// pane `pane_id`, one tab each, in drop order.
    pub(super) fn open_external_paths(
        &mut self,
        paths: &[PathBuf],
        pane_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.open.as_ref().and_then(|open| open.pane_index(pane_id)) else {
            return;
        };
        for path in paths {
            match self.workspace_file(path, cx) {
                Some(target) => {
                    self.open_dropped_file(&target, pane, TabSlot::AfterActive, window, cx)
                }
                None => self.report_skipped_drop(path, cx),
            }
        }
    }

    fn workspace_file(&self, path: &Path, cx: &Context<Self>) -> Option<WorkspacePath> {
        if !path.is_file() {
            return None;
        }
        let session = self.open.as_ref()?.model.read(cx).session();
        session.resolve(path.to_str()?).ok()
    }

    fn report_skipped_drop(&mut self, path: &Path, cx: &mut Context<Self>) {
        let name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let message = i18n::text(
            "editor_drop.skipped",
            &[("name".to_owned(), name.clone())],
            &format!("{name} is not a file inside the workspace; skipped."),
        );
        self.report(message.to_string(), cx);
    }
}
