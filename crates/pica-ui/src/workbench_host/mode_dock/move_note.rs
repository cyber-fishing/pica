//! Move an inbox or standalone note without saving through a failed preflight.

use std::path::PathBuf;

use pica_workspace::DocumentId;
use rune::Tx;

use super::session_modes::{
    refresh_inbox_panel, schedule_empty_stage_recent_notes, sync_window_title,
};
use crate::state::WorkbenchState;
use crate::workbench_host::session_recovery::close_document_cleanly;
use crate::workbench_host::{
    WindowSessionMode, open_workspace_path, open_workspace_path_interactive,
};

/// The selected destination stays visible until a different one is chosen.
#[derive(Clone, Debug)]
pub(crate) struct MoveToWorkspaceModal {
    /// Only this note can be moved by the confirmation button.
    pub(crate) document: DocumentId,
    /// Target workspace directory currently selected.
    pub(crate) target_workspace: Option<PathBuf>,
    /// Show all available folders instead of the edit form.
    pub(crate) choosing_target: bool,
    /// Optional workspace-relative subfolder (e.g. `notes/reading`).
    pub(crate) subfolder: rune::TextEdit,
    /// Target Markdown filename (auto-suggested from H1 heading).
    pub(crate) filename: rune::TextEdit,
    /// Whether to switch the window to the target workspace after migrating.
    pub(crate) open_target: bool,
    /// Inline validation or I/O error message, if any.
    pub(crate) error: Option<String>,
    /// Preflight blocking issues returned by `plan_note_handoff` before any mutation.
    pub(crate) blocking_issues: Vec<String>,
}

/// Opens the Move-to-Workspace modal for the active Quick Note or Single File.
pub(crate) fn open_move_to_workspace_modal(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    state.with_window_ctx(window_key, |ctx| {
        let Some(document) = ctx.window.active_document_id() else {
            return;
        };
        let Some(doc) = ctx.workspace.document(document) else {
            return;
        };
        let Some(path) = ctx.workspace.document_path(document) else {
            return;
        };
        let fallback_name = path.file_name();
        let extracted_title = pica_workspace::extract_markdown_title(
            &pica_workspace::markdown_preview_prefix(doc.text()),
        );
        let suggested =
            pica_workspace::suggest_note_filename(extracted_title.as_deref(), fallback_name);

        let current_root = ctx.workspace.root().to_path_buf();
        let default_target = ctx
            .window
            .sub
            .session_persistence
            .pinned_workspaces()
            .iter()
            .chain(
                ctx.window
                    .sub
                    .session_persistence
                    .app_state
                    .recent_workspaces()
                    .map(|e| &e.path),
            )
            .find(|p| p.is_dir() && **p != current_root)
            .cloned();

        ctx.prepare_modal_mount(
            crate::ui_layers::ActiveModalLayer::MoveToWorkspace,
            ctx.window.sub.move_to_workspace_modal.is_some(),
            Some(tx),
        );
        ctx.window.sub.move_to_workspace_modal = Some(MoveToWorkspaceModal {
            document,
            target_workspace: default_target,
            choosing_target: false,
            subfolder: rune::TextEdit::default(),
            filename: rune::TextEdit::new(suggested),
            open_target: true,
            error: None,
            blocking_issues: Vec::new(),
        });
    });
    tx.focus_when_shown("move-ws-filename", false);
}

fn set_move_modal_error(state: &mut WorkbenchState, window_key: &str, msg: String) {
    state.with_window_mut(window_key, |w| {
        if let Some(m) = w.sub.move_to_workspace_modal.as_mut() {
            m.error = Some(msg);
            m.blocking_issues.clear();
        }
    });
}

fn set_move_modal_blocking(
    state: &mut WorkbenchState,
    window_key: &str,
    summary: String,
    issues: Vec<String>,
) {
    state.with_window_mut(window_key, |w| {
        if let Some(m) = w.sub.move_to_workspace_modal.as_mut() {
            m.error = Some(summary);
            m.blocking_issues = issues;
        }
    });
}

/// Executes the confirmed Move-to-Workspace migration using the crash-safe
/// `Plan → Commit → Source Cleanup` handoff pipeline.
pub(crate) fn confirm_move_to_workspace(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    confirm_move_to_workspace_with_hook(state, window_key, None, tx);
}

pub(crate) fn confirm_move_to_workspace_with_hook(
    state: &mut WorkbenchState,
    window_key: &str,
    hook: Option<pica_workspace::HandoffStageHook<'_>>,
    tx: &mut Tx,
) {
    let Some((Some(modal), active_doc)) = state.with_window(window_key, |w| {
        (
            w.sub.move_to_workspace_modal.clone(),
            w.active_document_id(),
        )
    }) else {
        return;
    };
    if modal.choosing_target {
        return;
    }
    let Some(target_workspace) = modal.target_workspace.clone().filter(|p| p.is_dir()) else {
        set_move_modal_error(
            state,
            window_key,
            crate::i18n::tr("shell.move_modal_no_workspace"),
        );
        return;
    };
    let doc_id = modal.document;
    if active_doc != Some(doc_id) {
        set_move_modal_error(
            state,
            window_key,
            crate::i18n::tr("shell.move_note_changed"),
        );
        return;
    }
    if state
        .windows
        .values()
        .any(|w| w.sub.media_import.has_pending_for(doc_id))
        || state.workspace.is_saving(doc_id)
    {
        // The live banner clears automatically on completion. An Enter
        // shortcut must obey the same guard as the disabled button.
        return;
    }
    if std::fs::canonicalize(&target_workspace).is_ok_and(|root| root == state.workspace.root()) {
        set_move_modal_error(
            state,
            window_key,
            crate::i18n::tr("shell.move_same_workspace"),
        );
        return;
    }
    let Some(doc) = state.workspace.document(doc_id) else {
        return;
    };
    let markdown_override = doc.is_dirty().then(|| {
        let mut content = String::with_capacity(doc.text().len() + 3);
        if doc.metadata().has_bom {
            content.push('\u{feff}');
        }
        for chunk in doc.text().chunks() {
            content.push_str(chunk);
        }
        content
    });

    let Some(source_wp) = state.workspace.document_path(doc_id).cloned() else {
        return;
    };
    let source_rel = source_wp.as_str().to_owned();
    let source_root = state.workspace.root().to_path_buf();
    let subfolder_trim = modal.subfolder.text.trim();
    let desired_filename = match modal.filename.text.trim() {
        "" => "note.md",
        name => name,
    };
    let is_quick_note = state
        .with_window(window_key, |w| w.sub.session_mode.is_quick_note())
        .unwrap_or(false);

    // Show all blockers before touching either workspace.
    let options = pica_workspace::NoteHandoffOptions {
        source_root: source_root.clone(),
        source_rel: source_rel.clone(),
        markdown_override,
        target_root: target_workspace.clone(),
        target_dir: subfolder_trim.to_owned(),
        desired_filename: desired_filename.to_owned(),
        collision_policy: pica_workspace::TargetCollisionPolicy::AutoSuffix,
        remove_source: true,
        clean_source_vault: is_quick_note,
    };
    let plan = match pica_workspace::plan_note_handoff(&options) {
        Ok(plan) => plan,
        Err(err) => {
            set_move_modal_error(state, window_key, err.to_string());
            return;
        }
    };
    if !plan.matches_document(&state.workspace, doc_id) {
        set_move_modal_error(
            state,
            window_key,
            crate::i18n::tr("shell.move_disk_changed"),
        );
        return;
    }
    if !plan.blocking_issues.is_empty() {
        let issues: Vec<String> = plan
            .blocking_issues
            .iter()
            .map(|issue| {
                use pica_workspace::HandoffBlockingIssueKind as Kind;
                let reason = crate::i18n::tr(match issue.kind {
                    Kind::MissingLocalFile => "shell.move_missing_file",
                    Kind::EscapesSourceRoot => "shell.move_outside",
                    Kind::NotAFile => "shell.move_not_file",
                    Kind::InvalidAsset => "shell.move_invalid_asset",
                    Kind::UnreadableAsset => "shell.move_unreadable",
                    Kind::UnsupportedLocalReference => "shell.move_peer_note",
                });
                format!("{} · {reason}", issue.destination)
            })
            .collect();
        let summary = crate::i18n::tr_fmt!(
            "shell.move_modal_blocked_summary",
            count => issues.len()
        );
        set_move_modal_blocking(state, window_key, summary, issues);
        return;
    }

    // Commit only the validated note and its references.
    match pica_workspace::commit_note_handoff_with_hooks(&plan, hook) {
        Ok(report) => {
            for w in state.windows.values_mut() {
                w.sub.recovery.discard(&source_root, &source_wp);
            }
            state.with_window_mut(window_key, |w| {
                w.sub.move_to_workspace_modal = None;
                if let WindowSessionMode::QuickNote {
                    session_placeholders,
                } = &mut w.sub.session_mode
                {
                    session_placeholders.remove(&source_rel);
                }
            });
            let ws_name = target_workspace
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Workspace")
                .to_owned();
            let final_rel = report.target_rel_path.clone();
            let total_assets = report.migrated_media + report.migrated_files;

            if modal.open_target {
                if state.force_switch_workspace(&target_workspace).is_ok() {
                    let _ =
                        open_workspace_path_interactive(state, window_key, &final_rel, false, tx);
                    schedule_empty_stage_recent_notes(state, window_key);
                    sync_window_title(state, window_key, tx);
                    crate::window::sync_launcher_window_size(state, window_key, tx);
                }
            } else if is_quick_note {
                close_document_cleanly(state, window_key, doc_id, true);
                refresh_inbox_panel(state, window_key);
                let next_rel = state
                    .with_window(window_key, |w| {
                        w.sub
                            .inbox_panel
                            .entries()
                            .first()
                            .map(|e| e.rel_path.clone())
                    })
                    .flatten();
                if let Some(rel) = next_rel {
                    if open_workspace_path(state, window_key, &rel, false, tx).is_ok() {
                        state.with_window_mut(window_key, |w| {
                            w.sub.inbox_panel.set_active_rel(Some(rel));
                        });
                    }
                } else {
                    state.with_window_mut(window_key, |w| {
                        w.sub.inbox_panel.set_active_rel(None);
                    });
                }
                sync_window_title(state, window_key, tx);
            } else {
                let _ = state.return_to_launcher();
                sync_window_title(state, window_key, tx);
                crate::window::sync_launcher_window_size(state, window_key, tx);
            }

            if let Some(warning) = report.source_cleanup_warning {
                let warn_msg = crate::i18n::tr_fmt!(
                    "shell.moved_to_workspace_cleanup_warning",
                    workspace => ws_name,
                    path => final_rel,
                    warning => warning
                );
                let summary = crate::i18n::tr("shell.move_cleanup_warning_title");
                state.with_window_mut(window_key, |w| {
                    w.sub.notifications.show_global(
                        pica_workbench::NoticeKind::Save,
                        pica_workbench::NoticeSeverity::Warning,
                        summary,
                        warn_msg.clone(),
                    );
                });
                state.toast_warning(window_key, warn_msg, tx);
            } else {
                let toast_msg = if total_assets > 0 {
                    crate::i18n::tr_fmt!(
                        "shell.moved_to_workspace_toast",
                        workspace => ws_name,
                        path => final_rel,
                        media => total_assets
                    )
                } else {
                    crate::i18n::tr_fmt!(
                        "shell.moved_to_workspace_no_media_toast",
                        workspace => ws_name,
                        path => final_rel
                    )
                };
                state.toast_success(window_key, toast_msg, tx);
            }
        }
        Err(err) => set_move_modal_error(state, window_key, err.to_string()),
    }
}
