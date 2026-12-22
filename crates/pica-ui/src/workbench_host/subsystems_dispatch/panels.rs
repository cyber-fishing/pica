//! Problems, Review, Artifacts, Sync, GitHub, Publish, and Feishu command/action dispatchers.

use std::collections::BTreeSet;

use pica_workspace::{DocumentId, WorkspacePath, WorkspaceSession};
use rune::Tx;

use super::media_and_startup::{
    open_github_manager, open_publish_wizard, start_github_docs_publish,
};
use crate::commands::CommandEffect;
use crate::dock::PaneTab;
use crate::feishu_panel::{FeishuCommand, FeishuHostAction};
use crate::github_panel::GitHubHostAction;
use crate::persistence::SaveFlow;
use crate::problems::{ProblemsAction, ProblemsCommand};
use crate::publish_panel::{PublishHostAction, WizardLaunch};
use crate::review::{ReviewAction, ReviewCommand};
use crate::state::{WindowHost as _, WindowState, WorkbenchState};
use crate::status_chrome::{TaskActionPayload, ToastSeverity};
use crate::sync_panel::SyncHostAction;
use crate::workbench_host::commands_nav::open_singleton_surface;
use crate::workbench_host::pending_open::{open_document_then, open_workspace_path_for_reveal};
use crate::workbench_host::{
    ActiveSurface, dispatch_command_effect, drain_live_workspace_effects, open_workspace_path,
    reconcile_open_documents,
};

/// Returns all open documents in `window` that are currently locked in read-only mode.
fn read_only_open_documents(
    window: &WindowState,
    workspace: &WorkspaceSession,
) -> BTreeSet<DocumentId> {
    let mut locked = BTreeSet::new();
    for (doc_id, _) in workspace.open_documents() {
        let Some(doc) = workspace.document(doc_id) else {
            continue;
        };
        let is_read_only = if let Some(pid) = window.active_pane_id(doc_id)
            && let Some(pane) = doc.pane(pid)
        {
            pane.projection().is_read_only()
        } else {
            let mut any_pane = false;
            let mut all_reading = true;
            for dock_pane in window.sub.dock.panes.values() {
                if let Some(&pid) = dock_pane.editor_panes.get(&doc_id)
                    && let Some(pane) = doc.pane(pid)
                {
                    any_pane = true;
                    if !pane.projection().is_read_only() {
                        all_reading = false;
                    }
                }
            }
            any_pane && all_reading
        };
        if is_read_only {
            locked.insert(doc_id);
        }
    }
    locked
}

/// Dispatches a [`ProblemsCommand`] and handles resulting [`ProblemsAction`]s.
pub(crate) fn dispatch_problems_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: ProblemsCommand,
    tx: &mut Tx,
) {
    let Some(actions) = state.with_window_ctx(window_key, |ctx| {
        let read_only_docs = read_only_open_documents(ctx.window, ctx.workspace);
        ctx.window.sub.problems.handle_command_with_read_only(
            command,
            ctx.workspace,
            &read_only_docs,
        )
    }) else {
        return;
    };
    for action in actions {
        match action {
            ProblemsAction::RevealRange { path, range } => {
                let _ = open_workspace_path_for_reveal(
                    state,
                    window_key,
                    &path,
                    tx,
                    move |state, window_key, tx| {
                        state.route(window_key, |w| {
                            w.select_buffer_range(range, false);
                        });
                        crate::view::scroll_to_caret_smooth(state, window_key, tx);
                    },
                );
            }
            ProblemsAction::AppliedFix { document, .. } => {
                if let Some(doc_id) = document {
                    state.notify_document_mutated(window_key, doc_id);
                }
            }
            ProblemsAction::Notice(msg) => state.toast_info(window_key, msg, tx),
        }
    }
}

/// Dispatches a [`ReviewCommand`] and handles resulting [`ReviewAction`]s.
pub(crate) fn dispatch_review_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: ReviewCommand,
    tx: &mut Tx,
) {
    let Some(actions) = state.with_window_ctx(window_key, |ctx| {
        ctx.window
            .sub
            .review
            .handle_command(command, ctx.workspace.mcp_mut())
    }) else {
        return;
    };
    drain_live_workspace_effects(state, window_key, tx);
    for action in actions {
        match action {
            ReviewAction::RevealHunk {
                client,
                path,
                range,
            } => {
                let _ = open_workspace_path_for_reveal(
                    state,
                    window_key,
                    &path,
                    tx,
                    move |state, window_key, tx| {
                        let clock = tx.clock();
                        let clamped = state
                            .route(window_key, |w| {
                                let clamped = w
                                    .active_document()
                                    .and_then(|id| w.workspace.document(id))
                                    .map_or_else(
                                        || range.clone(),
                                        |doc| {
                                            crate::agent_inline_review::clamp_offset_range(
                                                range.clone(),
                                                doc.text().end(),
                                            )
                                        },
                                    );
                                w.select_buffer_range(clamped.clone(), false);
                                if let Some(id) = w.active_document()
                                    && let Some(doc) = w.workspace.document_mut(id)
                                {
                                    w.window.sub.agent_decorations.add_ranges_for_doc(
                                        Some(id),
                                        doc,
                                        &client,
                                        [clamped.clone()],
                                    );
                                }
                                let is_ro = w
                                    .active_document()
                                    .and_then(|id| {
                                        let pid = w.window.active_pane_id(id)?;
                                        w.workspace
                                            .document(id)?
                                            .pane(pid)
                                            .map(|p| p.projection().is_read_only())
                                    })
                                    .unwrap_or(false);
                                if !is_ro {
                                    w.window.editor_focused = true;
                                    w.touch_caret(clock);
                                }
                                (clamped, !is_ro)
                            })
                            .unwrap_or((range, false));
                        if clamped.1 {
                            tx.focus(state.active_editor_key(window_key), false);
                        }
                        crate::view::scroll_to_review_target(
                            state,
                            window_key,
                            Some((
                                crate::agent_inline_review::ReviewNavTarget::ProposalFile(0),
                                clamped.0,
                            )),
                            None,
                            tx,
                        );
                    },
                );
            }
            ReviewAction::OpenDocument(path) => {
                let _ = open_workspace_path(state, window_key, &path, false, tx);
            }
            ReviewAction::Notice(msg) => state.toast_info(window_key, msg, tx),
            ReviewAction::Resolved { outcome, .. } => {
                if state.workspace.mcp().proposals().count() == 0 {
                    let ev = if outcome.is_some() {
                        pica_workbench::state_graph::g5_runtime::G5Event::ApproveProposal
                    } else {
                        pica_workbench::state_graph::g5_runtime::G5Event::RejectProposal
                    };
                    let _ = state.app.step_g5(ev, "user");
                }
            }
        }
    }
}

/// Dispatches an [`crate::artifact_panel::ArtifactCommand`] against the window's `#425`
/// Artifact history panel and synchronizes restored buffers or queued re-reviews.
pub(crate) fn dispatch_artifact_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: crate::artifact_panel::ArtifactCommand,
    tx: &mut Tx,
) {
    let Some(actions) = state.with_window_ctx(window_key, |ctx| {
        let live_override = ctx
            .window
            .sub
            .artifacts
            .selected_target_path()
            .and_then(|target| {
                let rel = ctx.workspace.resolve(target).ok()?;
                let doc_id = ctx.workspace.find_open(&rel)?;
                Some(ctx.workspace.document(doc_id)?.text().to_string())
            });
        ctx.window
            .sub
            .artifacts
            .handle_command(command, live_override)
    }) else {
        return;
    };
    for action in actions {
        match action {
            crate::artifact_panel::ArtifactAction::OpenDocument(path) => {
                let _ = open_workspace_path(state, window_key, &path, false, tx);
            }
            crate::artifact_panel::ArtifactAction::Restored { path, content, .. } => {
                let open_doc = state
                    .workspace
                    .resolve(&path)
                    .ok()
                    .and_then(|rel| state.workspace.find_open(&rel));
                if let Some(doc_id) = open_doc {
                    let _ = state.workspace.reload_document_from_disk(doc_id);
                    let rev = state
                        .workspace
                        .document(doc_id)
                        .map(|doc| doc.revision().get());
                    for window in state.windows.values_mut() {
                        window.snapshot_cache.borrow_mut().clear();
                        window.sub.autosave.clear_conflict(doc_id);
                        window.sub.files_panel.sync_open_documents(&state.workspace);
                        window.sub.problems.recompute_active_rows(&state.workspace);
                        window
                            .sub
                            .problems
                            .notify_document_changed(Some(doc_id), &state.workspace);
                        window
                            .sub
                            .review
                            .refresh_document_content(&path, &content, rev);
                    }
                } else {
                    for window in state.windows.values_mut() {
                        window.sub.files_panel.refresh(&state.workspace);
                        window
                            .sub
                            .review
                            .refresh_document_content(&path, &content, None);
                    }
                }
            }
            crate::artifact_panel::ArtifactAction::AssignRereview {
                id,
                path,
                title,
                version,
                content,
            } => {
                let live_rev = state
                    .workspace
                    .resolve(&path)
                    .ok()
                    .and_then(|rel| state.workspace.find_open(&rel))
                    .and_then(|doc_id| state.workspace.document(doc_id))
                    .map(|doc| doc.revision().get());
                state.with_window_mut(window_key, |window| {
                    window.sub.review.queue_rereview_item(
                        &path,
                        title,
                        Some(id),
                        Some(version),
                        &content,
                        live_rev,
                    );
                });
                open_singleton_surface(
                    state,
                    window_key,
                    ActiveSurface::Review,
                    PaneTab::Review,
                    false,
                );
                state.toast_info(
                    window_key,
                    crate::i18n::tr_fmt!("review.rereview_queued_notice", path => path),
                    tx,
                );
            }
            crate::artifact_panel::ArtifactAction::Notice(msg) => {
                state.toast_info(window_key, msg, tx);
            }
        }
    }
}

/// Dispatches an action emitted by [`crate::sync_panel::SyncPanelState`].
pub(crate) fn dispatch_sync_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: SyncHostAction,
    tx: &mut Tx,
) {
    match action {
        SyncHostAction::SaveAllThen(op) => {
            let _ = state
                .app
                .save_flow
                .wait_for_documents(&mut state.workspace, &[]);
            let saved_ok = SaveFlow::save_all_sync(&mut state.workspace).is_ok();
            state.with_window_mut(window_key, |window| {
                if saved_ok {
                    window.sub.sync_panel.proceed(op);
                } else {
                    window.sub.sync_panel.save_failed();
                }
            });
        }
        SyncHostAction::ReconcileOpenDocs => {
            state.with_window_ctx(window_key, |ctx| {
                ctx.window.sub.files_panel.refresh(ctx.workspace);
                ctx.window.sub.folder_browser.refresh(ctx.workspace);
                ctx.window.sub.workspace_stats.refresh();
            });
            reconcile_open_documents(state, window_key, tx);
        }
        SyncHostAction::Toast { is_error, message } => {
            if is_error {
                state.toast_error(window_key, message, tx);
            } else {
                state.toast_info(window_key, message, tx);
            }
        }
    }
}

fn record_site_publish_success(
    state: &mut WorkbenchState,
    window_key: &str,
    summary: String,
    url: Option<String>,
    tx: &mut Tx,
) {
    state.with_window_mut(window_key, |window| {
        window.sub.publish_sidebar.refresh();
        window
            .settings_panel
            .set_last_publish_summary(Some(summary));
        if let Some(url) = url {
            window.sub.toasts.push_with_action(
                ToastSeverity::Success,
                crate::i18n::tr("tasks.succeeded"),
                None,
                TaskActionPayload::open_url(url),
                tx.clock(),
                Some(tx),
            );
        }
    });
}

/// Dispatches an action emitted by [`crate::github_panel::GitHubHostState`].
pub(crate) fn dispatch_github_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: GitHubHostAction,
    tx: &mut Tx,
) {
    match action {
        GitHubHostAction::OpenCreateRepoRequested => {
            let root = state.workspace.root().to_path_buf();
            let folder = crate::github_panel::folder_name(&root);
            state.app.github.set_owner_window(window_key);
            state.app.github.open_create_repo(root, folder);
        }
        GitHubHostAction::OpenPublishDocsRequested => start_github_docs_publish(state, window_key),
        GitHubHostAction::OpenManagerRequested => open_github_manager(state, window_key),
        GitHubHostAction::OpenWorkspaceFile(path) => {
            let root = state.workspace.root();
            let resolved = if let Ok(stripped) = path.strip_prefix(root) {
                let rel_str = stripped.to_string_lossy().replace('\\', "/");
                state.workspace.resolve(&rel_str).ok()
            } else if let (Ok(canon_root), Ok(canon_path)) =
                (root.canonicalize(), path.canonicalize())
                && let Ok(stripped) = canon_path.strip_prefix(&canon_root)
            {
                let rel_str = stripped.to_string_lossy().replace('\\', "/");
                state.workspace.resolve(&rel_str).ok()
            } else {
                None
            };
            if let Some(ws_path) = resolved {
                state.app.github.close_manager();
                let _ = open_workspace_path(state, window_key, ws_path.as_str(), false, tx);
            }
        }
        GitHubHostAction::RepositoryCreated(_) => {}
        GitHubHostAction::DocsSitePublished { url, .. } => {
            record_site_publish_success(
                state,
                window_key,
                format!("GitHub Pages · {url}"),
                Some(url),
                tx,
            );
        }
        GitHubHostAction::ManageSiteVisibility => {
            dispatch_command_effect(state, window_key, CommandEffect::ManageSiteVisibility, tx);
        }
    }
}

/// Dispatches an action emitted by [`crate::publish_panel::PublishSidebarState`] /
/// [`crate::publish_panel::PublishWizardState`].
pub(crate) fn dispatch_publish_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: PublishHostAction,
    tx: &mut Tx,
) {
    match action {
        PublishHostAction::OpenNewTargetWizard => open_publish_wizard(state, window_key, None),
        PublishHostAction::OpenTargetWizard {
            kind,
            values,
            preview_now,
        } => open_publish_wizard(
            state,
            window_key,
            Some(WizardLaunch {
                kind: Some(kind),
                values: Some(values),
                preview_now,
            }),
        ),
        PublishHostAction::LaunchGitHubDocsSite => start_github_docs_publish(state, window_key),
        PublishHostAction::ManageSiteVisibility => {
            dispatch_command_effect(state, window_key, CommandEffect::ManageSiteVisibility, tx);
        }
        PublishHostAction::TargetPublished { kind, url } => {
            let summary = match &url {
                Some(u) => format!("{kind} · {u}"),
                None => kind,
            };
            record_site_publish_success(state, window_key, summary, url, tx);
        }
        PublishHostAction::TargetRemoved { .. } => {
            state.with_window_mut(window_key, |w| w.sub.publish_sidebar.refresh());
        }
    }
}

/// Dispatches a [`FeishuCommand`] against the active workspace and document.
pub(crate) fn dispatch_feishu_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: FeishuCommand,
    target: Option<WorkspacePath>,
    tx: &mut Tx,
) {
    let Some(actions) = state.with_window_ctx(window_key, |ctx| {
        let active_doc = ctx.active_doc_id();
        let cli_path = &ctx.applied_settings().feishu.cli_path;
        ctx.window
            .sub
            .feishu
            .run_command(command, target, active_doc, ctx.workspace, cli_path)
    }) else {
        return;
    };
    for action in actions {
        dispatch_feishu_action(state, window_key, action, tx);
    }
}

/// Dispatches an action emitted by [`crate::feishu_panel::FeishuHostState`].
pub(crate) fn dispatch_feishu_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: FeishuHostAction,
    tx: &mut Tx,
) {
    match action {
        FeishuHostAction::OpenNote(path) => {
            let _ = open_workspace_path(state, window_key, &path, false, tx);
        }
        FeishuHostAction::ApplyPulledText { path, text } => {
            let _ = open_document_then(
                state,
                window_key,
                &path,
                true,
                tx,
                move |state, window_key, _tx| {
                    let mutated_doc = state
                        .route(window_key, |w| {
                            if w.is_read_only() {
                                return None;
                            }
                            let doc_id = w.active_document()?;
                            let pane_id = w.window.active_pane_id(doc_id)?;
                            let doc = w.workspace.document_mut(doc_id)?;
                            if doc.text() == text.as_str() {
                                return doc.is_dirty().then_some(doc_id);
                            }
                            let end = doc.text().end();
                            let rev = doc.revision();
                            let edit = pica_buffer::Transaction::new(vec![
                                pica_buffer::TextEdit::replace(
                                    pica_buffer::BufferOffset::ZERO..end,
                                    text,
                                ),
                            ])
                            .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
                            if doc
                                .commit(
                                    Some(pane_id),
                                    &edit,
                                    Some(rev),
                                    crate::state::monotonic_now_timestamp(),
                                )
                                .is_ok()
                            {
                                doc.break_undo_step();
                                Some(doc_id)
                            } else {
                                None
                            }
                        })
                        .flatten();
                    if let Some(doc_id) = mutated_doc {
                        state.notify_document_mutated(window_key, doc_id);
                    }
                },
            );
        }
        FeishuHostAction::Toast(msg) => state.toast_info(window_key, msg, tx),
        FeishuHostAction::Notice(msg) => {
            state.with_window_mut(window_key, |window| {
                window.sub.notifications.show_global(
                    pica_workbench::NoticeKind::General,
                    pica_workbench::NoticeSeverity::Info,
                    msg.clone(),
                    msg,
                );
            });
        }
    }
}
