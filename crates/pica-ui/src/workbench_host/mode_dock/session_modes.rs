//! Launch/session mode transitions (Welcome / Quick Note / Single-File / Workspace),
//! inbox/empty-stage recent-note helpers, `Save As…`, and window title synchronization.

use std::path::{Path, PathBuf};

use pica_workspace::DocumentId;
use rune::Tx;

use crate::files_panel::FilesAction;
use crate::state::{WindowHost as _, WorkbenchState};
use crate::workbench_host::{
    ActiveSurface, EmptyStageNote, PendingDirtyAction, WindowSessionMode, dispatch_files_action,
    open_workspace_path, request_dirty_guarded_action,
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
        let msg = crate::i18n::tr_fmt!("documents.cannot_open", path => target.display(), error => crate::i18n::tr("links.reason_missing"));
        state.toast_warning(window_key, msg, tx);
        return;
    }

    let canonical = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    if canonical.is_dir() {
        if state.is_workspace_session(window_key) && canonical == state.workspace.root() {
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

    if state.is_workspace_session(window_key)
        && let Ok(rel) = canonical.strip_prefix(state.workspace.root())
        && let Some(rel_str) = rel.to_str()
    {
        let normalized = rel_str.replace('\\', "/");
        if let Err(err) = open_workspace_path(state, window_key, &normalized, false, tx) {
            state.toast_error(window_key, err.to_string(), tx);
        }
        return;
    }

    open_single_file_mode(state, window_key, canonical, tx);
}

/// Starts a blank Quick Note in the configured Inbox folder (with unsaved-change guard).
pub(crate) fn start_quick_note(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let blocked_by_modal = state
        .with_window(window_key, |w| {
            w.sub.unsaved_prompt.is_some() || w.sub.move_to_workspace_modal.is_some()
        })
        .unwrap_or(false);
    if blocked_by_modal {
        return;
    }
    let _ = request_dirty_guarded_action(state, window_key, PendingDirtyAction::StartQuickNote, tx);
}

/// Opens or switches to an existing Inbox Markdown note inside Quick Note mode
/// (preserving the Save / Don't Save / Cancel dirty guard).
fn open_inbox_note(state: &mut WorkbenchState, window_key: &str, rel_path: String, tx: &mut Tx) {
    let already_active = state
        .active_doc_id(window_key)
        .and_then(|id| state.workspace.document_path(id))
        .is_some_and(|p| p.as_str() == rel_path);
    if already_active {
        tx.focus(crate::view::EDITOR_KEY, false);
        return;
    }
    let _ = request_dirty_guarded_action(
        state,
        window_key,
        PendingDirtyAction::OpenInboxNote { rel_path },
        tx,
    );
}

/// Dispatches an interaction emitted by the Quick Note [`crate::inbox_panel::InboxPanel`].
pub(crate) fn dispatch_inbox_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: crate::inbox_panel::InboxAction,
    tx: &mut Tx,
) {
    match action {
        crate::inbox_panel::InboxAction::OpenNote(rel_path) => {
            open_inbox_note(state, window_key, rel_path, tx);
        }
        crate::inbox_panel::InboxAction::NewNote => {
            start_quick_note(state, window_key, tx);
        }
    }
}

/// Refreshes the Quick Note Inbox sidebar list (non-blocking via `TaskSlot` in interactive runs,
/// deterministic synchronous scan in headless/isolated tests).
pub(crate) fn refresh_inbox_panel(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    let prefer_sync = state.isolated || cfg!(test) || rune::is_headless();
    let root = state.workspace.root().to_path_buf();
    state.with_window_mut(window_key, |w| {
        if w.sub.session_mode.is_quick_note() {
            w.sub.inbox_panel.refresh(root, prefer_sync);
        }
    });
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
    let Some(file_rel) = state
        .with_window(window_key, |w| match &w.sub.session_mode {
            WindowSessionMode::SingleFile { file_rel } => Some(file_rel.clone()),
            _ => None,
        })
        .flatten()
    else {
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

/// Open a writable note immediately, keeping the current pane and sidebar layout.
pub(crate) fn create_quick_blank_note_in_workspace(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    if !state.is_workspace_session(window_key) {
        start_quick_note(state, window_key, tx);
        return;
    }
    let Some(w) = state.windows.get_mut(window_key) else {
        return;
    };
    if w.sub.files_panel.has_active_dialog() || w.sub.unsaved_prompt.is_some() {
        return;
    }
    let directory = w.sub.files_panel.creation_directory();
    let (path, pending) = match state.workspace.reserve_timestamped_note(directory.as_ref()) {
        Ok(path) => path,
        Err(err) => return state.toast_error(window_key, err.to_string(), tx),
    };
    state.app.save_flow.sync_creation(pending);
    let changes = pica_workspace::FileChanges::Paths([path.clone()].into());
    w.sub.files_panel.close_menus();
    w.sub
        .files_panel
        .refresh_changes(&changes, &state.workspace);
    dispatch_files_action(state, window_key, FilesAction::FilesMutated, tx);
    if let Err(err) = open_workspace_path(state, window_key, path.as_str(), false, tx) {
        state.toast_error(window_key, err.to_string(), tx);
        return;
    }
    state.route(window_key, |w| {
        if w.is_read_only() {
            w.set_projection(pica_editor::ProjectionPolicy::LiveWysiwyg);
        }
    });
    tx.focus_when_shown(crate::view::EDITOR_KEY, false);
    schedule_empty_stage_recent_notes(state, window_key);
    sync_window_title(state, window_key, tx);
}

pub(in crate::workbench_host) fn resolve_active_inbox_dir(
    state: &WorkbenchState,
    window_key: &str,
) -> PathBuf {
    let custom = &state.applied_settings(window_key).general.inbox_directory;
    if state.isolated && custom.trim().is_empty() {
        return std::env::temp_dir().join(format!("pica-test-inbox-{}", std::process::id()));
    }
    pica_workspace::resolve_inbox_dir(custom)
}

fn is_untouched_empty_placeholder(state: &WorkbenchState, note_rel: &str) -> bool {
    let abs = state.workspace.root().join(note_rel);
    let buffer_empty_and_clean = state
        .workspace
        .open_documents()
        .find(|(_, path)| path.as_str() == note_rel)
        .and_then(|(id, _)| state.workspace.document(id))
        .is_none_or(|doc| pica_buffer::TextSource::end(doc.text()).get() == 0 && !doc.is_dirty());
    let disk_empty = std::fs::metadata(&abs).is_ok_and(|m| m.is_file() && m.len() == 0);
    buffer_empty_and_clean && disk_empty
}

/// Cleans up ONLY untouched empty placeholder files created in THIS Quick Note session
/// when leaving Quick Note mode. Pre-existing historical empty Inbox files are NEVER
/// in `session_placeholders` and are therefore never auto-deleted.
pub(in crate::workbench_host) fn cleanup_untouched_quick_note(
    state: &WorkbenchState,
    window_key: &str,
) {
    let Some(w) = state.windows.get(window_key) else {
        return;
    };
    let WindowSessionMode::QuickNote {
        session_placeholders,
    } = &w.sub.session_mode
    else {
        return;
    };
    for note_rel in session_placeholders {
        if is_untouched_empty_placeholder(state, note_rel) {
            let abs = state.workspace.root().join(note_rel);
            let _ = std::fs::remove_file(&abs);
        }
    }
}

/// Cleans up a single closed Quick Note document ONLY if it is an untouched empty
/// placeholder created in THIS session.
pub(in crate::workbench_host) fn cleanup_untouched_quick_note_for_doc(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
) {
    let Some(rel) = state
        .workspace
        .document_path(doc_id)
        .map(|p| p.as_str().to_owned())
    else {
        return;
    };
    let is_placeholder = state
        .with_window(window_key, |w| match &w.sub.session_mode {
            WindowSessionMode::QuickNote {
                session_placeholders,
            } => session_placeholders.contains(&rel),
            _ => false,
        })
        .unwrap_or(false);
    if !is_placeholder {
        return;
    }
    if is_untouched_empty_placeholder(state, &rel) {
        let abs = state.workspace.root().join(&rel);
        let _ = std::fs::remove_file(&abs);
    }
    state.with_window_mut(window_key, |w| {
        if let WindowSessionMode::QuickNote {
            session_placeholders,
        } = &mut w.sub.session_mode
        {
            session_placeholders.remove(&rel);
        }
    });
}

/// Schedules a lightweight background scan of the top 5 recently modified Markdown
/// notes in the workspace for the Empty Workspace Stage (zero disk I/O in `view()`).
pub(crate) fn schedule_empty_stage_recent_notes(state: &mut WorkbenchState, window_key: &str) {
    if !state.has_workspace {
        return;
    }
    state.with_window_ctx(window_key, |ctx| {
        if !ctx.window.sub.session_mode.is_workspace() {
            return;
        }
        let root = ctx.workspace.root().to_path_buf();
        if ctx.isolated || rune::is_headless() {
            ctx.window.sub.empty_stage_recent_notes =
                scan_workspace_recent_markdown_notes(&root, 5);
            ctx.window.sub.empty_stage_rx = None;
            return;
        }
        let (tx_ch, rx_ch) = std::sync::mpsc::channel();
        let waker = ctx.window.sub.waker.clone();
        ctx.window.sub.empty_stage_rx = Some(rx_ch);
        let _ = rune::task::spawn("pica-empty-stage-recents", move || {
            let notes = scan_workspace_recent_markdown_notes(&root, 5);
            let _ = tx_ch.send(notes);
            if let Some(wake) = waker {
                wake();
            }
        });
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

pub(in crate::workbench_host) fn read_head_utf8(path: &Path, max_bytes: usize) -> String {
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
    let Some(doc_id) = doc_override.or_else(|| state.active_doc_id(window_key)) else {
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
    let expected_root = state.workspace.root().to_path_buf();
    let expected_path = state.workspace.document_path(doc_id).cloned();
    let key = window_key.to_owned();
    let options = rune::FileDialogOptions {
        title: crate::i18n::tr("shell.save_as"),
        directory: Some(default_dir),
        file_name: default_name,
        ..rune::FileDialogOptions::default()
    };
    tx.save_file(options, move |host: &mut WorkbenchState, result, tx| {
        if let Ok(Some(dest)) = result {
            let same_doc = host.workspace.root() == expected_root.as_path()
                && host.workspace.document_path(doc_id) == expected_path.as_ref();
            if !same_doc {
                host.toast_error(&key, "document is no longer open".to_owned(), tx);
                return;
            }
            if let Err(err) = save_document_as_path(host, &key, doc_id, &dest, tx) {
                host.toast_error(&key, err, tx);
            }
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

pub(in crate::workbench_host) fn write_copy_file(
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
        .with_window(window_key, |w| !w.sub.session_mode.is_workspace())
        .unwrap_or(false);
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
    let msg = crate::i18n::tr_fmt!("disk.saved_as", target => dest.display());
    state.toast_success(window_key, msg, tx);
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
        let (mode, item) = state
            .with_window(window_key, |w| {
                let item = match crate::workbench_chrome::effective_surface(w) {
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
                    ActiveSurface::Tasks => Some(crate::i18n::tr("tasks.title")),
                    ActiveSurface::Review => Some(crate::i18n::tr("status.agent_review")),
                    ActiveSurface::Artifacts => Some(crate::i18n::tr("artifacts.title")),
                    ActiveSurface::Settings => Some(crate::i18n::tr("settings.title")),
                    ActiveSurface::SyntaxStudio => Some(crate::i18n::tr("syntax_studio.title")),
                };
                (w.sub.session_mode.clone(), item)
            })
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
    state.with_window_mut(window_key, |window| {
        if window.last_window_title != title {
            window.last_window_title = title.clone();
            tx.set_title(title);
        }
    });
}
