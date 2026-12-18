//! Document location breadcrumbs, sibling switcher popover, format/save flashes,
//! and conflict/recovery comparison resolution.

use std::path::PathBuf;

use rune::Tx;

use super::media_and_startup::{open_disk_comparison_for, open_disk_comparison_for_active};
use crate::comparison::{ComparisonKind, ComparisonResolution};
use crate::dock::{PaneTab, ReturnOrigin};
use crate::document_location::LocationAction;
use crate::menus::MenuCommand;
use crate::state::{WindowHost as _, WorkbenchState};
use crate::workbench_host::mode_dock::{read_head_utf8, write_copy_file};
use crate::workbench_host::session_recovery::load_compared_disk_version;
use crate::workbench_host::{
    DOC_FLASH_SECS, LocationSiblingEntry, LocationSiblingPopover, dispatch_menu_command,
    open_folder_browser_mode, open_move_to_workspace_modal, open_save_as_dialog,
    open_workspace_path, promote_single_file_to_workspace, request_discard_recovery_draft,
    restore_recovery_draft, save_active_document_with_feedback,
};

pub(crate) fn dispatch_location_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: LocationAction,
    tx: &mut Tx,
) {
    match action {
        LocationAction::ReturnBack => {
            let has_history = state
                .windows
                .get(window_key)
                .is_some_and(|w| w.sub.dock.history.has_previous());
            if has_history {
                state.with_window_mut(window_key, |w| {
                    w.sub.return_origin = None;
                    if let Some(pane) = w.sub.dock.active_mut() {
                        pane.return_origin = None;
                    }
                });
                dispatch_menu_command(state, window_key, MenuCommand::GoBack, tx);
                return;
            }
            let origin = state
                .with_window_mut(window_key, |w| {
                    w.sub
                        .dock
                        .active_mut()
                        .and_then(|p| p.return_origin.take())
                        .or_else(|| w.sub.return_origin.take())
                })
                .flatten();
            if let Some(origin) = origin {
                match origin {
                    ReturnOrigin::Folder { folder } => {
                        open_folder_browser_mode(
                            state,
                            window_key,
                            Some(&folder),
                            None,
                            None,
                            true,
                            tx,
                        );
                    }
                    ReturnOrigin::Tab(PaneTab::Document(id)) => {
                        state.route(window_key, |w| {
                            w.activate(id);
                        });
                    }
                    ReturnOrigin::Tab(PaneTab::Pdf(p))
                    | ReturnOrigin::Tab(PaneTab::Resource(p)) => {
                        let _ = open_workspace_path(state, window_key, p.as_str(), false, tx);
                    }
                    ReturnOrigin::Tab(_) => {}
                }
            }
        }
        LocationAction::GoForward => {
            dispatch_menu_command(state, window_key, MenuCommand::GoForward, tx);
        }
        LocationAction::OpenFolder(folder) => {
            state.with_window_mut(window_key, |w| w.sub.location_siblings = None);
            open_folder_browser_mode(state, window_key, Some(&folder), None, None, true, tx);
        }
        LocationAction::OpenFolderGallery { folder, select } => {
            state.with_window_mut(window_key, |w| w.sub.location_siblings = None);
            open_folder_browser_mode(
                state,
                window_key,
                Some(&folder),
                Some(crate::folders::FolderViewMode::Gallery),
                select.as_deref(),
                true,
                tx,
            );
        }
        LocationAction::ToggleSiblings { dir, anchor_key } => {
            toggle_location_siblings_popover(state, window_key, &dir, &anchor_key);
        }
        LocationAction::RetrySave => save_active_document_with_feedback(state, window_key, tx),
        LocationAction::CompareConflict => open_disk_comparison_for_active(state, window_key),
        LocationAction::ToggleFileMenu => {
            state.with_window_mut(window_key, |w| w.file_menu_open = !w.file_menu_open);
        }
        LocationAction::PromoteToWorkspace => {
            promote_single_file_to_workspace(state, window_key, tx);
        }
        LocationAction::MoveToWorkspace => open_move_to_workspace_modal(state, window_key, tx),
    }
}

/// Opens or toggles the Document Location breadcrumb sibling-switcher popover for `dir`.
fn toggle_location_siblings_popover(
    state: &mut WorkbenchState,
    window_key: &str,
    dir: &str,
    anchor_key: &str,
) {
    let already_same = state
        .with_window(window_key, |w| {
            w.sub
                .location_siblings
                .as_ref()
                .is_some_and(|p| p.dir == dir && p.anchor_key == anchor_key)
        })
        .unwrap_or(false);
    if already_same {
        state.with_window_mut(window_key, |w| w.sub.location_siblings = None);
        return;
    }
    open_location_siblings_popover(state, window_key, dir, Some(anchor_key));
}

/// Populates and opens the breadcrumb sibling-switcher popover for `dir` (`""` = root).
pub(crate) fn open_location_siblings_popover(
    state: &mut WorkbenchState,
    window_key: &str,
    dir: &str,
    anchor_key: Option<&str>,
) {
    state.with_window_ctx(window_key, |ctx| {
        let active_rel = ctx
            .window
            .active_document_id()
            .and_then(|id| ctx.workspace.document_path(id))
            .map(|p| p.as_str().to_owned())
            .unwrap_or_default();
        let show_gitignored = ctx.window.sub.files_panel.show_gitignored();
        let dir_wp = (!dir.is_empty())
            .then(|| ctx.workspace.resolve(dir).ok())
            .flatten();
        let raw_entries = ctx
            .workspace
            .list_dir_for_tree(dir_wp.as_ref(), show_gitignored)
            .unwrap_or_default();
        let mut entries = Vec::new();
        let mut async_probes: Vec<(String, PathBuf)> = Vec::new();
        for entry in raw_entries.into_iter().take(120) {
            let is_dir = entry.kind == pica_workspace::EntryKind::Directory;
            let is_navigable = is_dir
                || matches!(
                    entry.kind,
                    pica_workspace::EntryKind::Markdown | pica_workspace::EntryKind::Pdf
                );
            if !is_navigable {
                continue;
            }
            let cached_title = ctx
                .window
                .sub
                .files_panel
                .cached_note_title(entry.path.as_str())
                .map(str::to_owned);
            let title = if entry.kind == pica_workspace::EntryKind::Markdown {
                if cached_title.is_some() {
                    cached_title
                } else if ctx.isolated || cfg!(test) || rune::is_headless() {
                    let abs = ctx.workspace.absolute(&entry.path);
                    let head = read_head_utf8(&abs, 2048);
                    pica_workspace::extract_markdown_title(&head)
                } else {
                    async_probes.push((
                        entry.path.as_str().to_owned(),
                        ctx.workspace.absolute(&entry.path),
                    ));
                    None
                }
            } else {
                None
            };
            entries.push(LocationSiblingEntry {
                rel_path: entry.path.as_str().to_owned(),
                name: entry.name,
                title,
                is_dir,
            });
        }
        let heading = if dir.is_empty() {
            ctx.workspace
                .root()
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Workspace")
                .to_owned()
        } else {
            dir.rsplit('/').next().unwrap_or(dir).to_owned()
        };
        let selected = entries
            .iter()
            .position(|e| !e.is_dir && e.rel_path == active_rel)
            .unwrap_or(0);
        let resolved_anchor = anchor_key
            .map(str::to_owned)
            .or_else(|| {
                ctx.window
                    .sub
                    .location_siblings
                    .as_ref()
                    .map(|p| p.anchor_key.clone())
            })
            .unwrap_or_else(|| "location-siblings-trigger".to_owned());
        ctx.window.sub.location_siblings = Some(LocationSiblingPopover {
            dir: dir.to_owned(),
            anchor_key: resolved_anchor,
            heading,
            entries,
            active_rel,
            selected,
        });
        if !async_probes.is_empty() {
            let dir_owned = dir.to_owned();
            let (ptx, prx) = std::sync::mpsc::channel();
            ctx.window.sub.location_siblings_titles_rx = Some(prx);
            let waker = ctx.window.sub.waker.clone();
            let _ = rune::task::spawn("pica-sibling-titles", move || {
                let results: Vec<(String, Option<String>)> = async_probes
                    .into_iter()
                    .map(|(rel, abs)| {
                        let head = read_head_utf8(&abs, 2048);
                        (rel, pica_workspace::extract_markdown_title(&head))
                    })
                    .collect();
                let _ = ptx.send((dir_owned, results));
                if let Some(wk) = waker {
                    wk();
                }
            });
        }
    });
}

/// Immediately dismisses the top-of-document Save / Format floating micro-toast.
pub(crate) fn dismiss_doc_flash(state: &mut WorkbenchState, window_key: &str) {
    state.with_window_mut(window_key, |window| {
        window.sub.doc_flash = None;
        if window
            .status
            .as_deref()
            .is_some_and(|s| s.starts_with("Saved "))
        {
            window.status = None;
        }
    });
}

/// Formats the active Markdown document and shows a unified top-of-document
/// ephemeral floating micro-toast (`✓ 已格式化` / `✓ 已符合格式` / read-only).
pub(crate) fn format_active_document_with_feedback(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) -> bool {
    let changed = state
        .route(window_key, |w| w.format_document())
        .unwrap_or(false);
    state.with_window_mut(window_key, |window| {
        if let Some(flash) = window.sub.doc_flash.as_mut() {
            let until = tx.clock() + DOC_FLASH_SECS;
            flash.expires_at = Some(until);
            tx.wake_at(until);
        }
    });
    changed
}

/// Dispatches a user decision from [`crate::comparison::ComparisonDialog`].
pub(crate) fn dispatch_comparison_resolution(
    state: &mut WorkbenchState,
    window_key: &str,
    resolution: ComparisonResolution,
    tx: &mut Tx,
) {
    state.with_window_mut(window_key, |w| w.sub.comparison.close());
    match resolution {
        ComparisonResolution::KeepMine(ComparisonKind::DiskConflict {
            document,
            revision,
            disk,
        }) => {
            let Some(base) = disk.filter(|_| {
                state.workspace.document(document).map(|d| d.revision()) == Some(revision)
            }) else {
                open_disk_comparison_for(state, window_key, document);
                return;
            };
            if let Some(Err(err)) = state.with_window_ctx(window_key, |ctx| {
                let res = ctx
                    .app
                    .save_flow
                    .start_checked(ctx.workspace, document, Some(base));
                if res.is_ok() {
                    ctx.app.record_g4_event(
                        ctx.workspace,
                        document,
                        pica_workbench::state_graph::g4_runtime::G4Event::ForceOverwrite,
                    );
                }
                res
            }) {
                state.toast_error(window_key, err.to_string(), tx);
            }
        }
        ComparisonResolution::ReloadDisk(ComparisonKind::DiskConflict {
            document,
            revision,
            disk,
        }) => {
            let Some(base) = disk.filter(|_| {
                state.workspace.document(document).map(|d| d.revision()) == Some(revision)
            }) else {
                open_disk_comparison_for(state, window_key, document);
                return;
            };
            load_compared_disk_version(state, window_key, document, Some(base), tx);
        }
        ComparisonResolution::SaveCopy(ComparisonKind::DiskConflict { document, .. }) => {
            open_save_as_dialog(state, window_key, Some(document), tx);
        }
        ComparisonResolution::KeepMine(ComparisonKind::CrashRecovery { path }) => {
            restore_recovery_draft(state, window_key, &path, tx);
        }
        ComparisonResolution::ReloadDisk(ComparisonKind::CrashRecovery { path }) => {
            if let Ok(rel) = state.workspace.resolve(&path) {
                request_discard_recovery_draft(state, window_key, rel);
            }
        }
        ComparisonResolution::SaveCopy(ComparisonKind::CrashRecovery { path }) => {
            let draft_text = state
                .with_window(window_key, |w| {
                    w.sub
                        .recovery
                        .draft_for(state.workspace.root(), &path)
                        .map(|d| d.content)
                })
                .flatten();
            if let Some(content) = draft_text {
                let suggested = format!("{}-recovered.md", path.trim_end_matches(".md"));
                let key = window_key.to_owned();
                let options = rune::FileDialogOptions {
                    title: crate::i18n::tr("shell.save_as"),
                    file_name: Some(suggested),
                    ..rune::FileDialogOptions::default()
                };
                tx.save_file(options, move |host: &mut WorkbenchState, result, tx| {
                    if let Ok(Some(dest)) = result
                        && let Err(err) = write_copy_file(host, &key, &dest, &content, tx)
                    {
                        host.toast_error(&key, err, tx);
                    }
                });
            }
        }
        ComparisonResolution::Dismiss => {}
    }
}
