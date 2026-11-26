//! The tree follows the active file: its folders open, its row is selected
//! and scrolled into view, and nothing else about the tree changes.

use gpui::{Context, ScrollStrategy};
use pica_workspace::WorkspacePath;

use super::FilesPanel;

impl FilesPanel {
    /// Reveals `path` (the file of the active tab) in the tree and selects
    /// it. Folders the user opened stay open and focus stays where it is.
    pub fn follow(&mut self, path: Option<&WorkspacePath>, cx: &mut Context<Self>) {
        let Some(path) = path else {
            return;
        };
        let Some(index) = self.tree.reveal(path, self.model.read(cx).session()) else {
            return;
        };
        self.selected_kind = self.tree.rows().get(index).map(|row| row.entry.kind);
        self.selected = Some(path.clone());
        self.scroll_handle
            .scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }
}
