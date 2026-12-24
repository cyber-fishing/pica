//! Markdown link following, session persistence, disk conflict resolution, and crash recovery.

mod attach_capture;
#[cfg(test)]
mod conflict_tests;
mod dirty_guard;
mod navigation;
mod reconcile;
mod reopen;
mod restore;

pub(in crate::workbench_host) use self::reopen::{
    ReopenText, capture_closed_tab, reopen_closed_tab,
};

#[allow(unused_imports)]
pub(crate) use self::attach_capture::{
    capture_session_state, flush_session_async, flush_session_now, mark_session_dirty,
    schedule_window_frame_save,
};
#[allow(unused_imports)]
pub(super) use self::attach_capture::{
    finish_attaching_markdown_doc, finish_attaching_restored_markdown_doc,
};
#[allow(unused_imports)]
pub(super) use self::dirty_guard::{
    close_document_cleanly, execute_pending_dirty_action, release_document,
};
#[allow(unused_imports)]
pub(crate) use self::dirty_guard::{request_dirty_guarded_action, resolve_unsaved_prompt};
#[allow(unused_imports)]
pub(crate) use self::navigation::{
    activate_pane_tab, capture_outgoing_doc_scroll, close_pane_tab, cycle_embedded_media_player,
    default_markdown_projection, follow_document_link, restore_after_tool,
    restore_incoming_doc_scroll, restore_shown_pane_scroll, sync_active_surface_from_dock,
};
#[allow(unused_imports)]
pub(super) use self::navigation::{jump_active_document_to_heading, open_heading};

pub(in crate::workbench_host) const fn projection_from_view_mode(
    mode: pica_settings::MarkdownViewMode,
) -> pica_editor::ProjectionPolicy {
    match mode {
        pica_settings::MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
        pica_settings::MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
        pica_settings::MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
    }
}

pub(super) const fn view_mode_from_projection(
    policy: pica_editor::ProjectionPolicy,
) -> pica_settings::MarkdownViewMode {
    match policy {
        pica_editor::ProjectionPolicy::LiveWysiwyg => pica_settings::MarkdownViewMode::Live,
        pica_editor::ProjectionPolicy::RawSource => pica_settings::MarkdownViewMode::Source,
        pica_editor::ProjectionPolicy::Reading => pica_settings::MarkdownViewMode::Reading,
    }
}
pub(crate) use self::reconcile::{
    compare_recovery_draft, confirm_discard_recovery_draft, hide_conflict_banner,
    load_disk_for_conflict, reconcile_open_documents, reconcile_open_documents_for_changes,
    request_discard_recovery_draft, restore_recovery_draft,
};
#[allow(unused_imports)]
pub(super) use self::reconcile::{load_compared_disk_version, poll_disk_backup};
#[allow(unused_imports)]
pub(crate) use self::restore::{
    apply_restored_text_position, notify_windows_doc_reloaded, restore_session_state,
    snap_restored_offset,
};
#[allow(unused_imports)]
pub(super) use self::restore::{report_restore_open_error, restore_session_state_skipping};

#[cfg(test)]
#[allow(unused_imports)]
use {
    self::attach_capture::*,
    self::dirty_guard::*,
    self::navigation::*,
    self::reconcile::*,
    self::restore::*,
    super::{commands_nav::*, ipc_save::*, mode_dock::*, poll::*, subsystems_dispatch::*, *},
};

#[cfg(test)]
#[path = "../session_recovery_tests.rs"]
mod tests;
