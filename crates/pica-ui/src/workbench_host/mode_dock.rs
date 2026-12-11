//! Launch/session mode transitions (Welcome / Quick Note / Single-File / Workspace) and dock tabs.

#[allow(unused_imports)]
use super::{
    commands_nav::*, ipc_save::*, poll::*, session_recovery::*, subsystems_dispatch::*, *,
};

/// Opens an absolute folder or file path (from Recents, Welcome screen, `Open File…`,
/// or OS `on_open_url`), switching workspaces cleanly with dirty-prompt protection when needed.
pub(crate) fn open_recent_path(
    state: &mut WorkbenchState,
    window_key: &str,
    target: &Path,
    tx: &mut Tx,
) {
    if !target.exists() {
        let msg = crate::i18n::text(
            "documents.cannot_open",
            &[
                ("path".to_owned(), target.display().to_string()),
                ("error".to_owned(), crate::i18n::tr("links.reason_missing")),
            ],
            &format!("Cannot open {}: no such file", target.display()),
        );
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.toasts.push_warning(msg, tx.clock(), Some(tx));
        }
        return;
    }

    let canonical = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    if canonical.is_dir() {
        let already_same_ws = state.has_workspace
            && state
                .windows
                .get(window_key)
                .is_some_and(|w| w.sub.session_mode.is_workspace())
            && canonical == state.workspace.root();
        if already_same_ws {
            tx.focus_window(window_key);
            return;
        }
        let _ = request_dirty_guarded_action(
            state,
            window_key,
            PendingDirtyAction::SwitchWorkspace {
                folder: canonical,
                open_file: None,
            },
            tx,
        );
        return;
    }

    let in_workspace_mode = state.has_workspace
        && state
            .windows
            .get(window_key)
            .is_some_and(|w| w.sub.session_mode.is_workspace());
    if in_workspace_mode
        && let Ok(rel) = canonical.strip_prefix(state.workspace.root())
        && let Some(rel_str) = rel.to_str()
    {
        let normalized = rel_str.replace('\\', "/");
        if let Err(err) = open_workspace_path(state, window_key, &normalized, false, tx)
            && let Some(w) = state.windows.get_mut(window_key)
        {
            w.sub
                .toasts
                .push_error(err.to_string(), tx.clock(), Some(tx));
        }
        return;
    }

    open_single_file_mode(state, window_key, canonical, tx);
}

/// Starts a blank Quick Note in the configured Inbox folder (with unsaved-change guard).
pub(crate) fn start_quick_note(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let _ = request_dirty_guarded_action(state, window_key, PendingDirtyAction::StartQuickNote, tx);
}

/// Opens an external standalone file in Single-File mode (no host-directory pollution).
pub(crate) fn open_single_file_mode(
    state: &mut WorkbenchState,
    window_key: &str,
    file: PathBuf,
    tx: &mut Tx,
) {
    let _ = request_dirty_guarded_action(
        state,
        window_key,
        PendingDirtyAction::OpenSingleFile { file },
        tx,
    );
}

/// Returns the window to the Workspace Launcher screen (with unsaved-change guard).
pub(crate) fn show_workspace_launcher(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let _ = request_dirty_guarded_action(state, window_key, PendingDirtyAction::ShowLauncher, tx);
}

/// Promotes the active Single-File window's parent directory into a full Workspace.
pub(crate) fn promote_single_file_to_workspace(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let current_rel = state.windows.get(window_key).and_then(|w| {
        if let WindowSessionMode::SingleFile { file_rel } = &w.sub.session_mode {
            Some(file_rel.clone())
        } else {
            None
        }
    });
    let Some(file_rel) = current_rel else {
        return;
    };
    let root = state.workspace.root().to_path_buf();
    let _ = request_dirty_guarded_action(
        state,
        window_key,
        PendingDirtyAction::SwitchWorkspace {
            folder: root,
            open_file: Some(file_rel),
        },
        tx,
    );
}

/// Creates a new untitled blank Markdown note in the current Workspace root and opens it.
pub(crate) fn create_quick_blank_note_in_workspace(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    if !state.has_workspace {
        start_quick_note(state, window_key, tx);
        return;
    }
    let stem = crate::i18n::tr("shell.untitled_stem");
    let root = state.workspace.root().to_path_buf();
    let mut rel = format!("{stem}.md");
    let mut suffix = 2u32;
    while root.join(&rel).exists() {
        rel = format!("{stem}-{suffix}.md");
        suffix += 1;
    }
    if let Err(err) = std::fs::write(root.join(&rel), "") {
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub
                .toasts
                .push_error(err.to_string(), tx.clock(), Some(tx));
        }
        return;
    }
    if let Some(w) = state.windows.get_mut(window_key) {
        let site_enabled = w
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(plugin_ids::SITE_PUBLISHING);
        w.sub
            .files_panel
            .sync_from_session(&state.workspace, site_enabled);
    }
    if open_workspace_path(state, window_key, &rel, false, tx).is_ok() {
        state.route(window_key, |w| {
            w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        });
        tx.focus(crate::view::EDITOR_KEY, false);
    }
    schedule_empty_stage_recent_notes(state, window_key);
    sync_window_title(state, window_key, tx);
}

/// Opens the Move-to-Workspace modal for the active Quick Note or Single File.
pub(crate) fn open_move_to_workspace_modal(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let Some(window) = state.windows.get(window_key) else {
        return;
    };
    let active_doc = window.pane.tabs().active();
    let (content, fallback_name) = active_doc
        .and_then(|id| {
            let doc = state.workspace.document(id)?;
            let name = state
                .workspace
                .document_path(id)
                .map(|p| p.file_name().to_owned())
                .unwrap_or_else(|| "note.md".to_owned());
            Some((doc.text().to_string(), name))
        })
        .unwrap_or_else(|| (String::new(), "note.md".to_owned()));
    let extracted_title = pica_workspace::extract_markdown_title(&content);
    let suggested =
        pica_workspace::suggest_note_filename(extracted_title.as_deref(), &fallback_name);

    // Pick first existing pinned workspace, else first existing recent workspace.
    let current_root = state.workspace.root().to_path_buf();
    let default_target = window
        .sub
        .session_persistence
        .pinned_workspaces()
        .iter()
        .chain(
            window
                .sub
                .session_persistence
                .app_state
                .recent_workspaces()
                .map(|e| &e.path),
        )
        .find(|p| p.is_dir() && **p != current_root)
        .cloned();

    if let Some(w) = state.windows.get_mut(window_key) {
        w.sub.move_to_workspace_modal = Some(MoveToWorkspaceModal {
            target_workspace: default_target,
            subfolder: rune::TextEdit::default(),
            filename: rune::TextEdit::new(suggested),
            open_target: true,
            error: None,
        });
    }
    tx.focus_when_shown("move-ws-filename", false);
}

/// Executes the confirmed Move-to-Workspace migration (rewriting media losslessly
/// into the target Workspace's `.pica-assets/`, removing source note, and GC'ing Inbox).
pub(crate) fn confirm_move_to_workspace(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let (modal, active_doc) = match state.windows.get(window_key) {
        Some(w) => (
            w.sub.move_to_workspace_modal.clone(),
            w.pane.tabs().active(),
        ),
        None => return,
    };
    let Some(modal) = modal else {
        return;
    };
    let Some(target_workspace) = modal.target_workspace.clone().filter(|p| p.is_dir()) else {
        if let Some(w) = state.windows.get_mut(window_key)
            && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
        {
            m.error = Some(crate::i18n::tr("shell.move_modal_no_workspace"));
        }
        return;
    };
    let Some(doc_id) = active_doc else {
        return;
    };
    // Ensure the active document is saved to disk before migration so its latest
    // text and media references are migrated faithfully.
    if state
        .workspace
        .document(doc_id)
        .is_some_and(pica_editor::DocumentSession::is_dirty)
        && let Err(err) = state.workspace.save_document(doc_id)
    {
        if let Some(w) = state.windows.get_mut(window_key)
            && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
        {
            m.error = Some(err.to_string());
        }
        return;
    }
    let Some(source_rel) = state
        .workspace
        .document_path(doc_id)
        .map(|p| p.as_str().to_owned())
    else {
        return;
    };
    let source_root = state.workspace.root().to_path_buf();
    let subfolder_trim = modal.subfolder.text.trim();
    let desired_filename = modal.filename.text.trim();
    let desired_filename = if desired_filename.is_empty() {
        "note.md"
    } else {
        desired_filename
    };
    let target_rel =
        pica_workspace::unique_target_rel_path(&target_workspace, subfolder_trim, desired_filename);

    let is_quick_note = state
        .windows
        .get(window_key)
        .is_some_and(|w| matches!(w.sub.session_mode, WindowSessionMode::QuickNote { .. }));

    match pica_workspace::migrate_note_to_workspace_with_options(
        &source_root,
        &source_rel,
        None,
        &target_workspace,
        &target_rel,
        true,
        is_quick_note,
    ) {
        Ok(report) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.move_to_workspace_modal = None;
                // Mark untouched=false so cleanup won't touch anything; file is already gone.
                if let WindowSessionMode::QuickNote { touched, .. } = &mut w.sub.session_mode {
                    *touched = true;
                }
            }
            let ws_name = target_workspace
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Workspace")
                .to_owned();
            let toast_msg = if report.migrated_media > 0 {
                crate::i18n::text(
                    "shell.moved_to_workspace_toast",
                    &[
                        ("workspace".to_owned(), ws_name),
                        ("media".to_owned(), report.migrated_media.to_string()),
                    ],
                    &format!("Moved ({} media migrated)", report.migrated_media),
                )
            } else {
                crate::i18n::text(
                    "shell.moved_to_workspace_no_media_toast",
                    &[("workspace".to_owned(), ws_name)],
                    "Moved to workspace",
                )
            };
            if modal.open_target {
                let target_rel = report.target_rel_path.as_str().to_owned();
                if state.force_switch_workspace(&target_workspace).is_ok() {
                    let _ =
                        open_workspace_path_interactive(state, window_key, &target_rel, false, tx);
                    schedule_empty_stage_recent_notes(state, window_key);
                    sync_window_title(state, window_key, tx);
                }
            } else {
                let _ = state.return_to_launcher();
                sync_window_title(state, window_key, tx);
                crate::window::sync_launcher_window_size(state, window_key, tx);
            }
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.toasts.push_success(toast_msg, tx.clock(), Some(tx));
            }
        }
        Err(err) => {
            if let Some(w) = state.windows.get_mut(window_key)
                && let Some(m) = w.sub.move_to_workspace_modal.as_mut()
            {
                m.error = Some(err.to_string());
            }
        }
    }
}

pub(super) fn resolve_active_inbox_dir(state: &WorkbenchState, window_key: &str) -> PathBuf {
    let custom = state
        .windows
        .get(window_key)
        .map(|w| w.settings_panel.applied_settings().general.inbox_directory)
        .unwrap_or_default();
    if state.isolated && custom.trim().is_empty() {
        return std::env::temp_dir().join(format!("pica-test-inbox-{}", std::process::id()));
    }
    pica_workspace::resolve_inbox_dir(&custom)
}

pub(super) fn cleanup_untouched_quick_note(state: &WorkbenchState, window_key: &str) {
    let Some(w) = state.windows.get(window_key) else {
        return;
    };
    let WindowSessionMode::QuickNote { note_rel, touched } = &w.sub.session_mode else {
        return;
    };
    if *touched {
        return;
    }
    let abs = state.workspace.root().join(note_rel);
    let buffer_empty = w
        .pane
        .tabs()
        .active()
        .and_then(|id| state.workspace.document(id))
        .is_none_or(|doc| pica_buffer::TextSource::end(doc.text()).get() == 0 && !doc.is_dirty());
    let disk_empty = std::fs::metadata(&abs).is_ok_and(|m| m.len() == 0);
    if buffer_empty && disk_empty {
        let _ = std::fs::remove_file(&abs);
    }
}

/// Schedules a lightweight background scan of the top 5 recently modified Markdown
/// notes in the workspace for the Empty Workspace Stage (zero disk I/O in `view()`).
pub(crate) fn schedule_empty_stage_recent_notes(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    let root = state.workspace.root().to_path_buf();
    let Some(w) = state.windows.get_mut(window_key) else {
        return;
    };
    if !w.sub.session_mode.is_workspace() {
        return;
    }
    if state.isolated || rune::is_headless() {
        w.sub.empty_stage_recent_notes = scan_workspace_recent_markdown_notes(&root, 5);
        w.sub.empty_stage_rx = None;
        return;
    }
    let (tx_ch, rx_ch) = std::sync::mpsc::channel();
    let waker = w.sub.waker.clone();
    w.sub.empty_stage_rx = Some(rx_ch);
    let _ = rune::task::spawn("pica-empty-stage-recents", move || {
        let notes = scan_workspace_recent_markdown_notes(&root, 5);
        let _ = tx_ch.send(notes);
        if let Some(wake) = waker {
            wake();
        }
    });
}

/// Scans `root` for up to `limit` most recently modified Markdown notes (bounded depth & read).
pub(crate) fn scan_workspace_recent_markdown_notes(
    root: &Path,
    limit: usize,
) -> Vec<EmptyStageNote> {
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut found: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    while let Some((dir, depth)) = stack.pop() {
        if depth > 6 || found.len() >= 2000 {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') || name_str == "node_modules" || name_str == "target" {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push((path, depth + 1));
            } else if ft.is_file() {
                let is_md = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown"));
                if is_md
                    && let Ok(rel) = path.strip_prefix(root)
                    && let Some(rel_s) = rel.to_str()
                {
                    let modified = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    found.push((modified, rel_s.replace('\\', "/"), path));
                }
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found
        .into_iter()
        .take(limit)
        .map(|(_, rel_path, abs)| {
            let prefix = read_head_utf8(&abs, 2048);
            let title = pica_workspace::extract_markdown_title(&prefix).unwrap_or_else(|| {
                abs.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&rel_path)
                    .to_owned()
            });
            EmptyStageNote { rel_path, title }
        })
        .collect()
}

pub(super) fn read_head_utf8(path: &Path, max_bytes: usize) -> String {
    use std::io::Read as _;
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut buf = vec![0u8; max_bytes];
    let n = file.read(&mut buf).unwrap_or(0);
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Opens a native `Save As…` file dialog for `doc_override` (or the active document).
pub(crate) fn open_save_as_dialog(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_override: Option<DocumentId>,
    tx: &mut Tx,
) {
    let Some(doc_id) = doc_override.or_else(|| {
        state
            .windows
            .get(window_key)
            .and_then(|w| w.pane.tabs().active())
    }) else {
        return;
    };
    let default_name = state
        .workspace
        .document_path(doc_id)
        .map(|p| p.file_name().to_owned());
    let default_dir = state
        .workspace
        .document_path(doc_id)
        .and_then(|p| state.workspace.absolute(p).parent().map(Path::to_path_buf))
        .unwrap_or_else(|| state.workspace.root().to_path_buf());
    let key = window_key.to_owned();
    let options = rune::FileDialogOptions {
        title: crate::i18n::tr("shell.save_as"),
        directory: Some(default_dir),
        file_name: default_name,
        ..rune::FileDialogOptions::default()
    };
    tx.save_file(options, move |host: &mut WorkbenchState, result, tx| {
        if let Ok(Some(dest)) = result
            && let Err(err) = save_document_as_path(host, &key, doc_id, &dest, tx)
            && let Some(w) = host.windows.get_mut(&key)
        {
            w.sub.toasts.push_error(err, tx.clock(), Some(tx));
        }
    });
}

/// Writes `doc_id`'s current text atomically to `dest`, opening the saved file if it
/// resides inside the current workspace and emitting a localized `disk.saved_as` toast.
pub(crate) fn save_document_as_path(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
    dest: &Path,
    tx: &mut Tx,
) -> Result<(), String> {
    let content = state
        .workspace
        .document(doc_id)
        .ok_or_else(|| "document is no longer open".to_owned())?
        .text()
        .to_string();
    write_copy_file(state, window_key, dest, &content, tx)
}

pub(super) fn write_copy_file(
    state: &mut WorkbenchState,
    window_key: &str,
    dest: &Path,
    content: &str,
    tx: &mut Tx,
) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| "destination has no parent folder".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(
        ".pica-save-as-{}.tmp",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::write(&tmp, content.as_bytes()).map_err(|e| e.to_string())?;
    if let Err(err) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.to_string());
    }

    let canonical_dest = std::fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
    let is_standalone = state
        .windows
        .get(window_key)
        .is_some_and(|w| !w.sub.session_mode.is_workspace());
    if is_standalone {
        cleanup_untouched_quick_note(state, window_key);
        if let (Some(dest_parent), Some(dest_name)) = (
            canonical_dest.parent().map(Path::to_path_buf),
            canonical_dest
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned),
        ) && state
            .force_switch_workspace_with_mode(
                &dest_parent,
                WindowSessionMode::SingleFile {
                    file_rel: dest_name.clone(),
                },
                false,
                Some(canonical_dest.clone()),
            )
            .is_ok()
        {
            let _ = open_workspace_path(state, window_key, &dest_name, false, tx);
            sync_window_title(state, window_key, tx);
        }
    } else if state.has_workspace
        && let Ok(rel) = canonical_dest.strip_prefix(state.workspace.root())
        && let Some(rel_str) = rel.to_str()
    {
        let normalized = rel_str.replace('\\', "/");
        for w in state.windows.values_mut() {
            w.sub.files_panel.refresh(&state.workspace);
            w.sub.folder_browser.refresh(&state.workspace);
        }
        let _ = open_workspace_path(state, window_key, &normalized, false, tx);
    }
    let msg = crate::i18n::text(
        "disk.saved_as",
        &[("target".to_owned(), dest.display().to_string())],
        &format!("Saved as {}.", dest.display()),
    );
    if let Some(w) = state.windows.get_mut(window_key) {
        w.sub.toasts.push_success(msg, tx.clock(), Some(tx));
    }
    Ok(())
}

/// Synchronizes the native OS window title with the active document, dirty indicator,
/// and workspace folder name (no-op when unchanged).
pub(crate) fn sync_window_title(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let title = if !state.has_workspace {
        "Pica".to_owned()
    } else {
        let ws_name = state
            .workspace
            .root()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Pica");
        let item = state.windows.get(window_key).and_then(|w| {
            let surface = crate::workbench_chrome::effective_surface(w);
            match surface {
                ActiveSurface::Document => w.pane.tabs().active().and_then(|id| {
                    let name = state.workspace.document_path(id)?.file_name();
                    let dirty = state
                        .workspace
                        .document(id)
                        .is_some_and(pica_editor::DocumentSession::is_dirty);
                    Some(if dirty {
                        format!("{name} ●")
                    } else {
                        name.to_owned()
                    })
                }),
                ActiveSurface::Pdf(p) | ActiveSurface::Resource(p) => {
                    Some(p.file_name().to_owned())
                }
                ActiveSurface::FolderBrowser => Some(crate::i18n::tr("folders.title")),
                ActiveSurface::Problems => Some(crate::i18n::tr("panels.problems")),
                ActiveSurface::Review => Some(crate::i18n::tr("status.agent_review")),
                ActiveSurface::Settings => Some(crate::i18n::tr("settings.title")),
            }
        });
        let mode = state
            .windows
            .get(window_key)
            .map(|w| w.sub.session_mode.clone())
            .unwrap_or_default();
        match (mode, item) {
            (WindowSessionMode::QuickNote { .. }, Some(item)) => {
                format!(
                    "{} — {item} — Pica",
                    crate::i18n::tr("shell.quick_note_badge")
                )
            }
            (WindowSessionMode::QuickNote { .. }, None) => {
                format!("{} — Pica", crate::i18n::tr("shell.quick_note_badge"))
            }
            (WindowSessionMode::SingleFile { .. }, Some(item)) => format!("{item} — Pica"),
            (WindowSessionMode::SingleFile { file_rel }, None) => format!("{file_rel} — Pica"),
            (WindowSessionMode::Workspace, Some(item)) => format!("{item} — {ws_name} — Pica"),
            (WindowSessionMode::Workspace, None) => format!("{ws_name} — Pica"),
        }
    };
    if let Some(window) = state.windows.get_mut(window_key)
        && window.last_window_title != title
    {
        window.last_window_title = title.clone();
        tx.set_title(title);
    }
}

// ============================================================================
// M3: Independent Split PaneId Allocation, Unified Non-Markdown Tab Routing,
//     Tab Context Menu, Drag Reorder/Split, Preview Pinning & Rename Rebasing
// ============================================================================

/// Ensures `doc_id` has an independent [`pica_editor::PaneId`] attached inside `slot`.
/// If another split pane in the same window already holds `doc_id`, allocates a fresh
/// `PaneId` on the shared `DocumentSession` so caret, selection, scroll, and Live/Source
/// projection stay strictly independent across split panes.
pub(crate) fn attach_document_in_slot(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    doc_id: DocumentId,
    initial_policy: Option<pica_editor::ProjectionPolicy>,
) -> Result<pica_editor::PaneId, WorkbenchError> {
    if let Some(existing) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.dock.panes.get(&slot))
        .and_then(|p| p.editor_panes.get(&doc_id).copied())
    {
        return Ok(existing);
    }

    let in_window_pane = state
        .windows
        .get(window_key)
        .is_some_and(|w| w.pane.pane(doc_id).is_some());

    let pane_id = if !in_window_pane {
        state
            .route(window_key, |w| w.attach_open_document(doc_id))
            .ok_or_else(|| WorkbenchError::Host("unknown window".to_owned()))??;
        let pid = state
            .windows
            .get(window_key)
            .and_then(|w| w.pane.pane(doc_id))
            .ok_or_else(|| WorkbenchError::Host("pane attach failed".to_owned()))?;
        if let Some(policy) = initial_policy
            && let Some(doc) = state.workspace.document_mut(doc_id)
            && let Some(pane) = doc.pane_mut(pid)
        {
            pane.set_projection(policy);
        }
        pid
    } else {
        // Document is already open in another split pane of this window:
        // attach a brand-new independent `PaneId` on the canonical `DocumentSession`!
        let doc = state
            .workspace
            .document_mut(doc_id)
            .ok_or(pica_workspace::WorkspaceError::UnknownDocument(doc_id))?;
        let pid = doc.attach_pane();
        let policy = initial_policy.unwrap_or_else(|| {
            state
                .windows
                .get(window_key)
                .map(|w| {
                    match w
                        .settings_panel
                        .applied_settings()
                        .editor
                        .default_markdown_view
                    {
                        MarkdownViewMode::Live => pica_editor::ProjectionPolicy::LiveWysiwyg,
                        MarkdownViewMode::Source => pica_editor::ProjectionPolicy::RawSource,
                        MarkdownViewMode::Reading => pica_editor::ProjectionPolicy::Reading,
                    }
                })
                .unwrap_or(pica_editor::ProjectionPolicy::RawSource)
        });
        if let Some(pane) = doc.pane_mut(pid) {
            pane.set_projection(policy);
        }
        pid
    };

    if let Some(window) = state.windows.get_mut(window_key)
        && let Some(dock_pane) = window.sub.dock.panes.get_mut(&slot)
    {
        dock_pane.editor_panes.insert(doc_id, pane_id);
        if let Some(policy) = state
            .workspace
            .document(doc_id)
            .and_then(|d| d.pane(pane_id))
            .map(|p| p.projection())
        {
            dock_pane.projections.insert(doc_id, policy);
        }
    }
    Ok(pane_id)
}

/// Whether closing `doc_id` inside `slot` would detach the very last pane referencing `doc_id`
/// across ALL split panes and ALL native windows.
pub(super) fn is_document_last_pane_if_slot_closed(
    state: &WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    doc_id: DocumentId,
) -> bool {
    let Some(doc) = state.workspace.document(doc_id) else {
        return false;
    };
    let total_panes = doc.pane_ids().count();
    if total_panes <= 1 {
        return true;
    }
    // If another split pane in THIS window or another window still holds `doc_id`, it is NOT the last pane.
    let other_slot_holds = state.windows.get(window_key).is_some_and(|w| {
        w.sub
            .dock
            .panes
            .iter()
            .any(|(&s, p)| s != slot && p.contains(&PaneTab::Document(doc_id)))
    });
    !other_slot_holds && total_panes <= 1
}

/// Closes a single `tab` in `slot` with full dirty-guard protection (only prompting if closing
/// the last open pane of a dirty document).
pub(crate) fn close_pane_tab_guarded(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
    tx: &mut Tx,
) {
    let _ = request_dirty_guarded_action(
        state,
        window_key,
        PendingDirtyAction::ClosePaneTab {
            slot,
            tab: tab.clone(),
        },
        tx,
    );
}

/// Closes multiple `tabs` inside `slot` (Close Others / Close Right / Close All) with
/// unified dirty-guard protection.
pub(crate) fn close_many_tabs_guarded(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tabs: Vec<PaneTab>,
    tx: &mut Tx,
) {
    if tabs.is_empty() {
        return;
    }
    let _ = request_dirty_guarded_action(
        state,
        window_key,
        PendingDirtyAction::CloseManyTabs { slot, tabs },
        tx,
    );
}

/// Closes an entire split pane `slot` with unified dirty-guard protection for any last-pane dirty docs.
pub(crate) fn close_split_pane_guarded(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tx: &mut Tx,
) {
    let can_close = state
        .windows
        .get(window_key)
        .is_some_and(|w| w.sub.dock.pane_count() > 1 && w.sub.dock.panes.contains_key(&slot));
    if !can_close {
        return;
    }
    let _ =
        request_dirty_guarded_action(state, window_key, PendingDirtyAction::ClosePane(slot), tx);
}

/// Closes `doc_id` inside `slot` only: if another split pane in the same window still displays
/// `doc_id`, detaches only `slot`'s `PaneId` and leaves the other split pane untouched!
pub(super) fn close_document_in_slot(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    doc_id: DocumentId,
    force: bool,
) {
    let surviving_pane_id = state.windows.get(window_key).and_then(|w| {
        w.sub.dock.panes.iter().find_map(|(&other_slot, pane)| {
            if other_slot != slot && pane.contains(&PaneTab::Document(doc_id)) {
                pane.editor_panes.get(&doc_id).copied()
            } else {
                None
            }
        })
    });

    if let Some(surviving_pid) = surviving_pane_id {
        let removed_pid = state
            .windows
            .get_mut(window_key)
            .and_then(|w| w.sub.dock.panes.get_mut(&slot))
            .and_then(|p| {
                p.close_tab(&PaneTab::Document(doc_id));
                p.editor_panes.remove(&doc_id)
            });
        let path = state
            .workspace
            .document_path(doc_id)
            .map(|p| p.as_str().to_owned());
        let projection = removed_pid
            .and_then(|pid| state.workspace.document(doc_id)?.pane(pid))
            .map_or(pica_editor::ProjectionPolicy::RawSource, |p| p.projection());
        if let Some(window) = state.windows.get_mut(window_key) {
            if window.pane.pane(doc_id) == removed_pid {
                window.pane.replace_pane_id(doc_id, surviving_pid);
            }
            if let Some(pid) = removed_pid {
                window.snapshot_cache.borrow_mut().remove(&pid);
                window.sub.mermaid_zoom.remove_pane(doc_id, pid);
            }
            window.sub.saved_doc_scroll_anchors.remove(&(slot, doc_id));
            window.virtual_height_table.borrow_mut().remove_doc(doc_id);
            if let Some(path) = path {
                window.sub.dock.closed.push(crate::dock::ClosedTab {
                    pane: slot,
                    target: ClosedTabTarget::Path(path),
                    projection,
                });
            }
            sync_active_surface_from_dock(window);
            window.sub.sync_visibility(&mut state.workspace);
        }
        if let Some(pid) = removed_pid
            && pid != surviving_pid
            && let Some(doc) = state.workspace.document_mut(doc_id)
        {
            doc.detach_pane(pid);
        }
        mark_session_dirty(state, window_key);
    } else {
        close_document_cleanly(state, window_key, doc_id, force);
    }
}

pub(super) fn close_tab_in_slot_unchecked(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
    force: bool,
) {
    match tab {
        PaneTab::Document(id) => close_document_in_slot(state, window_key, slot, *id, force),
        PaneTab::Pdf(_)
        | PaneTab::Resource(_)
        | PaneTab::Settings
        | PaneTab::Problems
        | PaneTab::Review
        | PaneTab::Folders => {
            close_pane_tab(state, window_key, slot, tab);
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.sync_visibility(&mut state.workspace);
            }
        }
    }
}

pub(super) fn close_split_pane_unchecked(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    force: bool,
) {
    let tabs: Vec<PaneTab> = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.dock.panes.get(&slot))
        .map(crate::dock::DockPane::all_tabs)
        .unwrap_or_default();
    for tab in tabs {
        close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
    }
    if let Some(w) = state.windows.get_mut(window_key) {
        if w.sub.dock.close_pane(slot).is_some() {
            w.sub.remove_pdf_slot(slot);
            sync_active_surface_from_dock(w);
            w.sub.sync_visibility(&mut state.workspace);
        }
        if w.sub.tab_overflow_open == Some(slot) {
            w.sub.tab_overflow_open = None;
        }
        if w.sub
            .tab_context_menu
            .as_ref()
            .is_some_and(|m| m.slot == slot)
        {
            w.sub.tab_context_menu = None;
        }
    }
    mark_session_dirty(state, window_key);
}

/// Switches the active pane's tab by 1-based digit (`Mod+1..8`, `Mod+9` = last tab) across
/// ALL tab kinds (Document, PDF, Resource, Folders, Problems, Review, Settings).
pub(crate) fn activate_pane_digit(
    state: &mut WorkbenchState,
    window_key: &str,
    digit: u8,
    tx: &mut Tx,
) {
    let before = state.windows.get(window_key).map(|w| {
        let slot = w.sub.dock.active_pane;
        let doc = w.sub.dock.active_tab().and_then(|t| match t {
            PaneTab::Document(id) => Some(*id),
            _ => None,
        });
        (slot, doc)
    });
    let mut is_doc = false;
    let mut switched: Option<(
        crate::dock::PaneSlotId,
        Option<DocumentId>,
        Option<DocumentId>,
    )> = None;
    if let Some(window) = state.windows.get_mut(window_key) {
        let activated = window
            .sub
            .dock
            .active_mut()
            .is_some_and(|p| p.activate_digit(digit));
        if activated {
            sync_active_surface_from_dock(window);
            window.sub.sync_visibility(&mut state.workspace);
            is_doc = matches!(window.sub.active_surface, ActiveSurface::Document);
            if let Some((slot, out_doc)) = before {
                let in_doc = window.sub.dock.active_tab().and_then(|t| match t {
                    PaneTab::Document(id) => Some(*id),
                    _ => None,
                });
                switched = Some((slot, out_doc, in_doc));
            }
        }
    }
    if let Some((slot, out_doc, in_doc)) = switched {
        if let Some(out_id) = out_doc
            && in_doc != Some(out_id)
        {
            capture_outgoing_doc_scroll(state, window_key, slot, out_id, tx);
        }
        if let Some(in_id) = in_doc
            && out_doc != Some(in_id)
        {
            restore_incoming_doc_scroll(state, window_key, slot, in_id, tx);
        }
    }
    if is_doc {
        tx.focus(crate::view::EDITOR_KEY, false);
    }
}

/// Cycles `PrevTab` (`-1`) or `NextTab` (`+1`) across ALL tab kinds in the focused split pane.
pub(crate) fn cycle_active_pane_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    delta: isize,
    tx: &mut Tx,
) {
    let before = state.windows.get(window_key).map(|w| {
        let slot = w.sub.dock.active_pane;
        let doc = w.sub.dock.active_tab().and_then(|t| match t {
            PaneTab::Document(id) => Some(*id),
            _ => None,
        });
        (slot, doc)
    });
    let mut is_doc = false;
    let mut switched: Option<(
        crate::dock::PaneSlotId,
        Option<DocumentId>,
        Option<DocumentId>,
    )> = None;
    if let Some(window) = state.windows.get_mut(window_key)
        && let Some(pane) = window.sub.dock.active_mut()
        && pane.cycle_tab(delta).is_some()
    {
        sync_active_surface_from_dock(window);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
        is_doc = matches!(window.sub.active_surface, ActiveSurface::Document);
        if let Some((slot, out_doc)) = before {
            let in_doc = window.sub.dock.active_tab().and_then(|t| match t {
                PaneTab::Document(id) => Some(*id),
                _ => None,
            });
            switched = Some((slot, out_doc, in_doc));
        }
    }
    if let Some((slot, out_doc, in_doc)) = switched {
        if let Some(out_id) = out_doc
            && in_doc != Some(out_id)
        {
            capture_outgoing_doc_scroll(state, window_key, slot, out_id, tx);
        }
        if let Some(in_id) = in_doc
            && out_doc != Some(in_id)
        {
            restore_incoming_doc_scroll(state, window_key, slot, in_id, tx);
        }
    }
    if is_doc {
        tx.focus(crate::view::EDITOR_KEY, false);
    }
}

/// Opens the right-click context menu for `tab` in `slot` at window position `pos`.
pub(crate) fn open_tab_context_menu(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: PaneTab,
    pos: [f32; 2],
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.tab_overflow_open = None;
        window.sub.tab_context_menu = Some(TabContextMenuState { slot, tab, pos });
    }
}

/// Closes any open tab context menu.
pub(crate) fn close_tab_context_menu(state: &mut WorkbenchState, window_key: &str) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.tab_context_menu = None;
    }
}

/// Promotes a temporary preview tab to permanent ("Keep Open").
pub(crate) fn keep_preview_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
) {
    if let Some(window) = state.windows.get_mut(window_key)
        && let Some(pane) = window.sub.dock.panes.get_mut(&slot)
    {
        pane.keep_preview(tab);
    }
}

/// Reorders `tab` before `before` (or to the end when `None`) inside `slot`.
pub(crate) fn reorder_tab_before(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
    before: Option<&PaneTab>,
) -> bool {
    let moved = state
        .windows
        .get_mut(window_key)
        .and_then(|w| w.sub.dock.panes.get_mut(&slot))
        .is_some_and(|p| p.reorder_tab(tab, before));
    if moved {
        mark_session_dirty(state, window_key);
    }
    moved
}

/// Moves `tab` from `from_slot` to `to_slot` (or splits `to_slot` on `edge` when `Some(edge)`).
pub(crate) fn move_or_split_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    from_slot: crate::dock::PaneSlotId,
    tab: PaneTab,
    to_slot: crate::dock::PaneSlotId,
    edge: Option<rune_kit::DockEdge>,
    tx: &mut Tx,
) -> bool {
    if let Some(split_edge) = edge {
        if tab.is_singleton() {
            return false;
        }
        let new_slot = state
            .windows
            .get_mut(window_key)
            .and_then(|w| w.sub.dock.split_pane(to_slot, split_edge));
        let Some(dest_slot) = new_slot else {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub
                    .toasts
                    .push_info(crate::i18n::tr("shell.pane_limit"), tx.clock(), Some(tx));
            }
            return false;
        };
        let moved = state
            .windows
            .get_mut(window_key)
            .is_some_and(|w| w.sub.dock.move_tab(tab.clone(), from_slot, dest_slot));
        if moved {
            if let Some(w) = state.windows.get_mut(window_key) {
                if let PaneTab::Pdf(ref pdf_path) = tab {
                    w.sub.move_pdf_tab(from_slot, dest_slot, pdf_path);
                }
                sync_active_surface_from_dock(w);
                w.sub.sync_visibility(&mut state.workspace);
            }
            mark_session_dirty(state, window_key);
        }
        return moved;
    }

    let moved = state
        .windows
        .get_mut(window_key)
        .is_some_and(|w| w.sub.dock.move_tab(tab.clone(), from_slot, to_slot));
    if moved {
        if let Some(w) = state.windows.get_mut(window_key) {
            if let PaneTab::Pdf(ref pdf_path) = tab {
                w.sub.move_pdf_tab(from_slot, to_slot, pdf_path);
            }
            sync_active_surface_from_dock(w);
            w.sub.sync_visibility(&mut state.workspace);
        }
        mark_session_dirty(state, window_key);
    }
    moved
}

/// Opens the Export dialog for a specific document (e.g. from the tab context menu).
pub(crate) fn open_export_for_document(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
) {
    let target = state
        .workspace
        .document_path(doc_id)
        .filter(|rel| rel.is_markdown())
        .map(|rel| ExportTarget {
            doc: doc_id,
            source: state.workspace.absolute(rel),
            workspace_root: state.workspace.root().to_path_buf(),
        })
        .ok_or(pica_workbench::export_model::Unavailable::NoDocument);
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.export_panel.open(target);
        window.sub.export_panel.refresh_pdf_emoji(&state.workspace);
    }
}

/// Handles external OS files dropped onto any non-editor pane body or empty workspace:
/// opens workspace files as tabs in the target pane, or switches workspace for external folders/files.
pub(crate) fn handle_pane_file_drop(
    state: &mut WorkbenchState,
    window_key: &str,
    target_slot: Option<crate::dock::PaneSlotId>,
    paths: &[PathBuf],
    tx: &mut Tx,
) {
    if let Some(slot) = target_slot
        && let Some(w) = state.windows.get_mut(window_key)
        && w.sub.dock.panes.contains_key(&slot)
    {
        w.sub.dock.active_pane = slot;
    }
    for path in paths {
        open_recent_path(state, window_key, path, tx);
    }
}

/// Rebases ALL open PDF tabs, Resource tabs, Dock tabs, active surfaces, navigation history,
/// closed-tab stack, Folder Browser, Files panel, and Feishu links after renaming `from` -> `to`.
pub(crate) fn rebase_renamed_path(state: &mut WorkbenchState, from: &str, to: &str) {
    let rewrite = |p: &WorkspacePath| -> Option<WorkspacePath> {
        let raw = p.as_str();
        let updated = if raw == from {
            to.to_owned()
        } else {
            let rest = raw.strip_prefix(from).and_then(|s| s.strip_prefix('/'))?;
            format!("{to}/{rest}")
        };
        state.workspace.resolve(&updated).ok()
    };

    for window in state.windows.values_mut() {
        // 1. Re-key open PDF tabs
        let pdf_entries: Vec<((crate::dock::PaneSlotId, WorkspacePath), PdfTabState)> =
            std::mem::take(&mut window.sub.pdf_tabs)
                .into_iter()
                .collect();
        for ((slot, old_path), mut pdf) in pdf_entries {
            if let Some(next_path) = rewrite(&old_path) {
                pdf.rebase_path(next_path.clone());
                window.sub.pdf_tabs.insert((slot, next_path), pdf);
            } else {
                window.sub.pdf_tabs.insert((slot, old_path), pdf);
            }
        }

        // 2. Re-key open Resource tabs
        let res_entries: Vec<(WorkspacePath, ResourceTabState)> =
            std::mem::take(&mut window.sub.resource_tabs)
                .into_iter()
                .collect();
        for (old_path, mut res) in res_entries {
            if let Some(next_path) = rewrite(&old_path) {
                res.rebase_path(next_path.clone());
                window.sub.resource_tabs.insert(next_path, res);
            } else {
                window.sub.resource_tabs.insert(old_path, res);
            }
        }

        // 3. Active surface
        match &mut window.sub.active_surface {
            ActiveSurface::Pdf(p) | ActiveSurface::Resource(p) => {
                if let Some(next) = rewrite(p) {
                    *p = next;
                }
            }
            _ => {}
        }

        // 4. Dock panes, return origins, history, and closed stack
        window.sub.dock.rebase_path(&state.workspace, from, to);

        // 5. Folder Browser, Files panel, Feishu links, and session dirty flag
        window.sub.folder_browser.rebase_path(from, to);
        window.sub.folder_browser.refresh(&state.workspace);
        window.sub.files_panel.sync_open_documents(&state.workspace);
        window.sub.feishu.reload_links(&state.workspace);
        window.sub.session_persistence.mark_dirty(Instant::now());
    }
}

pub(super) fn take_tracked_task(
    tracked: &mut Vec<(TaskKind, TaskToken)>,
    kind: TaskKind,
) -> Option<TaskToken> {
    let idx = tracked.iter().position(|(k, _)| *k == kind)?;
    Some(tracked.swap_remove(idx).1)
}

/// Keeps one subsystem's active background job synchronized with [`TaskCenterHost`],
/// starting a cancellable running entry when `active` flips true and finishing it when idle.
#[allow(clippy::too_many_arguments)]
pub(super) fn sync_tracked_task(
    tasks: &mut TaskCenterHost,
    tracked: &mut Vec<(TaskKind, TaskToken)>,
    kind: TaskKind,
    scope: TaskScope,
    actor: pica_workbench::tasks::TaskActor,
    active: bool,
    title: impl FnOnce() -> String,
    progress: crate::status_chrome::TaskProgress,
) {
    if active {
        if let Some((_, existing)) = tracked.iter().find(|(k, _)| *k == kind).copied() {
            let _ = tasks.report(existing, progress);
        } else {
            let tok = tasks.begin_with_actor(kind, scope, actor, title());
            let live = tasks
                .enter(tok, TaskPhase::Running, progress, Some(Box::new(|| {})))
                .unwrap_or(tok);
            tracked.push((kind, live));
        }
    } else if let Some(tok) = take_tracked_task(tracked, kind) {
        tasks.finish(
            tok,
            Completion::Succeeded,
            String::new(),
            Vec::new(),
            Vec::new(),
        );
    }
}
