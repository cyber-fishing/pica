//! Background host polling (`poll_all`), deferred startup, and non-blocking state sync.

mod panels_tasks;
mod saves_recovery;
mod system;
mod workspace;

#[allow(unused_imports)]
pub(crate) use self::system::compute_tray_sync_signature;
#[cfg(test)]
pub(crate) use self::workspace::push_media_gc_toast;
use crate::github_panel::GitHubHostAction;
use crate::plugins::PluginTransition;
use crate::resource_viewer::ResourceAction;

#[allow(unused_imports)]
use self::{panels_tasks::*, saves_recovery::*, system::*, workspace::*};
#[allow(unused_imports)]
use super::{
    commands_nav::*, ipc_save::*, mode_dock::*, session_recovery::*, subsystems_dispatch::*, *,
};

#[derive(Default)]
pub(super) struct PollDeferred {
    pub(super) sync_actions: Vec<SyncHostAction>,
    pub(super) feishu_actions: Vec<FeishuHostAction>,
    pub(super) publish_actions: Vec<PublishHostAction>,
    pub(super) res_actions: Vec<ResourceAction>,
    pub(super) toasts: Vec<ToastItem>,
    pub(super) mutated_docs: Vec<DocumentId>,
    pub(super) saved_docs: Vec<DocumentId>,
    pub(super) conflicted_docs: Vec<DocumentId>,
    pub(super) plugin_transition: Option<PluginTransition>,
}

/// Schedules a Rune `tx.wake_at` timer for a monotonic `Instant` deadline (#551).
pub(super) fn schedule_instant_wake(tx: &mut Tx, now: f64, now_inst: Instant, deadline: Instant) {
    let wait = deadline.saturating_duration_since(now_inst).as_secs_f64();
    tx.wake_at(now + wait.max(0.005));
}

pub(super) fn push_simple_toast(
    toasts: &mut Vec<ToastItem>,
    severity: ToastSeverity,
    title: String,
) {
    toasts.push(ToastItem {
        severity,
        title,
        description: None,
        action: None,
        duration_secs: None,
    });
}

pub(super) fn fnv1a_bytes(sig: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *sig ^= u64::from(b);
        *sig = sig.wrapping_mul(0x0100_0000_01b3);
    }
}

pub(super) fn media_document_snapshots(
    workspace: &LiveWorkspace,
    dirty_only: bool,
) -> Vec<(WorkspacePath, pica_buffer::Rope)> {
    workspace
        .open_documents()
        .filter_map(|(id, path)| {
            let doc = workspace.document(id)?;
            (!dirty_only || doc.is_dirty()).then(|| (path.clone(), doc.text().clone()))
        })
        .collect()
}

/// Polls all app-wide and per-window background hosts for `window_key`.
pub(crate) fn poll_all(
    state: &mut WorkbenchState,
    window_key: &str,
    now: f64,
    tx: &mut Tx,
) -> bool {
    let mut changed = false;

    // 0. Run deferred post-first-frame startup once after Frame 1 (`tx.instant()`).
    if window_key == crate::state::MAIN_WINDOW_KEY
        && state
            .with_window(window_key, |w| !w.sub.startup_ready_done)
            .unwrap_or(false)
    {
        state.with_window_mut(window_key, |w| w.sub.startup_ready_done = true);
        on_app_ready(state, tx);
        changed = true;
    }

    let now_inst = state.poll_instant(now);

    // 0b. Drive pointer-captured drag-selection auto-scroll when cursor is near/outside viewport (#546).
    changed |= crate::pointer_autoscroll::poll_drag_autoscroll(state, window_key, now, tx);

    // 1. Poll shared app-level hosts (islands, GitHub, filesystem watcher, IPC/MCP, appearance).
    let (islands_changed, scale) = poll_islands_and_scroll(state, window_key, now, tx);
    changed |= islands_changed;

    let mut deferred = PollDeferred::default();
    let (gh_fs_changed, gh_actions) =
        poll_github_and_fs(state, window_key, now, now_inst, tx, &mut deferred);
    changed |= gh_fs_changed;

    changed |= poll_ipc_and_appearance(state, window_key, tx);

    if state.settings_session().borrow().take_layout_warning() {
        state.toast_warning(
            window_key,
            crate::i18n::tr("settings.layout_write_failed"),
            tx,
        );
        changed = true;
    }

    // 2. Poll window-scoped hosts via a single split-borrowed WindowCtx.
    if let Some(mut ctx) = state.window_ctx(window_key) {
        let prev_clock = ctx.window.sub.last_clock_secs;
        ctx.window.sub.last_clock_secs = now;
        if let Some(active_id) = ctx.window.active_document_id()
            && let Some(&saved_at) = ctx.window.sub.last_saved_at.get(&active_id)
            && !ctx
                .workspace
                .document(active_id)
                .is_some_and(pica_editor::DocumentSession::is_dirty)
            && !ctx.app.save_flow.is_saving(active_id)
        {
            use crate::status_chrome::SavedElapsedBucket;
            let prev_bucket = SavedElapsedBucket::from_elapsed(prev_clock - saved_at);
            let next_bucket = SavedElapsedBucket::from_elapsed(now - saved_at);
            if prev_bucket != next_bucket {
                changed = true;
            }
            let next_wake = saved_at + SavedElapsedBucket::next_boundary_secs(now - saved_at);
            if next_wake > now {
                tx.wake_at(next_wake);
            }
        }
        ctx.app.usage_tracker.tick_activity(now_inst, false);
        changed |= ctx.window.sub.rich_editor.poll_debounce(now, tx);
        changed |= ctx.window.search_host.drain(ctx.workspace);
        changed |= ctx.window.settings_panel.poll();
        if let Some(notice) = ctx.window.settings_panel.take_update_notice() {
            use crate::settings::UpdateNotice;
            let message = match notice {
                UpdateNotice::Available(version) => Some((
                    ToastSeverity::Info,
                    crate::i18n::tr_fmt!("settings.update_notice", version => version),
                )),
                UpdateNotice::Downloaded => Some((
                    ToastSeverity::Success,
                    crate::i18n::tr("settings.update_ready"),
                )),
                UpdateNotice::Failed => Some((
                    ToastSeverity::Warning,
                    crate::i18n::tr("settings.update_failed"),
                )),
                UpdateNotice::OpenInstaller(path) => {
                    if tx.open_path(path).is_err() {
                        ctx.window
                            .settings_panel
                            .set_update_action_error(Some("settings.update_open_error"));
                    }
                    None
                }
            };
            if let Some((severity, title)) = message {
                ctx.window.sub.toasts.push_with_action(
                    severity,
                    title,
                    None,
                    crate::status_chrome::TaskActionPayload::new(
                        crate::status_chrome::ResultAction::OpenUpdates,
                    ),
                    tx.clock(),
                    Some(tx),
                );
            }
            changed = true;
        }
        if ctx.window.sub.session_persistence.take_warning() {
            push_simple_toast(
                &mut deferred.toasts,
                ToastSeverity::Warning,
                crate::i18n::tr("settings.session_write_failed"),
            );
            changed = true;
        }
        if let Some(ws_stats) = ctx.window.sub.workspace_stats.poll() {
            ctx.app
                .usage_tracker
                .record_workspace_scan(ctx.workspace.root(), ws_stats);
            changed = true;
        }
        if let Some(transition) = ctx.window.settings_panel.take_plugin_transition() {
            deferred.plugin_transition = Some(transition);
            changed = true;
        }
        let applied = ctx.applied_settings();
        changed |= poll_desktop_chrome_and_probes(&mut ctx, &applied);
        ctx.window
            .sub
            .folder_browser
            .set_open_gesture(applied.files.open_gesture);

        let active_id = ctx.active_doc_id();
        let active_path = active_id
            .and_then(|id| ctx.workspace.document_path(id))
            .cloned();
        let active_rev = active_id
            .and_then(|id| ctx.workspace.document(id))
            .map(|doc| doc.revision());

        changed |= poll_active_doc_and_channels(
            &mut ctx,
            active_id,
            active_path.as_ref(),
            active_rev,
            now,
        );
        changed |= poll_spell_checker(&mut ctx, &applied, active_id, active_path.as_ref());
        changed |= poll_backup_and_workspace_stats(
            &mut ctx,
            &applied,
            now,
            now_inst,
            tx,
            active_id,
            active_path.as_ref(),
            &mut deferred,
        );
        changed |=
            poll_visible_media_and_math(&mut ctx, &applied, scale, active_id, active_rev, now, tx);
        changed |= poll_caret_blink_and_surface_sync(
            &mut ctx,
            &applied,
            now,
            tx,
            active_id,
            active_path.as_ref(),
        );
        changed |= poll_panels_exports_and_tasks(&mut ctx, &applied, now, tx, &mut deferred);
        if let Some(modal) = ctx.window.sub.plugin_approval_modal.as_mut() {
            changed |= modal.poll(now, tx);
        }
        if ctx.window.right_inspector_tab == crate::state::RightInspectorTab::PluginPanel
            && let (Some(doc_id), Some(rel_path), Some(rev)) =
                (active_id, active_path.as_ref(), active_rev)
            && ctx.window.sub.last_plugin_panel_doc_sig != Some((doc_id, rev.get()))
            && let Some(doc) = ctx.workspace.document(doc_id)
        {
            let read_only = ctx
                .window
                .active_pane_id(doc_id)
                .and_then(|pid| doc.pane(pid))
                .is_some_and(|p| p.projection().is_read_only());
            let snap = crate::plugin_runtime::bridge::PanelSnapshotContext::from_document(
                rel_path.as_str(),
                doc,
                false,
                read_only,
                ctx.has_workspace
                    .then(|| ctx.workspace.root().to_path_buf()),
            );
            ctx.window.sub.external_plugins.sync_panel_snapshot(snap);
            ctx.window.sub.last_plugin_panel_doc_sig = Some((doc_id, rev.get()));
            changed = true;
        }
        changed |= ctx.window.sub.external_plugins.poll(now, tx);
        changed |= poll_saves_recovery_and_media_import(
            &mut ctx,
            &applied,
            now,
            now_inst,
            tx,
            active_id,
            &mut deferred,
        );
    }

    if state
        .windows
        .get(window_key)
        .is_some_and(|w| w.find.is_open())
        && let Some((updated, reveal)) = state.route(window_key, |view| view.poll_find_tx(tx))
    {
        changed |= updated;
        if reveal {
            crate::view::scroll_to_caret_smooth(state, window_key, tx);
        }
    }
    changed |= poll_disk_backup(state, window_key, tx);
    if let Some(action) = state
        .with_window_mut(window_key, |w| w.sub.quick_open.take_ready_action())
        .flatten()
    {
        crate::workbench_host::dispatch_quick_open_action(state, window_key, action, tx);
        changed = true;
    }

    for doc_id in &deferred.saved_docs {
        let rel = state.workspace.document_path(*doc_id).cloned();
        let root = state.workspace.root().to_path_buf();
        let newer_edits = state
            .workspace
            .document(*doc_id)
            .is_some_and(pica_editor::DocumentSession::is_dirty);
        for (k, w) in &mut state.windows {
            if k == window_key {
                continue;
            }
            w.sub.autosave.clear_conflict(*doc_id);
            w.sub.autosave.clear_failure(*doc_id);
            w.sub.save_errors.remove(doc_id);
            w.sub.hidden_conflict_docs.remove(doc_id);
            w.sub.missing_on_disk_docs.remove(doc_id);
            let notice_gen = w
                .sub
                .notifications
                .generation(*doc_id, pica_workbench::NoticeKind::Save);
            w.sub
                .notifications
                .clear_for(*doc_id, pica_workbench::NoticeKind::Save, notice_gen);
            let conflict_gen = w
                .sub
                .notifications
                .generation(*doc_id, pica_workbench::NoticeKind::Conflict);
            w.sub.notifications.clear_for(
                *doc_id,
                pica_workbench::NoticeKind::Conflict,
                conflict_gen,
            );
            w.sub.files_panel.sync_open_documents(&state.workspace);
            if !newer_edits && let Some(ref rel) = rel {
                w.sub.recovery.discard(&root, rel);
            }
        }
    }
    for doc_id in &deferred.conflicted_docs {
        for (k, w) in &mut state.windows {
            if k == window_key {
                continue;
            }
            w.sub.autosave.mark_conflict(*doc_id);
            w.sub.save_errors.remove(doc_id);
            w.sub.hidden_conflict_docs.remove(doc_id);
            w.sub.missing_on_disk_docs.remove(doc_id);
        }
    }
    for doc_id in &deferred.mutated_docs {
        state.notify_document_mutated(window_key, *doc_id);
    }

    if let Some(target) = state
        .with_window_mut(window_key, |w| {
            w.settings_panel.requests_mut().open_syntax_studio.take()
        })
        .flatten()
    {
        super::open_syntax_studio(state, window_key, target, Some(tx));
        changed = true;
    }
    if let Some(action) = state
        .with_window_mut(window_key, |w| {
            w.settings_panel.requests_mut().export_command.take()
        })
        .flatten()
    {
        let effect = match action {
            crate::settings::ExportQuickAction::Document => CommandEffect::ExportDocument,
            crate::settings::ExportQuickAction::Site => CommandEffect::ExportSite,
            crate::settings::ExportQuickAction::Publish => CommandEffect::PublishSite,
        };
        dispatch_command_effect(state, window_key, effect, tx);
        changed = true;
    }

    // 3. Drain tray actions, async staged opens, session restore/flush, plugin transitions & actions.
    changed |= poll_tray_actions(state, window_key, tx);
    changed |= poll_staged_opens(state, window_key, now, tx);
    changed |= poll_session_restore_and_flush(state, window_key, now, now_inst, tx);
    let has_merge_conflicts = state.app.inline_review.total_conflicts() > 0;
    let collision_transition = state
        .windows
        .get_mut(window_key)
        .and_then(|w| w.sub.collision_ui.sync_conflicts(has_merge_conflicts));
    if let Some(ev) = collision_transition {
        changed = true;
        let _ = state.app.step_g5(ev, "host");
    }
    let reduced_motion = state
        .with_window(window_key, |w| w.system_reduced_motion.get())
        .unwrap_or(false);
    tx.set_animated_images_paused(!tx.window_visible() || reduced_motion);

    apply_deferred_transitions_and_actions(state, window_key, deferred, gh_actions, tx);
    let any_focused = state.windows.values().any(|w| w.window_focused);
    let owns_menu = state.windows.get(window_key).is_some_and(|w| {
        w.window_focused || (!any_focused && window_key == crate::state::MAIN_WINDOW_KEY)
    });
    if owns_menu {
        sync_native_menu(state, window_key);
    }
    changed
}

pub(super) fn poll_islands_and_scroll(
    state: &mut WorkbenchState,
    window_key: &str,
    now: f64,
    tx: &mut Tx,
) -> (bool, f32) {
    // Track document scroll motion so background RaTeX math / Tree-sitter highlight
    // completions coalesce into minimal commits:
    // - Off-screen prefetch/warmup fills the math cache silently with ZERO commits.
    // - During continuous scrolling, allow at most one coalesced visible-math batch every
    //   220ms (~4.5 Hz, well under Rune's 25% scroll-commit budget).
    // - Once scrolling pauses for 45ms, commit all pending ready islands immediately.
    const SCROLL_SETTLE_DELAY_SECS: f64 = 0.045;
    const SCROLL_PERIODIC_COMMIT_SECS: f64 = 0.22;
    let mut changed = false;
    let mut scroll_settle_deadline = 0.0_f64;
    for w in state.windows.values_mut() {
        let tick = w.scroll_tick.get();
        if tick != w.last_polled_scroll_tick {
            w.last_polled_scroll_tick = tick;
            w.scroll_settle_at = now + SCROLL_SETTLE_DELAY_SECS;
        }
        scroll_settle_deadline = scroll_settle_deadline.max(w.scroll_settle_at);
    }
    let scroll_settling = now < scroll_settle_deadline;
    let last_scroll_commit = state
        .with_window(window_key, |w| w.sub.last_scroll_commit_at)
        .unwrap_or(0.0);
    let periodic_math_flush = scroll_settling
        && state.app.islands.math.has_deferred_ready()
        && (now - last_scroll_commit) >= SCROLL_PERIODIC_COMMIT_SECS;
    let allow_island_commit = !scroll_settling || periodic_math_flush;

    let scale = tx.scale().max(1.0);
    state.with_window_mut(window_key, |w| {
        if (w.display_scale - scale).abs() > f32::EPSILON {
            w.display_scale = scale;
            changed = true;
        }
    });
    let islands_changed = state
        .app
        .islands
        .poll_deferred(scale, now, allow_island_commit);
    if islands_changed {
        // Land async math, Mermaid, highlight, and media updates in one frame
        // without spring-bouncing neighboring blocks.
        tx.instant();
        if scroll_settling {
            state.with_window_mut(window_key, |w| w.sub.last_scroll_commit_at = now);
        }
    }
    changed |= islands_changed;
    if scroll_settling && state.app.islands.has_deferred_work() {
        let periodic_due = if state.app.islands.math.has_deferred_ready() {
            last_scroll_commit + SCROLL_PERIODIC_COMMIT_SECS + 0.005
        } else {
            f64::INFINITY
        };
        tx.wake_at((scroll_settle_deadline + 0.005).min(periodic_due));
    }
    if state.app.islands.media.has_active_player() && tx.window_visible() {
        let any_focused = state.windows.values().any(|w| w.window_focused);
        let cadence = if any_focused { 1.0 / 30.0 } else { 1.0 / 15.0 };
        tx.wake_at(now + cadence);
    }
    (changed, scale)
}

pub(super) fn poll_github_and_fs(
    state: &mut WorkbenchState,
    window_key: &str,
    now: f64,
    now_inst: Instant,
    tx: &mut Tx,
    deferred: &mut PollDeferred,
) -> (bool, Vec<GitHubHostAction>) {
    let mut changed = state.app.github.poll(now, Some(tx));
    let owns_gh = state
        .app
        .github
        .owns_window(window_key, |k| state.windows.contains_key(k));
    let gh_actions = if owns_gh {
        for notice in state.app.github.take_notices() {
            push_simple_toast(&mut deferred.toasts, notice.kind, notice.message);
        }
        state.app.github.take_actions()
    } else {
        Vec::new()
    };

    let fs_update = state.workspace.poll_file_events_at(now_inst);
    if let Some(delay) = fs_update.next_poll_in {
        tx.wake_after(delay);
    }
    if let Some(reason) = fs_update.degraded {
        let should_report = state
            .with_window(window_key, |w| {
                w.sub.watch_degraded_reported.as_deref() != Some(reason.as_str())
            })
            .unwrap_or(false);
        if should_report {
            changed = true;
            let msg = crate::i18n::tr_fmt!("disk.watch_degraded", reason => reason.clone());
            state.with_window_mut(window_key, |window| {
                window.sub.watch_degraded_reported = Some(reason);
                window.sub.notifications.show_global(
                    pica_workbench::NoticeKind::Watch,
                    pica_workbench::NoticeSeverity::Warning,
                    msg.clone(),
                    msg.clone(),
                );
                window.sub.toasts.push_warning(msg, now, Some(tx));
            });
        }
    }
    if !fs_update.changes.is_none() {
        changed = true;
        let glossary_changed = match &fs_update.changes {
            pica_workspace::FileChanges::None => false,
            pica_workspace::FileChanges::Rescan => true,
            pica_workspace::FileChanges::Paths(paths) => paths
                .iter()
                .any(|p| pica_workspace::is_glossary_vault_rel(p.as_str())),
        };
        let workspace_syntax_changed = match &fs_update.changes {
            pica_workspace::FileChanges::None => false,
            pica_workspace::FileChanges::Rescan => true,
            pica_workspace::FileChanges::Paths(paths) => paths
                .iter()
                .any(|p| p.as_str() == pica_markdown::WORKSPACE_SYNTAX_FILE),
        };
        let sidecar_changed = match &fs_update.changes {
            pica_workspace::FileChanges::None => false,
            pica_workspace::FileChanges::Rescan => true,
            pica_workspace::FileChanges::Paths(paths) => paths
                .iter()
                .any(|p| pica_workspace::is_sidecar_rel(p.as_str())),
        };
        let reloaded_ws_syntax = workspace_syntax_changed
            .then(|| crate::custom_syntax::load_workspace_custom_syntax(state.workspace.root()));
        let committed_settings = reloaded_ws_syntax
            .as_ref()
            .map(|_| state.settings_session().borrow().settings().clone());
        let glossary_root = glossary_changed.then(|| state.workspace.root().to_path_buf());
        let glossary_global = state
            .with_window(window_key, |w| {
                w.settings_panel
                    .applied_settings()
                    .glossary
                    .global_dir_path()
            })
            .flatten();
        let prefer_sync_inbox = state.isolated || cfg!(test) || rune::is_headless();
        let ws_root_for_inbox = state.workspace.root().to_path_buf();
        for window in state.windows.values_mut() {
            window
                .sub
                .files_panel
                .refresh_changes(&fs_update.changes, &state.workspace);
            window
                .sub
                .folder_browser
                .on_file_changes(&state.workspace, &fs_update.changes);
            if window.sub.session_mode.is_quick_note() {
                window
                    .sub
                    .inbox_panel
                    .refresh(ws_root_for_inbox.clone(), prefer_sync_inbox);
            }
            if let Some(ref root) = glossary_root {
                window
                    .sub
                    .schedule_glossary_reload(root.clone(), glossary_global.clone());
            }
            if sidecar_changed && state.has_workspace && window.sub.session_mode.is_workspace() {
                window.sub.sidecar.mark_disk_dirty();
            }
            if let Some(ref rules) = reloaded_ws_syntax
                && window.sub.workspace_custom_syntax != *rules
            {
                window.sub.workspace_custom_syntax = rules.clone();
                window.snapshot_cache.borrow_mut().clear();
                window.sub.theme_epoch = window.sub.theme_epoch.saturating_add(1);
                if let Some(ref committed) = committed_settings
                    && !window.syntax_studio.is_dirty()
                {
                    window.syntax_studio.sync_baselines(committed, rules);
                }
            }
        }
        reconcile_open_documents_for_changes(state, window_key, Some(&fs_update.changes), tx);
        match &fs_update.changes {
            pica_workspace::FileChanges::None => {}
            pica_workspace::FileChanges::Rescan => {
                state.publish_host_event("workspace_rescan", serde_json::json!({}));
            }
            pica_workspace::FileChanges::Paths(paths) => {
                let changed_paths: Vec<&str> = paths.iter().map(|p| p.as_str()).collect();
                state.publish_host_event(
                    "file_changed",
                    serde_json::json!({ "paths": changed_paths }),
                );
            }
        }
    }
    (changed, gh_actions)
}

pub(super) fn apply_deferred_transitions_and_actions(
    state: &mut WorkbenchState,
    window_key: &str,
    deferred: PollDeferred,
    gh_actions: Vec<GitHubHostAction>,
    tx: &mut Tx,
) {
    if let Some(transition) = deferred.plugin_transition {
        let applied = state.applied_settings(window_key);
        state
            .app
            .github
            .set_site_publishing_enabled(applied.plugins.enabled(plugin_ids::SITE_PUBLISHING));
        state
            .app
            .github
            .set_github_manager_enabled(applied.plugins.enabled(plugin_ids::GITHUB_MANAGER));
        if transition.is_disabled(plugin_ids::GITHUB) {
            state.app.github.teardown();
        }
        for window in state.windows.values_mut() {
            window.sub.apply_plugin_transition(
                &transition,
                &applied,
                &mut state.workspace,
                state.isolated,
            );
        }
    }

    for action in gh_actions {
        dispatch_github_action(state, window_key, action, tx);
    }
    for action in deferred.sync_actions {
        dispatch_sync_action(state, window_key, action, tx);
    }
    for action in deferred.feishu_actions {
        dispatch_feishu_action(state, window_key, action, tx);
    }
    for action in deferred.publish_actions {
        dispatch_publish_action(state, window_key, action, tx);
    }
    for action in deferred.res_actions {
        dispatch_resource_action(state, window_key, action, tx);
    }
}
