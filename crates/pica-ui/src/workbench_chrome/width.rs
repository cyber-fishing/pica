//! Width shared by the canvas, hit testing, and virtualized document.
use super::*;
pub(crate) fn estimated_pane_width(
    window: &crate::state::WindowState,
    pane_slot: Option<crate::dock::PaneSlotId>,
) -> f32 {
    let inspector_w = right_inspector_width(window);
    let activity_w = if actions::activity_visible(window) {
        42.0
    } else {
        0.0
    };
    let sidebar_w = if window.settings_panel.is_open() {
        if window.settings_panel.show_files {
            window.sub.sidebar_width
        } else {
            0.
        }
    } else if window.sub.session_mode.is_quick_note() {
        if window.sub.inbox_sidebar_collapsed || window.syntax_studio.is_open() {
            0.0
        } else {
            window.sub.inbox_sidebar_width
        }
    } else if window.syntax_studio.is_open()
        || actions::focused(window)
        || !window.sub.session_mode.is_workspace()
        || (window.sub.sidebar_collapsed && !window.search_open)
    {
        0.0
    } else {
        window.sub.sidebar_width
    };
    let total_main_w =
        (window.sub.viewport_width - activity_w - inspector_w - sidebar_w).max(240.0);
    window.sub.dock.slot_width(pane_slot, total_main_w)
}
