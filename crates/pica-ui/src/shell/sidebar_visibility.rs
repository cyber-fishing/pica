//! Tells the derived sidebar panels whether they are on screen, so hidden
//! ones skip their rebuilds until shown.

use gpui::Context;

use super::WorkbenchView;
use crate::sidebar::SidebarPanel;

impl WorkbenchView {
    /// Applies the current panel choice and sidebar collapse to the Outline,
    /// Problems, Review and Git panels. Call it after either changes.
    pub(super) fn sync_panel_visibility(&self, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let shown = |panel| !self.layout.sidebar_collapsed && open.panel == panel;
        let outline = shown(SidebarPanel::Outline);
        let problems = shown(SidebarPanel::Problems);
        let review = shown(SidebarPanel::Review);
        let git = shown(SidebarPanel::Git);
        open.outline
            .update(cx, |panel, cx| panel.set_visible(outline, cx));
        open.problems
            .update(cx, |panel, cx| panel.set_visible(problems, cx));
        open.review
            .update(cx, |panel, cx| panel.set_visible(review, cx));
        open.git.update(cx, |panel, cx| panel.set_visible(git, cx));
    }
}
