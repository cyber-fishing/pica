//! Native/in-window menu snapshots, workspace path opening, and command/panel dispatchers.

mod bookmarks_fold;
mod command_effect;
mod menu_dispatch;
mod menu_snapshot;
mod navigation;
mod panel_actions;

pub(crate) use self::bookmarks_fold::{
    dispatch_bookmark_ui_action, resolved_bookmarks_for_doc, toggle_bookmarks_popover,
    unfold_enclosing_at_offset,
};
#[cfg(test)]
pub(crate) use self::bookmarks_fold::{
    step_bookmark, toggle_current_section_fold, toggle_line_bookmark,
};
pub(crate) use self::command_effect::dispatch_command_effect;
#[cfg(test)]
pub(crate) use self::command_effect::toggle_agent_read_only;
pub(crate) use self::menu_dispatch::{dispatch_action_id, dispatch_menu_command};
pub(crate) use self::menu_snapshot::{
    build_menu_snapshot, menu_snapshot_signature, sync_native_menu,
};
#[cfg(test)]
pub(in crate::workbench_host) use self::navigation::navigate_to_place;
pub(crate) use self::navigation::{
    open_folder_browser_mode, open_review_center_overview, open_source_text_path,
    open_workspace_path, open_workspace_path_interactive, select_sidebar_tab,
};
pub(in crate::workbench_host) use self::navigation::{
    open_singleton_surface, open_workspace_path_inner, record_current_nav_place,
};
pub(crate) use self::panel_actions::{
    dispatch_files_action, dispatch_folder_action, dispatch_pdf_action, dispatch_quick_open_action,
    dispatch_resource_action,
};
