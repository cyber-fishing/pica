//! Media import, export/publish launchers, disk conflict comparison modals, and deferred startup.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pica_publish::{PublishContext, PublishService, Registry as PublishRegistry};
use pica_settings::SessionState;
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::{DocumentId, OpenStart, WorkspacePath};
use rune::Tx;

use crate::comparison::ComparisonKind;
use crate::github_panel::{DocsPublishContext, ManagerLaunchContext, OverviewBuilder};
use crate::media_import::partition_dropped_files;
use crate::persistence::{SaveFlow, capped_session_tabs};
use crate::publish_panel::WizardLaunch;
use crate::site_export::{SaveAllOutcome, SiteExportCommand, prompt_output_folder};
use crate::state::{WindowHost as _, WorkbenchState};
use crate::workbench_host::{
    PreparedSessionRestore, WindowCtx, WindowSessionMode, open_export_for_document,
    open_workspace_path, open_workspace_path_interactive, restore_session_state,
    schedule_empty_stage_recent_notes, sync_window_title,
};

/// Opens a native file dialog to pick images/audio/video and imports them into the active Markdown note.
pub(crate) fn open_insert_media_dialog(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let can_insert = state
        .with_window(window_key, |w| {
            w.pane.tabs().active().is_some_and(|id| {
                let is_md = state
                    .workspace
                    .document_path(id)
                    .is_some_and(WorkspacePath::is_markdown);
                let editable_pane = w
                    .active_pane_id(id)
                    .and_then(|pane_id| state.workspace.document(id)?.pane(pane_id))
                    .is_some_and(|pane| !pane.projection().is_read_only());
                is_md && editable_pane
            })
        })
        .unwrap_or(false);
    if !can_insert {
        return;
    }
    let key = window_key.to_owned();
    let options = rune::FileDialogOptions {
        title: crate::i18n::tr("menu.insert_media"),
        ..Default::default()
    }
    .filter(
        "Media",
        &[
            "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif", "mp3", "wav", "ogg", "flac",
            "m4a", "aac", "mp4", "webm", "mov", "mkv",
        ],
    );
    tx.open_files(
        options,
        move |s: &mut WorkbenchState, result, tx| match result {
            Ok(Some(paths)) if !paths.is_empty() => {
                handle_editor_media_import(
                    s,
                    &key,
                    &paths,
                    pica_workspace::AssetOrigin::FilePicker,
                    tx,
                );
            }
            Ok(_) => {}
            Err(err) => s.toast_error(&key, err.to_string(), tx),
        },
    );
}

/// Imports external files onto the active Markdown editor with explicit provenance origin.
fn handle_editor_media_import(
    state: &mut WorkbenchState,
    window_key: &str,
    paths: &[PathBuf],
    origin: pica_workspace::AssetOrigin,
    tx: &mut Tx,
) {
    let Some((doc_id, pane_id, doc_path, note_media, is_single_file)) = state
        .with_window(window_key, |w| {
            let doc_id = w.pane.tabs().active()?;
            let pane_id = w.active_pane_id(doc_id)?;
            let pane_editable = state
                .workspace
                .document(doc_id)
                .and_then(|doc| doc.pane(pane_id))
                .is_some_and(|pane| !pane.projection().is_read_only());
            if !pane_editable {
                return None;
            }
            let doc_path = state.workspace.document_path(doc_id)?.clone();
            Some((
                doc_id,
                pane_id,
                doc_path,
                true,
                matches!(w.sub.session_mode, WindowSessionMode::SingleFile { .. }),
            ))
        })
        .flatten()
    else {
        return;
    };
    if is_single_file {
        let doc_abs = state.workspace.absolute(&doc_path);
        let base_dir = doc_abs.parent().unwrap_or_else(|| state.workspace.root());
        let mut snippets = Vec::new();
        for p in paths {
            let rel_str = relative_path_between_dirs(base_dir, p);
            let encoded = rel_str.replace(' ', "%20");
            let label = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
            if pica_workspace::is_importable_media_path(p) {
                snippets.push(format!("![{label}]({encoded})"));
            } else {
                let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or(label);
                snippets.push(format!("[{fname}]({encoded})"));
            }
        }
        if !snippets.is_empty() {
            let text_to_insert = snippets.join("\n");
            state.route(window_key, |w| {
                let _ = w.insert_text(&text_to_insert);
            });
        }
        return;
    }
    let partitioned = partition_dropped_files(&state.workspace, &doc_path, paths, note_media);
    if !partitioned.workspace_links.is_empty() {
        let links = partitioned.workspace_links.join("\n");
        state.route(window_key, |w| {
            let _ = w.insert_text(&links);
        });
    }
    if !partitioned.media.is_empty()
        && let Some(track) = state.workspace.document_mut(doc_id).and_then(|doc| {
            let sel = doc.pane(pane_id)?.selections().clone();
            Some(doc.track(sel))
        })
    {
        state.with_window_ctx(window_key, |ctx| {
            if let Err(err) = ctx.window.sub.media_import.import_files(
                ctx.workspace,
                doc_id,
                pane_id,
                doc_path,
                pica_workspace::MANAGED_MEDIA_DIR,
                track,
                partitioned.media,
                origin,
            ) {
                ctx.toast_error(err.to_string(), tx.clock(), Some(tx));
            }
        });
    }
}

/// Computes a normalized forward-slash relative path from `base_dir` to `target_file`.
fn relative_path_between_dirs(base_dir: &Path, target_file: &Path) -> String {
    let canon_base = std::fs::canonicalize(base_dir).unwrap_or_else(|_| base_dir.to_path_buf());
    let canon_target =
        std::fs::canonicalize(target_file).unwrap_or_else(|_| target_file.to_path_buf());
    let base_comps: Vec<_> = canon_base.components().collect();
    let target_comps: Vec<_> = canon_target.components().collect();
    let common = base_comps
        .iter()
        .zip(target_comps.iter())
        .take_while(|(a, b)| a == b)
        .count();
    if common == 0 {
        return canon_target.to_string_lossy().replace('\\', "/");
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in common..base_comps.len() {
        parts.push("..".to_owned());
    }
    for comp in &target_comps[common..] {
        parts.push(comp.as_os_str().to_string_lossy().into_owned());
    }
    if parts.is_empty() {
        target_file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_owned()
    } else {
        parts.join("/")
    }
}

/// When the user closes the last open tab (`Mod+W`) in `SingleFile` or `QuickNote` mode,
/// returns the main window cleanly to the Welcome Launcher (or closes auxiliary windows).
pub(in crate::workbench_host) fn return_to_launcher_if_standalone_empty(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let should_return = state
        .with_window(window_key, |w| {
            !w.sub.session_mode.is_workspace()
                && w.pane.tabs().is_empty()
                && w.sub
                    .dock
                    .panes
                    .values()
                    .all(|p| p.ordered_tabs().is_empty())
        })
        .unwrap_or(false);
    if !should_return {
        return;
    }
    if window_key == crate::state::MAIN_WINDOW_KEY {
        if state.return_to_launcher().is_ok() {
            sync_window_title(state, window_key, tx);
            crate::window::sync_launcher_window_size(state, window_key, tx);
        }
    } else {
        tx.close_window();
    }
}

/// Handles OS file drops onto the active Markdown editor with `AssetOrigin::FileDrop`.
pub(crate) fn handle_editor_file_drop(
    state: &mut WorkbenchState,
    window_key: &str,
    paths: &[PathBuf],
    tx: &mut Tx,
) {
    handle_editor_media_import(
        state,
        window_key,
        paths,
        pica_workspace::AssetOrigin::FileDrop,
        tx,
    );
}

pub(in crate::workbench_host) fn open_export_for_active(
    state: &mut WorkbenchState,
    window_key: &str,
) {
    if let Some(doc_id) = state.active_doc_id(window_key) {
        open_export_for_document(state, window_key, doc_id);
    } else {
        state.with_window_ctx(window_key, |ctx| {
            ctx.prepare_modal_mount(
                crate::ui_layers::ActiveModalLayer::ExportDrawer,
                ctx.window.sub.export_panel.is_open(),
                None,
            );
            ctx.window
                .sub
                .export_panel
                .open(Err(pica_workbench::export_model::Unavailable::NoDocument));
            ctx.window.sub.export_panel.refresh_pdf_emoji(ctx.workspace);
        });
    }
}

pub(in crate::workbench_host) fn start_site_export(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let applied = state.applied_settings(window_key);
    let cmd = state
        .with_window_mut(window_key, |w| {
            w.sub.site_export.set_styles(&applied);
            w.sub.site_export.begin()
        })
        .flatten();
    if let Some(SiteExportCommand::SaveAllFirst) = cmd {
        let _ = state
            .app
            .save_flow
            .wait_for_documents(&mut state.workspace, &[]);
        let outcome = if SaveFlow::save_all_sync(&mut state.workspace).is_ok() {
            SaveAllOutcome::Saved
        } else {
            SaveAllOutcome::Failed
        };
        let root = state.workspace.root().to_path_buf();
        let config = *state.workspace.config();
        let finished = state
            .with_window_mut(window_key, |w| {
                w.sub.site_export.on_save_all_finished(outcome)
            })
            .flatten();
        if finished.is_none() && outcome == SaveAllOutcome::Saved {
            let key = window_key.to_owned();
            prompt_output_folder(tx, root, config, move |host: &mut WorkbenchState| {
                host.windows.get_mut(&key).map(|w| &mut w.sub.site_export)
            });
        }
    }
}

pub(in crate::workbench_host) fn open_publish_wizard(
    state: &mut WorkbenchState,
    window_key: &str,
    launch: Option<WizardLaunch>,
) {
    let root = state.workspace.root().to_path_buf();
    let config = *state.workspace.config();
    let applied = state.applied_settings(window_key);
    let push_command = map_push_command(applied.git.push_command);
    let service = PublishService::new(
        Arc::new(PublishRegistry::builtin()),
        PublishContext {
            root,
            config,
            environment: Arc::new(pica_export::BundledEnvironment::installed()),
            git: pica_git::GitConfig::system().with_push(push_command),
            note_css: applied.site_css(),
            custom_syntax: applied.custom_syntax.clone(),
        },
    );
    state.with_window_ctx(window_key, |ctx| {
        ctx.prepare_modal_mount(
            crate::ui_layers::ActiveModalLayer::PublishWizard,
            ctx.window.sub.publish_wizard.is_open(),
            None,
        );
        ctx.window.sub.publish_wizard.open(
            service,
            launch.unwrap_or(WizardLaunch {
                kind: None,
                values: None,
                preview_now: false,
            }),
        );
    });
}

pub(in crate::workbench_host) fn start_github_docs_publish(
    state: &mut WorkbenchState,
    window_key: &str,
) {
    let root = state.workspace.root().to_path_buf();
    let config = *state.workspace.config();
    let applied = state.applied_settings(window_key);
    let ctx = DocsPublishContext::new(
        root,
        config,
        Arc::new(pica_export::BundledEnvironment::installed()),
        map_push_command(applied.git.push_command),
    )
    .with_styles(&applied);
    state.with_window_ctx(window_key, |ctx| {
        ctx.prepare_modal_mount(
            crate::ui_layers::ActiveModalLayer::GitHubDialog,
            false,
            None,
        );
    });
    state.app.github.set_owner_window(window_key);
    state.app.github.start_publish_docs_site(ctx);
}

pub(in crate::workbench_host) fn open_github_manager(state: &mut WorkbenchState, window_key: &str) {
    let active_workspace = state
        .is_workspace_session(window_key)
        .then(|| state.workspace.root().to_path_buf());
    let mut known_workspaces: Vec<PathBuf> = Vec::new();
    if let Some(ref active) = active_workspace {
        known_workspaces.push(active.clone());
    }
    if let Some(window) = state.windows.get(window_key) {
        for pinned in window.sub.session_persistence.pinned_workspaces() {
            if !known_workspaces.contains(pinned) {
                known_workspaces.push(pinned.clone());
            }
        }
        for recent in window.sub.session_persistence.app_state.recent_workspaces() {
            if !known_workspaces.contains(&recent.path) {
                known_workspaces.push(recent.path.clone());
            }
        }
    }
    let applied = state.applied_settings(window_key);
    let context = ManagerLaunchContext {
        active_workspace,
        known_workspaces,
        push_command: map_push_command(applied.git.push_command),
        site_publishing_enabled: applied.plugins.enabled(plugin_ids::SITE_PUBLISHING),
        cache_dir: pica_settings::user_data_dir().join("github-docs"),
        overview: OverviewBuilder::bundled(),
    };
    state.with_window_ctx(window_key, |ctx| {
        ctx.prepare_modal_mount(
            crate::ui_layers::ActiveModalLayer::GitHubDialog,
            false,
            None,
        );
    });
    state.app.github.set_owner_window(window_key);
    state.app.github.open_manager(context);
}

fn map_push_command(cmd: pica_settings::PushCommand) -> pica_git::PushCommand {
    match cmd {
        pica_settings::PushCommand::Push => pica_git::PushCommand::Push,
        pica_settings::PushCommand::SendPack => pica_git::PushCommand::SendPack,
    }
}

pub(super) fn open_disk_comparison_for_active(state: &mut WorkbenchState, window_key: &str) {
    if let Some(doc_id) = state.active_doc_id(window_key) {
        open_disk_comparison_for(state, window_key, doc_id);
    }
}

/// Opens the read-only paged diff comparison modal for a specific conflicted document.
pub(crate) fn open_disk_comparison_for(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
) {
    state.with_window_ctx(window_key, |ctx| show_disk_comparison(ctx, doc_id));
}

pub(in crate::workbench_host) fn show_disk_comparison(ctx: &mut WindowCtx<'_>, doc_id: DocumentId) {
    ctx.prepare_modal_mount(crate::ui_layers::ActiveModalLayer::Comparison, false, None);
    let (Some(rel), Some(doc)) = (
        ctx.workspace.document_path(doc_id).cloned(),
        ctx.workspace.document(doc_id),
    ) else {
        return;
    };
    let kind = ComparisonKind::DiskConflict {
        document: doc_id,
        revision: doc.revision(),
        disk: None,
    };
    let snap = crate::comparison::Snapshot::Editor(doc.text().clone());
    let lister = ctx.workspace.file_lister();
    ctx.window.sub.comparison.open(kind, rel, lister, snap);
}

/// Deferred post-first-frame startup (`App::on_ready`): opens any deferred non-Markdown
/// CLI file, restores persisted workspace tabs (when no explicit CLI document was opened),
/// reloads Feishu link metadata off the critical first-frame path, and surfaces any crash
/// recovery report — landing with `tx.instant()` so launch stays still.
pub(crate) fn on_app_ready(state: &mut WorkbenchState, tx: &mut Tx) {
    let key = crate::state::MAIN_WINDOW_KEY;
    if !state.isolated && !rune::is_headless() {
        state.with_window_mut(key, |w| w.settings_panel.check_updates_on_startup());
    }
    if !state.has_workspace {
        sync_window_title(state, key, tx);
        tx.focus_when_shown(crate::view::LAUNCHER_FILTER_KEY, false);
        tx.instant();
        return;
    }
    let pending_file = state
        .with_window_mut(key, |w| w.sub.pending_initial_file.take())
        .flatten();
    if let Some(rel) = pending_file {
        if !state.isolated && !rune::is_headless() {
            let _ = open_workspace_path_interactive(state, key, &rel, false, tx);
        } else {
            let _ = open_workspace_path(state, key, &rel, false, tx);
        }
    }
    let (has_open_tab, pending, is_workspace_mode) = state
        .with_window_mut(key, |w| {
            let has_open = w.pane.tabs().active().is_some()
                || !w.sub.pdf_tabs.is_empty()
                || !w.sub.resource_tabs.is_empty();
            (
                has_open,
                w.sub.pending_startup_session.take(),
                w.sub.session_mode.is_workspace(),
            )
        })
        .unwrap_or((false, None, false));
    let will_restore = !has_open_tab
        && pending
            .as_ref()
            .is_some_and(|s| capped_session_tabs(s).iter().any(|tabs| !tabs.is_empty()));
    if is_workspace_mode {
        state.with_window_ctx(key, |ctx| {
            if ctx
                .window
                .settings_panel
                .applied_settings()
                .plugins
                .enabled(plugin_ids::FEISHU)
            {
                if ctx.isolated {
                    ctx.window.sub.feishu.reload_links(ctx.workspace);
                } else {
                    ctx.window.sub.feishu.reload_links_async(ctx.workspace);
                }
            }
            if !ctx.isolated
                && ctx
                    .window
                    .settings_panel
                    .applied_settings()
                    .files
                    .auto_clean_orphan_media
            {
                ctx.window.sub.workspace_stats.queue_startup_gc();
            }
        });
        if !has_open_tab && !will_restore {
            schedule_empty_stage_recent_notes(state, key);
        }
    }
    if !has_open_tab && let Some(session) = pending {
        if !state.isolated && !rune::is_headless() {
            start_async_session_restore(state, key, session, tx);
        } else {
            restore_session_state(state, key, &session, tx);
            let still_empty = state
                .with_window(key, |w| {
                    w.sub.pending_open.is_none()
                        && w.pane.tabs().active().is_none()
                        && w.sub.pdf_tabs.is_empty()
                        && w.sub.resource_tabs.is_empty()
                })
                .unwrap_or(false);
            if is_workspace_mode && still_empty {
                schedule_empty_stage_recent_notes(state, key);
            }
        }
    }
    state.with_window_ctx(key, |ctx| {
        if ctx
            .window
            .sub
            .recovery
            .take_startup_notice_pending(ctx.workspace.root())
        {
            ctx.window.sub.notifications.show_global(
                pica_workbench::NoticeKind::Recovery,
                pica_workbench::NoticeSeverity::Warning,
                crate::i18n::tr("status.notice_kind_recovery"),
                crate::i18n::tr("shell.recovery_notice"),
            );
        }
    });
    sync_window_title(state, key, tx);
    tx.instant();
}

/// Pre-loads Markdown tabs for a startup [`SessionState`] on a background worker thread
/// so `poll` never blocks on disk reads or Markdown parsing during Frame 1 startup.
pub(in crate::workbench_host) fn start_async_session_restore(
    state: &mut WorkbenchState,
    window_key: &str,
    session: SessionState,
    tx: &mut Tx,
) {
    let capped = capped_session_tabs(&session);
    let mut seen = BTreeSet::new();
    let mut staged = Vec::new();
    for tabs in &capped {
        for tab in tabs {
            if let Ok(resolved) = state.workspace.resolve(&tab.path)
                && resolved.is_markdown()
                && seen.insert(resolved.clone())
                && let Ok(OpenStart::Load(item)) = state.workspace.begin_open(&resolved)
            {
                staged.push(item);
            }
        }
    }
    if staged.is_empty() {
        restore_session_state(state, window_key, &session, tx);
        return;
    }
    state.with_window_mut(window_key, |window| {
        let _ = window
            .sub
            .session_restore_slot
            .spawn("pica-session-restore", move || {
                let mut loaded_markdown = Vec::new();
                let mut failed_markdown = Vec::new();
                for item in staged {
                    let path = item.path().clone();
                    match item.load() {
                        Ok(loaded) => loaded_markdown.push(loaded),
                        Err(err) => failed_markdown.push((path, err.to_string())),
                    }
                }
                PreparedSessionRestore {
                    session,
                    loaded_markdown,
                    failed_markdown,
                }
            });
    });
}
