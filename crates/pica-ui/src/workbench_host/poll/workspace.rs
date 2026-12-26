//! Spell checker, backup/stats, media consolidation, empty-dir cleanup, and visible island polling.

#[allow(unused_imports)]
use super::super::{
    commands_nav::*, ipc_save::*, mode_dock::*, session_recovery::*, subsystems_dispatch::*, *,
};
#[allow(unused_imports)]
use super::{panels_tasks::*, saves_recovery::*, system::*, *};

pub(super) fn poll_spell_checker(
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
    let visible = ctx.window.active_visible_row_range();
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
pub(super) fn poll_backup_and_workspace_stats(
    ctx: &mut WindowCtx<'_>,
    applied: &Settings,
    now: f64,
    now_inst: Instant,
    tx: &mut Tx,
    active_id: Option<DocumentId>,
    active_path: Option<&WorkspacePath>,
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
        if let Some(deadline) = ctx
            .window
            .sub
            .sync_panel
            .next_auto_backup_deadline(!ctx.isolated)
        {
            schedule_instant_wake(tx, now, now_inst, deadline);
        }
    }

    let stats_visible = ctx.window.settings_panel.is_open()
        && ctx.window.settings_panel.effective_section()
            == Some(crate::settings_sections::SettingsSection::Statistics);
    if std::mem::take(&mut ctx.window.settings_panel.requests_mut().stats_refresh)
        && ctx.window.sub.session_mode.is_workspace()
        && !ctx.window.sub.workspace_stats.is_scanning()
    {
        ctx.app.usage_tracker.tick_activity(now_inst, true);
        ctx.window.sub.workspace_stats.refresh();
        changed = true;
    }
    if std::mem::take(&mut ctx.window.settings_panel.requests_mut().media_vault_gc)
        && ctx.window.sub.session_mode.is_workspace()
    {
        if ctx
            .window
            .sub
            .recovery
            .can_clean_media(ctx.workspace.root())
        {
            ctx.window.sub.workspace_stats.start_media_gc(
                pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
                media_document_snapshots(ctx.workspace, true),
                0,
                true,
            );
        } else {
            push_simple_toast(
                &mut deferred.toasts,
                ToastSeverity::Warning,
                crate::i18n::tr("media_vault.gc_recovery"),
            );
        }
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
        let disposition = if disposition != pica_workspace::CollectDisposition::KeepOriginals
            && !ctx
                .window
                .sub
                .recovery
                .can_clean_media(ctx.workspace.root())
        {
            push_simple_toast(
                &mut deferred.toasts,
                ToastSeverity::Warning,
                crate::i18n::tr("media_vault.collect_recovery"),
            );
            pica_workspace::CollectDisposition::KeepOriginals
        } else {
            disposition
        };
        let open_docs = media_document_snapshots(ctx.workspace, false);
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
        if (gc_outcome.notify_user
            || gc_outcome
                .result
                .as_ref()
                .is_ok_and(|report| report.removed_files > 0))
            && ctx.window.sub.workspace_stats.latest().is_some()
        {
            ctx.window.sub.workspace_stats.refresh();
        }
        push_media_gc_toast(gc_outcome, &mut deferred.toasts);
    }
    let export_settings_visible = ctx.window.settings_panel.is_open()
        && ctx.window.settings_panel.effective_section()
            == Some(crate::settings_sections::SettingsSection::Export);
    if export_settings_visible && !rune::is_headless() {
        ctx.window.settings_panel.ensure_export_health_checked();
    }
    // No startup scan behind a closed sidebar. Statistics and the Files
    // reminder share a single immutable snapshot once either is visible.
    if ctx.window.sub.session_mode.is_workspace()
        && (stats_visible || crate::workbench_chrome::can_show_media_reminder(ctx.window))
    {
        ctx.window.sub.workspace_stats.ensure_scanned();
    }
    if stats_visible {
        let active_doc_name = active_path.map(|p| p.file_name().to_owned());
        let active_doc_stats = active_id.and_then(|id| {
            ctx.window
                .sub
                .doc_word_stats
                .peek(id, ctx.workspace.document(id)?)
        });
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

pub(super) fn handle_media_collect_result(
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
                .is_some_and(|d| d.text() == note.expected_original.as_str());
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
                    let save_error = if was_dirty {
                        None
                    } else {
                        ctx.workspace.save_document(id).err()
                    };
                    if was_dirty || save_error.is_some() {
                        // The user can still discard this tab. Its last saved links must work.
                        conflicted_sources.extend(note.source_paths.iter().cloned());
                        if !deferred.mutated_docs.contains(&id) {
                            deferred.mutated_docs.push(id);
                        }
                    }
                    if let Some(error) = save_error {
                        report.warnings.push(crate::i18n::tr_fmt!("media_vault.collect_save_failed", note => note.path.as_str(), reason => error.to_string()));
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
    report
        .pending_open_originals
        .retain(|src| !conflicted_sources.contains(src));
    if !report.pending_open_originals.is_empty()
        && report.disposition != pica_workspace::CollectDisposition::KeepOriginals
    {
        ctx.window
            .sub
            .workspace_stats
            .start_finalize_originals(conflicted_sources.into_iter().collect(), report);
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

pub(super) fn handle_clean_empty_dirs_result(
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

pub(super) fn poll_visible_media_and_math(
    ctx: &mut WindowCtx<'_>,
    applied: &Settings,
    scale: f32,
    active_id: Option<DocumentId>,
    active_rev: Option<pica_buffer::Revision>,
    now: f64,
    tx: &mut Tx,
) -> bool {
    let mut changed = false;
    let (note_media_enabled, math_enabled) = (true, true);
    let preview = ctx.window.syntax_studio.is_open()
        && ctx.window.syntax_studio.preview_source
            == crate::syntax_studio::StudioPreviewSource::ActiveNote;
    let doc_surface_visible = preview
        || crate::workbench_chrome::effective_surface(ctx.window) == ActiveSurface::Document;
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
    }
    // A same-sized tab switch can change every visible (document, pane)
    // pair. Hidden views must not pin their old syntax and block caches.
    ctx.window
        .snapshot_cache
        .borrow_mut()
        .retain(|pair, _| visible_doc_panes.contains(pair));
    ctx.window.sub.media_viewports.retain(&visible_doc_panes);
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
                sync_entries.push(crate::rich_islands::media::MediaRequest {
                    doc: doc_id,
                    pane: pane_id,
                    revision: doc.revision().get(),
                    policy: if preview {
                        pica_editor::ProjectionPolicy::Reading
                    } else {
                        pane.projection()
                    },
                    width_bits: decode_box_bits,
                    rows: ctx.window.sub.media_viewports.range(
                        doc_id,
                        pane_id,
                        doc.syntax().top_level_count(),
                    ),
                });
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
                && prev.iter().zip(&sync_entries).all(|(a, b)| a.same_view(b))
        });
        let retry_at = ctx
            .window
            .sub
            .last_media_sync_at
            .filter(|at| any_large_doc && structure_same && *at <= now)
            .map(|at| at + 0.4)
            .filter(|due| *due > now);
        let needs_sync = ctx.window.sub.last_media_sync.as_ref() != Some(&sync_entries);
        // Only coalesce fast scrolling when the quantized 8-block prefetch band did NOT
        // change; whenever a new lookahead band enters range, dispatch fetches immediately
        // so images ~1.5-2 screens ahead decode before reaching the viewport!
        let moving = now < ctx.window.scroll_settle_at
            && structure_same
            && ctx.window.sub.last_media_sync.as_ref().is_some_and(|prev| {
                prev.len() == sync_entries.len()
                    && prev
                        .iter()
                        .zip(&sync_entries)
                        .all(|(a, b)| a.same_document(b))
            });
        if needs_sync && moving {
            tx.wake_at(ctx.window.scroll_settle_at + 0.005);
        } else if needs_sync && let Some(due) = retry_at {
            // The last edit in a burst must reach the media store even when
            // the window goes idle immediately afterwards.
            tx.wake_at(due);
        } else if needs_sync {
            ctx.window.sub.last_media_sync_at = Some(now);
            changed |= ctx
                .app
                .islands
                .media
                .retain_window_documents(ctx.window_key, &visible_paths);
            let mut by_doc = BTreeMap::<DocumentId, Vec<_>>::new();
            for request in &sync_entries {
                let ranges = by_doc.entry(request.doc).or_default();
                if request.policy.is_rendered() {
                    ranges.push((request.policy, request.rows.clone()));
                }
            }
            ctx.window.sub.last_media_sync = Some(sync_entries);
            for (doc_id, ranges) in by_doc {
                if let Some(doc) = ctx.workspace.document(doc_id)
                    && let Some(path) = ctx.workspace.document_path(doc_id)
                {
                    let media_files = ctx.workspace.media_files(path);
                    let embeds = ctx.window.sub.media_viewports.sync_document(
                        doc_id,
                        doc,
                        path.as_str(),
                        &ctx.app.islands.media,
                        &ranges,
                    );
                    if let Some((first_policy, _)) = ranges.first()
                        && ctx
                            .app
                            .islands
                            .media
                            .needs_dimension_prefetch(path.as_str(), doc.revision())
                    {
                        let all_dests: Vec<String> =
                            crate::rich_islands::detect_for_projection(doc, *first_policy)
                                .into_iter()
                                .map(|e| e.destination)
                                .collect();
                        ctx.app.islands.media.prefetch_document_dimensions(
                            path.as_str(),
                            doc.revision(),
                            media_files.clone(),
                            all_dests,
                        );
                    }
                    changed |= ctx.app.islands.media.sync_media(
                        ctx.window_key,
                        path.as_str(),
                        doc.revision(),
                        &media_files,
                        embeds,
                        decode_box_pt,
                    );
                }
            }
        }
    } else if ctx.window.sub.last_media_sync.take().is_some() {
        ctx.window.sub.last_media_sync_at = None;
        ctx.window.sub.media_viewports.retain(&[]);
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
            let may_have_math = doc.text().chunks().any(|chunk| {
                chunk.as_bytes().contains(&b'$') || chunk.contains("\\(") || chunk.contains("\\[")
            });
            if block_count > 0 && may_have_math {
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

pub(crate) fn push_media_gc_toast(
    gc_outcome: crate::usage_stats::MediaGcOutcome,
    toasts: &mut Vec<ToastItem>,
) {
    let manual = gc_outcome.notify_user;
    match gc_outcome.result {
        Ok(report) if report.removed_files > 0 && report.skipped_changed > 0 => {
            let key = if manual {
                "media_vault.gc_toast_partial"
            } else {
                "media_vault.auto_gc_toast_partial"
            };
            let msg = crate::i18n::tr_fmt!(
                key,
                count => report.removed_files,
                size => crate::usage_stats::format_bytes(report.reclaimed_bytes),
                skipped => report.skipped_changed
            );
            push_simple_toast(toasts, ToastSeverity::Warning, msg);
        }
        Ok(report) if report.removed_files > 0 => {
            let key = if manual {
                "media_vault.gc_toast_cleaned"
            } else {
                "media_vault.auto_gc_toast_cleaned"
            };
            let severity = if manual {
                ToastSeverity::Success
            } else {
                ToastSeverity::Info
            };
            let msg = crate::i18n::tr_fmt!(
                key,
                count => report.removed_files,
                size => crate::usage_stats::format_bytes(report.reclaimed_bytes)
            );
            push_simple_toast(toasts, severity, msg);
        }
        Ok(report) if report.skipped_changed > 0 => {
            let msg = crate::i18n::tr_fmt!(
                "media_vault.gc_toast_skipped_only",
                skipped => report.skipped_changed
            );
            push_simple_toast(toasts, ToastSeverity::Warning, msg);
        }
        Ok(_) if manual => push_simple_toast(
            toasts,
            ToastSeverity::Info,
            crate::i18n::tr("media_vault.gc_toast_none"),
        ),
        Ok(_) => {}
        Err(err) => {
            let severity = if manual {
                ToastSeverity::Error
            } else {
                ToastSeverity::Warning
            };
            let msg = crate::i18n::tr_fmt!("media_vault.gc_toast_failed", detail => err);
            push_simple_toast(toasts, severity, msg);
        }
    }
}
