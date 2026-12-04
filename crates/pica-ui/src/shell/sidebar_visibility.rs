//! Tells the derived panels whether they are on screen, so hidden ones skip
//! rebuilds until shown. Review and Problems are main-pane pages, not sidebars.

use gpui::Context;

use super::{PaneTab, WorkbenchView};
use crate::sidebar::SidebarPanel;

impl WorkbenchView {
    /// Applies sidebar visibility to Outline/Git and main-pane visibility to
    /// Review/Problems. A page in a split pane refreshes even when its pane is
    /// not the keyboard-active one.
    pub(super) fn sync_panel_visibility(&self, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let shown = |panel: SidebarPanel| {
            panel.available(cx) && !self.layout.sidebar_collapsed && open.panel == panel
        };
        let page_shown = |tab| {
            open.panes
                .iter()
                .any(|pane| pane.all_tabs.active() == Some(tab))
        };
        let outline = shown(SidebarPanel::Outline);
        let problems = page_shown(PaneTab::Problems);
        let review = SidebarPanel::Review.available(cx) && page_shown(PaneTab::Review);
        let git = shown(SidebarPanel::Git);
        let publish = shown(SidebarPanel::Publish);
        open.folders.update(cx, |browser, cx| {
            browser.set_visible(page_shown(PaneTab::Folders), cx)
        });
        open.outline
            .update(cx, |panel, cx| panel.set_visible(outline, cx));
        open.problems
            .update(cx, |panel, cx| panel.set_visible(problems, cx));
        open.review
            .update(cx, |panel, cx| panel.set_visible(review, cx));
        open.git.update(cx, |panel, cx| panel.set_visible(git, cx));
        open.publish
            .update(cx, |panel, cx| panel.set_visible(publish, cx));
    }
}
