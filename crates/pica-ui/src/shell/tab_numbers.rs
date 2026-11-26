//! Activating a tab by its position: Cmd-1 to Cmd-8 pick the Nth tab of the
//! active pane and Cmd-9 the last one.

use gpui::{Context, Window};

use super::WorkbenchView;

/// The tab at zero-based `index`, or the last tab when `index` is `None`.
fn tab_at<T: Copy>(tabs: &[T], index: Option<usize>) -> Option<T> {
    match index {
        Some(index) => tabs.get(index).copied(),
        None => tabs.last().copied(),
    }
}

impl WorkbenchView {
    /// Activates the tab at zero-based `index` of the active pane, or its last
    /// tab for `None`. A position past the last tab does nothing.
    pub fn activate_tab_at(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let pane = open.active_mut();
        let Some(tab) = tab_at(pane.all_tabs.tabs(), index) else {
            return;
        };
        pane.all_tabs.activate(tab);
        pane.sync_markdown_active();
        self.retarget(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_from_zero_and_none_is_the_last_tab() {
        let tabs = [10, 20, 30];
        assert_eq!(tab_at(&tabs, Some(0)), Some(10));
        assert_eq!(tab_at(&tabs, Some(2)), Some(30));
        assert_eq!(tab_at(&tabs, Some(3)), None);
        assert_eq!(tab_at(&tabs, None), Some(30));
        assert_eq!(tab_at::<u8>(&[], None), None);
    }
}
