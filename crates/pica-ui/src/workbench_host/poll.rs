//! Background host polling (`poll_all`), deferred startup, and non-blocking state sync.

#[allow(unused_imports)]
use super::{
    commands_nav::*, ipc_save::*, mode_dock::*, session_recovery::*, subsystems_dispatch::*, *,
};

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
            .windows
            .get(window_key)
            .is_some_and(|w| !w.sub.startup_ready_done)
    {
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.startup_ready_done = true;
        }
        on_app_ready(state, tx);
        changed = true;
    }

    // 1. Poll shared app-level hosts (islands, GitHub, IPC/MCP).
    // Track document scroll motion so background RaTeX math / Tree-sitter highlight
    // completions coalesce into minimal commits:
    // - Off-screen prefetch/warmup fills the math cache silently with ZERO commits.
    // - During continuous scrolling, allow at most one coalesced visible-math batch every
    //   220ms (~4.5 Hz, well under Rune's 25% scroll-commit budget) so newly scrolled-to
    //   formulas appear quickly instead of waiting until inertial scroll ends.
    // - Once scrolling pauses for 45ms, commit all pending ready islands immediately.
    const SCROLL_SETTLE_DELAY_SECS: f64 = 0.045;
    const SCROLL_PERIODIC_COMMIT_SECS: f64 = 0.22;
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
        .windows
        .get(window_key)
        .map_or(0.0, |w| w.sub.last_scroll_commit_at);
    let periodic_math_flush = scroll_settling
        && state.app.islands.math.has_deferred_ready()
        && (now - last_scroll_commit) >= SCROLL_PERIODIC_COMMIT_SECS;
    let allow_island_commit = !scroll_settling || periodic_math_flush;

    let scale = tx.scale().max(1.0);
    if let Some(w) = state.windows.get_mut(window_key)
        && (w.display_scale - scale).abs() > f32::EPSILON
    {
        w.display_scale = scale;
        changed = true;
    }
    let islands_changed = state
        .app
        .islands
        .poll_deferred(scale, now, allow_island_commit);
    if islands_changed
        && scroll_settling
        && let Some(w) = state.windows.get_mut(window_key)
    {
        w.sub.last_scroll_commit_at = now;
    }
    changed |= islands_changed;
    if scroll_settling && state.app.islands.has_deferred_work() {
        let periodic_due = if state.app.islands.math.has_deferred_ready() {
            last_scroll_commit + SCROLL_PERIODIC_COMMIT_SECS + 0.005
        } else {
            f64::INFINITY
        };
        let next_wake = (scroll_settle_deadline + 0.005).min(periodic_due);
        tx.wake_at(next_wake);
    }
    if state.app.islands.media.has_active_player() {
        let any_focused = state.windows.values().any(|w| w.window_focused);
        let cadence = if any_focused { 1.0 / 30.0 } else { 1.0 / 15.0 };
        tx.wake_at(now + cadence);
    }
    changed |= state.app.github.poll(now, Some(tx));
    let gh_notices = state.app.github.take_notices();
    let gh_actions = state.app.github.take_actions();

    // Poll workspace filesystem watcher once per frame.
    let fs_update = state.workspace.poll_file_events();
    if let Some(reason) = fs_update.degraded {
        let should_report = state
            .windows
            .get(window_key)
            .is_some_and(|w| w.sub.watch_degraded_reported.as_deref() != Some(reason.as_str()));
        if should_report {
            changed = true;
            let msg = crate::i18n::text(
                "disk.watch_degraded",
                &[("reason".to_owned(), reason.clone())],
                &format!("Live file watching stopped: {reason}"),
            );
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.watch_degraded_reported = Some(reason);
                window.sub.notifications.show_global(
                    pica_workbench::NoticeKind::Watch,
                    pica_workbench::NoticeSeverity::Warning,
                    msg.clone(),
                    msg.clone(),
                );
                window.sub.toasts.push_warning(msg, now, Some(tx));
            }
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
        let glossary_root = glossary_changed.then(|| state.workspace.root().to_path_buf());
        let glossary_global = state.windows.get(window_key).and_then(|w| {
            w.settings_panel
                .applied_settings()
                .glossary
                .global_dir_path()
        });
        for window in state.windows.values_mut() {
            window
                .sub
                .files_panel
                .refresh_changes(&fs_update.changes, &state.workspace);
            window
                .sub
                .folder_browser
                .on_file_changes(&state.workspace, &fs_update.changes);
            if let Some(ref root) = glossary_root {
                window
                    .sub
                    .schedule_glossary_reload(root.clone(), glossary_global.clone());
            }
        }
        reconcile_open_documents(state, window_key, tx);
    }

    // Poll Unix single-instance & CLI control-plane IPC.
    let applied_settings = state
        .windows
        .get(window_key)
        .map(|w| w.settings_panel.applied_settings())
        .unwrap_or_default();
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
        changed = true;
        match event {
            IpcEvent::Activate => {
                tx.focus_window(window_key);
            }
            IpcEvent::OpenPath(path) => {
                open_recent_path(state, window_key, &path, tx);
                tx.focus_window(window_key);
            }
            IpcEvent::CliCommand {
                workspace,
                command,
                args,
                client,
                mode,
                reply_tx,
            } => {
                let result = handle_cli_command(
                    state,
                    window_key,
                    workspace.as_deref(),
                    &command,
                    args,
                    client.as_deref(),
                    mode.as_deref(),
                    tx,
                );
                let response = match result {
                    Ok(data) => pica_ipc::Response::CommandResult { data },
                    Err((code, message)) => pica_ipc::Response::Error { code, message },
                };
                let _ = reply_tx.send(response);
            }
        }
    }

    // Check locale synchronization, custom font families & theme epoch invalidation.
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
        let (sys_dark, settings_rev) = state.windows.get(window_key).map_or((false, 0), |w| {
            (
                w.last_system_dark.get(),
                w.settings_panel.applied_revision(),
            )
        });
        crate::settings::resolved_dark(applied_settings.appearance.theme, sys_dark).hash(&mut h);
        settings_rev.hash(&mut h);
        h.finish()
    };
    if let Some(window) = state.windows.get_mut(window_key)
        && window.sub.last_theme_key != Some(theme_key)
    {
        window.sub.last_theme_key = Some(theme_key);
        window.sub.theme_epoch = window.sub.theme_epoch.saturating_add(1);
        state.app.islands.sync_theme_epoch(window.sub.theme_epoch);
    }

    // 2. Poll window-scoped hosts.
    let mut deferred_sync_actions = Vec::new();
    let mut deferred_feishu_actions = Vec::new();
    let mut deferred_publish_actions = Vec::new();
    let mut deferred_res_actions = Vec::new();
    let mut deferred_toasts: Vec<ToastItem> = Vec::new();
    let mut mutated_docs: Vec<DocumentId> = Vec::new();
    let mut plugin_transition: Option<PluginTransition> = None;

    for notice in gh_notices {
        let severity = match notice.kind {
            GitHubNoticeKind::Info => ToastSeverity::Info,
            GitHubNoticeKind::Success => ToastSeverity::Success,
            GitHubNoticeKind::Warning => ToastSeverity::Warning,
            GitHubNoticeKind::Error => ToastSeverity::Error,
        };
        deferred_toasts.push(ToastItem {
            severity,
            title: notice.message,
            description: None,
            action: None,
            duration_secs: None,
        });
    }

    if let Some(window) = state.windows.get_mut(window_key) {
        let now_inst = Instant::now();
        state.app.usage_tracker.tick_activity(now_inst, false);
        changed |= window.search_host.drain(&state.workspace);
        changed |= window.settings_panel.poll();
        if let Some(ws_stats) = window.sub.workspace_stats.poll().cloned() {
            state
                .app
                .usage_tracker
                .record_workspace_scan(state.workspace.root(), &ws_stats);
            changed = true;
        }
        if let Some(transition) = window.settings_panel.take_plugin_transition() {
            plugin_transition = Some(transition);
            changed = true;
        }
        let applied = window.settings_panel.applied_settings();
        if !state.isolated {
            let pending_attention =
                state.app.inline_review.total_count() > 0 || window.sub.review.pending_count() > 0;
            if state.app.last_app_icon_state != Some(pending_attention) {
                state.app.last_app_icon_state = Some(pending_attention);
                crate::app_icon::apply_runtime_app_icon_async(pending_attention);
            }
            if state.app.last_color_scheme != Some(applied.appearance.theme) {
                state.app.last_color_scheme = Some(applied.appearance.theme);
                if let Some(handle) = state.app.app_handle.borrow().as_ref() {
                    let scheme = match applied.appearance.theme {
                        pica_settings::ThemeSetting::System => rune::ColorScheme::System,
                        pica_settings::ThemeSetting::Light => rune::ColorScheme::Light,
                        pica_settings::ThemeSetting::Dark => rune::ColorScheme::Dark,
                    };
                    handle.set_color_scheme(scheme);
                }
            }
            if window.sub.startup_ready_done {
                let mut probe_sig: u64 = 0xcbf2_9ce4_8422_2325;
                let mut probe_targets: Vec<(PathBuf, bool)> = Vec::new();
                for p in window.sub.session_persistence.pinned_workspaces() {
                    for &b in p.to_string_lossy().as_bytes() {
                        probe_sig ^= u64::from(b);
                        probe_sig = probe_sig.wrapping_mul(0x0100_0000_01b3);
                    }
                    probe_targets.push((p.clone(), true));
                }
                for entry in window.sub.session_persistence.app_state.recent_workspaces() {
                    for &b in entry.path.to_string_lossy().as_bytes() {
                        probe_sig ^= u64::from(b);
                        probe_sig = probe_sig.wrapping_mul(0x0100_0000_01b3);
                    }
                    probe_targets.push((entry.path.clone(), true));
                }
                for entry in window.sub.session_persistence.app_state.recent_files() {
                    for &b in entry.path.to_string_lossy().as_bytes() {
                        probe_sig ^= u64::from(b);
                        probe_sig = probe_sig.wrapping_mul(0x0100_0000_01b3);
                    }
                    probe_targets.push((entry.path.clone(), false));
                }
                if window.sub.last_path_probe_sig != probe_sig {
                    window.sub.last_path_probe_sig = probe_sig;
                    if state.isolated || cfg!(test) || rune::is_headless() {
                        let mut map = BTreeMap::new();
                        for (p, expect_dir) in probe_targets {
                            let ok = if expect_dir { p.is_dir() } else { p.is_file() };
                            map.insert(p, ok);
                        }
                        window.sub.path_exists_cache = map;
                    } else {
                        let (ptx, prx) = std::sync::mpsc::channel();
                        window.sub.path_probe_rx = Some(prx);
                        let waker = window.sub.waker.clone();
                        let _ = rune::task::spawn("pica-path-probe", move || {
                            let mut map = BTreeMap::new();
                            for (p, expect_dir) in probe_targets {
                                let ok = if expect_dir { p.is_dir() } else { p.is_file() };
                                map.insert(p, ok);
                            }
                            let _ = ptx.send(map);
                            if let Some(w) = waker {
                                w();
                            }
                        });
                    }
                }
                if let Some(rx) = &window.sub.path_probe_rx
                    && let Ok(map) = rx.try_recv()
                {
                    window.sub.path_probe_rx = None;
                    if window.sub.path_exists_cache != map {
                        window.sub.path_exists_cache = map;
                        window.sub.last_tray_sig = 0;
                        changed = true;
                    }
                }
            }
            if window_key == crate::state::MAIN_WINDOW_KEY {
                let locale_tag = state.app.locale.tag().to_owned();
                let mut tray_sig: u64 = window.sub.last_path_probe_sig
                    ^ u64::from(applied.general.show_tray_icon)
                    ^ (window.sub.path_exists_cache.len() as u64).wrapping_mul(31);
                for &b in locale_tag.as_bytes() {
                    tray_sig ^= u64::from(b);
                    tray_sig = tray_sig.wrapping_mul(0x0100_0000_01b3);
                }
                if window.sub.last_tray_sig != tray_sig {
                    window.sub.last_tray_sig = tray_sig;
                    let mut tray_workspaces: Vec<(PathBuf, bool)> = Vec::new();
                    for p in window.sub.session_persistence.pinned_workspaces() {
                        if window.sub.cached_path_exists(p)
                            && !tray_workspaces.iter().any(|(x, _)| x == p)
                        {
                            tray_workspaces.push((p.clone(), true));
                        }
                    }
                    for entry in window.sub.session_persistence.app_state.recent_workspaces() {
                        if window.sub.cached_path_exists(&entry.path)
                            && !tray_workspaces.iter().any(|(x, _)| x == &entry.path)
                        {
                            tray_workspaces.push((entry.path.clone(), false));
                        }
                    }
                    state.app.tray.sync(
                        applied.general.show_tray_icon,
                        state.isolated,
                        &locale_tag,
                        &tray_workspaces,
                    );
                }
            }
        }
        window
            .sub
            .folder_browser
            .set_open_gesture(applied.files.open_gesture);

        // Outline sync for active document.
        let active_id = window.pane.tabs().active();
        let active_path = active_id
            .and_then(|id| state.workspace.document_path(id))
            .cloned();
        let active_rev = active_id
            .and_then(|id| state.workspace.document(id))
            .map(|doc| doc.revision());
        changed |=
            window
                .search_host
                .schedule_outline(&state.workspace, active_path.as_ref(), active_rev);

        // Keep cached active document word/line stats warm and record edit deltas.
        // For large documents (> 64 KiB) that already have a baseline readout, debounce
        // full-Rope scans during rapid typing so keystrokes stay O(1) on the UI thread.
        if let Some(id) = active_id
            && let Some(rev) = active_rev
            && window.sub.doc_word_stats.peek(id, rev).is_none()
            && let Some(doc) = state.workspace.document(id)
        {
            let is_large = doc.text().len() > 64 * 1024;
            let has_baseline = window.sub.doc_word_stats.peek_latest(id).is_some();
            let debounced = is_large
                && has_baseline
                && window
                    .sub
                    .last_word_stats_at
                    .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(400));
            if !debounced {
                let stats = window
                    .sub
                    .doc_word_stats
                    .get_or_compute_rope(id, rev, doc.text());
                window.sub.last_word_stats_at = Some(Instant::now());
                let cur_lines = stats.lines as u64;
                let cur_words = stats.words as u64;
                if let Some((prev_lines, prev_words)) = window
                    .sub
                    .doc_line_word_watermarks
                    .insert(id, (cur_lines, cur_words))
                {
                    let dl = cur_lines.saturating_sub(prev_lines);
                    let dw = cur_words.saturating_sub(prev_words);
                    if dl > 0 || dw > 0 {
                        state.app.usage_tracker.record_edit_delta(dl, dw);
                    }
                }
            }
        }

        if let Some(rx) = &window.sub.empty_stage_rx
            && let Ok(notes) = rx.try_recv()
        {
            window.sub.empty_stage_recent_notes = notes;
            window.sub.empty_stage_rx = None;
            changed = true;
        }
        if let Some(rx) = &window.sub.glossary_rx
            && let Ok((entries, records)) = rx.try_recv()
        {
            window.sub.workspace_glossary = entries;
            window.sub.workspace_glossary_records = records;
            window.sub.glossary_epoch = window.sub.glossary_epoch.wrapping_add(1);
            window.sub.glossary_rx = None;
            changed = true;
        }
        if let Some(rx) = &window.sub.custom_syntax_rx
            && let Ok(rules) = rx.try_recv()
        {
            window.sub.workspace_custom_syntax = rules;
            window.sub.custom_syntax_rx = None;
            changed = true;
        }
        if window.sub.files_panel.poll_note_titles() {
            changed = true;
        }
        let (site_vis_changed, site_vis_err) = window.sub.site_visibility.poll();
        changed |= site_vis_changed;
        if let Some(err) = site_vis_err {
            window.sub.toasts.push_error(err, now, None);
            changed = true;
        }
        if let Some(rx) = &window.sub.location_siblings_titles_rx
            && let Ok((dir_key, batch)) = rx.try_recv()
        {
            window.sub.location_siblings_titles_rx = None;
            if let Some(pop) = window.sub.location_siblings.as_mut()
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
        // Track whether an active Quick Note has been touched (typed/edited) so
        // untouched empty quick notes can be cleaned up silently on close/switch.
        if let WindowSessionMode::QuickNote { touched, .. } = &mut window.sub.session_mode
            && !*touched
            && let Some(id) = window.pane.tabs().active()
            && let Some(doc) = state.workspace.document(id)
            && (pica_buffer::TextSource::end(doc.text()).get() > 0 || doc.is_dirty())
        {
            *touched = true;
        }
        // Keep Settings -> Backup & Sync loaded when visible and drive quiet background auto-backup
        // only in full Workspace mode (never auto-backup Desktop/Downloads in Single-File mode).
        let backup_plugin_enabled = window
            .settings_panel
            .draft()
            .plugins
            .enabled(plugin_ids::BACKUP_SYNC);
        let backup_settings_visible = backup_plugin_enabled
            && window.settings_panel.is_open()
            && matches!(
                window.settings_panel.active_section(),
                None | Some(crate::settings_sections::SettingsSection::Backup)
            );
        window.sub.sync_panel.set_visible(backup_settings_visible);
        if window.sub.session_mode.is_workspace()
            && applied.plugins.enabled(plugin_ids::BACKUP_SYNC)
        {
            window
                .sub
                .sync_panel
                .tick_auto_backup(now_inst, !state.isolated);
        }

        // Keep Settings -> Statistics snapshot fresh while Statistics (or All) is visible.
        let stats_visible = window.settings_panel.is_open()
            && matches!(
                window.settings_panel.active_section(),
                None | Some(crate::settings_sections::SettingsSection::Statistics)
            );
        if window.settings_panel.take_stats_refresh_requested()
            && window.sub.session_mode.is_workspace()
        {
            state.app.usage_tracker.tick_activity(now_inst, true);
            window.sub.workspace_stats.refresh();
            changed = true;
        }
        if window.settings_panel.take_media_vault_gc_requested()
            && window.sub.session_mode.is_workspace()
        {
            let open_docs: Vec<(WorkspacePath, String)> = state
                .workspace
                .open_documents()
                .filter_map(|(id, path)| {
                    let doc = state.workspace.document(id)?;
                    Some((path.clone(), doc.text().to_string()))
                })
                .collect();
            window.sub.workspace_stats.start_media_gc(
                pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
                open_docs,
                0,
                true,
            );
            changed = true;
        }
        if window.settings_panel.take_clean_empty_dirs_requested()
            && window.sub.session_mode.is_workspace()
        {
            window.sub.workspace_stats.start_clean_empty_dirs();
            changed = true;
        }
        if let Some(disposition) = window.settings_panel.take_media_collect_requested()
            && window.sub.session_mode.is_workspace()
        {
            let open_docs: Vec<(WorkspacePath, String)> = state
                .workspace
                .open_documents()
                .filter_map(|(id, path)| {
                    let doc = state.workspace.document(id)?;
                    Some((path.clone(), doc.text().to_string()))
                })
                .collect();
            window.sub.workspace_stats.start_media_collect(
                pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
                open_docs,
                disposition,
            );
            changed = true;
        }
        changed |= window.sub.workspace_stats.poll_collect_progress();
        if let Some(collect_result) = window.sub.workspace_stats.poll_media_collect() {
            changed = true;
            match collect_result {
                Ok(mut report) => {
                    let mut conflicted_sources: std::collections::BTreeSet<String> =
                        std::collections::BTreeSet::new();
                    let mut conflicted_notes = 0usize;
                    let open_updates = std::mem::take(&mut report.updated_open_notes);
                    for note in open_updates {
                        let doc_id = state
                            .workspace
                            .open_documents()
                            .find(|(_, p)| *p == &note.path)
                            .map(|(id, _)| id);
                        let mut applied = false;
                        if let Some(id) = doc_id {
                            let pane_id = window.active_pane_id(id);
                            let was_dirty = state
                                .workspace
                                .document(id)
                                .is_some_and(pica_editor::DocumentSession::is_dirty);
                            let matches_snapshot = state
                                .workspace
                                .document(id)
                                .is_some_and(|d| d.text().to_string() == note.expected_original);
                            if matches_snapshot && let Some(doc) = state.workspace.document_mut(id)
                            {
                                let end = doc.text().end();
                                let rev = doc.revision();
                                let tx_edit = pica_buffer::Transaction::new(vec![
                                    pica_buffer::TextEdit::replace(
                                        pica_buffer::BufferOffset::ZERO..end,
                                        note.updated_text,
                                    ),
                                ])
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
                                    // Preserve undo stack AND keep previously clean notes cleanly saved on disk!
                                    if !was_dirty {
                                        let _ = state.workspace.save_document(id);
                                    } else if !mutated_docs.contains(&id) {
                                        mutated_docs.push(id);
                                    }
                                }
                            }
                        }
                        if !applied {
                            conflicted_notes += 1;
                            report.rewritten_notes = report.rewritten_notes.saturating_sub(1);
                            report.rewritten_links =
                                report.rewritten_links.saturating_sub(note.rewritten_links);
                            for src in note.source_paths {
                                conflicted_sources.insert(src);
                            }
                        }
                    }
                    if conflicted_notes > 0 {
                        let warn_msg = crate::i18n::text(
                            "media_vault.collect_toast_conflict",
                            &[("count".to_owned(), conflicted_notes.to_string())],
                            &format!(
                                "{conflicted_notes} open notes changed while consolidating; kept originals intact."
                            ),
                        );
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Warning,
                            title: warn_msg,
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                    let ready_originals: Vec<String> =
                        std::mem::take(&mut report.pending_open_originals)
                            .into_iter()
                            .filter(|src| !conflicted_sources.contains(src))
                            .collect();
                    let protected_originals: Vec<String> = conflicted_sources.into_iter().collect();
                    if !ready_originals.is_empty()
                        && report.disposition != pica_workspace::CollectDisposition::KeepOriginals
                    {
                        let disp = report.disposition;
                        window.sub.workspace_stats.start_finalize_originals(
                            ready_originals,
                            protected_originals,
                            disp,
                            report,
                        );
                    } else {
                        if report.disposition == pica_workspace::CollectDisposition::KeepOriginals {
                            window.sub.scattered_media_banner_dismissed = true;
                        }
                        window.sub.files_panel.refresh(&state.workspace);
                        window.sub.folder_browser.refresh(&state.workspace);
                        window.sub.workspace_stats.refresh();
                        deferred_toasts.push(media_collect_completion_toast(&report));
                    }
                }
                Err(err) => {
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Error,
                        title: err,
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
            }
        }
        if let Some(final_report) = window.sub.workspace_stats.poll_finalize_originals() {
            changed = true;
            window.sub.files_panel.refresh(&state.workspace);
            window.sub.folder_browser.refresh(&state.workspace);
            window.sub.workspace_stats.refresh();
            deferred_toasts.push(media_collect_completion_toast(&final_report));
        }
        if let Some(empty_outcome) = window.sub.workspace_stats.poll_clean_empty_dirs() {
            changed = true;
            window.sub.files_panel.refresh(&state.workspace);
            let cur_folder = window.sub.folder_browser.folder.clone();
            if !cur_folder.is_empty() && !state.workspace.root().join(&cur_folder).is_dir() {
                let mut surviving = cur_folder.as_str();
                while !surviving.is_empty() && !state.workspace.root().join(surviving).is_dir() {
                    surviving = surviving.rsplit_once('/').map_or("", |(parent, _)| parent);
                }
                window
                    .sub
                    .folder_browser
                    .open_folder(&state.workspace, surviving);
            } else {
                window.sub.folder_browser.refresh(&state.workspace);
            }
            window.sub.workspace_stats.refresh();
            match empty_outcome {
                Ok(report) if !report.removed_dirs.is_empty() => {
                    let msg = crate::i18n::text(
                        "workspace_clean.toast_done",
                        &[("count".to_owned(), report.removed_dirs.len().to_string())],
                        &format!("Removed {} empty folders.", report.removed_dirs.len()),
                    );
                    let description = if report.warnings.is_empty() {
                        None
                    } else {
                        Some(report.warnings.join(" · "))
                    };
                    deferred_toasts.push(ToastItem {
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
                Ok(_) => {
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Info,
                        title: crate::i18n::tr("workspace_clean.toast_none"),
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
                Err(err) => {
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Error,
                        title: err,
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
            }
        }
        if let Some(gc_outcome) = window.sub.workspace_stats.poll_media_gc() {
            changed = true;
            window.sub.workspace_stats.refresh();
            if gc_outcome.notify_user {
                match gc_outcome.result {
                    Ok(report) if report.removed_files > 0 => {
                        let msg = crate::i18n::text(
                            "media_vault.gc_toast_cleaned",
                            &[
                                ("count".to_owned(), report.removed_files.to_string()),
                                (
                                    "size".to_owned(),
                                    crate::usage_stats::format_bytes(report.reclaimed_bytes),
                                ),
                            ],
                            &format!("Cleaned {} unreferenced media files.", report.removed_files),
                        );
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Success,
                            title: msg,
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                    Ok(_) => {
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Info,
                            title: crate::i18n::tr("media_vault.gc_toast_none"),
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                    Err(err) => {
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Error,
                            title: err,
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                }
            }
        }
        if stats_visible {
            window.sub.workspace_stats.ensure_scanned();
            let active_doc_name = active_path.as_ref().map(|p| p.file_name().to_owned());
            let active_doc_stats = active_id
                .zip(active_rev)
                .and_then(|(id, rev)| window.sub.doc_word_stats.peek(id, rev));
            let snap = state.app.usage_tracker.snapshot(
                window.sub.workspace_stats.latest().cloned(),
                window.sub.workspace_stats.is_scanning(),
                window.sub.workspace_stats.is_gc_running(),
                window.sub.workspace_stats.is_collect_running(),
                window.sub.workspace_stats.is_empty_clean_running(),
                window.sub.workspace_stats.collect_progress().cloned(),
                window.settings_panel.media_collect_keep_originals(),
                active_doc_name,
                active_doc_stats,
            );
            changed |= window.settings_panel.set_usage_insights(snap);
        }

        // Synchronize visible document media embeds, prune hidden-tab snapshot caches,
        // schedule off-thread math CST pre-warming, and update Feishu link badge off-view
        // so `view()` performs zero filesystem or scan I/O.
        let note_media_enabled = applied.plugins.enabled(plugin_ids::NOTE_MEDIA);
        let math_enabled = applied.plugins.enabled(plugin_ids::MATH_PREVIEW);
        let doc_surface_visible =
            crate::workbench_chrome::effective_surface(window) == ActiveSurface::Document;
        let mut visible_doc_panes: Vec<(DocumentId, pica_editor::PaneId)> = Vec::new();
        if doc_surface_visible {
            for dock_pane in window.sub.dock.panes.values() {
                if let Some(PaneTab::Document(doc_id)) = dock_pane.active_tab()
                    && let Some(pane_id) = dock_pane
                        .editor_panes
                        .get(doc_id)
                        .copied()
                        .or_else(|| window.active_pane_id(*doc_id))
                    && !visible_doc_panes
                        .iter()
                        .any(|&(d, p)| d == *doc_id && p == pane_id)
                {
                    visible_doc_panes.push((*doc_id, pane_id));
                }
            }
            if let Some(id) = active_id
                && let Some(pane_id) = window.active_pane_id(id)
                && !visible_doc_panes
                    .iter()
                    .any(|&(d, p)| d == id && p == pane_id)
            {
                visible_doc_panes.push((id, pane_id));
            }
            // Drop cached derived snapshots for hidden background tabs while keeping
            // every visible split pane hot.
            let visible_pane_ids: BTreeSet<pica_editor::PaneId> =
                visible_doc_panes.iter().map(|&(_, pid)| pid).collect();
            if window.snapshot_cache.borrow().len() > visible_pane_ids.len() {
                window
                    .snapshot_cache
                    .borrow_mut()
                    .retain(|pid, _| visible_pane_ids.contains(pid));
            }
        }
        if note_media_enabled && doc_surface_visible {
            let decode_box_pt =
                crate::rich_islands::decode_box_for_column(applied.typography.max_line_width);
            let decode_box_bits = decode_box_pt.to_bits();
            let mut sync_entries: Vec<(DocumentId, u64, pica_editor::ProjectionPolicy, u32)> =
                Vec::new();
            let mut visible_paths: BTreeSet<String> = BTreeSet::new();
            for &(doc_id, pane_id) in &visible_doc_panes {
                if let Some(doc) = state.workspace.document(doc_id)
                    && let Some(pane) = doc.pane(pane_id)
                    && let Some(path) = state.workspace.document_path(doc_id)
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
                state
                    .workspace
                    .document(doc_id)
                    .is_some_and(|doc| doc.text().len() > 64 * 1024)
            });
            let structure_same = window.sub.last_media_sync.as_ref().is_some_and(|prev| {
                prev.len() == sync_entries.len()
                    && prev
                        .iter()
                        .zip(&sync_entries)
                        .all(|(a, b)| a.0 == b.0 && a.2 == b.2 && a.3 == b.3)
            });
            let revision_debounced = any_large_doc
                && structure_same
                && window
                    .sub
                    .last_media_sync_at
                    .is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(400));
            if window.sub.last_media_sync.as_ref() != Some(&sync_entries) && !revision_debounced {
                window.sub.last_media_sync = Some(sync_entries);
                window.sub.last_media_sync_at = Some(Instant::now());
                changed |= state
                    .app
                    .islands
                    .media
                    .retain_window_documents(window_key, &visible_paths);
                let mut embeds_by_doc: BTreeMap<DocumentId, Vec<crate::rich_islands::MediaEmbed>> =
                    BTreeMap::new();
                for &(doc_id, pane_id) in &visible_doc_panes {
                    if let Some(doc) = state.workspace.document(doc_id)
                        && let Some(pane) = doc.pane(pane_id)
                    {
                        let detected = crate::rich_islands::media::detect_media_embeds(doc, pane);
                        embeds_by_doc.entry(doc_id).or_default().extend(detected);
                    }
                }
                for (doc_id, embeds) in embeds_by_doc {
                    if let Some(doc) = state.workspace.document(doc_id)
                        && let Some(path) = state.workspace.document_path(doc_id)
                    {
                        changed |= state.app.islands.media.sync_media(
                            window_key,
                            path.as_str(),
                            doc.revision(),
                            &state.workspace.media_files(path),
                            &embeds,
                            decode_box_pt,
                        );
                    }
                }
            }
        } else if window.sub.last_media_sync.take().is_some() {
            changed |= state
                .app
                .islands
                .media
                .retain_window_documents(window_key, &BTreeSet::new());
        }
        if !math_enabled {
            window.sub.last_math_warmup = None;
            window.sub.last_math_prefetch = None;
        }
        if let Some(id) = active_id
            && active_rev.is_some()
        {
            if let Some(doc) = state.workspace.document(id)
                && let Some(pane_id) = window.active_pane_id(id)
                && let Some(pane) = doc.pane(pane_id)
                && math_enabled
                && pane.projection().is_rendered()
            {
                let warmup_key = (id, window.sub.theme_epoch, scale.to_bits());
                if window.sub.last_math_warmup != Some(warmup_key) {
                    window.sub.last_math_warmup = Some(warmup_key);
                    window.sub.last_math_prefetch = None;
                    let block_count = doc.syntax().top_level_count();
                    if block_count > 0 {
                        let sys_dark = window.last_system_dark.get();
                        let math_theme =
                            crate::settings_host::theme_for_settings(&applied, sys_dark);
                        let math_sheet =
                            crate::settings_host::stylesheet_for_settings(&applied, sys_dark);
                        state.app.islands.math.schedule_cst_prefetch(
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
            window.sub.cached_feishu_status =
                match window.sub.feishu.link_status(&state.workspace, Some(id)) {
                    crate::feishu_panel::FeishuLinkStatus::Unlinked => None,
                    crate::feishu_panel::FeishuLinkStatus::Synced => {
                        Some(crate::status_chrome::FeishuSyncBadge::Synced)
                    }
                    crate::feishu_panel::FeishuLinkStatus::LocalChanges => {
                        Some(crate::status_chrome::FeishuSyncBadge::LocalChanges)
                    }
                    crate::feishu_panel::FeishuLinkStatus::RemoteUpdated => {
                        Some(crate::status_chrome::FeishuSyncBadge::RemoteUpdated)
                    }
                    crate::feishu_panel::FeishuLinkStatus::Conflict => {
                        Some(crate::status_chrome::FeishuSyncBadge::Conflict)
                    }
                };
        } else {
            window.sub.cached_feishu_status = None;
        }

        // Keep inline active-document diagnostics synchronized with tab switches.
        if window.sub.problems.active_document() != active_id {
            window
                .sub
                .problems
                .set_active_document(active_id, &state.workspace);
            changed = true;
        }

        // Keep Files sidebar active highlight synchronized with the active document tab.
        if window.sub.active_surface == ActiveSurface::Document
            && window.sub.files_panel.active_path() != active_path.as_ref()
        {
            window
                .sub
                .files_panel
                .set_active_in_session(active_path.clone(), &state.workspace);
            changed = true;
        }

        // Caret blink cadence via `Live<Color>` so blinking never rebuilds `view()`,
        // never triggers idle-poll streaks, and pauses offscreen / unfocused / after 60s idle.
        let caret_accent =
            crate::settings_host::theme_for_settings(&applied, window.last_system_dark.get())
                .accent;
        const BLINK_PERIOD: f64 = 0.55;
        const BLINK_IDLE_LIMIT_SECS: f64 = 60.0;
        let elapsed = (now - window.caret_activity_at).max(0.0);
        if window.window_focused
            && window.editor_focused
            && window.caret_onscreen.get()
            && !rune::is_headless()
            && window.sub.active_surface == ActiveSurface::Document
            && active_id.is_some()
            && elapsed < BLINK_IDLE_LIMIT_SECS
        {
            let step = (elapsed / BLINK_PERIOD).floor();
            let visible = (step as u64).is_multiple_of(2);
            window.caret_blink_visible = visible;
            let target_color = if visible {
                caret_accent
            } else {
                rune::Color::TRANSPARENT
            };
            if window.caret_fill.get() != target_color {
                window.caret_fill.set(target_color);
            }
            let next_edge = window.caret_activity_at + (step + 1.0) * BLINK_PERIOD;
            if next_edge - window.caret_activity_at < BLINK_IDLE_LIMIT_SECS {
                tx.wake_at(next_edge.max(now + 0.05));
            }
        } else {
            window.caret_blink_visible = true;
            if window.caret_fill.get() != caret_accent {
                window.caret_fill.set(caret_accent);
            }
        }

        if let Some((_, _, until)) = window.copied_code_block {
            if now >= until {
                window.copied_code_block = None;
                changed = true;
            } else {
                tx.wake_at(until);
            }
        }

        if window.settings_panel.take_style_sidebar_request() {
            window.sub.active_surface = ActiveSurface::Document;
            window.style_studio_sidebar_open = true;
            window.style_studio_show_sample_doc = true;
            changed = true;
        }
        // Quick Open, Folder Browser, Problems, Review.
        changed |= window.sub.quick_open.poll();
        changed |= window.sub.folder_browser.poll();
        changed |= window.sub.problems.poll(&state.workspace);
        let review_actions = window.sub.review.poll(state.workspace.mcp_mut());
        if !review_actions.is_empty() {
            changed = true;
            for action in review_actions {
                if let ReviewAction::Notice(msg) = action {
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Info,
                        title: msg,
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
            }
        }

        // Backup & Sync, Publish, Export, Site Export, Feishu.
        let (sync_changed, sync_actions) = window.sub.sync_panel.poll();
        if sync_changed {
            changed = true;
        }
        deferred_sync_actions.extend(sync_actions);
        changed |= window.sub.publish_sidebar.poll();
        deferred_publish_actions.extend(window.sub.publish_sidebar.take_actions());
        changed |= window.sub.publish_wizard.poll(now, Some(tx));
        deferred_publish_actions.extend(window.sub.publish_wizard.take_actions());
        for notice in window.sub.publish_wizard.take_notices() {
            let severity = match notice.kind {
                PublishNoticeKind::Info => ToastSeverity::Info,
                PublishNoticeKind::Success => ToastSeverity::Success,
                PublishNoticeKind::Warning => ToastSeverity::Warning,
                PublishNoticeKind::Error => ToastSeverity::Error,
            };
            deferred_toasts.push(ToastItem {
                severity,
                title: notice.message,
                description: None,
                action: None,
                duration_secs: None,
            });
        }

        let export_poll = window.sub.export_panel.poll();
        if export_poll.changed {
            changed = true;
        }
        for event in export_poll.events {
            let toast = window.sub.export_panel.toast_for(&event);
            let severity = match toast.kind {
                ExportToastKind::Success => ToastSeverity::Success,
                ExportToastKind::Info => ToastSeverity::Info,
                ExportToastKind::Error => ToastSeverity::Error,
            };
            let action = toast.reveal_path.map(|path| {
                let mut payload = TaskActionPayload::reveal(path);
                if let Some(label) = toast.reveal_label {
                    payload.label = Some(label);
                }
                payload
            });
            let completion = match &event {
                ExportTerminalEvent::Succeeded { .. } => Completion::Succeeded,
                ExportTerminalEvent::Cancelled => Completion::Cancelled,
                ExportTerminalEvent::Failed { .. } => Completion::Failed,
            };
            let tok = take_tracked_task(&mut window.sub.tracked_tasks, TaskKind::Export)
                .unwrap_or_else(|| {
                    window.sub.tasks.begin_with_actor(
                        TaskKind::Export,
                        TaskScope::Plugin(plugin_ids::DOCUMENT_EXPORT),
                        pica_workbench::tasks::TaskActor::Exporter,
                        toast.message.clone(),
                    )
                });
            window.sub.tasks.finish(
                tok,
                completion,
                toast.message.clone(),
                Vec::new(),
                action.clone().into_iter().collect::<Vec<_>>(),
            );
            deferred_toasts.push(ToastItem {
                severity,
                title: toast.message,
                description: None,
                action,
                duration_secs: None,
            });
        }

        let site_poll = window.sub.site_export.poll();
        if site_poll.changed {
            changed = true;
        }
        for event in site_poll.events {
            let toast = crate::site_export::terminal_toast(&event);
            let severity = match toast.kind {
                SiteExportToastKind::Success => ToastSeverity::Success,
                SiteExportToastKind::Info => ToastSeverity::Info,
                SiteExportToastKind::Error => ToastSeverity::Error,
            };
            let action = toast.reveal_path.map(|path| {
                let mut payload = TaskActionPayload::reveal(path);
                if let Some(label) = toast.reveal_label {
                    payload.label = Some(label);
                }
                payload
            });
            let completion = match &event {
                SiteExportTerminalEvent::Succeeded { .. } => Completion::Succeeded,
                SiteExportTerminalEvent::Cancelled => Completion::Cancelled,
                SiteExportTerminalEvent::Failed { .. } => Completion::Failed,
            };
            let tok = take_tracked_task(&mut window.sub.tracked_tasks, TaskKind::SiteExport)
                .unwrap_or_else(|| {
                    window.sub.tasks.begin_with_actor(
                        TaskKind::SiteExport,
                        TaskScope::Plugin(plugin_ids::SITE_PUBLISHING),
                        pica_workbench::tasks::TaskActor::Exporter,
                        toast.message.clone(),
                    )
                });
            window.sub.tasks.finish(
                tok,
                completion,
                toast.message.clone(),
                Vec::new(),
                action.clone().into_iter().collect::<Vec<_>>(),
            );
            deferred_toasts.push(ToastItem {
                severity,
                title: toast.message,
                description: None,
                action,
                duration_secs: None,
            });
        }

        // Keep live cancellable Task Center entries & bottom-right progress cards
        // synchronized with active background jobs, with explicit actor attribution.
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Export,
            TaskScope::Plugin(plugin_ids::DOCUMENT_EXPORT),
            pica_workbench::tasks::TaskActor::Exporter,
            window.sub.export_panel.is_running(),
            || crate::i18n::tr("menu.export"),
            TaskProgress::Indeterminate,
        );
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::SiteExport,
            TaskScope::Plugin(plugin_ids::SITE_PUBLISHING),
            pica_workbench::tasks::TaskActor::Exporter,
            window.sub.site_export.is_active(),
            || crate::i18n::tr("site_export.exporting"),
            TaskProgress::Indeterminate,
        );
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Publish,
            TaskScope::Plugin(plugin_ids::SITE_PUBLISHING),
            pica_workbench::tasks::TaskActor::Publisher,
            window.sub.publish_wizard.is_busy(),
            || crate::i18n::tr("site_publish.title"),
            TaskProgress::Indeterminate,
        );
        let feishu_only = window.sub.feishu.is_busy() && !window.sub.sync_panel.is_running();
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Sync,
            TaskScope::Workspace,
            if feishu_only {
                pica_workbench::tasks::TaskActor::Feishu
            } else {
                pica_workbench::tasks::TaskActor::Backup
            },
            window.sub.sync_panel.is_running() || window.sub.feishu.is_busy(),
            || {
                if feishu_only {
                    crate::i18n::tr("settings.plugin_feishu")
                } else {
                    crate::i18n::tr("sync.panel")
                }
            },
            TaskProgress::Indeterminate,
        );
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Check,
            TaskScope::Plugin(plugin_ids::MARKDOWN_CHECKS),
            pica_workbench::tasks::TaskActor::Core,
            window.sub.problems.is_scanning(),
            || crate::i18n::tr("status.workspace_problems"),
            TaskProgress::Indeterminate,
        );
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Search,
            TaskScope::Workspace,
            pica_workbench::tasks::TaskActor::Core,
            window.search_host.is_searching(),
            || crate::i18n::tr("search.in_workspace"),
            TaskProgress::Indeterminate,
        );
        let collect_progress = window.sub.workspace_stats.collect_progress().cloned();
        let media_active = window.sub.media_import.is_busy() || collect_progress.is_some();
        let is_collect = collect_progress.is_some();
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
        sync_tracked_task(
            &mut window.sub.tasks,
            &mut window.sub.tracked_tasks,
            TaskKind::Import,
            TaskScope::Workspace,
            pica_workbench::tasks::TaskActor::Media,
            media_active,
            || {
                if is_collect {
                    crate::i18n::tr("tasks.media_collect_title")
                } else {
                    crate::i18n::tr("menu.insert_image")
                }
            },
            media_progress,
        );

        if window.sub.feishu.poll_links(&state.workspace) {
            changed = true;
        }
        let feishu_actions = window
            .sub
            .feishu
            .drain(&mut state.workspace, &applied.feishu.cli_path);
        if !feishu_actions.is_empty() {
            changed = true;
            deferred_feishu_actions.extend(feishu_actions);
        }

        // PDF & Resource tabs polling.
        for pdf in window.sub.pdf_tabs.values_mut() {
            changed |= pdf.poll_tx(tx);
        }
        for res in window.sub.resource_tabs.values_mut() {
            changed |= res.poll(now, tx);
            deferred_res_actions.extend(res.drain_actions());
        }

        // Files panel hover-expand & dirty sync.
        if window
            .sub
            .files_panel
            .poll_hover_expand(now, &state.workspace)
        {
            changed = true;
        }

        // Drain off-thread Local History worker updates (never blocks or calls waker).
        let history_updates = window.sub.local_history.drain_updates();
        if !history_updates.is_empty()
            && window.sub.history_ui.open
            && let Some(active_id) = window.active_document_id()
            && let Some(active_rel) = state.workspace.document_path(active_id)
        {
            let active_rel_str = active_rel.as_str();
            for (rel_path, select_id) in &history_updates {
                if rel_path == active_rel_str {
                    if let Some(id) = select_id {
                        window.sub.history_ui.selected_id = Some(*id);
                    } else if window.sub.history_ui.selected_id.is_none() {
                        window.sub.history_ui.selected_id = window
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

        // Non-blocking saves, autosave, recovery snapshots.
        let completed_saves = window.sub.save_flow.drain(&mut state.workspace);
        for (doc_id, outcome) in completed_saves {
            changed = true;
            match outcome {
                Ok(pica_workspace::SaveOutcome::Saved) => {
                    window.sub.autosave.clear_conflict(doc_id);
                    window.sub.autosave.clear_failure(doc_id);
                    window.sub.save_errors.remove(&doc_id);
                    window.sub.hidden_conflict_docs.remove(&doc_id);
                    let path_label = state
                        .workspace
                        .document_path(doc_id)
                        .map_or_else(|| format!("document {doc_id:?}"), |p| p.as_str().to_owned());
                    window.status = Some(format!("Saved {path_label}"));
                    if window.notice.is_some() {
                        let dirty_paths: Vec<String> = window
                            .pane
                            .tabs()
                            .tabs()
                            .iter()
                            .copied()
                            .filter(|&id| {
                                state
                                    .workspace
                                    .document(id)
                                    .is_some_and(pica_editor::DocumentSession::is_dirty)
                            })
                            .map(|id| {
                                state
                                    .workspace
                                    .document_path(id)
                                    .map_or_else(|| format!("{id:?}"), |p| p.as_str().to_owned())
                            })
                            .collect();
                        window.notice = (!dirty_paths.is_empty()).then(|| {
                            format!(
                                "Save unsaved changes in {} before closing this window.",
                                dirty_paths.join(", ")
                            )
                        });
                    }
                    let flash_until = now + DOC_FLASH_SECS;
                    window.sub.toasts.dismiss_top_center(now, Some(tx));
                    window.sub.doc_flash = Some(DocActionFlash {
                        doc_id,
                        kind: DocFlashKind::Saved,
                        expires_at: Some(flash_until),
                    });
                    tx.wake_at(flash_until);
                    let notice_gen = window
                        .sub
                        .notifications
                        .generation(doc_id, pica_workbench::NoticeKind::Save);
                    window.sub.notifications.clear_for(
                        doc_id,
                        pica_workbench::NoticeKind::Save,
                        notice_gen,
                    );
                    window.sub.files_panel.sync_open_documents(&state.workspace);
                    if let Some(rel) = state.workspace.document_path(doc_id).cloned() {
                        window.sub.recovery.discard(state.workspace.root(), &rel);
                        if let Some(doc) = state.workspace.document(doc_id) {
                            // O(1) CoW Rope clone handed to the off-thread FIFO history worker:
                            // zero `to_string()`, zero `chars().count()`, zero JSON on UI thread!
                            window.sub.local_history.record_rope_async(
                                rel.as_str(),
                                doc.text().clone(),
                                crate::local_history::HistoryReason::Saved,
                                false,
                            );
                        }
                    }
                }
                Ok(pica_workspace::SaveOutcome::Superseded) => {
                    window.sub.autosave.mark_conflict(doc_id);
                }
                Err(pica_workspace::WorkspaceError::DiskChanged { .. }) => {
                    window.sub.autosave.mark_conflict(doc_id);
                    window.sub.save_errors.remove(&doc_id);
                    let path_str = state
                        .workspace
                        .document_path(doc_id)
                        .map(|p| p.as_str().to_owned());
                    window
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
                    deferred_toasts.push(ToastItem {
                        severity: ToastSeverity::Warning,
                        title: crate::i18n::tr("save_state.conflict"),
                        description: None,
                        action: None,
                        duration_secs: None,
                    });
                }
                Err(error) => {
                    let err_text = error.to_string();
                    window.sub.save_errors.insert(doc_id, err_text.clone());
                    let path_str = state
                        .workspace
                        .document_path(doc_id)
                        .map(|p| p.as_str().to_owned());
                    window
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
                    if window.sub.autosave.should_report_failure(doc_id, kind) {
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Error,
                            title: err_text,
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                }
            }
        }
        let composing_doc = window.composition_doc();
        let due_autosave = window
            .sub
            .autosave
            .take_due(&applied.files, now_inst, composing_doc);
        for doc_id in due_autosave {
            let _ = window.sub.save_flow.start(&mut state.workspace, doc_id);
        }
        if window.sub.recovery.poll_scan() {
            changed = true;
        }
        if state.has_workspace
            && window
                .sub
                .recovery
                .take_startup_notice_pending(state.workspace.root())
        {
            changed = true;
            let summary = crate::i18n::tr("status.notice_kind_recovery");
            let detail = crate::i18n::tr("shell.recovery_notice");
            window.sub.notifications.show_global(
                pica_workbench::NoticeKind::Recovery,
                pica_workbench::NoticeSeverity::Warning,
                summary,
                detail,
            );
        }
        if window.sub.recovery.flush_due(&state.workspace, now_inst) > 0 {
            changed = true;
        }

        // Background media import completions (deferred cleanly while IME preedit is active).
        let mut ready_batches = Vec::new();
        if window.composition_doc().is_none() {
            ready_batches.extend(window.sub.media_import.take_deferred());
        }
        for event in window.sub.media_import.drain() {
            changed = true;
            if let ImportEvent::Finished(batch) = event {
                if window.composition_doc() == Some(batch.document) {
                    window.sub.media_import.defer_insertion(batch);
                } else {
                    ready_batches.push(batch);
                }
            }
        }
        for batch in ready_batches {
            changed = true;
            let ts = crate::state::monotonic_now_timestamp();
            let target_still_active = window.active_document_id() == Some(batch.document)
                && window.active_pane_id(batch.document) == Some(batch.pane);
            let target_editable = target_still_active
                && state
                    .workspace
                    .document(batch.document)
                    .and_then(|d| d.pane(batch.pane))
                    .is_some_and(|p| !p.projection().is_read_only());
            if !target_editable {
                if let Some(doc) = state.workspace.document_mut(batch.document) {
                    doc.untrack(batch.track);
                }
            } else if let Some(doc) = state.workspace.document_mut(batch.document) {
                match commit_imported_references(doc, batch.pane, batch.track, &batch.stored, ts) {
                    Ok(true) => {
                        if !mutated_docs.contains(&batch.document) {
                            mutated_docs.push(batch.document);
                        }
                    }
                    Ok(false) => {}
                    Err(err) => {
                        deferred_toasts.push(ToastItem {
                            severity: ToastSeverity::Warning,
                            title: err,
                            description: None,
                            action: None,
                            duration_secs: None,
                        });
                    }
                }
            }
            for err in batch.errors {
                deferred_toasts.push(ToastItem {
                    severity: ToastSeverity::Error,
                    title: err,
                    description: None,
                    action: None,
                    duration_secs: None,
                });
            }
        }

        // Prune expired 5s Agent edit highlights and schedule wake for the next expiry.
        if window.sub.agent_decorations.prune_expired_in_workspace(
            &mut state.workspace,
            active_id,
            now_inst,
        ) {
            changed = true;
        }
        if let Some(expiry) = window.sub.agent_decorations.next_expiry() {
            let remaining = expiry.saturating_duration_since(now_inst).as_secs_f64();
            tx.wake_at(now + remaining.max(0.01));
        }

        // Promote pending top-of-document action toast & expire elapsed ones.
        if let Some(flash) = window.sub.doc_flash.as_mut() {
            match flash.expires_at {
                None => {
                    let until = now + DOC_FLASH_SECS;
                    flash.expires_at = Some(until);
                    tx.wake_at(until);
                }
                Some(until) if now >= until => {
                    window.sub.doc_flash = None;
                    if window
                        .status
                        .as_deref()
                        .is_some_and(|s| s.starts_with("Saved "))
                    {
                        window.status = None;
                    }
                    changed = true;
                }
                Some(until) => {
                    tx.wake_at(until);
                }
            }
        }

        // Drain Toast timers.
        changed |= window.sub.toasts.poll(now, tx);

        for toast in deferred_toasts {
            if toast.placement() == crate::status_chrome::ToastPlacement::TopCenter {
                window.sub.doc_flash = None;
            }
            window.sub.toasts.push(None, toast, now, Some(tx));
            changed = true;
        }
    }

    for doc_id in mutated_docs {
        state.notify_document_mutated(window_key, doc_id);
    }

    // Drain native menu bar / system tray actions on the main window.
    if window_key == crate::state::MAIN_WINDOW_KEY {
        for action in state.app.tray.drain() {
            changed = true;
            match action {
                crate::tray_host::TrayAction::NewQuickNote => {
                    start_quick_note(state, window_key, tx);
                    tx.focus_window(window_key);
                }
                crate::tray_host::TrayAction::OpenWorkspace(path) => {
                    open_recent_path(state, window_key, &path, tx);
                    tx.focus_window(window_key);
                }
                crate::tray_host::TrayAction::OpenFolderDialog => {
                    tx.focus_window(window_key);
                    dispatch_command_effect(state, window_key, CommandEffect::OpenFolder, tx);
                }
                crate::tray_host::TrayAction::OpenFileDialog => {
                    tx.focus_window(window_key);
                    dispatch_menu_command(state, window_key, MenuCommand::OpenFile, tx);
                }
                crate::tray_host::TrayAction::OpenLauncher => {
                    show_workspace_launcher(state, window_key, tx);
                    tx.focus_window(window_key);
                }
                crate::tray_host::TrayAction::FocusApp => {
                    tx.focus_window(window_key);
                }
                crate::tray_host::TrayAction::Quit => {
                    crate::window::request_workspace_quit(state, tx);
                }
            }
        }
    }

    // Drain completed off-thread StagedOpen loads (`>= 128 KiB` Markdown files).
    let staged_outcomes = state
        .windows
        .get_mut(window_key)
        .map(|w| w.sub.staged_open.drain())
        .unwrap_or_default();
    for outcome in staged_outcomes {
        changed = true;
        let pending_restore = state
            .windows
            .get_mut(window_key)
            .and_then(|w| w.sub.pending_tab_restores.remove(&outcome.generation));
        let token = state.windows.get_mut(window_key).and_then(|w| {
            w.sub
                .staged_open_tokens
                .remove(&outcome.generation)
                .or_else(|| {
                    pending_restore
                        .is_none()
                        .then(|| w.sub.staged_open_token.take())
                        .flatten()
                })
        });
        match outcome.result {
            Ok(Some(loaded)) => match state.workspace.finish_open(loaded) {
                Ok(id) => {
                    let attach_res = if let Some(pending) = pending_restore {
                        let user_switched = state
                            .windows
                            .get(window_key)
                            .is_some_and(|w| w.sub.restore_nav_gen != pending.user_nav_gen);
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
                            tx,
                        )
                    };
                    match attach_res {
                        Ok(()) => {
                            if let (Some(tok), Some(w)) = (token, state.windows.get_mut(window_key))
                            {
                                w.sub.tasks.finish(
                                    tok,
                                    Completion::Succeeded,
                                    outcome.path.file_name(),
                                    Vec::new(),
                                    Vec::new(),
                                );
                            }
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            if let Some(w) = state.windows.get_mut(window_key) {
                                if let Some(tok) = token {
                                    w.sub.tasks.finish(
                                        tok,
                                        Completion::Failed,
                                        msg.clone(),
                                        Vec::new(),
                                        Vec::new(),
                                    );
                                }
                                w.sub.toasts.push_error(msg, now, Some(tx));
                            }
                        }
                    }
                }
                Err(err) => {
                    let msg = err.to_string();
                    if let Some(w) = state.windows.get_mut(window_key) {
                        if let Some(tok) = token {
                            w.sub.tasks.finish(
                                tok,
                                Completion::Failed,
                                msg.clone(),
                                Vec::new(),
                                Vec::new(),
                            );
                        }
                        w.sub.toasts.push_error(msg, now, Some(tx));
                    }
                }
            },
            Ok(None) => {
                if let (Some(tok), Some(w)) = (token, state.windows.get_mut(window_key)) {
                    w.sub.tasks.finish(
                        tok,
                        Completion::Cancelled,
                        crate::i18n::tr("tasks.cancelled"),
                        Vec::new(),
                        Vec::new(),
                    );
                }
            }
            Err(err) => {
                let msg = crate::i18n::text(
                    "documents.cannot_open",
                    &[
                        ("path".to_owned(), outcome.path.as_str().to_owned()),
                        ("error".to_owned(), err.to_string()),
                    ],
                    &format!("Cannot open {}: {err}", outcome.path.as_str()),
                );
                if let Some(w) = state.windows.get_mut(window_key) {
                    if let Some(tok) = token {
                        w.sub.tasks.finish(
                            tok,
                            Completion::Failed,
                            msg.clone(),
                            Vec::new(),
                            Vec::new(),
                        );
                    }
                    w.sub.toasts.push_error(msg, now, Some(tx));
                }
            }
        }
    }

    // Drain completed off-thread startup session restore.
    let prepared_restore = state.windows.get_mut(window_key).and_then(|w| {
        w.sub
            .pending_session_restore_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
            .inspect(|_| {
                w.sub.pending_session_restore_rx = None;
            })
    });
    if let Some(prepared) = prepared_restore {
        changed = true;
        let has_open_tab = state.windows.get(window_key).is_some_and(|w| {
            w.pane.tabs().active().is_some()
                || !w.sub.pdf_tabs.is_empty()
                || !w.sub.resource_tabs.is_empty()
        });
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

    // Flush debounced workspace session and OS window frame persistence off the main thread.
    let now_flush = Instant::now();
    let session_due = state.has_workspace
        && state
            .windows
            .get(window_key)
            .is_some_and(|w| w.sub.session_persistence.is_due(now_flush));
    if session_due {
        flush_session_async(state, window_key);
    }
    if state.has_workspace
        && let Some(window) = state.windows.get_mut(window_key)
        && let Some((due, frame)) = window.sub.pending_frame_save
        && due <= now_flush
    {
        window.sub.pending_frame_save = None;
        window.sub.session_persistence.set_window_frame(frame);
    }

    // Keep OS window title and compact Launcher <-> full Workbench geometry synchronized.
    sync_window_title(state, window_key, tx);
    crate::window::sync_launcher_window_size(state, window_key, tx);

    // Apply plugin transitions across app + all windows.
    if let Some(transition) = plugin_transition {
        let applied = state
            .windows
            .get(window_key)
            .map(|w| w.settings_panel.applied_settings())
            .unwrap_or_default();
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

    // Dispatch deferred cross-subsystem actions.
    for action in gh_actions {
        dispatch_github_action(state, window_key, action, tx);
    }
    for action in deferred_sync_actions {
        dispatch_sync_action(state, window_key, action, tx);
    }
    for action in deferred_feishu_actions {
        dispatch_feishu_action(state, window_key, action, tx);
    }
    for action in deferred_publish_actions {
        dispatch_publish_action(state, window_key, action, tx);
    }
    for action in deferred_res_actions {
        dispatch_resource_action(state, window_key, action, tx);
    }

    sync_native_menu(state, window_key);
    changed
}
