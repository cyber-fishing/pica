//! Launch/session mode transitions (Welcome / Quick Note / Single-File / Workspace),
//! standalone note migration, and multi-pane dock tab operations.

mod dock_tabs;
mod move_note;
mod panes;
mod session_modes;

pub(in crate::workbench_host) use self::dock_tabs::{
    DocumentClose, close_document_in_slot, close_split_pane_unchecked, close_tab_in_slot_unchecked,
    is_document_last_pane_if_slot_closed, sync_tracked_task, take_tracked_task,
};
pub(crate) use self::dock_tabs::{
    activate_pane_digit, attach_document_in_slot, close_many_tabs_guarded, close_pane_tab_guarded,
    close_split_pane_guarded, close_tab_context_menu, cycle_active_pane_tab, handle_pane_file_drop,
    keep_preview_tab, open_export_for_document, open_tab_context_menu, rebase_renamed_path,
    reorder_tab_before,
};
#[cfg(test)]
pub(crate) use self::move_note::confirm_move_to_workspace_with_hook;
pub(crate) use self::move_note::{
    MoveToWorkspaceModal, confirm_move_to_workspace, open_move_to_workspace_modal,
};
pub(crate) use self::panes::{move_tab, split_tab_right};
#[cfg(test)]
pub(crate) use self::session_modes::save_document_as_path;
pub(in crate::workbench_host) use self::session_modes::{
    cleanup_untouched_quick_note, cleanup_untouched_quick_note_for_doc, read_head_utf8,
    resolve_active_inbox_dir, write_copy_file,
};
pub(crate) use self::session_modes::{
    create_quick_blank_note_in_workspace, dispatch_inbox_action, open_recent_path,
    open_save_as_dialog, open_single_file_mode, promote_single_file_to_workspace,
    refresh_inbox_panel, scan_workspace_recent_markdown_notes, schedule_empty_stage_recent_notes,
    show_workspace_launcher, start_quick_note, sync_window_title,
};
