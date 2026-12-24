//! Caret blink, surface sync, export terminal events, tracked tasks, and panel polling.

#[allow(unused_imports)]
use super::super::{
    commands_nav::*, ipc_save::*, mode_dock::*, session_recovery::*, subsystems_dispatch::*, *,
};
#[allow(unused_imports)]
use super::{saves_recovery::*, system::*, workspace::*, *};
use crate::review::ReviewAction;

pub(super) fn poll_caret_blink_and_surface_sync(
    ctx: &mut WindowCtx<'_>,
    applied: &Settings,
    now: f64,
    tx: &mut Tx,
    active_id: Option<DocumentId>,
    active_path: Option<&WorkspacePath>,
) -> bool {
    let mut changed = false;
    ctx.window.sub.cached_feishu_status = active_id
        .filter(|&id| ctx.workspace.document(id).is_some())
        .and_then(|id| {
            use crate::feishu_panel::FeishuLinkStatus as S;
            use crate::status_chrome::FeishuSyncBadge as B;
            match ctx.window.sub.feishu.link_status(ctx.workspace, Some(id)) {
                S::Unlinked => None,
                S::Synced => Some(B::Synced),
                S::LocalChanges => Some(B::LocalChanges),
                S::RemoteUpdated => Some(B::RemoteUpdated),
                S::Conflict => Some(B::Conflict),
            }
        });

    if ctx.window.sub.problems.active_document() != active_id {
        ctx.window
            .sub
            .problems
            .set_active_document(active_id, ctx.workspace);
        changed = true;
    }
    if ctx.window.sub.active_surface == ActiveSurface::Document
        && ctx.window.sub.files_panel.active_path() != active_path
    {
        ctx.window
            .sub
            .files_panel
            .set_active_in_session(active_path.cloned(), ctx.workspace);
        changed = true;
    }

    if ctx
        .window
        .input_modality
        .sync_modifiers(tx.key_modifier_state(), tx.mods())
    {
        changed = true;
    }
    ctx.window.input_modality.poll_delayed_probe(now, tx);
    if ctx.window.input_modality.poll_os_probe() {
        changed = true;
    }
    if ctx.window.sync_ime_indicator_transient(now, Some(tx)) {
        changed = true;
    }

    // Caret blink cadence via `Live<Color>` so blinking never rebuilds `view()`.
    let theme =
        crate::settings_host::theme_for_settings(applied, ctx.window.last_system_dark.get());
    let modality = ctx.window.caret_modality();
    let caret_color = modality.caret_color(theme);
    let composing = modality.composing;
    const BLINK_PERIOD: f64 = 0.55;
    const BLINK_IDLE_LIMIT_SECS: f64 = 60.0;
    let elapsed = (now - ctx.window.caret_activity_at).max(0.0);
    let caret_active = ctx.window.window_focused
        && ctx.window.editor_focused
        && ctx.window.caret_onscreen.get()
        && !composing
        && !rune::is_headless()
        && ctx.window.sub.active_surface == ActiveSurface::Document
        && active_id.is_some()
        && elapsed < BLINK_IDLE_LIMIT_SECS;
    ctx.window
        .input_modality
        .poll_active_os_probe(caret_active, now, tx);
    if caret_active {
        let step = (elapsed / BLINK_PERIOD).floor();
        let visible = (step as u64).is_multiple_of(2);
        ctx.window.caret_blink_visible = visible;
        let target_color = if visible {
            caret_color
        } else {
            rune::Color::TRANSPARENT
        };
        if ctx.window.caret_fill.get() != target_color {
            ctx.window.caret_fill.set(target_color);
        }
        let next_edge = ctx.window.caret_activity_at + (step + 1.0) * BLINK_PERIOD;
        if next_edge - ctx.window.caret_activity_at < BLINK_IDLE_LIMIT_SECS {
            tx.wake_at(next_edge.max(now + 0.05));
        }
    } else {
        ctx.window.caret_blink_visible = true;
        if ctx.window.caret_fill.get() != caret_color {
            ctx.window.caret_fill.set(caret_color);
        }
    }

    if let Some((_, _, _, until)) = ctx.window.copied_code_block {
        if now >= until {
            ctx.window.copied_code_block = None;
            changed = true;
        } else {
            tx.wake_at(until);
        }
    }
    changed
}

pub(super) fn emit_export_terminal(
    sub: &mut WindowSubsystems,
    deferred_toasts: &mut Vec<ToastItem>,
    kind: TaskKind,
    plugin: &'static str,
    completion: Completion,
    toast: crate::ui_kit::RevealToast,
) {
    let action = toast.reveal_path.map(|path| {
        let mut payload = TaskActionPayload::reveal(path);
        if let Some(label) = toast.reveal_label {
            payload.label = Some(label);
        }
        payload
    });
    let tok = take_tracked_task(&mut sub.tracked_tasks, kind).unwrap_or_else(|| {
        sub.tasks.begin_with_actor(
            kind,
            TaskScope::Plugin(plugin),
            pica_workbench::tasks::TaskActor::Exporter,
            toast.message.clone(),
        )
    });
    sub.tasks.finish(
        tok,
        completion,
        toast.message.clone(),
        Vec::new(),
        action.clone().into_iter().collect::<Vec<_>>(),
    );
    deferred_toasts.push(ToastItem {
        severity: toast.kind,
        title: toast.message,
        description: None,
        action,
        duration_secs: None,
    });
}

pub(super) fn sync_all_tracked_tasks(window: &mut crate::state::WindowState) {
    use pica_workbench::tasks::TaskActor;

    let feishu_only = window.sub.feishu.is_busy() && !window.sub.sync_panel.is_running();
    let collect_progress = window.sub.workspace_stats.collect_progress().cloned();
    let is_collect = collect_progress.is_some();
    let media_active = window.sub.media_import.is_busy() || is_collect;
    let media_progress = match collect_progress {
        Some(pica_workspace::CollectProgress::Scanning {
            done_notes,
            total_notes,
        }) => TaskProgress::Count {
            label: "tasks.discover",
            done: done_notes,
            total: total_notes,
        },
        Some(pica_workspace::CollectProgress::Importing {
            done_files,
            total_files,
            ..
        }) => TaskProgress::Count {
            label: "tasks.import_files",
            done: done_files,
            total: total_files,
        },
        Some(pica_workspace::CollectProgress::Rewriting {
            done_notes,
            total_notes,
        }) => TaskProgress::Count {
            label: "tasks.rename_references",
            done: done_notes,
            total: total_notes,
        },
        Some(_) | None => TaskProgress::Indeterminate,
    };

    let specs = [
        (
            TaskKind::Export,
            TaskScope::Plugin(plugin_ids::DOCUMENT_EXPORT),
            TaskActor::Exporter,
            window.sub.export_panel.is_running(),
            "menu.export",
            TaskProgress::Indeterminate,
        ),
        (
            TaskKind::SiteExport,
            TaskScope::Plugin(plugin_ids::SITE_PUBLISHING),
            TaskActor::Exporter,
            window.sub.site_export.is_active(),
            "site_export.exporting",
            TaskProgress::Indeterminate,
        ),
        (
            TaskKind::Publish,
            TaskScope::Plugin(plugin_ids::SITE_PUBLISHING),
            TaskActor::Publisher,
            window.sub.publish_wizard.is_busy(),
            "site_publish.title",
            TaskProgress::Indeterminate,
        ),
        (
            TaskKind::Sync,
            TaskScope::Workspace,
            if feishu_only {
                TaskActor::Feishu
            } else {
                TaskActor::Backup
            },
            window.sub.sync_panel.is_running() || window.sub.feishu.is_busy(),
            if feishu_only {
                "settings.plugin_feishu"
            } else {
                "sync.panel"
            },
            TaskProgress::Indeterminate,
        ),
        (
            TaskKind::Check,
            TaskScope::Plugin(plugin_ids::MARKDOWN_CHECKS),
            TaskActor::Core,
            window.sub.problems.is_scanning(),
            "status.workspace_problems",
            TaskProgress::Indeterminate,
        ),
        (
            TaskKind::Search,
            TaskScope::Workspace,
            TaskActor::Core,
            window.search_host.is_searching(),
            "search.in_workspace",
            TaskProgress::Indeterminate,
        ),
        (
            TaskKind::Import,
            TaskScope::Workspace,
            TaskActor::Media,
            media_active,
            if is_collect {
                "tasks.media_collect_title"
            } else {
                "menu.insert_image"
            },
            media_progress,
        ),
    ];

    for (kind, scope, actor, active, title_key, progress) in specs {
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            kind,
            scope,
            actor,
            active,
            || crate::i18n::tr(title_key),
            progress,
        );
    }
}

pub(super) fn poll_panels_exports_and_tasks(
    ctx: &mut WindowCtx<'_>,
    applied: &Settings,
    now: f64,
    tx: &mut Tx,
    deferred: &mut PollDeferred,
) -> bool {
    let mut changed = false;
    changed |= ctx.window.sub.quick_open.poll();
    changed |= ctx.window.sub.folder_browser.poll();
    changed |= ctx.window.sub.problems.poll(ctx.workspace);
    changed |= ctx.window.sub.artifacts.poll();
    let review_actions = ctx.window.sub.review.poll(ctx.workspace.mcp_mut());
    if !review_actions.is_empty() {
        changed = true;
        for action in review_actions {
            if let ReviewAction::Notice(msg) = action {
                push_simple_toast(&mut deferred.toasts, ToastSeverity::Info, msg);
            }
        }
    }

    let (sync_changed, sync_actions) = ctx.window.sub.sync_panel.poll();
    changed |= sync_changed;
    deferred.sync_actions.extend(sync_actions);
    changed |= ctx.window.sub.publish_sidebar.poll();
    deferred
        .publish_actions
        .extend(ctx.window.sub.publish_sidebar.take_actions());
    changed |= ctx.window.sub.publish_wizard.poll(now, Some(tx));
    deferred
        .publish_actions
        .extend(ctx.window.sub.publish_wizard.take_actions());
    for notice in ctx.window.sub.publish_wizard.take_notices() {
        push_simple_toast(&mut deferred.toasts, notice.kind, notice.message);
    }

    let export_poll = ctx.window.sub.export_panel.poll();
    changed |= export_poll.changed;
    for event in export_poll.events {
        let toast = ctx.window.sub.export_panel.toast_for(&event);
        let completion = match &event {
            ExportTerminalEvent::Succeeded { .. } => Completion::Succeeded,
            ExportTerminalEvent::Cancelled => Completion::Cancelled,
            ExportTerminalEvent::Failed { .. } => Completion::Failed,
        };
        emit_export_terminal(
            &mut ctx.window.sub,
            &mut deferred.toasts,
            TaskKind::Export,
            plugin_ids::DOCUMENT_EXPORT,
            completion,
            toast,
        );
    }

    let site_poll = ctx.window.sub.site_export.poll();
    changed |= site_poll.changed;
    for event in site_poll.events {
        let toast = crate::site_export::terminal_toast(&event);
        let completion = match &event {
            SiteExportTerminalEvent::Succeeded { .. } => Completion::Succeeded,
            SiteExportTerminalEvent::Cancelled => Completion::Cancelled,
            SiteExportTerminalEvent::Failed { .. } => Completion::Failed,
        };
        emit_export_terminal(
            &mut ctx.window.sub,
            &mut deferred.toasts,
            TaskKind::SiteExport,
            plugin_ids::SITE_PUBLISHING,
            completion,
            toast,
        );
    }

    changed |= ctx.window.sub.comparison.poll();
    changed |= ctx.window.sub.feishu.poll_links(ctx.workspace);
    let (feishu_changed, feishu_actions) = ctx
        .window
        .sub
        .feishu
        .drain(ctx.workspace, &applied.feishu.cli_path);
    changed |= feishu_changed;
    deferred.feishu_actions.extend(feishu_actions);

    sync_all_tracked_tasks(ctx.window);

    for pdf in ctx.window.sub.pdf_tabs.values_mut() {
        changed |= pdf.poll_tx(tx);
    }
    for res in ctx.window.sub.resource_tabs.values_mut() {
        changed |= res.poll(now, tx);
        deferred.res_actions.extend(res.drain_actions());
    }
    changed |= ctx
        .window
        .sub
        .files_panel
        .poll_hover_expand(now, ctx.workspace);

    let active = ctx.window.active_document_id().and_then(|id| {
        let path = ctx.workspace.document_path(id)?;
        ctx.window
            .sub
            .history_ui
            .is_for(id, path.as_str())
            .then_some(id)
    });
    if active.is_none() {
        ctx.window.sub.local_history.dismiss_timeline();
        ctx.window.sub.history_ui.dismiss();
    }
    let history_updates = ctx.window.sub.local_history.drain_updates();
    if let Some(message) = ctx.window.sub.local_history.take_warning() {
        push_simple_toast(&mut deferred.toasts, ToastSeverity::Warning, message);
        changed = true;
    }
    if !history_updates.is_empty()
        && ctx.window.sub.history_ui.open
        && let Some(active_id) = ctx.window.active_document_id()
        && let Some(active_rel) = ctx.workspace.document_path(active_id)
    {
        let active_rel_str = active_rel.as_str();
        for (rel_path, select_id) in &history_updates {
            if rel_path == active_rel_str {
                if let Some(id) = select_id {
                    ctx.window.sub.history_ui.selected_id = Some(*id);
                } else if ctx.window.sub.history_ui.selected_id.is_none() {
                    ctx.window.sub.history_ui.selected_id =
                        ctx.workspace.document(active_id).and_then(|doc| {
                            ctx.window
                                .sub
                                .local_history
                                .initial_selection(active_rel_str, doc.text())
                        });
                }
            }
        }
        changed = true;
    }
    if let Some(id) = active
        && let Some(doc) = ctx.workspace.document(id)
    {
        changed |= ctx
            .window
            .sub
            .history_ui
            .refresh(&ctx.window.sub.local_history, id, doc);
    }
    changed
}
