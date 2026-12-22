//! Media import, problems/review/sync/publish/status/location/comment dispatchers,
//! and deferred startup (`on_app_ready`).

mod comments;
mod location_doc;
mod media_and_startup;
mod panels;
mod status;

pub(crate) use self::comments::{
    dispatch_comment_action, start_new_comment_from_selection, toggle_comments_inspector,
};
pub(crate) use self::location_doc::{
    dismiss_doc_flash, dispatch_comparison_resolution, dispatch_location_action,
    format_active_document_with_feedback, open_location_siblings_popover,
};
pub(crate) use self::media_and_startup::{
    handle_editor_file_drop, on_app_ready, open_disk_comparison_for, open_insert_media_dialog,
};
pub(in crate::workbench_host) use self::media_and_startup::{
    open_export_for_active, open_github_manager, open_publish_wizard,
    return_to_launcher_if_standalone_empty, show_disk_comparison, start_async_session_restore,
    start_github_docs_publish, start_site_export,
};
pub(crate) use self::panels::{
    dispatch_artifact_command, dispatch_feishu_action, dispatch_feishu_command,
    dispatch_github_action, dispatch_problems_command, dispatch_publish_action,
    dispatch_review_command, dispatch_sync_action,
};
pub(crate) use self::status::{dispatch_result_action, dispatch_status_action};
