//! IPC, appearance, desktop chrome probes, tray signature, and active document channels polling.

#[allow(unused_imports)]
use super::super::{
    commands_nav::*, ipc_save::*, mode_dock::*, session_recovery::*, subsystems_dispatch::*, *,
};
#[allow(unused_imports)]
use super::{panels_tasks::*, saves_recovery::*, workspace::*, *};

pub(super) fn poll_ipc_and_appearance(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) -> bool {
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

pub(super) fn poll_desktop_chrome_and_probes(ctx: &mut WindowCtx<'_>, applied: &Settings) -> bool {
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

pub(super) fn poll_active_doc_and_channels(
    ctx: &mut WindowCtx<'_>,
    active_id: Option<DocumentId>,
    active_path: Option<&WorkspacePath>,
    active_rev: Option<pica_buffer::Revision>,
    now: f64,
) -> bool {
    // The active revision may change on every keystroke. Only request a
    // heading index while the outline is visible, and cancel it on tab change.
    let show_outline = ctx.window.right_inspector_tab == crate::state::RightInspectorTab::Outline
        && crate::workbench_chrome::outline_inspector_visible(ctx.window);
    let mut changed = ctx.window.search_host.schedule_outline(
        ctx.workspace,
        active_path.filter(|_| show_outline),
        active_rev,
    );

    let previous = ctx.window.sub.sidecar.active();
    let prev_sidecar_doc = previous.map(|a| a.doc_id);
    let was_unavailable = previous.is_some_and(|a| a.presentation_error.is_some());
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
    let current = ctx.window.sub.sidecar.active();
    let next_sidecar_doc = current.map(|a| a.doc_id);
    if current.is_some_and(|a| a.presentation_error.is_some())
        && (!was_unavailable || prev_sidecar_doc != next_sidecar_doc)
    {
        ctx.toast_error(crate::i18n::tr("comments.presentation_error"), now, None);
    }
    if prev_sidecar_doc != next_sidecar_doc {
        ctx.window
            .sub
            .comments_panel
            .switch_document(prev_sidecar_doc, next_sidecar_doc, |id| {
                ctx.workspace.document(id).is_some()
            });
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
