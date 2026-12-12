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
pub(crate) fn open_inbox_note(
    state: &mut WorkbenchState,
    window_key: &str,
    rel_path: String,
    tx: &mut Tx,
) {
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
    let path = match state.workspace.create_timestamped_note(directory.as_ref()) {
        Ok(path) => path,
        Err(err) => return state.toast_error(window_key, err.to_string(), tx),
    };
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

/// Opens the Move-to-Workspace modal for the active Quick Note or Single File.
pub(crate) fn open_move_to_workspace_modal(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    state.with_window_ctx(window_key, |ctx| {
        let active_doc = ctx.active_doc_id();
        let (content, fallback_name) = active_doc
            .and_then(|id| {
                let doc = ctx.workspace.document(id)?;
                let name = ctx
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

        let current_root = ctx.workspace.root().to_path_buf();
        let default_target = ctx
            .window
            .sub
            .session_persistence
            .pinned_workspaces()
            .iter()
            .chain(
                ctx.window
                    .sub
                    .session_persistence
                    .app_state
                    .recent_workspaces()
                    .map(|e| &e.path),
            )
            .find(|p| p.is_dir() && **p != current_root)
            .cloned();

        ctx.window.sub.move_to_workspace_modal = Some(MoveToWorkspaceModal {
            target_workspace: default_target,
            subfolder: rune::TextEdit::default(),
            filename: rune::TextEdit::new(suggested),
            open_target: true,
            error: None,
            blocking_issues: Vec::new(),
        });
    });
    tx.focus_when_shown("move-ws-filename", false);
}

fn set_move_modal_error(state: &mut WorkbenchState, window_key: &str, msg: String) {
    state.with_window_mut(window_key, |w| {
        if let Some(m) = w.sub.move_to_workspace_modal.as_mut() {
            m.error = Some(msg);
            m.blocking_issues.clear();
        }
    });
}

fn set_move_modal_blocking(
    state: &mut WorkbenchState,
    window_key: &str,
    summary: String,
    issues: Vec<String>,
) {
    state.with_window_mut(window_key, |w| {
        if let Some(m) = w.sub.move_to_workspace_modal.as_mut() {
            m.error = Some(summary);
            m.blocking_issues = issues;
        }
    });
}

/// Executes the confirmed Move-to-Workspace migration using the crash-safe
/// `Plan → Commit → Source Cleanup` handoff pipeline.
pub(crate) fn confirm_move_to_workspace(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    confirm_move_to_workspace_with_hook(state, window_key, None, tx);
}

pub(crate) fn confirm_move_to_workspace_with_hook(
    state: &mut WorkbenchState,
    window_key: &str,
    hook: Option<pica_workspace::HandoffStageHook<'_>>,
    tx: &mut Tx,
) {
    let Some((Some(modal), active_doc)) = state.with_window(window_key, |w| {
        (
            w.sub.move_to_workspace_modal.clone(),
            w.pane.tabs().active(),
        )
    }) else {
        return;
    };
    let Some(target_workspace) = modal.target_workspace.clone().filter(|p| p.is_dir()) else {
        set_move_modal_error(
            state,
            window_key,
            crate::i18n::tr("shell.move_modal_no_workspace"),
        );
        return;
    };
    let Some(doc_id) = active_doc else {
        return;
    };

    // 1. Refuse handoff cleanly while an async media-reference insertion or disk save
    //    is still in flight for this document so we never migrate stale/partial text.
    let (media_in_flight, save_in_flight) = state
        .with_window(window_key, |w| {
            (
                w.sub.media_import.has_pending_for(doc_id),
                w.sub.save_flow.is_saving(doc_id),
            )
        })
        .unwrap_or((false, false));
    if media_in_flight || save_in_flight {
        let msg = if media_in_flight {
            crate::i18n::tr("shell.move_modal_media_in_flight")
        } else {
            crate::i18n::tr("shell.move_modal_save_in_flight")
        };
        set_move_modal_error(state, window_key, msg.clone());
        state.toast_warning(window_key, msg, tx);
        return;
    }

    // 2. Flush the latest buffer content to disk before preflight planning.
    if state
        .workspace
        .document(doc_id)
        .is_some_and(pica_editor::DocumentSession::is_dirty)
    {
        if let Err(err) = state.workspace.save_document(doc_id) {
            set_move_modal_error(state, window_key, err.to_string());
            return;
        }
        for w in state.windows.values_mut() {
            w.sub.autosave.clear_conflict(doc_id);
            w.sub.autosave.clear_failure(doc_id);
            w.sub.save_errors.remove(&doc_id);
            w.sub.hidden_conflict_docs.remove(&doc_id);
        }
    }

    let Some(source_wp) = state.workspace.document_path(doc_id).cloned() else {
        return;
    };
    let source_rel = source_wp.as_str().to_owned();
    let source_root = state.workspace.root().to_path_buf();
    let subfolder_trim = modal.subfolder.text.trim();
    let desired_filename = match modal.filename.text.trim() {
        "" => "note.md",
        name => name,
    };
    let is_quick_note = state
        .with_window(window_key, |w| w.sub.session_mode.is_quick_note())
        .unwrap_or(false);

    // 3. Side-effect-free preflight Plan: surface all blocking issues before mutating disk.
    let options = pica_workspace::NoteHandoffOptions {
        source_root: source_root.clone(),
        source_rel: source_rel.clone(),
        markdown_override: None,
        target_root: target_workspace.clone(),
        target_dir: subfolder_trim.to_owned(),
        desired_filename: desired_filename.to_owned(),
        collision_policy: pica_workspace::TargetCollisionPolicy::AutoSuffix,
        remove_source: true,
        clean_source_vault: is_quick_note,
    };
    let plan = match pica_workspace::plan_note_handoff(&options) {
        Ok(plan) => plan,
        Err(err) => {
            set_move_modal_error(state, window_key, err.to_string());
            return;
        }
    };
    if !plan.blocking_issues.is_empty() {
        let issues: Vec<String> = plan
            .blocking_issues
            .iter()
            .map(|issue| format!("{} — {}", issue.destination, issue.message))
            .collect();
        let summary = crate::i18n::tr_fmt!(
            "shell.move_modal_blocked_summary",
            count => issues.len()
        );
        set_move_modal_blocking(state, window_key, summary.clone(), issues);
        state.toast_warning(window_key, summary, tx);
        return;
    }

    // 4. Atomic Commit (Assets -> Ledger -> Target Note -> Source Cleanup).
    match pica_workspace::commit_note_handoff_with_hooks(&plan, hook) {
        Ok(report) => {
            for w in state.windows.values_mut() {
                w.sub.recovery.discard(&source_root, &source_wp);
            }
            state.with_window_mut(window_key, |w| {
                w.sub.move_to_workspace_modal = None;
                if let WindowSessionMode::QuickNote {
                    session_placeholders,
                } = &mut w.sub.session_mode
                {
                    session_placeholders.remove(&source_rel);
                }
            });
            let ws_name = target_workspace
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Workspace")
                .to_owned();
            let final_rel = report.target_rel_path.clone();
            let total_assets = report.migrated_media + report.migrated_files;

            if modal.open_target {
                if state.force_switch_workspace(&target_workspace).is_ok() {
                    let _ =
                        open_workspace_path_interactive(state, window_key, &final_rel, false, tx);
                    schedule_empty_stage_recent_notes(state, window_key);
                    sync_window_title(state, window_key, tx);
                    crate::window::sync_launcher_window_size(state, window_key, tx);
                }
            } else if is_quick_note {
                close_document_cleanly(state, window_key, doc_id, true);
                refresh_inbox_panel(state, window_key);
                let next_rel = state
                    .with_window(window_key, |w| {
                        w.sub
                            .inbox_panel
                            .entries()
                            .first()
                            .map(|e| e.rel_path.clone())
                    })
                    .flatten();
                if let Some(rel) = next_rel {
                    if open_workspace_path(state, window_key, &rel, false, tx).is_ok() {
                        state.with_window_mut(window_key, |w| {
                            w.sub.inbox_panel.set_active_rel(Some(rel));
                        });
                    }
                } else {
                    state.with_window_mut(window_key, |w| {
                        w.sub.inbox_panel.set_active_rel(None);
                    });
                }
                sync_window_title(state, window_key, tx);
            } else {
                let _ = state.return_to_launcher();
                sync_window_title(state, window_key, tx);
                crate::window::sync_launcher_window_size(state, window_key, tx);
            }

            if let Some(warning) = report.source_cleanup_warning {
                let warn_msg = crate::i18n::tr_fmt!(
                    "shell.moved_to_workspace_cleanup_warning",
                    workspace => ws_name,
                    path => final_rel,
                    warning => warning
                );
                let summary = crate::i18n::tr("shell.move_cleanup_warning_title");
                state.with_window_mut(window_key, |w| {
                    w.sub.notifications.show_global(
                        pica_workbench::NoticeKind::Save,
                        pica_workbench::NoticeSeverity::Warning,
                        summary,
                        warn_msg.clone(),
                    );
                });
                state.toast_warning(window_key, warn_msg, tx);
            } else {
                let toast_msg = if total_assets > 0 {
                    crate::i18n::tr_fmt!(
                        "shell.moved_to_workspace_toast",
                        workspace => ws_name,
                        path => final_rel,
                        media => total_assets
                    )
                } else {
                    crate::i18n::tr_fmt!(
                        "shell.moved_to_workspace_no_media_toast",
                        workspace => ws_name,
                        path => final_rel
                    )
                };
                state.toast_success(window_key, toast_msg, tx);
            }
        }
        Err(err) => set_move_modal_error(state, window_key, err.to_string()),
    }
}

pub(super) fn resolve_active_inbox_dir(state: &WorkbenchState, window_key: &str) -> PathBuf {
    let custom = state.applied_settings(window_key).general.inbox_directory;
    if state.isolated && custom.trim().is_empty() {
        return std::env::temp_dir().join(format!("pica-test-inbox-{}", std::process::id()));
    }
    pica_workspace::resolve_inbox_dir(&custom)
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
pub(super) fn cleanup_untouched_quick_note(state: &WorkbenchState, window_key: &str) {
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
pub(super) fn cleanup_untouched_quick_note_for_doc(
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
        {
            host.toast_error(&key, err, tx);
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

// ============================================================================
// M3: Independent Split PaneId Allocation, Unified Non-Markdown Tab Routing,
//     Tab Context Menu, Drag Reorder/Split, Preview Pinning & Rename Rebasing
// ============================================================================

/// Ensures `doc_id` has an independent [`pica_editor::PaneId`] attached inside `slot`.
pub(crate) fn attach_document_in_slot(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    doc_id: DocumentId,
    initial_policy: Option<pica_editor::ProjectionPolicy>,
) -> Result<pica_editor::PaneId, WorkbenchError> {
    if let Some(existing) = state
        .with_window(window_key, |w| {
            w.sub
                .dock
                .panes
                .get(&slot)?
                .editor_panes
                .get(&doc_id)
                .copied()
        })
        .flatten()
    {
        return Ok(existing);
    }

    let in_window_pane = state
        .with_window(window_key, |w| w.pane.pane(doc_id).is_some())
        .unwrap_or(false);

    let pane_id = if !in_window_pane {
        state
            .route(window_key, |w| w.attach_open_document(doc_id))
            .ok_or_else(|| WorkbenchError::Host("unknown window".to_owned()))??;
        let pid = state
            .with_window(window_key, |w| w.pane.pane(doc_id))
            .flatten()
            .ok_or_else(|| WorkbenchError::Host("pane attach failed".to_owned()))?;
        if let Some(policy) = initial_policy
            && let Some(doc) = state.workspace.document_mut(doc_id)
            && let Some(pane) = doc.pane_mut(pid)
        {
            pane.set_projection(policy);
        }
        pid
    } else {
        let fallback_policy = initial_policy.unwrap_or_else(|| {
            state
                .with_window(window_key, |w| {
                    projection_from_view_mode(
                        w.settings_panel
                            .applied_settings()
                            .editor
                            .default_markdown_view,
                    )
                })
                .unwrap_or(pica_editor::ProjectionPolicy::RawSource)
        });
        let doc = state
            .workspace
            .document_mut(doc_id)
            .ok_or(pica_workspace::WorkspaceError::UnknownDocument(doc_id))?;
        let pid = doc.attach_pane();
        if let Some(pane) = doc.pane_mut(pid) {
            pane.set_projection(fallback_policy);
        }
        pid
    };

    state.with_window_ctx(window_key, |ctx| {
        if let Some(dock_pane) = ctx.window.sub.dock.panes.get_mut(&slot) {
            dock_pane.editor_panes.insert(doc_id, pane_id);
            if let Some(policy) = ctx
                .workspace
                .document(doc_id)
                .and_then(|d| d.pane(pane_id))
                .map(|p| p.projection())
            {
                dock_pane.projections.insert(doc_id, policy);
            }
        }
    });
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
    let other_slot_holds = state
        .with_window(window_key, |w| {
            w.sub
                .dock
                .panes
                .iter()
                .any(|(&s, p)| s != slot && p.contains(&PaneTab::Document(doc_id)))
        })
        .unwrap_or(false);
    !other_slot_holds && total_panes <= 1
}

/// Closes a single `tab` in `slot` with full dirty-guard protection.
pub(crate) fn close_pane_tab_guarded(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
    tx: &mut Tx,
) {
    if matches!(tab, PaneTab::Settings)
        && state
            .windows
            .get(window_key)
            .is_some_and(|w| w.settings_panel.is_open())
    {
        crate::settings_host::close_settings(state, window_key, tx);
        return;
    }
    let action = PendingDirtyAction::ClosePaneTab {
        slot,
        tab: tab.clone(),
    };
    let _ = request_dirty_guarded_action(state, window_key, action, tx);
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
        .with_window(window_key, |w| {
            w.sub.dock.pane_count() > 1 && w.sub.dock.panes.contains_key(&slot)
        })
        .unwrap_or(false);
    if !can_close {
        return;
    }
    let _ =
        request_dirty_guarded_action(state, window_key, PendingDirtyAction::ClosePane(slot), tx);
}

/// Closes `doc_id` inside `slot` only: if another split pane in the same window still displays
/// `doc_id`, detaches only `slot`'s `PaneId` and leaves the other split pane untouched.
pub(super) fn close_document_in_slot(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    doc_id: DocumentId,
    force: bool,
) {
    let surviving_pane_id = state
        .with_window(window_key, |w| {
            w.sub.dock.panes.iter().find_map(|(&other_slot, pane)| {
                (other_slot != slot && pane.contains(&PaneTab::Document(doc_id)))
                    .then(|| pane.editor_panes.get(&doc_id).copied())
                    .flatten()
            })
        })
        .flatten();

    if let Some(surviving_pid) = surviving_pane_id {
        let removed_pid = state
            .with_window_ctx(window_key, |ctx| {
                let removed = ctx.window.sub.dock.panes.get_mut(&slot).and_then(|p| {
                    p.close_tab(&PaneTab::Document(doc_id));
                    p.editor_panes.remove(&doc_id)
                });
                let path = ctx
                    .workspace
                    .document_path(doc_id)
                    .map(|p| p.as_str().to_owned());
                let projection = removed
                    .and_then(|pid| ctx.workspace.document(doc_id)?.pane(pid))
                    .map_or(pica_editor::ProjectionPolicy::RawSource, |p| p.projection());
                if ctx.window.pane.pane(doc_id) == removed {
                    ctx.window.pane.replace_pane_id(doc_id, surviving_pid);
                }
                if let Some(pid) = removed {
                    ctx.window.snapshot_cache.borrow_mut().remove(&pid);
                    ctx.window.sub.mermaid_zoom.remove_pane(doc_id, pid);
                }
                ctx.window
                    .sub
                    .saved_doc_scroll_anchors
                    .remove(&(slot, doc_id));
                ctx.window
                    .virtual_height_table
                    .borrow_mut()
                    .remove_doc(doc_id);
                if let Some(path) = path {
                    ctx.window.sub.dock.closed.push(crate::dock::ClosedTab {
                        pane: slot,
                        target: ClosedTabTarget::Path(path),
                        projection,
                    });
                }
                sync_active_surface_from_dock(ctx.window);
                ctx.window.sub.sync_visibility(ctx.workspace);
                removed
            })
            .flatten();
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
        _ => {
            close_pane_tab(state, window_key, slot, tab);
            state.with_window_ctx(window_key, |ctx| {
                ctx.window.sub.sync_visibility(ctx.workspace);
            });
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
        .with_window(window_key, |w| {
            w.sub
                .dock
                .panes
                .get(&slot)
                .map(crate::dock::DockPane::all_tabs)
        })
        .flatten()
        .unwrap_or_default();
    for tab in tabs {
        close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
    }
    state.with_window_ctx(window_key, |ctx| {
        if ctx.window.sub.dock.close_pane(slot).is_some() {
            ctx.window.sub.remove_pdf_slot(slot);
            sync_active_surface_from_dock(ctx.window);
            ctx.window.sub.sync_visibility(ctx.workspace);
        }
        if ctx.window.sub.tab_overflow_open == Some(slot) {
            ctx.window.sub.tab_overflow_open = None;
        }
        if ctx
            .window
            .sub
            .tab_context_menu
            .as_ref()
            .is_some_and(|m| m.slot == slot)
        {
            ctx.window.sub.tab_context_menu = None;
        }
    });
    mark_session_dirty(state, window_key);
}

fn switch_active_pane_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    persist_layout: bool,
    tx: &mut Tx,
    switch: impl FnOnce(&mut crate::dock::DockPane) -> bool,
) {
    let active_doc_of = |w: &crate::state::WindowState| {
        w.sub.dock.active_tab().and_then(|t| match t {
            PaneTab::Document(id) => Some(*id),
            _ => None,
        })
    };
    let outcome = state.with_window_ctx(window_key, |ctx| {
        let slot = ctx.window.sub.dock.active_pane;
        let out_doc = active_doc_of(ctx.window);
        let switched = ctx.window.sub.dock.active_mut().is_some_and(switch);
        if !switched {
            return None;
        }
        sync_active_surface_from_dock(ctx.window);
        if persist_layout {
            ctx.window.settings_panel.persist_layout(
                ctx.window.sub.sidebar_width,
                ctx.window.sub.sidebar_collapsed,
            );
        }
        ctx.window.sub.sync_visibility(ctx.workspace);
        let is_doc = matches!(ctx.window.sub.active_surface, ActiveSurface::Document);
        Some((slot, out_doc, active_doc_of(ctx.window), is_doc))
    });
    if let Some(Some((slot, out_doc, in_doc, is_doc))) = outcome {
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
        if is_doc {
            tx.focus(crate::view::EDITOR_KEY, false);
        }
    }
}

/// Switches the active pane's tab by 1-based digit (`Mod+1..8`, `Mod+9` = last tab) across
/// ALL tab kinds (Document, PDF, Resource, Folders, Problems, Review, Settings).
pub(crate) fn activate_pane_digit(
    state: &mut WorkbenchState,
    window_key: &str,
    digit: u8,
    tx: &mut Tx,
) {
    switch_active_pane_tab(state, window_key, false, tx, |p| p.activate_digit(digit));
}

/// Cycles `PrevTab` (`-1`) or `NextTab` (`+1`) across ALL tab kinds in the focused split pane.
pub(crate) fn cycle_active_pane_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    delta: isize,
    tx: &mut Tx,
) {
    switch_active_pane_tab(state, window_key, true, tx, |p| {
        p.cycle_tab(delta).is_some()
    });
}

/// Opens the right-click context menu for `tab` in `slot` at window position `pos`.
pub(crate) fn open_tab_context_menu(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: PaneTab,
    pos: [f32; 2],
) {
    state.with_window_mut(window_key, |window| {
        window.sub.tab_overflow_open = None;
        window.sub.tab_context_menu = Some(TabContextMenuState { slot, tab, pos });
    });
}

/// Closes any open tab context menu.
pub(crate) fn close_tab_context_menu(state: &mut WorkbenchState, window_key: &str) {
    state.with_window_mut(window_key, |w| w.sub.tab_context_menu = None);
}

/// Promotes a temporary preview tab to permanent ("Keep Open").
pub(crate) fn keep_preview_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: crate::dock::PaneSlotId,
    tab: &PaneTab,
) {
    state.with_window_mut(window_key, |window| {
        if let Some(pane) = window.sub.dock.panes.get_mut(&slot) {
            pane.keep_preview(tab);
        }
    });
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
        .with_window_mut(window_key, |w| {
            w.sub
                .dock
                .panes
                .get_mut(&slot)
                .is_some_and(|p| p.reorder_tab(tab, before))
        })
        .unwrap_or(false);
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
    let dest_slot = if let Some(split_edge) = edge {
        if tab.is_singleton() {
            return false;
        }
        let Some(new_slot) = state
            .with_window_mut(window_key, |w| w.sub.dock.split_pane(to_slot, split_edge))
            .flatten()
        else {
            state.toast_info(window_key, crate::i18n::tr("shell.pane_limit"), tx);
            return false;
        };
        new_slot
    } else {
        to_slot
    };

    let moved = state
        .with_window_ctx(window_key, |ctx| {
            let moved = ctx
                .window
                .sub
                .dock
                .move_tab(tab.clone(), from_slot, dest_slot);
            if moved {
                if let PaneTab::Pdf(ref pdf_path) = tab {
                    ctx.window.sub.move_pdf_tab(from_slot, dest_slot, pdf_path);
                }
                sync_active_surface_from_dock(ctx.window);
                ctx.window.sub.sync_visibility(ctx.workspace);
            }
            moved
        })
        .unwrap_or(false);
    if moved {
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
    state.with_window_ctx(window_key, |ctx| {
        let global_custom_syntax = ctx
            .window
            .settings_panel
            .applied_settings()
            .custom_syntax
            .clone();
        let target = ctx
            .workspace
            .document_path(doc_id)
            .filter(|rel| rel.is_markdown())
            .map(|rel| ExportTarget {
                doc: doc_id,
                source: ctx.workspace.absolute(rel),
                workspace_root: ctx.workspace.root().to_path_buf(),
                global_custom_syntax,
            })
            .ok_or(pica_workbench::export_model::Unavailable::NoDocument);
        ctx.window.sub.export_panel.open(target);
        ctx.window.sub.export_panel.refresh_pdf_emoji(ctx.workspace);
    });
}

/// Handles external OS files dropped onto any non-editor pane body or empty workspace.
pub(crate) fn handle_pane_file_drop(
    state: &mut WorkbenchState,
    window_key: &str,
    target_slot: Option<crate::dock::PaneSlotId>,
    paths: &[PathBuf],
    tx: &mut Tx,
) {
    if let Some(slot) = target_slot {
        state.with_window_mut(window_key, |w| {
            if w.sub.dock.panes.contains_key(&slot) {
                w.sub.dock.active_pane = slot;
            }
        });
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
        let pdf_entries: Vec<_> = std::mem::take(&mut window.sub.pdf_tabs)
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

        let res_entries: Vec<_> = std::mem::take(&mut window.sub.resource_tabs)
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

        if let ActiveSurface::Pdf(p) | ActiveSurface::Resource(p) = &mut window.sub.active_surface
            && let Some(next) = rewrite(p)
        {
            *p = next;
        }

        window.sub.dock.rebase_path(&state.workspace, from, to);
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
