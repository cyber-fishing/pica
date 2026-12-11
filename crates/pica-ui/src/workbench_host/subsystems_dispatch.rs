//! Media import, problems/review/sync/publish/status/location dispatchers, and `on_app_ready`.

#[allow(unused_imports)]
use super::{commands_nav::*, ipc_save::*, mode_dock::*, poll::*, session_recovery::*, *};

/// Opens a native file dialog to pick images/audio/video and imports them into the active Markdown note.
pub(crate) fn open_insert_media_dialog(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let can_insert = state.windows.get(window_key).is_some_and(|w| {
        let enabled = w
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(plugin_ids::NOTE_MEDIA);
        let editable_md = w.pane.tabs().active().is_some_and(|id| {
            let is_md = state
                .workspace
                .document_path(id)
                .is_some_and(WorkspacePath::is_markdown);
            let editable_pane = w
                .active_pane_id(id)
                .and_then(|pane_id| state.workspace.document(id)?.pane(pane_id))
                .is_some_and(|pane| !pane.projection().is_read_only());
            is_md && editable_pane
        });
        enabled && editable_md
    });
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
            Err(err) => {
                if let Some(w) = s.windows.get_mut(&key) {
                    w.sub
                        .toasts
                        .push_error(err.to_string(), tx.clock(), Some(tx));
                }
            }
        },
    );
}

/// Returns all open documents in `window` that are currently locked in read-only mode.
fn read_only_open_documents(
    window: &crate::state::WindowState,
    workspace: &WorkspaceSession,
) -> BTreeSet<DocumentId> {
    let mut locked = BTreeSet::new();
    for (doc_id, _) in workspace.open_documents() {
        let Some(doc) = workspace.document(doc_id) else {
            continue;
        };
        let is_read_only = if let Some(pid) = window.active_pane_id(doc_id)
            && let Some(pane) = doc.pane(pid)
        {
            pane.projection().is_read_only()
        } else {
            let mut any_pane = false;
            let mut all_reading = true;
            for dock_pane in window.sub.dock.panes.values() {
                if let Some(&pid) = dock_pane.editor_panes.get(&doc_id)
                    && let Some(pane) = doc.pane(pid)
                {
                    any_pane = true;
                    if !pane.projection().is_read_only() {
                        all_reading = false;
                    }
                }
            }
            any_pane && all_reading
        };
        if is_read_only {
            locked.insert(doc_id);
        }
    }
    locked
}

/// Dispatches a [`ProblemsCommand`] and handles resulting [`ProblemsAction`]s.
pub(crate) fn dispatch_problems_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: ProblemsCommand,
    tx: &mut Tx,
) {
    let actions = match state.windows.get_mut(window_key) {
        Some(window) => {
            let read_only_docs = read_only_open_documents(window, &state.workspace);
            window.sub.problems.handle_command_with_read_only(
                command,
                &mut state.workspace,
                &read_only_docs,
            )
        }
        None => return,
    };
    for action in actions {
        match action {
            ProblemsAction::RevealRange { path, range } => {
                if open_workspace_path(state, window_key, &path, false, tx).is_ok() {
                    state.route(window_key, |w| {
                        w.select_buffer_range(range, false);
                    });
                    tx.scroll_into_view(crate::view::EDITOR_CARET);
                }
            }
            ProblemsAction::AppliedFix { document, .. } => {
                if let Some(doc_id) = document {
                    state.notify_document_mutated(window_key, doc_id);
                }
            }
            ProblemsAction::Notice(msg) => {
                if let Some(window) = state.windows.get_mut(window_key) {
                    window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
                }
            }
        }
    }
}

/// Dispatches a [`ReviewCommand`] and handles resulting [`ReviewAction`]s.
pub(crate) fn dispatch_review_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: ReviewCommand,
    tx: &mut Tx,
) {
    let actions = match state.windows.get_mut(window_key) {
        Some(window) => window
            .sub
            .review
            .handle_command(command, state.workspace.mcp_mut()),
        None => return,
    };
    drain_live_workspace_effects(state, window_key, tx);
    for action in actions {
        match action {
            ReviewAction::RevealHunk {
                client,
                path,
                range,
            } => {
                if open_workspace_path(state, window_key, &path, false, tx).is_ok() {
                    state.route(window_key, |w| {
                        w.select_buffer_range(range.clone(), false);
                        if let Some(id) = w.active_document()
                            && let Some(doc) = w.workspace.document_mut(id)
                        {
                            w.window
                                .sub
                                .agent_decorations
                                .add_ranges(doc, &client, [range]);
                        }
                    });
                    tx.scroll_into_view(crate::view::EDITOR_CARET);
                }
            }
            ReviewAction::Notice(msg) => {
                if let Some(window) = state.windows.get_mut(window_key) {
                    window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
                }
            }
            ReviewAction::Resolved { .. } => {}
        }
    }
}

/// Dispatches an action emitted by [`SyncPanelState`].
pub(crate) fn dispatch_sync_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: SyncHostAction,
    tx: &mut Tx,
) {
    match action {
        SyncHostAction::SaveAllThen(op) => {
            let saved_ok = SaveFlow::save_all_sync(&mut state.workspace).is_ok();
            if let Some(window) = state.windows.get_mut(window_key) {
                if saved_ok {
                    window.sub.sync_panel.proceed(op);
                } else {
                    window.sub.sync_panel.save_failed();
                }
            }
        }
        SyncHostAction::ReconcileOpenDocs => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.files_panel.refresh(&state.workspace);
                window.sub.folder_browser.refresh(&state.workspace);
                window.sub.workspace_stats.refresh();
            }
            reconcile_open_documents(state, window_key, tx);
        }
        SyncHostAction::Toast { is_error, message } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                if is_error {
                    window.sub.toasts.push_error(message, tx.clock(), Some(tx));
                } else {
                    window.sub.toasts.push_info(message, tx.clock(), Some(tx));
                }
            }
        }
    }
}

/// Dispatches an action emitted by [`GitHubHostState`].
pub(crate) fn dispatch_github_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: GitHubHostAction,
    tx: &mut Tx,
) {
    match action {
        GitHubHostAction::OpenCreateRepoRequested => {
            let root = state.workspace.root().to_path_buf();
            let folder = crate::github_panel::folder_name(&root);
            state.app.github.open_create_repo(root, folder);
        }
        GitHubHostAction::OpenPublishDocsRequested => start_github_docs_publish(state, window_key),
        GitHubHostAction::RepositoryCreated(_) => {}
        GitHubHostAction::DocsSitePublished { url, .. } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.publish_sidebar.refresh();
                window
                    .settings_panel
                    .set_last_publish_summary(Some(format!("GitHub Pages · {url}")));
                window.sub.toasts.push_with_action(
                    ToastSeverity::Success,
                    crate::i18n::tr("tasks.succeeded"),
                    None,
                    TaskActionPayload::open_url(url),
                    tx.clock(),
                    Some(tx),
                );
            }
        }
        GitHubHostAction::ManageSiteVisibility => {
            dispatch_command_effect(state, window_key, CommandEffect::ManageSiteVisibility, tx);
        }
    }
}

/// Dispatches an action emitted by [`PublishSidebarState`] / [`PublishWizardState`].
pub(crate) fn dispatch_publish_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: PublishHostAction,
    tx: &mut Tx,
) {
    match action {
        PublishHostAction::OpenNewTargetWizard => open_publish_wizard(state, window_key, None),
        PublishHostAction::OpenTargetWizard {
            kind,
            values,
            preview_now,
        } => open_publish_wizard(
            state,
            window_key,
            Some(WizardLaunch {
                kind: Some(kind),
                values: Some(values),
                preview_now,
            }),
        ),
        PublishHostAction::LaunchGitHubDocsSite => start_github_docs_publish(state, window_key),
        PublishHostAction::ManageSiteVisibility => {
            dispatch_command_effect(state, window_key, CommandEffect::ManageSiteVisibility, tx);
        }
        PublishHostAction::TargetPublished { kind, url } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.publish_sidebar.refresh();
                let summary = match &url {
                    Some(u) => format!("{kind} · {u}"),
                    None => kind,
                };
                window
                    .settings_panel
                    .set_last_publish_summary(Some(summary));
                if let Some(url) = url {
                    window.sub.toasts.push_with_action(
                        ToastSeverity::Success,
                        crate::i18n::tr("tasks.succeeded"),
                        None,
                        TaskActionPayload::open_url(url),
                        tx.clock(),
                        Some(tx),
                    );
                }
            }
        }
        PublishHostAction::TargetRemoved { .. } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.publish_sidebar.refresh();
            }
        }
    }
}

/// Dispatches a [`FeishuCommand`] against the active workspace and document.
pub(crate) fn dispatch_feishu_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: FeishuCommand,
    target: Option<WorkspacePath>,
    tx: &mut Tx,
) {
    let actions = {
        let Some(window) = state.windows.get_mut(window_key) else {
            return;
        };
        let active_doc = window.pane.tabs().active();
        let cli_path = window
            .settings_panel
            .applied_settings()
            .feishu
            .cli_path
            .clone();
        window
            .sub
            .feishu
            .run_command(command, target, active_doc, &mut state.workspace, &cli_path)
    };
    for action in actions {
        dispatch_feishu_action(state, window_key, action, tx);
    }
}

/// Dispatches an action emitted by [`FeishuHostState`].
pub(crate) fn dispatch_feishu_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: FeishuHostAction,
    tx: &mut Tx,
) {
    match action {
        FeishuHostAction::OpenNote(path) => {
            let _ = open_workspace_path(state, window_key, &path, false, tx);
        }
        FeishuHostAction::ApplyPulledText { path, text } => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok() {
                let mutated_doc = state
                    .route(window_key, |w| {
                        let doc_id = w.active_document()?;
                        let pane_id = w.window.active_pane_id(doc_id)?;
                        let doc = w.workspace.document_mut(doc_id)?;
                        if doc.text() == text.as_str() {
                            // `FeishuHostState::commit_pull` / `commit_first_link_remote`
                            // may already have committed `text` to `doc`; avoid a duplicate
                            // no-op transaction while still notifying if the buffer is dirty.
                            return doc.is_dirty().then_some(doc_id);
                        }
                        let end = doc.text().end();
                        let rev = doc.revision();
                        let edit =
                            pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
                                pica_buffer::BufferOffset::ZERO..end,
                                text,
                            )])
                            .with_undo_policy(pica_buffer::UndoPolicy::Boundary);
                        if doc
                            .commit(
                                Some(pane_id),
                                &edit,
                                Some(rev),
                                crate::state::monotonic_now_timestamp(),
                            )
                            .is_ok()
                        {
                            doc.break_undo_step();
                            Some(doc_id)
                        } else {
                            None
                        }
                    })
                    .flatten();
                if let Some(doc_id) = mutated_doc {
                    state.notify_document_mutated(window_key, doc_id);
                }
            }
        }
        FeishuHostAction::Toast(msg) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            }
        }
        FeishuHostAction::Notice(msg) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.show_global(
                    pica_workbench::NoticeKind::General,
                    pica_workbench::NoticeSeverity::Info,
                    msg.clone(),
                    msg,
                );
            }
        }
    }
}

/// Dispatches an action emitted by [`crate::status_chrome::status_bar_view`].
pub(crate) fn dispatch_status_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: StatusAction,
    tx: &mut Tx,
) {
    match action {
        StatusAction::ToggleSidebar => {
            dispatch_command_effect(state, window_key, CommandEffect::ToggleSidebar, tx);
        }
        StatusAction::ShowProblems => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenProblems, tx);
        }
        StatusAction::ShowReview => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenReview, tx);
        }
        StatusAction::OpenStatistics => {
            open_statistics_section(state, window_key, tx);
        }
        StatusAction::SyncFeishu => {
            dispatch_feishu_command(state, window_key, FeishuCommand::Sync, None, tx);
        }
        StatusAction::OpenPdfGoToPage => {
            if let Some(window) = state.windows.get_mut(window_key)
                && let ActiveSurface::Pdf(path) = &window.sub.active_surface
                && let Some(pdf) = window.sub.pdf_tabs.get_mut(path)
            {
                pdf.open_goto(Some(tx));
            }
            tx.focus(crate::pdf_viewer::PDF_GOTO_INPUT_KEY, false);
        }
        StatusAction::CyclePdfZoom => {
            let mut cycled = false;
            if let Some(window) = state.windows.get_mut(window_key)
                && let ActiveSurface::Pdf(path) = &window.sub.active_surface
                && let Some(pdf) = window.sub.pdf_tabs.get_mut(path)
            {
                pdf.cycle_zoom(Some(tx));
                cycled = true;
            }
            if cycled {
                mark_session_dirty(state, window_key);
            }
        }
        StatusAction::ToggleNotificationCenter => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.toggle();
            }
        }
        StatusAction::CloseNotificationCenter => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.set_open(false);
            }
        }
        StatusAction::DismissNotice(id) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.dismiss(id);
            }
        }
        StatusAction::ClearAllNotices => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.clear_all();
            }
        }
        StatusAction::OpenNoticeDocument(doc_id) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.set_open(false);
                window.settings_panel.set_open(false);
                window.sub.active_surface = ActiveSurface::Document;
            }
            state.route(window_key, |w| {
                w.activate(doc_id);
            });
        }
        StatusAction::ToggleTaskCenter => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.tasks.toggle_open();
            }
        }
        StatusAction::CloseTaskCenter => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.tasks.set_open(false);
            }
        }
        StatusAction::CancelTask(task_id) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                let kind = window.sub.tasks.active_kind(task_id);
                if let Some(gen_id) = window.sub.staged_open.cancel_task(task_id) {
                    window.sub.pending_tab_restores.remove(&gen_id);
                    window.sub.staged_open_tokens.remove(&gen_id);
                }
                match kind {
                    Some(TaskKind::Export) => window.sub.export_panel.cancel_export(),
                    Some(TaskKind::SiteExport) => window.sub.site_export.cancel_and_queue(),
                    Some(TaskKind::Publish) => window.sub.publish_wizard.cancel_work(),
                    Some(TaskKind::Sync) => window.sub.sync_panel.cancel_running(),
                    Some(TaskKind::Check) => window.sub.problems.cancel_workspace_scan(),
                    Some(TaskKind::Search) => window.search_host.cancel_search(),
                    Some(TaskKind::Import) => {
                        window.sub.media_import.cancel_active();
                        window.sub.feishu.cancel_active_job();
                    }
                    _ => {}
                }
                if let Some(k) = kind {
                    let _ = take_tracked_task(&mut window.sub.tracked_tasks, k);
                }
                window.sub.tasks.cancel(task_id);
            }
        }
        StatusAction::DismissTask(task_id) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.tasks.dismiss_task(task_id);
            }
        }
        StatusAction::ClearCompletedTasks => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.tasks.clear_completed();
            }
        }
        StatusAction::ToggleTaskDetails(task_id) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.tasks.toggle_expanded(task_id);
            }
        }
        StatusAction::RunResultAction(result_action) => {
            dispatch_result_action(state, window_key, result_action, tx);
        }
    }
}

/// Dispatches a follow-up [`ResultAction`] from a toast or Task Center entry.
pub(crate) fn dispatch_result_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: ResultAction,
    tx: &mut Tx,
) {
    match action.execute_platform(tx) {
        Ok(true) => {}
        Ok(false) => match action {
            ResultAction::OpenDocument(path) => {
                let _ = open_workspace_path(state, window_key, &path, false, tx);
            }
            ResultAction::OpenReview => {
                dispatch_status_action(state, window_key, StatusAction::ShowReview, tx);
            }
            ResultAction::RetryTask(TaskKind::Export) => open_export_for_active(state, window_key),
            ResultAction::RetryTask(TaskKind::SiteExport) => {
                start_site_export(state, window_key, tx)
            }
            ResultAction::RetryTask(TaskKind::Publish) => {
                open_publish_wizard(state, window_key, None)
            }
            _ => {}
        },
        Err(err) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_error(err, tx.clock(), Some(tx));
            }
        }
    }
}

/// Dispatches an action emitted by [`crate::document_location::location_bar_view`].
pub(crate) fn dispatch_location_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: LocationAction,
    tx: &mut Tx,
) {
    match action {
        LocationAction::ReturnBack => {
            let origin = state
                .windows
                .get_mut(window_key)
                .and_then(|w| w.sub.return_origin.take());
            if let Some(origin) = origin {
                match origin {
                    ReturnOrigin::Folder { folder } => {
                        open_folder_browser(state, window_key, Some(&folder));
                    }
                    ReturnOrigin::Search => {
                        dispatch_command_effect(
                            state,
                            window_key,
                            CommandEffect::WorkspaceSearch,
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
            } else {
                dispatch_menu_command(state, window_key, MenuCommand::GoBack, tx);
            }
        }
        LocationAction::GoForward => {
            dispatch_menu_command(state, window_key, MenuCommand::GoForward, tx);
        }
        LocationAction::OpenFolder(folder) => {
            if let Some(w) = state.windows.get_mut(window_key) {
                w.sub.location_siblings = None;
            }
            open_folder_browser(state, window_key, Some(&folder));
        }
        LocationAction::ToggleSiblings { dir, anchor_key } => {
            toggle_location_siblings_popover(state, window_key, &dir, &anchor_key);
        }
        LocationAction::RetrySave => {
            save_active_document_with_feedback(state, window_key, tx);
        }
        LocationAction::CompareConflict => open_disk_comparison_for_active(state, window_key),
        LocationAction::PromoteToWorkspace => {
            promote_single_file_to_workspace(state, window_key, tx);
        }
        LocationAction::MoveToWorkspace => {
            open_move_to_workspace_modal(state, window_key, tx);
        }
    }
}

/// Opens or toggles the Document Location breadcrumb sibling-switcher popover for `dir`.
pub(crate) fn toggle_location_siblings_popover(
    state: &mut WorkbenchState,
    window_key: &str,
    dir: &str,
    anchor_key: &str,
) {
    let already_same = state.windows.get(window_key).is_some_and(|w| {
        w.sub
            .location_siblings
            .as_ref()
            .is_some_and(|p| p.dir == dir && p.anchor_key == anchor_key)
    });
    if already_same {
        if let Some(w) = state.windows.get_mut(window_key) {
            w.sub.location_siblings = None;
        }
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
    let active_rel = state
        .windows
        .get(window_key)
        .and_then(|w| w.active_document_id())
        .and_then(|id| state.workspace.document_path(id))
        .map(|p| p.as_str().to_owned())
        .unwrap_or_default();
    let show_gitignored = state
        .windows
        .get(window_key)
        .is_some_and(|w| w.sub.files_panel.show_gitignored());
    let dir_wp = (!dir.is_empty())
        .then(|| state.workspace.resolve(dir).ok())
        .flatten();
    let raw_entries = state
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
        let cached_title = state
            .windows
            .get(window_key)
            .and_then(|w| w.sub.files_panel.cached_note_title(entry.path.as_str()))
            .map(str::to_owned);
        let title = if entry.kind == pica_workspace::EntryKind::Markdown {
            if cached_title.is_some() {
                cached_title
            } else if state.isolated || cfg!(test) || rune::is_headless() {
                let abs = state.workspace.absolute(&entry.path);
                let head = read_head_utf8(&abs, 2048);
                pica_workspace::extract_markdown_title(&head)
            } else {
                async_probes.push((
                    entry.path.as_str().to_owned(),
                    state.workspace.absolute(&entry.path),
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
        state
            .workspace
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
    if let Some(w) = state.windows.get_mut(window_key) {
        let resolved_anchor = anchor_key
            .map(str::to_owned)
            .or_else(|| {
                w.sub
                    .location_siblings
                    .as_ref()
                    .map(|p| p.anchor_key.clone())
            })
            .unwrap_or_else(|| "location-siblings-trigger".to_owned());
        w.sub.location_siblings = Some(LocationSiblingPopover {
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
            w.sub.location_siblings_titles_rx = Some(prx);
            let waker = w.sub.waker.clone();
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
    }
}

/// Immediately dismisses the top-of-document Save / Format floating micro-toast.
pub(crate) fn dismiss_doc_flash(state: &mut WorkbenchState, window_key: &str) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.doc_flash = None;
        if window
            .status
            .as_deref()
            .is_some_and(|s| s.starts_with("Saved "))
        {
            window.status = None;
        }
    }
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
    if let Some(window) = state.windows.get_mut(window_key)
        && let Some(flash) = window.sub.doc_flash.as_mut()
    {
        let until = tx.clock() + DOC_FLASH_SECS;
        flash.expires_at = Some(until);
        tx.wake_at(until);
    }
    changed
}

/// Dispatches a user decision from [`ComparisonDialog`].
pub(crate) fn dispatch_comparison_resolution(
    state: &mut WorkbenchState,
    window_key: &str,
    resolution: ComparisonResolution,
    tx: &mut Tx,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.comparison.close();
    }
    match resolution {
        ComparisonResolution::KeepMine(ComparisonKind::DiskConflict { document, revision }) => {
            let current_rev = state.workspace.document(document).map(|d| d.revision());
            if current_rev != Some(revision) {
                // Document changed since the comparison was opened; re-open fresh diff instead of blindly overwriting.
                open_disk_comparison_for(state, window_key, document);
                return;
            }
            match state.workspace.save_document(document) {
                Ok(_) => {
                    let rel = state.workspace.document_path(document).cloned();
                    for window in state.windows.values_mut() {
                        window.sub.autosave.clear_conflict(document);
                        window.sub.autosave.clear_failure(document);
                        window.sub.hidden_conflict_docs.remove(&document);
                        if let Some(ref rel) = rel {
                            window.sub.recovery.discard(state.workspace.root(), rel);
                        }
                        window.sub.files_panel.sync_open_documents(&state.workspace);
                    }
                    if let Some(window) = state.windows.get_mut(window_key) {
                        window.sub.toasts.push_success(
                            crate::i18n::tr("save_state.saved"),
                            tx.clock(),
                            Some(tx),
                        );
                    }
                }
                Err(err) => {
                    if let Some(window) = state.windows.get_mut(window_key) {
                        window
                            .sub
                            .toasts
                            .push_error(err.to_string(), tx.clock(), Some(tx));
                    }
                }
            }
        }
        ComparisonResolution::ReloadDisk(ComparisonKind::DiskConflict { document, revision }) => {
            let current_rev = state.workspace.document(document).map(|d| d.revision());
            if current_rev != Some(revision) {
                open_disk_comparison_for(state, window_key, document);
                return;
            }
            load_disk_for_conflict(state, window_key, document, tx);
        }
        ComparisonResolution::SaveCopy(ComparisonKind::DiskConflict { document, .. }) => {
            open_save_as_dialog(state, window_key, Some(document), tx);
        }
        ComparisonResolution::KeepMine(ComparisonKind::CrashRecovery { path }) => {
            restore_recovery_draft(state, window_key, &path, tx);
        }
        ComparisonResolution::ReloadDisk(ComparisonKind::CrashRecovery { path }) => {
            if let Ok(rel) = state.workspace.resolve(&path)
                && let Some(window) = state.windows.get_mut(window_key)
            {
                window.sub.recovery.discard(state.workspace.root(), &rel);
            } else if let Some(window) = state.windows.get_mut(window_key) {
                window
                    .sub
                    .recovery
                    .dismiss_startup_draft(state.workspace.root(), &path);
            }
        }
        ComparisonResolution::SaveCopy(ComparisonKind::CrashRecovery { path }) => {
            let draft_text = state
                .windows
                .get(window_key)
                .and_then(|w| w.sub.recovery.draft_for(state.workspace.root(), &path))
                .map(|d| d.content);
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
                        && let Some(w) = host.windows.get_mut(&key)
                    {
                        w.sub.toasts.push_error(err, tx.clock(), Some(tx));
                    }
                });
            }
        }
        ComparisonResolution::Dismiss => {}
    }
}

/// Imports external files onto the active Markdown editor with explicit provenance origin.
pub(super) fn handle_editor_media_import(
    state: &mut WorkbenchState,
    window_key: &str,
    paths: &[PathBuf],
    origin: pica_workspace::AssetOrigin,
    tx: &mut Tx,
) {
    let Some((doc_id, pane_id, doc_path, note_media, is_single_file)) =
        state.windows.get(window_key).and_then(|w| {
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
            let applied = w.settings_panel.applied_settings();
            Some((
                doc_id,
                pane_id,
                doc_path,
                applied.plugins.enabled(plugin_ids::NOTE_MEDIA),
                matches!(w.sub.session_mode, WindowSessionMode::SingleFile { .. }),
            ))
        })
    else {
        return;
    };
    if is_single_file {
        // Zero host-folder pollution: link dropped/picked files by relative path directly
        // without creating `.pica-assets/` in the user's standalone parent directory!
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
        && let Some(window) = state.windows.get_mut(window_key)
        && let Err(err) = window.sub.media_import.import_files(
            &state.workspace,
            doc_id,
            pane_id,
            doc_path,
            pica_workspace::MANAGED_MEDIA_DIR,
            track,
            partitioned.media,
            origin,
        )
    {
        window
            .sub
            .toasts
            .push_error(err.to_string(), tx.clock(), Some(tx));
    }
}

/// Computes a normalized forward-slash relative path from `base_dir` to `target_file`.
pub(super) fn relative_path_between_dirs(base_dir: &Path, target_file: &Path) -> String {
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
/// returns the main window cleanly to the Welcome Launcher (or closes auxiliary windows)
/// rather than stranding the user on an empty workspace stage over the parent folder.
pub(super) fn return_to_launcher_if_standalone_empty(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let should_return = state.windows.get(window_key).is_some_and(|w| {
        !w.sub.session_mode.is_workspace()
            && w.pane.tabs().is_empty()
            && w.sub
                .dock
                .panes
                .values()
                .all(|p| p.ordered_tabs().is_empty())
    });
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

pub(super) fn open_export_for_active(state: &mut WorkbenchState, window_key: &str) {
    let target = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active())
        .and_then(|doc| {
            let rel = state.workspace.document_path(doc)?;
            if !rel.is_markdown() {
                return None;
            }
            Some(ExportTarget {
                doc,
                source: state.workspace.absolute(rel),
                workspace_root: state.workspace.root().to_path_buf(),
            })
        })
        .ok_or(pica_workbench::export_model::Unavailable::NoDocument);
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.export_panel.open(target);
        window.sub.export_panel.refresh_pdf_emoji(&state.workspace);
    }
}

pub(super) fn start_site_export(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let cmd = state
        .windows
        .get_mut(window_key)
        .and_then(|w| w.sub.site_export.begin());
    if let Some(SiteExportCommand::SaveAllFirst) = cmd {
        let outcome = if SaveFlow::save_all_sync(&mut state.workspace).is_ok() {
            SaveAllOutcome::Saved
        } else {
            SaveAllOutcome::Failed
        };
        let root = state.workspace.root().to_path_buf();
        let config = *state.workspace.config();
        let finished = state
            .windows
            .get_mut(window_key)
            .and_then(|w| w.sub.site_export.on_save_all_finished(outcome));
        if finished.is_none() && outcome == SaveAllOutcome::Saved {
            let key = window_key.to_owned();
            prompt_output_folder(tx, root, config, move |host: &mut WorkbenchState| {
                host.windows.get_mut(&key).map(|w| &mut w.sub.site_export)
            });
        }
    }
}

pub(super) fn open_publish_wizard(
    state: &mut WorkbenchState,
    window_key: &str,
    launch: Option<WizardLaunch>,
) {
    let root = state.workspace.root().to_path_buf();
    let config = *state.workspace.config();
    let push_command = map_push_command(
        state
            .windows
            .get(window_key)
            .map(|w| w.settings_panel.applied_settings().git.push_command)
            .unwrap_or_default(),
    );
    let service = PublishService::new(
        Arc::new(PublishRegistry::builtin()),
        PublishContext {
            root,
            config,
            environment: Arc::new(pica_export::BundledEnvironment::installed()),
            git: pica_git::GitConfig::system().with_push(push_command),
            credentials: state.app.publish_credentials.clone(),
        },
    );
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.publish_wizard.open(
            service,
            launch.unwrap_or(WizardLaunch {
                kind: None,
                values: None,
                preview_now: false,
            }),
        );
    }
}

pub(super) fn start_github_docs_publish(state: &mut WorkbenchState, window_key: &str) {
    let root = state.workspace.root().to_path_buf();
    let config = *state.workspace.config();
    let applied = state
        .windows
        .get(window_key)
        .map(|w| w.settings_panel.applied_settings())
        .unwrap_or_default();
    let ctx = DocsPublishContext::new(
        root,
        config,
        Arc::new(pica_export::BundledEnvironment::installed()),
        map_push_command(applied.git.push_command),
    );
    state.app.github.start_publish_docs_site(ctx);
}

pub(super) fn map_push_command(cmd: pica_settings::PushCommand) -> pica_git::PushCommand {
    match cmd {
        pica_settings::PushCommand::Push => pica_git::PushCommand::Push,
        pica_settings::PushCommand::SendPack => pica_git::PushCommand::SendPack,
    }
}

pub(super) fn open_disk_comparison_for_active(state: &mut WorkbenchState, window_key: &str) {
    let Some(doc_id) = state
        .windows
        .get(window_key)
        .and_then(|w| w.pane.tabs().active())
    else {
        return;
    };
    open_disk_comparison_for(state, window_key, doc_id);
}

/// Opens the read-only paged diff comparison modal for a specific conflicted document.
pub(crate) fn open_disk_comparison_for(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
) {
    let Some(rel) = state.workspace.document_path(doc_id).cloned() else {
        return;
    };
    let Some(doc) = state.workspace.document(doc_id) else {
        return;
    };
    let mine = doc.text().to_string();
    let revision = doc.revision();
    let disk = state
        .workspace
        .file_lister()
        .comparison_bytes(&rel)
        .ok()
        .and_then(|(bytes, _)| String::from_utf8(bytes).ok())
        .unwrap_or_default();
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.comparison.open(
            ComparisonKind::DiskConflict {
                document: doc_id,
                revision,
            },
            rel.as_str().to_owned(),
            &disk,
            &mine,
        );
    }
}

/// Deferred post-first-frame startup (`App::on_ready`): opens any deferred non-Markdown
/// CLI file, restores persisted workspace tabs (when no explicit CLI document was opened),
/// reloads Feishu link metadata off the critical first-frame path, and surfaces any crash
/// recovery report — landing with `tx.instant()` so launch stays still.
pub(crate) fn on_app_ready(state: &mut WorkbenchState, tx: &mut Tx) {
    let key = crate::state::MAIN_WINDOW_KEY;
    if !state.has_workspace {
        sync_window_title(state, key, tx);
        tx.focus_when_shown(crate::view::LAUNCHER_FILTER_KEY, false);
        tx.instant();
        return;
    }
    let pending_file = state
        .windows
        .get_mut(key)
        .and_then(|w| w.sub.pending_initial_file.take());
    if let Some(rel) = pending_file {
        if !state.isolated && !rune::is_headless() {
            let _ = open_workspace_path_interactive(state, key, &rel, false, tx);
        } else {
            let _ = open_workspace_path(state, key, &rel, false, tx);
        }
    }
    let has_open_tab = state.windows.get(key).is_some_and(|w| {
        w.pane.tabs().active().is_some()
            || !w.sub.pdf_tabs.is_empty()
            || !w.sub.resource_tabs.is_empty()
    });
    let pending = state
        .windows
        .get_mut(key)
        .and_then(|w| w.sub.pending_startup_session.take());
    let is_workspace_mode = state
        .windows
        .get(key)
        .is_some_and(|w| w.sub.session_mode.is_workspace());
    if is_workspace_mode {
        if let Some(window) = state.windows.get_mut(key) {
            if state.isolated {
                window.sub.feishu.reload_links(&state.workspace);
            } else {
                window.sub.feishu.reload_links_async(&state.workspace);
            }
            window.sub.workspace_stats.ensure_scanned();
            if !state.isolated {
                // Quiet periodic startup orphan media GC with a 24h grace period so
                // unsaved drafts or freshly imported media are never touched.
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
                    pica_workspace::DEFAULT_AUTO_GC_GRACE_SECS,
                    false,
                );
            }
        }
        schedule_empty_stage_recent_notes(state, key);
    }
    if !has_open_tab && let Some(session) = pending {
        if !state.isolated && !rune::is_headless() {
            start_async_session_restore(state, key, session, tx);
        } else {
            restore_session_state(state, key, &session, tx);
        }
    }
    if let Some(window) = state.windows.get_mut(key)
        && window
            .sub
            .recovery
            .take_startup_notice_pending(state.workspace.root())
    {
        let summary = crate::i18n::tr("status.notice_kind_recovery");
        let detail = crate::i18n::tr("shell.recovery_notice");
        window.sub.notifications.show_global(
            pica_workbench::NoticeKind::Recovery,
            pica_workbench::NoticeSeverity::Warning,
            summary,
            detail,
        );
    }
    sync_window_title(state, key, tx);
    tx.instant();
}

/// Pre-loads Markdown tabs for a startup [`SessionState`] on a background worker thread
/// so `poll` never blocks on disk reads or Markdown parsing during Frame 1 startup.
pub(super) fn start_async_session_restore(
    state: &mut WorkbenchState,
    window_key: &str,
    session: SessionState,
    tx: &mut Tx,
) {
    let capped = capped_session_tabs(&session);
    let mut seen = std::collections::BTreeSet::new();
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
    let waker = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.waker.clone());
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.pending_session_restore_rx = Some(done_rx);
    }
    let _ = rune::task::spawn("pica-session-restore", move || {
        let mut loaded_markdown = Vec::new();
        let mut failed_markdown = Vec::new();
        for item in staged {
            let path = item.path().clone();
            match item.load() {
                Ok(loaded) => loaded_markdown.push(loaded),
                Err(err) => failed_markdown.push((path, err.to_string())),
            }
        }
        let _ = done_tx.send(PreparedSessionRestore {
            session,
            loaded_markdown,
            failed_markdown,
        });
        if let Some(waker) = waker {
            waker();
        }
    });
}
