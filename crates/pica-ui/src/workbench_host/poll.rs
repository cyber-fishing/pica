//! Background host polling (`poll_all`), deferred startup, and non-blocking state sync.

#[allow(unused_imports)]
use super::{
    commands_nav::*, ipc_save::*, mode_dock::*, session_recovery::*, subsystems_dispatch::*, *,
};

#[derive(Default)]
struct PollDeferred {
    sync_actions: Vec<SyncHostAction>,
    feishu_actions: Vec<FeishuHostAction>,
    publish_actions: Vec<PublishHostAction>,
    res_actions: Vec<ResourceAction>,
    toasts: Vec<ToastItem>,
    mutated_docs: Vec<DocumentId>,
    plugin_transition: Option<PluginTransition>,
}

fn push_simple_toast(toasts: &mut Vec<ToastItem>, severity: ToastSeverity, title: String) {
    toasts.push(ToastItem {
        severity,
        title,
        description: None,
        action: None,
        duration_secs: None,
    });
}

fn fnv1a_bytes(sig: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *sig ^= u64::from(b);
        *sig = sig.wrapping_mul(0x0100_0000_01b3);
    }
}

fn collect_open_doc_texts(workspace: &LiveWorkspace) -> Vec<(WorkspacePath, String)> {
    workspace
        .open_documents()
        .filter_map(|(id, path)| {
            let doc = workspace.document(id)?;
            Some((path.clone(), doc.text().to_string()))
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

    // 1. Poll shared app-level hosts (islands, GitHub, filesystem watcher, IPC/MCP, appearance).
    let (islands_changed, scale) = poll_islands_and_scroll(state, window_key, now, tx);
    changed |= islands_changed;

    let mut deferred = PollDeferred::default();
    let (gh_fs_changed, gh_actions) = poll_github_and_fs(state, window_key, now, tx, &mut deferred);
    changed |= gh_fs_changed;

    changed |= poll_ipc_and_appearance(state, window_key, tx);

    // 2. Poll window-scoped hosts via a single split-borrowed WindowCtx.
    if let Some(mut ctx) = state.window_ctx(window_key) {
        let now_inst = Instant::now();
        ctx.app.usage_tracker.tick_activity(now_inst, false);
        changed |= ctx.window.search_host.drain(ctx.workspace);
        changed |= ctx.window.settings_panel.poll();
        if let Some(ws_stats) = ctx.window.sub.workspace_stats.poll().cloned() {
            ctx.app
                .usage_tracker
                .record_workspace_scan(ctx.workspace.root(), &ws_stats);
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
            now_inst,
            active_id,
            active_path.as_ref(),
            active_rev,
            &mut deferred,
        );
        changed |= poll_visible_media_and_math(&mut ctx, &applied, scale, active_id, active_rev);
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

    // 3. Drain tray actions, async staged opens, session restore/flush, plugin transitions & actions.
    changed |= poll_tray_actions(state, window_key, tx);
    changed |= poll_staged_opens(state, window_key, now, tx);
    changed |= poll_session_restore_and_flush(state, window_key, now, tx);
    apply_deferred_transitions_and_actions(state, window_key, deferred, gh_actions, tx);
    sync_native_menu(state, window_key);
    changed
}

fn poll_islands_and_scroll(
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
    if islands_changed && scroll_settling {
        state.with_window_mut(window_key, |w| w.sub.last_scroll_commit_at = now);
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
    if state.app.islands.media.has_active_player() {
        let any_focused = state.windows.values().any(|w| w.window_focused);
        let cadence = if any_focused { 1.0 / 30.0 } else { 1.0 / 15.0 };
        tx.wake_at(now + cadence);
    }
    (changed, scale)
}

fn poll_github_and_fs(
    state: &mut WorkbenchState,
    window_key: &str,
    now: f64,
    tx: &mut Tx,
    deferred: &mut PollDeferred,
) -> (bool, Vec<GitHubHostAction>) {
    let mut changed = state.app.github.poll(now, Some(tx));
    for notice in state.app.github.take_notices() {
        push_simple_toast(&mut deferred.toasts, notice.kind, notice.message);
    }
    let gh_actions = state.app.github.take_actions();

    let fs_update = state.workspace.poll_file_events();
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
        reconcile_open_documents(state, window_key, tx);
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

fn poll_ipc_and_appearance(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) -> bool {
    let mut changed = false;
    let applied_settings = state.applied_settings(window_key);
    state
        .workspace
        .mcp_mut()
        .set_mode(map_write_mode(applied_settings.mcp.write_mode));
    state
        .workspace
        .mcp_mut()
        .set_agent_review(applied_settings.mcp.allow_agent_review);

    let ipc_events = state
        .app
        .single_instance
        .as_ref()
        .map(SingleInstanceHost::poll)
        .unwrap_or_default();
    for event in ipc_events {
        match event {
            IpcEvent::Activate => {
                state.ensure_primary_window_visible(tx);
                changed = true;
            }
            IpcEvent::OpenPath(path) => {
                open_recent_path(state, window_key, &path, tx);
                state.ensure_primary_window_visible(tx);
                changed = true;
            }
            IpcEvent::CliCommand {
                workspace,
                command,
                args,
                client,
                mode,
                reply_tx,
            } => {
                let (result, ui_mutated) = handle_cli_command_tracked(
                    state,
                    window_key,
                    workspace.as_deref(),
                    &command,
                    args,
                    client.as_deref(),
                    mode.as_deref(),
                    tx,
                );
                changed |= ui_mutated;
                let response = match result {
                    Ok(data) => pica_ipc::Response::CommandResult { data },
                    Err((code, message)) => pica_ipc::Response::Error { code, message },
                };
                let _ = reply_tx.send(response);
            }
        }
    }

    if state.app.locale.apply(applied_settings.general.language) {
        changed = true;
    }
    let sans_family = applied_settings
        .typography
        .font_family
        .as_deref()
        .unwrap_or("Inter");
    let mono_family = applied_settings
        .typography
        .mono_font_family
        .as_deref()
        .unwrap_or("ui-monospace");
    let desired_fonts = (sans_family.to_owned(), mono_family.to_owned());
    let custom_fonts_requested = sans_family != "Inter" || mono_family != "ui-monospace";
    if (state.app.last_font_families.is_some() || custom_fonts_requested)
        && state.app.last_font_families.as_ref() != Some(&desired_fonts)
    {
        tx.set_font_families(sans_family, mono_family);
        state.app.last_font_families = Some(desired_fonts);
        changed = true;
    }

    let theme_key = {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let (sys_dark, settings_rev) = state
            .with_window(window_key, |w| {
                (
                    w.last_system_dark.get(),
                    w.settings_panel.applied_revision(),
                )
            })
            .unwrap_or((false, 0));
        crate::settings::resolved_dark(applied_settings.appearance.theme, sys_dark).hash(&mut h);
        settings_rev.hash(&mut h);
        h.finish()
    };
    state.with_window_ctx(window_key, |ctx| {
        if ctx.window.sub.last_theme_key != Some(theme_key) {
            ctx.window.sub.last_theme_key = Some(theme_key);
            ctx.window.sub.theme_epoch = ctx.window.sub.theme_epoch.saturating_add(1);
            ctx.app.islands.sync_theme_epoch(ctx.window.sub.theme_epoch);
        }
    });
    changed
}

fn poll_desktop_chrome_and_probes(ctx: &mut WindowCtx<'_>, applied: &Settings) -> bool {
    if ctx.isolated {
        return false;
    }
    let mut changed = false;
    let pending_attention =
        ctx.app.inline_review.total_count() > 0 || ctx.window.sub.review.pending_count() > 0;
    if ctx.app.last_app_icon_state != Some(pending_attention) {
        ctx.app.last_app_icon_state = Some(pending_attention);
        crate::app_icon::apply_runtime_app_icon_async(pending_attention);
    }
    if ctx.app.last_color_scheme != Some(applied.appearance.theme) {
        ctx.app.last_color_scheme = Some(applied.appearance.theme);
        if let Some(handle) = ctx.app.app_handle.borrow().as_ref() {
            let scheme = match applied.appearance.theme {
                pica_settings::ThemeSetting::System => rune::ColorScheme::System,
                pica_settings::ThemeSetting::Light => rune::ColorScheme::Light,
                pica_settings::ThemeSetting::Dark => rune::ColorScheme::Dark,
            };
            handle.set_color_scheme(scheme);
        }
    }
    if ctx.window.sub.startup_ready_done {
        let mut probe_sig: u64 = 0xcbf2_9ce4_8422_2325;
        let mut probe_targets: Vec<(PathBuf, bool)> = Vec::new();
        fnv1a_bytes(&mut probe_sig, b"\x01");
        for p in ctx.window.sub.session_persistence.pinned_workspaces() {
            fnv1a_bytes(&mut probe_sig, p.to_string_lossy().as_bytes());
            fnv1a_bytes(&mut probe_sig, b"\0");
            probe_targets.push((p.clone(), true));
        }
        fnv1a_bytes(&mut probe_sig, b"\x02");
        for entry in ctx
            .window
            .sub
            .session_persistence
            .app_state
            .recent_workspaces()
        {
            fnv1a_bytes(&mut probe_sig, entry.path.to_string_lossy().as_bytes());
            fnv1a_bytes(&mut probe_sig, b"\0");
            probe_targets.push((entry.path.clone(), true));
        }
        fnv1a_bytes(&mut probe_sig, b"\x03");
        for entry in ctx.window.sub.session_persistence.app_state.recent_files() {
            fnv1a_bytes(&mut probe_sig, entry.path.to_string_lossy().as_bytes());
            fnv1a_bytes(&mut probe_sig, b"\0");
            probe_targets.push((entry.path.clone(), false));
        }
        if ctx.window.sub.last_path_probe_sig != probe_sig {
            ctx.window.sub.last_path_probe_sig = probe_sig;
            let probe_all = |targets: Vec<(PathBuf, bool)>| -> BTreeMap<PathBuf, bool> {
                targets
                    .into_iter()
                    .map(|(p, expect_dir)| {
                        let ok = if expect_dir { p.is_dir() } else { p.is_file() };
                        (p, ok)
                    })
                    .collect()
            };
            if ctx.isolated || cfg!(test) || rune::is_headless() {
                ctx.window.sub.path_exists_cache = probe_all(probe_targets);
            } else {
                let (ptx, prx) = std::sync::mpsc::channel();
                ctx.window.sub.path_probe_rx = Some(prx);
                let waker = ctx.window.sub.waker.clone();
                let _ = rune::task::spawn("pica-path-probe", move || {
                    let _ = ptx.send(probe_all(probe_targets));
                    if let Some(w) = waker {
                        w();
                    }
                });
            }
        }
        if let Some(rx) = &ctx.window.sub.path_probe_rx
            && let Ok(map) = rx.try_recv()
        {
            ctx.window.sub.path_probe_rx = None;
            if ctx.window.sub.path_exists_cache != map {
                ctx.window.sub.path_exists_cache = map;
                ctx.window.sub.last_tray_sig = 0;
                changed = true;
            }
        }
    }
    if ctx.window_key == crate::state::MAIN_WINDOW_KEY {
        let locale_tag = ctx.app.locale.tag().to_owned();
        let tray_sig = compute_tray_sync_signature(
            ctx.window.sub.last_path_probe_sig,
            applied.general.show_tray_icon,
            &locale_tag,
            &ctx.window.sub.path_exists_cache,
        );
        if ctx.window.sub.last_tray_sig != tray_sig {
            ctx.window.sub.last_tray_sig = tray_sig;
            let mut tray_workspaces: Vec<(PathBuf, bool)> = Vec::new();
            for p in ctx.window.sub.session_persistence.pinned_workspaces() {
                if ctx.window.sub.cached_path_exists(p)
                    && !tray_workspaces.iter().any(|(x, _)| x == p)
                {
                    tray_workspaces.push((p.clone(), true));
                }
            }
            for entry in ctx
                .window
                .sub
                .session_persistence
                .app_state
                .recent_workspaces()
            {
                if ctx.window.sub.cached_path_exists(&entry.path)
                    && !tray_workspaces.iter().any(|(x, _)| x == &entry.path)
                {
                    tray_workspaces.push((entry.path.clone(), false));
                }
            }
            ctx.app.tray.sync(
                applied.general.show_tray_icon,
                ctx.isolated,
                &locale_tag,
                &tray_workspaces,
            );
        }
    }
    changed
}

pub(crate) fn compute_tray_sync_signature(
    path_probe_sig: u64,
    show_tray_icon: bool,
    locale_tag: &str,
    path_exists_cache: &BTreeMap<PathBuf, bool>,
) -> u64 {
    let mut sig: u64 = 0xcbf2_9ce4_8422_2325;
    fnv1a_bytes(&mut sig, &path_probe_sig.to_le_bytes());
    fnv1a_bytes(&mut sig, &[u8::from(show_tray_icon)]);
    fnv1a_bytes(&mut sig, locale_tag.as_bytes());
    fnv1a_bytes(&mut sig, b"\0");
    for (path, exists) in path_exists_cache {
        fnv1a_bytes(&mut sig, path.to_string_lossy().as_bytes());
        fnv1a_bytes(&mut sig, &[u8::from(*exists), 0]);
    }
    if sig == 0 { 1 } else { sig }
}

fn poll_active_doc_and_channels(
    ctx: &mut WindowCtx<'_>,
    active_id: Option<DocumentId>,
    active_path: Option<&WorkspacePath>,
    active_rev: Option<pica_buffer::Revision>,
    now: f64,
) -> bool {
    let mut changed =
        ctx.window
            .search_host
            .schedule_outline(ctx.workspace, active_path, active_rev);

    let prev_sidecar_doc = ctx.window.sub.sidecar.active().map(|a| a.doc_id);
    let sidecar_target = if ctx.has_workspace && ctx.window.sub.session_mode.is_workspace() {
        active_id.zip(active_path).and_then(|(id, path)| {
            let doc = ctx.workspace.document(id)?;
            Some(crate::sidecar_host::SidecarDocRef {
                doc_id: id,
                doc_rel: path.as_str(),
                doc,
            })
        })
    } else {
        None
    };
    let prefer_sync_sidecar = ctx.isolated || cfg!(test) || rune::is_headless();
    if ctx
        .window
        .sub
        .sidecar
        .poll(sidecar_target, prefer_sync_sidecar)
    {
        changed = true;
    }
    let next_sidecar_doc = ctx.window.sub.sidecar.active().map(|a| a.doc_id);
    if prev_sidecar_doc != next_sidecar_doc {
        ctx.window.sub.comments_panel.clear_for_doc_switch();
        ctx.window.sub.table_resize_preview = None;
    }

    // Keep cached active document word/line stats warm and record edit deltas.
    if let Some(id) = active_id
        && let Some(rev) = active_rev
        && ctx.window.sub.doc_word_stats.peek(id, rev).is_none()
        && let Some(doc) = ctx.workspace.document(id)
    {
        let is_large = doc.text().len() > 64 * 1024;
        let has_baseline = ctx.window.sub.doc_word_stats.peek_latest(id).is_some();
        let debounced = is_large
            && has_baseline
            && ctx
                .window
                .sub
                .last_word_stats_at
                .is_some_and(|at| at.elapsed() < Duration::from_millis(400));
        if !debounced {
            let stats = ctx
                .window
                .sub
                .doc_word_stats
                .get_or_compute_rope(id, rev, doc.text());
            ctx.window.sub.last_word_stats_at = Some(Instant::now());
            let (cur_lines, cur_words) = (stats.lines as u64, stats.words as u64);
            if let Some((prev_lines, prev_words)) = ctx
                .window
                .sub
                .doc_line_word_watermarks
                .insert(id, (cur_lines, cur_words))
            {
                let dl = cur_lines.saturating_sub(prev_lines);
                let dw = cur_words.saturating_sub(prev_words);
                if dl > 0 || dw > 0 {
                    ctx.app.usage_tracker.record_edit_delta(dl, dw);
                }
            }
        }
    }

    if let Some(rx) = &ctx.window.sub.empty_stage_rx
        && let Ok(notes) = rx.try_recv()
    {
        ctx.window.sub.empty_stage_recent_notes = notes;
        ctx.window.sub.empty_stage_rx = None;
        changed = true;
    }
    if let Some(rx) = &ctx.window.sub.glossary_rx
        && let Ok((entries, records)) = rx.try_recv()
    {
        ctx.window.sub.workspace_glossary = entries;
        ctx.window.sub.workspace_glossary_records = records;
        ctx.window.sub.glossary_epoch = ctx.window.sub.glossary_epoch.wrapping_add(1);
        ctx.window.sub.glossary_rx = None;
        changed = true;
    }
    if let Some(rx) = &ctx.window.sub.custom_syntax_rx
        && let Ok(rules) = rx.try_recv()
    {
        ctx.window.sub.workspace_custom_syntax = rules.clone();
        ctx.window.sub.custom_syntax_rx = None;
        ctx.window.snapshot_cache.borrow_mut().clear();
        if !ctx.window.syntax_studio.is_dirty() {
            let committed = ctx.window.settings_panel.applied_settings();
            ctx.window.syntax_studio.sync_baselines(&committed, &rules);
        }
        changed = true;
    }
    changed |= ctx.window.sub.files_panel.poll_note_titles();
    changed |= ctx.window.sub.inbox_panel.poll();
    if ctx.window.sub.session_mode.is_quick_note() {
        ctx.window
            .sub
            .inbox_panel
            .set_active_rel(active_path.map(|p| p.as_str().to_owned()));
    }
    let (site_vis_changed, site_vis_err) = ctx.window.sub.site_visibility.poll();
    changed |= site_vis_changed;
    if let Some(err) = site_vis_err {
        ctx.toast_error(err, now, None);
        changed = true;
    }
    if let Some(rx) = &ctx.window.sub.location_siblings_titles_rx
        && let Ok((dir_key, batch)) = rx.try_recv()
    {
        ctx.window.sub.location_siblings_titles_rx = None;
        if let Some(pop) = ctx.window.sub.location_siblings.as_mut()
            && pop.dir == dir_key
        {
            for (rel, title) in batch {
                if let Some(item) = pop.entries.iter_mut().find(|e| e.rel_path == rel)
                    && item.title != title
                {
                    item.title = title;
                    changed = true;
                }
            }
        }
    }
    // Defensive sync: any session-created Quick Note placeholder that became non-empty or
    // dirty is immediately promoted out of `session_placeholders` so it is never auto-deleted.
    if let WindowSessionMode::QuickNote {
        session_placeholders,
    } = &mut ctx.window.sub.session_mode
        && let Some(id) = active_id
        && let Some(path) = active_path
        && let Some(doc) = ctx.workspace.document(id)
        && (pica_buffer::TextSource::end(doc.text()).get() > 0 || doc.is_dirty())
    {
        session_placeholders.remove(path.as_str());
    }
    changed
}

fn poll_spell_checker(
    ctx: &mut WindowCtx<'_>,
    applied: &Settings,
    active_id: Option<DocumentId>,
    active_path: Option<&WorkspacePath>,
) -> bool {
    let mut changed = false;
    if let Some(word) = ctx
        .window
        .settings_panel
        .requests_mut()
        .spell_dict_add
        .take()
        && matches!(ctx.window.sub.spell.add_user_word(&word), Ok(true))
    {
        changed = true;
    }
    if let Some(word) = ctx
        .window
        .settings_panel
        .requests_mut()
        .spell_dict_remove
        .take()
        && matches!(ctx.window.sub.spell.remove_user_word(&word), Ok(true))
    {
        changed = true;
    }
    if ctx.window.settings_panel.is_open() {
        let words = ctx.window.sub.spell.user_dictionary().list_words();
        changed |= ctx.window.settings_panel.sync_spell_dict_words(words);
    }

    let level = applied.editor.spell_check;
    if !level.is_enabled() {
        changed |= ctx.window.sub.spell.disable_and_clear();
        return changed;
    }
    let ime_composing = ctx.window.composition_doc().is_some();
    let is_markdown = active_path.is_none_or(WorkspacePath::is_markdown);
    let md_id = active_id.filter(|_| is_markdown);
    let session = md_id.and_then(|id| ctx.workspace.document(id));
    let visible = ctx.window.sub.last_visible_row_range.clone();
    let waker = ctx.window.sub.waker.clone();
    let opts = pica_markdown::SpellRangeOptions::default();
    changed |= ctx.window.sub.spell.poll_document(
        level,
        md_id,
        session,
        visible,
        ime_composing,
        &opts,
        waker,
    );
    changed
}

#[allow(clippy::too_many_arguments)]
fn poll_backup_and_workspace_stats(
    ctx: &mut WindowCtx<'_>,
    applied: &Settings,
    now_inst: Instant,
    active_id: Option<DocumentId>,
    active_path: Option<&WorkspacePath>,
    active_rev: Option<pica_buffer::Revision>,
    deferred: &mut PollDeferred,
) -> bool {
    let mut changed = false;
    let backup_plugin_enabled = ctx
        .window
        .settings_panel
        .draft()
        .plugins
        .enabled(plugin_ids::BACKUP_SYNC);
    let backup_settings_visible = backup_plugin_enabled
        && ctx.window.settings_panel.is_open()
        && ctx.window.settings_panel.effective_section()
            == Some(crate::settings_sections::SettingsSection::Backup);
    ctx.window
        .sub
        .sync_panel
        .set_visible(backup_settings_visible);
    if ctx.window.sub.session_mode.is_workspace()
        && applied.plugins.enabled(plugin_ids::BACKUP_SYNC)
    {
        ctx.window
            .sub
            .sync_panel
            .tick_auto_backup(now_inst, !ctx.isolated);
    }

    let stats_visible = ctx.window.settings_panel.is_open()
        && ctx.window.settings_panel.effective_section()
            == Some(crate::settings_sections::SettingsSection::Statistics);
    if std::mem::take(&mut ctx.window.settings_panel.requests_mut().stats_refresh)
        && ctx.window.sub.session_mode.is_workspace()
    {
        ctx.app.usage_tracker.tick_activity(now_inst, true);
        ctx.window.sub.workspace_stats.refresh();
        changed = true;
    }
    if std::mem::take(&mut ctx.window.settings_panel.requests_mut().media_vault_gc)
        && ctx.window.sub.session_mode.is_workspace()
    {
        let open_docs = collect_open_doc_texts(ctx.workspace);
        ctx.window.sub.workspace_stats.start_media_gc(
            pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
            open_docs,
            0,
            true,
        );
        changed = true;
    }
    if std::mem::take(&mut ctx.window.settings_panel.requests_mut().clean_empty_dirs)
        && ctx.window.sub.session_mode.is_workspace()
    {
        ctx.window.sub.workspace_stats.start_clean_empty_dirs();
        changed = true;
    }
    if let Some(disposition) = ctx
        .window
        .settings_panel
        .requests_mut()
        .media_collect
        .take()
        && ctx.window.sub.session_mode.is_workspace()
    {
        let open_docs = collect_open_doc_texts(ctx.workspace);
        ctx.window.sub.workspace_stats.start_media_collect(
            pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
            open_docs,
            disposition,
        );
        changed = true;
    }

    changed |= ctx.window.sub.workspace_stats.poll_collect_progress();
    if let Some(collect_result) = ctx.window.sub.workspace_stats.poll_media_collect() {
        changed = true;
        handle_media_collect_result(ctx, collect_result, deferred);
    }
    if let Some(final_report) = ctx.window.sub.workspace_stats.poll_finalize_originals() {
        changed = true;
        ctx.window.sub.files_panel.refresh(ctx.workspace);
        ctx.window.sub.folder_browser.refresh(ctx.workspace);
        ctx.window.sub.workspace_stats.refresh();
        deferred
            .toasts
            .push(media_collect_completion_toast(&final_report));
    }
    if let Some(empty_outcome) = ctx.window.sub.workspace_stats.poll_clean_empty_dirs() {
        changed = true;
        handle_clean_empty_dirs_result(ctx, empty_outcome, &mut deferred.toasts);
    }
    if let Some(gc_outcome) = ctx.window.sub.workspace_stats.poll_media_gc() {
        changed = true;
        ctx.window.sub.workspace_stats.refresh();
        if gc_outcome.notify_user {
            match gc_outcome.result {
                Ok(report) if report.removed_files > 0 => {
                    let msg = crate::i18n::tr_fmt!("media_vault.gc_toast_cleaned", count => report.removed_files, size => crate::usage_stats::format_bytes(report.reclaimed_bytes));
                    push_simple_toast(&mut deferred.toasts, ToastSeverity::Success, msg);
                }
                Ok(_) => push_simple_toast(
                    &mut deferred.toasts,
                    ToastSeverity::Info,
                    crate::i18n::tr("media_vault.gc_toast_none"),
                ),
                Err(err) => push_simple_toast(&mut deferred.toasts, ToastSeverity::Error, err),
            }
        }
    }
    if stats_visible {
        ctx.window.sub.workspace_stats.ensure_scanned();
        let active_doc_name = active_path.map(|p| p.file_name().to_owned());
        let active_doc_stats = active_id
            .zip(active_rev)
            .and_then(|(id, rev)| ctx.window.sub.doc_word_stats.peek(id, rev));
        let snap = ctx.app.usage_tracker.snapshot(
            ctx.window.sub.workspace_stats.latest().cloned(),
            ctx.window.sub.workspace_stats.is_scanning(),
            ctx.window.sub.workspace_stats.is_gc_running(),
            ctx.window.sub.workspace_stats.is_collect_running(),
            ctx.window.sub.workspace_stats.is_empty_clean_running(),
            ctx.window.sub.workspace_stats.collect_progress().cloned(),
            ctx.window.settings_panel.media_collect_keep_originals(),
            active_doc_name,
            active_doc_stats,
        );
        changed |= ctx.window.settings_panel.set_usage_insights(snap);
    }
    changed
}

fn handle_media_collect_result(
    ctx: &mut WindowCtx<'_>,
    collect_result: Result<pica_workspace::MediaCollectReport, String>,
    deferred: &mut PollDeferred,
) {
    let mut report = match collect_result {
        Ok(report) => report,
        Err(err) => {
            push_simple_toast(&mut deferred.toasts, ToastSeverity::Error, err);
            return;
        }
    };
    let mut conflicted_sources: BTreeSet<String> = BTreeSet::new();
    let mut conflicted_notes = 0usize;
    let open_updates = std::mem::take(&mut report.updated_open_notes);
    for note in open_updates {
        let doc_id = ctx
            .workspace
            .open_documents()
            .find(|(_, p)| *p == &note.path)
            .map(|(id, _)| id);
        let mut applied = false;
        if let Some(id) = doc_id {
            let pane_id = ctx.window.active_pane_id(id);
            let was_dirty = ctx
                .workspace
                .document(id)
                .is_some_and(pica_editor::DocumentSession::is_dirty);
            let matches_snapshot = ctx
                .workspace
                .document(id)
                .is_some_and(|d| d.text().to_string() == note.expected_original);
            if matches_snapshot && let Some(doc) = ctx.workspace.document_mut(id) {
                let end = doc.text().end();
                let rev = doc.revision();
                let tx_edit = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                    pica_buffer::BufferOffset::ZERO..end,
                    note.updated_text,
                )])
                .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
                if doc
                    .commit(
                        pane_id,
                        &tx_edit,
                        Some(rev),
                        crate::state::monotonic_now_timestamp(),
                    )
                    .is_ok()
                {
                    doc.break_undo_step();
                    applied = true;
                    if !was_dirty {
                        let _ = ctx.workspace.save_document(id);
                    } else if !deferred.mutated_docs.contains(&id) {
                        deferred.mutated_docs.push(id);
                    }
                }
            }
        }
        if !applied {
            conflicted_notes += 1;
            report.rewritten_notes = report.rewritten_notes.saturating_sub(1);
            report.rewritten_links = report.rewritten_links.saturating_sub(note.rewritten_links);
            conflicted_sources.extend(note.source_paths);
        }
    }
    if conflicted_notes > 0 {
        let warn_msg =
            crate::i18n::tr_fmt!("media_vault.collect_toast_conflict", count => conflicted_notes);
        push_simple_toast(&mut deferred.toasts, ToastSeverity::Warning, warn_msg);
    }
    let ready_originals: Vec<String> = std::mem::take(&mut report.pending_open_originals)
        .into_iter()
        .filter(|src| !conflicted_sources.contains(src))
        .collect();
    let protected_originals: Vec<String> = conflicted_sources.into_iter().collect();
    if !ready_originals.is_empty()
        && report.disposition != pica_workspace::CollectDisposition::KeepOriginals
    {
        let disp = report.disposition;
        ctx.window.sub.workspace_stats.start_finalize_originals(
            ready_originals,
            protected_originals,
            disp,
            report,
        );
    } else {
        if report.disposition == pica_workspace::CollectDisposition::KeepOriginals {
            ctx.window.sub.scattered_media_banner_dismissed = true;
        }
        ctx.window.sub.files_panel.refresh(ctx.workspace);
        ctx.window.sub.folder_browser.refresh(ctx.workspace);
        ctx.window.sub.workspace_stats.refresh();
        deferred
            .toasts
            .push(media_collect_completion_toast(&report));
    }
}

fn handle_clean_empty_dirs_result(
    ctx: &mut WindowCtx<'_>,
    empty_outcome: Result<pica_workspace::EmptyDirsReport, String>,
    toasts: &mut Vec<ToastItem>,
) {
    ctx.window.sub.files_panel.refresh(ctx.workspace);
    let cur_folder = ctx.window.sub.folder_browser.folder.clone();
    if !cur_folder.is_empty() && !ctx.workspace.root().join(&cur_folder).is_dir() {
        let mut surviving = cur_folder.as_str();
        while !surviving.is_empty() && !ctx.workspace.root().join(surviving).is_dir() {
            surviving = surviving.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
        ctx.window
            .sub
            .folder_browser
            .open_folder(ctx.workspace, surviving);
    } else {
        ctx.window.sub.folder_browser.refresh(ctx.workspace);
    }
    ctx.window.sub.workspace_stats.refresh();
    match empty_outcome {
        Ok(report) if !report.removed_dirs.is_empty() => {
            let msg = crate::i18n::tr_fmt!("workspace_clean.toast_done", count => report.removed_dirs.len());
            let description = (!report.warnings.is_empty()).then(|| report.warnings.join(" · "));
            toasts.push(ToastItem {
                severity: if report.warnings.is_empty() {
                    ToastSeverity::Success
                } else {
                    ToastSeverity::Warning
                },
                title: msg,
                description,
                action: None,
                duration_secs: None,
            });
        }
        Ok(_) => push_simple_toast(
            toasts,
            ToastSeverity::Info,
            crate::i18n::tr("workspace_clean.toast_none"),
        ),
        Err(err) => push_simple_toast(toasts, ToastSeverity::Error, err),
    }
}

fn poll_visible_media_and_math(
    ctx: &mut WindowCtx<'_>,
    applied: &Settings,
    scale: f32,
    active_id: Option<DocumentId>,
    active_rev: Option<pica_buffer::Revision>,
) -> bool {
    let mut changed = false;
    let note_media_enabled = applied.plugins.enabled(plugin_ids::NOTE_MEDIA);
    let math_enabled = applied.plugins.enabled(plugin_ids::MATH_PREVIEW);
    let doc_surface_visible =
        crate::workbench_chrome::effective_surface(ctx.window) == ActiveSurface::Document;
    let mut visible_doc_panes: Vec<(DocumentId, pica_editor::PaneId)> = Vec::new();
    if doc_surface_visible {
        for dock_pane in ctx.window.sub.dock.panes.values() {
            if let Some(PaneTab::Document(doc_id)) = dock_pane.active_tab()
                && let Some(pane_id) = dock_pane
                    .editor_panes
                    .get(doc_id)
                    .copied()
                    .or_else(|| ctx.window.active_pane_id(*doc_id))
                && !visible_doc_panes
                    .iter()
                    .any(|&(d, p)| d == *doc_id && p == pane_id)
            {
                visible_doc_panes.push((*doc_id, pane_id));
            }
        }
        if let Some(id) = active_id
            && let Some(pane_id) = ctx.window.active_pane_id(id)
            && !visible_doc_panes
                .iter()
                .any(|&(d, p)| d == id && p == pane_id)
        {
            visible_doc_panes.push((id, pane_id));
        }
        let visible_pane_ids: BTreeSet<pica_editor::PaneId> =
            visible_doc_panes.iter().map(|&(_, pid)| pid).collect();
        if ctx.window.snapshot_cache.borrow().len() > visible_pane_ids.len() {
            ctx.window
                .snapshot_cache
                .borrow_mut()
                .retain(|pid, _| visible_pane_ids.contains(pid));
        }
    }

    if note_media_enabled && doc_surface_visible {
        let decode_box_pt =
            crate::rich_islands::decode_box_for_column(applied.typography.max_line_width);
        let decode_box_bits = decode_box_pt.to_bits();
        let mut sync_entries = Vec::new();
        let mut visible_paths = BTreeSet::new();
        for &(doc_id, pane_id) in &visible_doc_panes {
            if let Some(doc) = ctx.workspace.document(doc_id)
                && let Some(pane) = doc.pane(pane_id)
                && let Some(path) = ctx.workspace.document_path(doc_id)
            {
                sync_entries.push((
                    doc_id,
                    doc.revision().get(),
                    pane.projection(),
                    decode_box_bits,
                ));
                visible_paths.insert(path.as_str().to_owned());
            }
        }
        let any_large_doc = visible_doc_panes.iter().any(|&(doc_id, _)| {
            ctx.workspace
                .document(doc_id)
                .is_some_and(|doc| doc.text().len() > 64 * 1024)
        });
        let structure_same = ctx.window.sub.last_media_sync.as_ref().is_some_and(|prev| {
            prev.len() == sync_entries.len()
                && prev
                    .iter()
                    .zip(&sync_entries)
                    .all(|(a, b)| a.0 == b.0 && a.2 == b.2 && a.3 == b.3)
        });
        let revision_debounced = any_large_doc
            && structure_same
            && ctx
                .window
                .sub
                .last_media_sync_at
                .is_some_and(|at| at.elapsed() < Duration::from_millis(400));
        if ctx.window.sub.last_media_sync.as_ref() != Some(&sync_entries) && !revision_debounced {
            ctx.window.sub.last_media_sync = Some(sync_entries);
            ctx.window.sub.last_media_sync_at = Some(Instant::now());
            changed |= ctx
                .app
                .islands
                .media
                .retain_window_documents(ctx.window_key, &visible_paths);
            let mut embeds_by_doc: BTreeMap<DocumentId, Vec<crate::rich_islands::MediaEmbed>> =
                BTreeMap::new();
            for &(doc_id, pane_id) in &visible_doc_panes {
                if let Some(doc) = ctx.workspace.document(doc_id)
                    && let Some(pane) = doc.pane(pane_id)
                {
                    embeds_by_doc
                        .entry(doc_id)
                        .or_default()
                        .extend(crate::rich_islands::media::detect_media_embeds(doc, pane));
                }
            }
            for (doc_id, embeds) in embeds_by_doc {
                if let Some(doc) = ctx.workspace.document(doc_id)
                    && let Some(path) = ctx.workspace.document_path(doc_id)
                {
                    changed |= ctx.app.islands.media.sync_media(
                        ctx.window_key,
                        path.as_str(),
                        doc.revision(),
                        &ctx.workspace.media_files(path),
                        &embeds,
                        decode_box_pt,
                    );
                }
            }
        }
    } else if ctx.window.sub.last_media_sync.take().is_some() {
        changed |= ctx
            .app
            .islands
            .media
            .retain_window_documents(ctx.window_key, &BTreeSet::new());
    }

    if !math_enabled {
        ctx.window.sub.last_math_warmup = None;
        ctx.window.sub.last_math_prefetch = None;
    }
    if let Some(id) = active_id
        && active_rev.is_some()
        && let Some(doc) = ctx.workspace.document(id)
        && let Some(pane_id) = ctx.window.active_pane_id(id)
        && let Some(pane) = doc.pane(pane_id)
        && math_enabled
        && pane.projection().is_rendered()
    {
        let warmup_key = (id, ctx.window.sub.theme_epoch, scale.to_bits());
        if ctx.window.sub.last_math_warmup != Some(warmup_key) {
            ctx.window.sub.last_math_warmup = Some(warmup_key);
            ctx.window.sub.last_math_prefetch = None;
            let block_count = doc.syntax().top_level_count();
            if block_count > 0 {
                let sys_dark = ctx.window.last_system_dark.get();
                let math_theme = crate::settings_host::theme_for_settings(applied, sys_dark);
                let math_sheet = crate::settings_host::stylesheet_for_settings(applied, sys_dark);
                ctx.app.islands.math.schedule_cst_prefetch(
                    doc.text().clone(),
                    doc.syntax().clone(),
                    0..block_count,
                    math_theme,
                    math_sheet,
                    scale,
                    crate::rich_islands::MathPriority::Warmup,
                    crate::rich_islands::MAX_WARMUP_SCAN_KEYS,
                    false,
                );
            }
        }
    }
    changed
}

fn poll_caret_blink_and_surface_sync(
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

    // Caret blink cadence via `Live<Color>` so blinking never rebuilds `view()`.
    let caret_accent =
        crate::settings_host::theme_for_settings(applied, ctx.window.last_system_dark.get()).accent;
    const BLINK_PERIOD: f64 = 0.55;
    const BLINK_IDLE_LIMIT_SECS: f64 = 60.0;
    let elapsed = (now - ctx.window.caret_activity_at).max(0.0);
    if ctx.window.window_focused
        && ctx.window.editor_focused
        && ctx.window.caret_onscreen.get()
        && !rune::is_headless()
        && ctx.window.sub.active_surface == ActiveSurface::Document
        && active_id.is_some()
        && elapsed < BLINK_IDLE_LIMIT_SECS
    {
        let step = (elapsed / BLINK_PERIOD).floor();
        let visible = (step as u64).is_multiple_of(2);
        ctx.window.caret_blink_visible = visible;
        let target_color = if visible {
            caret_accent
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
        if ctx.window.caret_fill.get() != caret_accent {
            ctx.window.caret_fill.set(caret_accent);
        }
    }

    if let Some((_, _, until)) = ctx.window.copied_code_block {
        if now >= until {
            ctx.window.copied_code_block = None;
            changed = true;
        } else {
            tx.wake_at(until);
        }
    }
    changed
}

fn emit_export_terminal(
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

fn sync_all_tracked_tasks(window: &mut crate::state::WindowState) {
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

fn poll_panels_exports_and_tasks(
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

    sync_all_tracked_tasks(ctx.window);

    changed |= ctx.window.sub.comparison.poll();
    changed |= ctx.window.sub.feishu.poll_links(ctx.workspace);
    let feishu_actions = ctx
        .window
        .sub
        .feishu
        .drain(ctx.workspace, &applied.feishu.cli_path);
    if !feishu_actions.is_empty() {
        changed = true;
        deferred.feishu_actions.extend(feishu_actions);
    }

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

    let history_updates = ctx.window.sub.local_history.drain_updates();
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
                    ctx.window.sub.history_ui.selected_id = ctx
                        .window
                        .sub
                        .local_history
                        .snapshots(active_rel_str)
                        .first()
                        .map(|s| s.id);
                }
            }
        }
        changed = true;
    }
    changed
}

fn handle_save_outcome(
    ctx: &mut WindowCtx<'_>,
    doc_id: DocumentId,
    outcome: Result<pica_workspace::SaveOutcome, pica_workspace::WorkspaceError>,
    now: f64,
    tx: &mut Tx,
    toasts: &mut Vec<ToastItem>,
) {
    match outcome {
        Ok(pica_workspace::SaveOutcome::Saved) => {
            ctx.window.sub.autosave.clear_conflict(doc_id);
            ctx.window.sub.autosave.clear_failure(doc_id);
            ctx.window.sub.save_errors.remove(&doc_id);
            ctx.window.sub.hidden_conflict_docs.remove(&doc_id);
            let path_label = ctx
                .workspace
                .document_path(doc_id)
                .map_or_else(|| format!("document {doc_id:?}"), |p| p.as_str().to_owned());
            ctx.window.status = Some(format!("Saved {path_label}"));
            if ctx.window.notice.is_some() {
                let dirty_paths: Vec<String> = ctx
                    .window
                    .pane
                    .tabs()
                    .tabs()
                    .iter()
                    .copied()
                    .filter(|&id| {
                        ctx.workspace
                            .document(id)
                            .is_some_and(pica_editor::DocumentSession::is_dirty)
                    })
                    .map(|id| {
                        ctx.workspace
                            .document_path(id)
                            .map_or_else(|| format!("{id:?}"), |p| p.as_str().to_owned())
                    })
                    .collect();
                ctx.window.notice = (!dirty_paths.is_empty()).then(|| {
                    format!(
                        "Save unsaved changes in {} before closing this window.",
                        dirty_paths.join(", ")
                    )
                });
            }
            let flash_until = now + DOC_FLASH_SECS;
            ctx.window.sub.toasts.dismiss_top_center(now, Some(tx));
            ctx.window.sub.doc_flash = Some(DocActionFlash {
                doc_id,
                kind: DocFlashKind::Saved,
                expires_at: Some(flash_until),
            });
            tx.wake_at(flash_until);
            let notice_gen = ctx
                .window
                .sub
                .notifications
                .generation(doc_id, pica_workbench::NoticeKind::Save);
            ctx.window.sub.notifications.clear_for(
                doc_id,
                pica_workbench::NoticeKind::Save,
                notice_gen,
            );
            ctx.window
                .sub
                .files_panel
                .sync_open_documents(ctx.workspace);
            if let Some(rel) = ctx.workspace.document_path(doc_id).cloned() {
                ctx.window.sub.recovery.discard(ctx.workspace.root(), &rel);
                if let WindowSessionMode::QuickNote {
                    session_placeholders,
                } = &mut ctx.window.sub.session_mode
                {
                    session_placeholders.remove(rel.as_str());
                    let prefer_sync = ctx.isolated || cfg!(test) || rune::is_headless();
                    ctx.window
                        .sub
                        .inbox_panel
                        .refresh(ctx.workspace.root().to_path_buf(), prefer_sync);
                }
                if let Some(doc) = ctx.workspace.document(doc_id) {
                    ctx.window.sub.local_history.record_rope_async(
                        rel.as_str(),
                        doc.text().clone(),
                        crate::local_history::HistoryReason::Saved,
                        false,
                    );
                }
                ctx.app.publish_host_event(
                    ctx.has_workspace.then(|| ctx.workspace.root()),
                    "document_saved",
                    serde_json::json!({ "path": rel.as_str() }),
                );
            }
        }
        Ok(pica_workspace::SaveOutcome::Superseded) => {
            ctx.window.sub.autosave.mark_conflict(doc_id);
        }
        Err(pica_workspace::WorkspaceError::DiskChanged { .. }) => {
            ctx.window.sub.autosave.mark_conflict(doc_id);
            ctx.window.sub.save_errors.remove(&doc_id);
            let path_str = ctx
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned());
            ctx.window
                .sub
                .notifications
                .show_document(pica_workbench::NoticeDraft {
                    document: Some(doc_id),
                    kind: pica_workbench::NoticeKind::Conflict,
                    severity: pica_workbench::NoticeSeverity::Warning,
                    path: path_str,
                    summary: crate::i18n::tr("save_state.conflict"),
                    detail: crate::i18n::tr("save_state.conflict"),
                });
            push_simple_toast(
                toasts,
                ToastSeverity::Warning,
                crate::i18n::tr("save_state.conflict"),
            );
        }
        Err(error) => {
            let err_text = error.to_string();
            ctx.window.sub.save_errors.insert(doc_id, err_text.clone());
            let path_str = ctx
                .workspace
                .document_path(doc_id)
                .map(|p| p.as_str().to_owned());
            ctx.window
                .sub
                .notifications
                .show_document(pica_workbench::NoticeDraft {
                    document: Some(doc_id),
                    kind: pica_workbench::NoticeKind::Save,
                    severity: pica_workbench::NoticeSeverity::Error,
                    path: path_str,
                    summary: crate::i18n::tr("save_state.failed"),
                    detail: err_text.clone(),
                });
            let kind = match &error {
                pica_workspace::WorkspaceError::Io { source, .. } => source.kind(),
                _ => std::io::ErrorKind::Other,
            };
            if ctx.window.sub.autosave.should_report_failure(doc_id, kind) {
                push_simple_toast(toasts, ToastSeverity::Error, err_text);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn poll_saves_recovery_and_media_import(
    ctx: &mut WindowCtx<'_>,
    applied: &Settings,
    now: f64,
    now_inst: Instant,
    tx: &mut Tx,
    active_id: Option<DocumentId>,
    deferred: &mut PollDeferred,
) -> bool {
    let mut changed = false;
    for (doc_id, outcome) in ctx.window.sub.save_flow.drain(ctx.workspace) {
        changed = true;
        handle_save_outcome(ctx, doc_id, outcome, now, tx, &mut deferred.toasts);
    }

    let composing_doc = ctx.window.composition_doc();
    let due_autosave = ctx
        .window
        .sub
        .autosave
        .take_due(&applied.files, now_inst, composing_doc);
    for doc_id in due_autosave {
        let _ = ctx.window.sub.save_flow.start(ctx.workspace, doc_id);
    }
    changed |= ctx.window.sub.recovery.poll_scan();
    if ctx.has_workspace
        && ctx
            .window
            .sub
            .recovery
            .take_startup_notice_pending(ctx.workspace.root())
    {
        changed = true;
        ctx.window.sub.notifications.show_global(
            pica_workbench::NoticeKind::Recovery,
            pica_workbench::NoticeSeverity::Warning,
            crate::i18n::tr("status.notice_kind_recovery"),
            crate::i18n::tr("shell.recovery_notice"),
        );
    }
    if ctx.window.sub.recovery.flush_due(ctx.workspace, now_inst) > 0 {
        changed = true;
    }

    let mut ready_batches = Vec::new();
    if ctx.window.composition_doc().is_none() {
        ready_batches.extend(ctx.window.sub.media_import.take_deferred());
    }
    for event in ctx.window.sub.media_import.drain() {
        changed = true;
        if let ImportEvent::Finished(batch) = event {
            if ctx.window.composition_doc() == Some(batch.document) {
                ctx.window.sub.media_import.defer_insertion(batch);
            } else {
                ready_batches.push(batch);
            }
        }
    }
    for batch in ready_batches {
        changed = true;
        let ts = crate::state::monotonic_now_timestamp();
        let target_still_active = ctx.window.active_document_id() == Some(batch.document)
            && ctx.window.active_pane_id(batch.document) == Some(batch.pane);
        let target_editable = target_still_active
            && ctx
                .workspace
                .document(batch.document)
                .and_then(|d| d.pane(batch.pane))
                .is_some_and(|p| !p.projection().is_read_only());
        if !target_editable {
            if let Some(doc) = ctx.workspace.document_mut(batch.document) {
                doc.untrack(batch.track);
            }
        } else if let Some(doc) = ctx.workspace.document_mut(batch.document) {
            match commit_imported_references(doc, batch.pane, batch.track, &batch.stored, ts) {
                Ok(true) if !deferred.mutated_docs.contains(&batch.document) => {
                    deferred.mutated_docs.push(batch.document);
                }
                Ok(_) => {}
                Err(err) => push_simple_toast(&mut deferred.toasts, ToastSeverity::Warning, err),
            }
        }
        for err in batch.errors {
            push_simple_toast(&mut deferred.toasts, ToastSeverity::Error, err);
        }
    }

    if ctx.window.sub.agent_decorations.prune_expired_in_workspace(
        ctx.workspace,
        active_id,
        now_inst,
    ) {
        changed = true;
    }
    if let Some(expiry) = ctx.window.sub.agent_decorations.next_expiry() {
        let remaining = expiry.saturating_duration_since(now_inst).as_secs_f64();
        tx.wake_at(now + remaining.max(0.01));
    }

    if let Some(flash) = ctx.window.sub.doc_flash.as_mut() {
        match flash.expires_at {
            None => {
                let until = now + DOC_FLASH_SECS;
                flash.expires_at = Some(until);
                tx.wake_at(until);
            }
            Some(until) if now >= until => {
                ctx.window.sub.doc_flash = None;
                if ctx
                    .window
                    .status
                    .as_deref()
                    .is_some_and(|s| s.starts_with("Saved "))
                {
                    ctx.window.status = None;
                }
                changed = true;
            }
            Some(until) => tx.wake_at(until),
        }
    }

    changed |= ctx.window.sub.toasts.poll(now, tx);
    for toast in std::mem::take(&mut deferred.toasts) {
        if toast.placement() == crate::status_chrome::ToastPlacement::TopCenter {
            ctx.window.sub.doc_flash = None;
        }
        ctx.window.sub.toasts.push(None, toast, now, Some(tx));
        changed = true;
    }
    changed
}

fn poll_tray_actions(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) -> bool {
    if window_key != crate::state::MAIN_WINDOW_KEY {
        return false;
    }
    let actions = state.app.tray.drain();
    if actions.is_empty() {
        return false;
    }
    // Defense-in-depth: if any explicit menu pick arrived in the same poll
    // tick as a stray `FocusApp` from `TrayEvent::Activate`, let the explicit
    // menu action own window focus instead of double-firing focus.
    let has_explicit_action = actions
        .iter()
        .any(|action| !matches!(action, crate::tray_host::TrayAction::FocusApp));
    let mut changed = false;
    for action in actions {
        if has_explicit_action && matches!(action, crate::tray_host::TrayAction::FocusApp) {
            continue;
        }
        changed = true;
        match action {
            crate::tray_host::TrayAction::NewQuickNote => {
                start_quick_note(state, window_key, tx);
                crate::window::restore_normal_notebook_window(state, window_key, tx);
                state.ensure_primary_window_visible(tx);
            }
            crate::tray_host::TrayAction::OpenWorkspace(path) => {
                open_recent_path(state, window_key, &path, tx);
                state.ensure_primary_window_visible(tx);
            }
            crate::tray_host::TrayAction::OpenFolderDialog => {
                state.ensure_primary_window_visible(tx);
                dispatch_command_effect(state, window_key, CommandEffect::OpenFolder, tx);
            }
            crate::tray_host::TrayAction::OpenFileDialog => {
                state.ensure_primary_window_visible(tx);
                dispatch_menu_command(state, window_key, MenuCommand::OpenFile, tx);
            }
            crate::tray_host::TrayAction::OpenLauncher => {
                show_workspace_launcher(state, window_key, tx);
                state.ensure_primary_window_visible(tx);
            }
            crate::tray_host::TrayAction::FocusApp => state.ensure_primary_window_visible(tx),
            crate::tray_host::TrayAction::Quit => crate::window::request_workspace_quit(state, tx),
        }
    }
    changed
}

fn finish_staged_open_error(
    state: &mut WorkbenchState,
    window_key: &str,
    token: Option<TaskToken>,
    msg: String,
    now: f64,
    tx: &mut Tx,
) {
    state.with_window_mut(window_key, |w| {
        if let Some(tok) = token {
            w.sub
                .tasks
                .finish(tok, Completion::Failed, msg.clone(), Vec::new(), Vec::new());
        }
        w.sub.toasts.push_error(msg, now, Some(tx));
    });
}

fn poll_staged_opens(state: &mut WorkbenchState, window_key: &str, now: f64, tx: &mut Tx) -> bool {
    let staged_outcomes = state
        .with_window_mut(window_key, |w| w.sub.staged_open.drain())
        .unwrap_or_default();
    if staged_outcomes.is_empty() {
        return false;
    }
    for outcome in staged_outcomes {
        let (pending_restore, token) = state
            .with_window_mut(window_key, |w| {
                let pending = w.sub.pending_tab_restores.remove(&outcome.generation);
                let tok = w
                    .sub
                    .staged_open_tokens
                    .remove(&outcome.generation)
                    .or_else(|| {
                        pending
                            .is_none()
                            .then(|| w.sub.staged_open_token.take())
                            .flatten()
                    });
                (pending, tok)
            })
            .unwrap_or((None, None));
        match outcome.result {
            Ok(Some(loaded)) => match state.workspace.finish_open(loaded) {
                Ok(id) => {
                    let attach_res = if let Some(pending) = pending_restore {
                        let user_switched = state
                            .with_window(window_key, |w| {
                                w.sub.restore_nav_gen != pending.user_nav_gen
                            })
                            .unwrap_or(false);
                        let make_active = !user_switched && pending.make_active;
                        let focus_slot = !user_switched && pending.is_active_pane && make_active;
                        finish_attaching_restored_markdown_doc(
                            state,
                            window_key,
                            id,
                            &pending.path,
                            pending.target_slot,
                            pending.position,
                            &pending.pane_tab_order,
                            make_active,
                            focus_slot,
                            tx,
                        )
                    } else {
                        finish_attaching_markdown_doc(
                            state,
                            window_key,
                            id,
                            &outcome.path,
                            outcome.preview,
                            false,
                            true,
                            true,
                            tx,
                        )
                    };
                    match attach_res {
                        Ok(()) => {
                            if let Some(tok) = token {
                                state.with_window_mut(window_key, |w| {
                                    w.sub.tasks.finish(
                                        tok,
                                        Completion::Succeeded,
                                        outcome.path.file_name(),
                                        Vec::new(),
                                        Vec::new(),
                                    );
                                });
                            }
                        }
                        Err(err) => {
                            finish_staged_open_error(
                                state,
                                window_key,
                                token,
                                err.to_string(),
                                now,
                                tx,
                            );
                        }
                    }
                }
                Err(err) => {
                    finish_staged_open_error(state, window_key, token, err.to_string(), now, tx);
                }
            },
            Ok(None) => {
                if let Some(tok) = token {
                    state.with_window_mut(window_key, |w| {
                        w.sub.tasks.finish(
                            tok,
                            Completion::Cancelled,
                            crate::i18n::tr("tasks.cancelled"),
                            Vec::new(),
                            Vec::new(),
                        );
                    });
                }
            }
            Err(err) => {
                let msg = crate::i18n::tr_fmt!("documents.cannot_open", path => outcome.path.as_str(), error => err);
                finish_staged_open_error(state, window_key, token, msg, now, tx);
            }
        }
    }
    true
}

fn poll_session_restore_and_flush(
    state: &mut WorkbenchState,
    window_key: &str,
    now: f64,
    tx: &mut Tx,
) -> bool {
    let mut changed = false;
    let prepared_restore = state
        .with_window_mut(window_key, |w| {
            w.sub
                .pending_session_restore_rx
                .as_ref()
                .and_then(|rx| rx.try_recv().ok())
                .inspect(|_| {
                    w.sub.pending_session_restore_rx = None;
                })
        })
        .flatten();
    if let Some(prepared) = prepared_restore {
        changed = true;
        let has_open_tab = state
            .with_window(window_key, |w| {
                w.pane.tabs().active().is_some()
                    || !w.sub.pdf_tabs.is_empty()
                    || !w.sub.resource_tabs.is_empty()
            })
            .unwrap_or(false);
        if !has_open_tab {
            for loaded in prepared.loaded_markdown {
                let _ = state.workspace.finish_open(loaded);
            }
            let mut skip_paths = BTreeSet::new();
            for (failed_path, err) in prepared.failed_markdown {
                report_restore_open_error(state, window_key, &failed_path, &err, now, tx);
                skip_paths.insert(failed_path);
            }
            restore_session_state_skipping(state, window_key, &prepared.session, &skip_paths, tx);
            sync_window_title(state, window_key, tx);
            tx.instant();
        }
    }

    let now_flush = Instant::now();
    if state.has_workspace
        && state
            .with_window(window_key, |w| w.sub.session_persistence.is_due(now_flush))
            .unwrap_or(false)
    {
        flush_session_async(state, window_key);
    }
    if state.has_workspace {
        state.with_window_mut(window_key, |window| {
            if window.sub.session_mode.is_workspace()
                && let Some((due, frame)) = window.sub.pending_frame_save
                && due <= now_flush
            {
                window.sub.pending_frame_save = None;
                window.sub.session_persistence.set_window_frame(frame);
            }
            if !window.sub.session_mode.is_workspace()
                && let Some((due, size)) = window.sub.pending_notebook_size_save
                && due <= now_flush
            {
                window.sub.pending_notebook_size_save = None;
                window
                    .sub
                    .session_persistence
                    .set_notebook_window_size(size);
            }
        });
    }

    sync_window_title(state, window_key, tx);
    crate::window::sync_launcher_window_size(state, window_key, tx);
    changed
}

fn apply_deferred_transitions_and_actions(
    state: &mut WorkbenchState,
    window_key: &str,
    deferred: PollDeferred,
    gh_actions: Vec<GitHubHostAction>,
    tx: &mut Tx,
) {
    if let Some(transition) = deferred.plugin_transition {
        let applied = state.applied_settings(window_key);
        state.app.islands.apply_plugin_transition(&transition);
        state
            .app
            .github
            .set_site_publishing_enabled(applied.plugins.enabled(plugin_ids::SITE_PUBLISHING));
        if transition.is_disabled(plugin_ids::GITHUB) {
            state.app.github.teardown();
        }
        for window in state.windows.values_mut() {
            window
                .sub
                .apply_plugin_transition(&transition, &applied, &mut state.workspace);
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
