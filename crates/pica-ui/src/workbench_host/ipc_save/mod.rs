//! Save feedback, CLI/IPC control-plane command execution, and inline review actions.

mod cli_proposals;
mod cli_router;
mod cli_ui;
mod cli_ui_copilot;
mod inline_review;
mod inline_review_flow;
mod save_effects;

use pica_editor::ProjectionPolicy;
use pica_settings::ThemeSetting;
use pica_workspace::DocumentId;

use crate::state::{WindowState, WorkbenchState};
use crate::workbench_host::ActiveSurface;

#[cfg(test)]
pub(crate) use self::cli_router::handle_cli_command;
pub(crate) use self::cli_router::{
    handle_cli_command_tracked, handle_zero_redraw_probe, is_zero_redraw_probe_command,
    read_only_status_snapshot,
};
pub(crate) use self::cli_ui_copilot::execute_confirmed_copilot_action;
pub(in crate::workbench_host) use self::inline_review::sync_windows_after_inline_review;
pub(crate) use self::inline_review::{
    inline_review_decide_proposal_edit, inline_review_navigate, inline_review_set_mode_and_center,
    inline_review_toggle_overflow, inline_review_toggle_source_mode,
    inline_review_toggle_unchanged, invalidate_tracked_dependents,
};
#[cfg(test)]
pub(crate) use self::inline_review::{
    inline_review_keep_all, inline_review_merge_cow_branches, inline_review_resolve_conflict,
};
pub(crate) use self::inline_review_flow::{
    inline_review_decide_active_and_advance, inline_review_decide_all_unified,
    inline_review_decide_file_unified, inline_review_decide_proposal_and_advance,
    inline_review_exit_nav_focus, inline_review_focus_target, inline_review_jump_to_file,
    inline_review_keep_hunks_and_advance, inline_review_resolve_conflict_and_advance,
    inline_review_revert_hunks_and_advance, inline_review_toggle_compare_expanded,
};
pub(in crate::workbench_host) use self::save_effects::media_collect_completion_toast;
pub(crate) use self::save_effects::{
    drain_live_workspace_effects, open_backup_section, save_active_document_with_feedback,
};

pub(super) type CliResult = Result<serde_json::Value, (String, String)>;

pub(super) fn cli_err(code: &str, msg: impl Into<String>) -> (String, String) {
    (code.to_owned(), msg.into())
}

pub(super) fn opt_str<'a>(args: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(serde_json::Value::as_str)
}

pub(super) fn opt_bool(args: &serde_json::Value, key: &str) -> bool {
    args.get(key)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

pub(super) fn req_u64(
    args: &serde_json::Value,
    key: &str,
    cmd: &str,
) -> Result<u64, (String, String)> {
    args.get(key)
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| {
            cli_err(
                "invalid_argument",
                format!("{cmd} requires numeric `{key}`"),
            )
        })
}

pub(super) fn resolve_open_doc(
    state: &WorkbenchState,
    rel: &str,
) -> Result<DocumentId, (String, String)> {
    let resolved = state
        .workspace
        .resolve(rel)
        .map_err(|err| cli_err("invalid_path", err.to_string()))?;
    state
        .workspace
        .find_open(&resolved)
        .ok_or_else(|| cli_err("not_open", format!("document is not open: {rel}")))
}

pub(super) fn active_surface_slug(surface: &ActiveSurface) -> String {
    match surface {
        ActiveSurface::Document => "document".to_owned(),
        ActiveSurface::FolderBrowser => "folders".to_owned(),
        ActiveSurface::Pdf(p) => format!("pdf:{p}"),
        ActiveSurface::Resource(p) => format!("resource:{p}"),
        ActiveSurface::Problems => "problems".to_owned(),
        ActiveSurface::Tasks => "tasks".to_owned(),
        ActiveSurface::Review => "review".to_owned(),
        ActiveSurface::Artifacts => "artifacts".to_owned(),
        ActiveSurface::Settings => "settings".to_owned(),
        ActiveSurface::SyntaxStudio => "syntax_studio".to_owned(),
    }
}

pub(super) const fn projection_slug(policy: ProjectionPolicy) -> &'static str {
    match policy {
        ProjectionPolicy::LiveWysiwyg => "live",
        ProjectionPolicy::RawSource => "raw",
        ProjectionPolicy::Reading => "reading",
    }
}

pub(super) const fn theme_slug(theme: ThemeSetting) -> &'static str {
    match theme {
        ThemeSetting::System => "system",
        ThemeSetting::Light => "light",
        ThemeSetting::Dark => "dark",
    }
}

pub(super) fn active_doc_projection(
    state: &WorkbenchState,
    window: &WindowState,
    doc_id: DocumentId,
) -> Option<&'static str> {
    let pid = window.active_pane_id(doc_id)?;
    let pane = state.workspace.document(doc_id)?.pane(pid)?;
    Some(projection_slug(pane.projection()))
}
