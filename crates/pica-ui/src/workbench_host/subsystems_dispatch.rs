//! Media import, problems/review/sync/publish/status/location dispatchers, and `on_app_ready`.

#[allow(unused_imports)]
use super::{commands_nav::*, ipc_save::*, mode_dock::*, poll::*, session_recovery::*, *};

/// Opens a native file dialog to pick images/audio/video and imports them into the active Markdown note.
pub(crate) fn open_insert_media_dialog(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let can_insert = state
        .with_window(window_key, |w| {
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
    let Some(actions) = state.with_window_ctx(window_key, |ctx| {
        let read_only_docs = read_only_open_documents(ctx.window, ctx.workspace);
        ctx.window.sub.problems.handle_command_with_read_only(
            command,
            ctx.workspace,
            &read_only_docs,
        )
    }) else {
        return;
    };
    for action in actions {
        match action {
            ProblemsAction::RevealRange { path, range } => {
                let _ = open_workspace_path_for_reveal(
                    state,
                    window_key,
                    &path,
                    tx,
                    move |state, window_key, tx| {
                        state.route(window_key, |w| {
                            w.select_buffer_range(range, false);
                        });
                        crate::view::scroll_to_caret_smooth(state, window_key, tx);
                    },
                );
            }
            ProblemsAction::AppliedFix { document, .. } => {
                if let Some(doc_id) = document {
                    state.notify_document_mutated(window_key, doc_id);
                }
            }
            ProblemsAction::Notice(msg) => state.toast_info(window_key, msg, tx),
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
    let Some(actions) = state.with_window_ctx(window_key, |ctx| {
        ctx.window
            .sub
            .review
            .handle_command(command, ctx.workspace.mcp_mut())
    }) else {
        return;
    };
    drain_live_workspace_effects(state, window_key, tx);
    for action in actions {
        match action {
            ReviewAction::RevealHunk {
                client,
                path,
                range,
            } => {
                let _ = open_workspace_path_for_reveal(
                    state,
                    window_key,
                    &path,
                    tx,
                    move |state, window_key, tx| {
                        state.route(window_key, |w| {
                            w.select_buffer_range(range.clone(), false);
                            if let Some(id) = w.active_document()
                                && let Some(doc) = w.workspace.document_mut(id)
                            {
                                w.window.sub.agent_decorations.add_ranges_for_doc(
                                    Some(id),
                                    doc,
                                    &client,
                                    [range],
                                );
                            }
                        });
                        crate::view::scroll_to_caret_smooth(state, window_key, tx);
                    },
                );
            }
            ReviewAction::OpenDocument(path) => {
                let _ = open_workspace_path(state, window_key, &path, false, tx);
            }
            ReviewAction::Notice(msg) => state.toast_info(window_key, msg, tx),
            ReviewAction::Resolved { outcome, .. } => {
                if state.workspace.mcp().proposals().count() == 0 {
                    let ev = if outcome.is_some() {
                        pica_workbench::state_graph::g5_runtime::G5Event::ApproveProposal
                    } else {
                        pica_workbench::state_graph::g5_runtime::G5Event::RejectProposal
                    };
                    let _ = state.app.step_g5(ev, "user");
                }
            }
        }
    }
}

/// Dispatches an [`crate::artifact_panel::ArtifactCommand`] against the window's `#425`
/// Artifact history panel and synchronizes restored buffers or queued re-reviews.
pub(crate) fn dispatch_artifact_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: crate::artifact_panel::ArtifactCommand,
    tx: &mut Tx,
) {
    let Some(actions) = state.with_window_ctx(window_key, |ctx| {
        let live_override = ctx
            .window
            .sub
            .artifacts
            .selected_target_path()
            .and_then(|target| {
                let rel = ctx.workspace.resolve(target).ok()?;
                let doc_id = ctx.workspace.find_open(&rel)?;
                Some(ctx.workspace.document(doc_id)?.text().to_string())
            });
        ctx.window
            .sub
            .artifacts
            .handle_command(command, live_override)
    }) else {
        return;
    };
    for action in actions {
        match action {
            crate::artifact_panel::ArtifactAction::OpenDocument(path) => {
                let _ = open_workspace_path(state, window_key, &path, false, tx);
            }
            crate::artifact_panel::ArtifactAction::Restored { path, content, .. } => {
                let open_doc = state
                    .workspace
                    .resolve(&path)
                    .ok()
                    .and_then(|rel| state.workspace.find_open(&rel));
                if let Some(doc_id) = open_doc {
                    let _ = state.workspace.reload_document_from_disk(doc_id);
                    let rev = state
                        .workspace
                        .document(doc_id)
                        .map(|doc| doc.revision().get());
                    for window in state.windows.values_mut() {
                        window.snapshot_cache.borrow_mut().clear();
                        window.sub.autosave.clear_conflict(doc_id);
                        window.sub.files_panel.sync_open_documents(&state.workspace);
                        window.sub.problems.recompute_active_rows(&state.workspace);
                        window
                            .sub
                            .problems
                            .notify_document_changed(Some(doc_id), &state.workspace);
                        window
                            .sub
                            .review
                            .refresh_document_content(&path, &content, rev);
                    }
                } else {
                    for window in state.windows.values_mut() {
                        window.sub.files_panel.refresh(&state.workspace);
                        window
                            .sub
                            .review
                            .refresh_document_content(&path, &content, None);
                    }
                }
            }
            crate::artifact_panel::ArtifactAction::AssignRereview {
                id,
                path,
                title,
                version,
                content,
            } => {
                let live_rev = state
                    .workspace
                    .resolve(&path)
                    .ok()
                    .and_then(|rel| state.workspace.find_open(&rel))
                    .and_then(|doc_id| state.workspace.document(doc_id))
                    .map(|doc| doc.revision().get());
                state.with_window_mut(window_key, |window| {
                    window.sub.review.queue_rereview_item(
                        &path,
                        title,
                        Some(id),
                        Some(version),
                        &content,
                        live_rev,
                    );
                });
                open_singleton_surface(
                    state,
                    window_key,
                    ActiveSurface::Review,
                    PaneTab::Review,
                    false,
                );
                state.toast_info(
                    window_key,
                    crate::i18n::tr_fmt!("review.rereview_queued_notice", path => path),
                    tx,
                );
            }
            crate::artifact_panel::ArtifactAction::Notice(msg) => {
                state.toast_info(window_key, msg, tx);
            }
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
            let _ = state
                .app
                .save_flow
                .wait_for_documents(&mut state.workspace, &[]);
            let saved_ok = SaveFlow::save_all_sync(&mut state.workspace).is_ok();
            state.with_window_mut(window_key, |window| {
                if saved_ok {
                    window.sub.sync_panel.proceed(op);
                } else {
                    window.sub.sync_panel.save_failed();
                }
            });
        }
        SyncHostAction::ReconcileOpenDocs => {
            state.with_window_ctx(window_key, |ctx| {
                ctx.window.sub.files_panel.refresh(ctx.workspace);
                ctx.window.sub.folder_browser.refresh(ctx.workspace);
                ctx.window.sub.workspace_stats.refresh();
            });
            reconcile_open_documents(state, window_key, tx);
        }
        SyncHostAction::Toast { is_error, message } => {
            if is_error {
                state.toast_error(window_key, message, tx);
            } else {
                state.toast_info(window_key, message, tx);
            }
        }
    }
}

fn record_site_publish_success(
    state: &mut WorkbenchState,
    window_key: &str,
    summary: String,
    url: Option<String>,
    tx: &mut Tx,
) {
    state.with_window_mut(window_key, |window| {
        window.sub.publish_sidebar.refresh();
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
    });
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
            state.app.github.set_owner_window(window_key);
            state.app.github.open_create_repo(root, folder);
        }
        GitHubHostAction::OpenPublishDocsRequested => start_github_docs_publish(state, window_key),
        GitHubHostAction::RepositoryCreated(_) => {}
        GitHubHostAction::DocsSitePublished { url, .. } => {
            record_site_publish_success(
                state,
                window_key,
                format!("GitHub Pages · {url}"),
                Some(url),
                tx,
            );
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
            let summary = match &url {
                Some(u) => format!("{kind} · {u}"),
                None => kind,
            };
            record_site_publish_success(state, window_key, summary, url, tx);
        }
        PublishHostAction::TargetRemoved { .. } => {
            state.with_window_mut(window_key, |w| w.sub.publish_sidebar.refresh());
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
    let Some(actions) = state.with_window_ctx(window_key, |ctx| {
        let active_doc = ctx.active_doc_id();
        let cli_path = &ctx.applied_settings().feishu.cli_path;
        ctx.window
            .sub
            .feishu
            .run_command(command, target, active_doc, ctx.workspace, cli_path)
    }) else {
        return;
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
            let _ = open_document_then(
                state,
                window_key,
                &path,
                true,
                tx,
                move |state, window_key, _tx| {
                    let mutated_doc = state
                        .route(window_key, |w| {
                            if w.is_read_only() {
                                return None;
                            }
                            let doc_id = w.active_document()?;
                            let pane_id = w.window.active_pane_id(doc_id)?;
                            let doc = w.workspace.document_mut(doc_id)?;
                            if doc.text() == text.as_str() {
                                return doc.is_dirty().then_some(doc_id);
                            }
                            let end = doc.text().end();
                            let rev = doc.revision();
                            let edit = pica_buffer::Transaction::new(vec![
                                pica_buffer::TextEdit::replace(
                                    pica_buffer::BufferOffset::ZERO..end,
                                    text,
                                ),
                            ])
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
                },
            );
        }
        FeishuHostAction::Toast(msg) => state.toast_info(window_key, msg, tx),
        FeishuHostAction::Notice(msg) => {
            state.with_window_mut(window_key, |window| {
                window.sub.notifications.show_global(
                    pica_workbench::NoticeKind::General,
                    pica_workbench::NoticeSeverity::Info,
                    msg.clone(),
                    msg,
                );
            });
        }
    }
}

mod status;
pub(crate) use status::{dispatch_result_action, dispatch_status_action};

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
pub(crate) fn toggle_location_siblings_popover(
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

/// Dispatches a user decision from [`ComparisonDialog`].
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

/// Imports external files onto the active Markdown editor with explicit provenance origin.
pub(super) fn handle_editor_media_import(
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
            let applied = w.settings_panel.applied_settings();
            Some((
                doc_id,
                pane_id,
                doc_path,
                applied.plugins.enabled(plugin_ids::NOTE_MEDIA),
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
/// returns the main window cleanly to the Welcome Launcher (or closes auxiliary windows).
pub(super) fn return_to_launcher_if_standalone_empty(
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

pub(super) fn open_export_for_active(state: &mut WorkbenchState, window_key: &str) {
    if let Some(doc_id) = state.active_doc_id(window_key) {
        open_export_for_document(state, window_key, doc_id);
    } else {
        state.with_window_ctx(window_key, |ctx| {
            ctx.window
                .sub
                .export_panel
                .open(Err(pica_workbench::export_model::Unavailable::NoDocument));
            ctx.window.sub.export_panel.refresh_pdf_emoji(ctx.workspace);
        });
    }
}

pub(super) fn start_site_export(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let cmd = state
        .with_window_mut(window_key, |w| w.sub.site_export.begin())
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

pub(super) fn open_publish_wizard(
    state: &mut WorkbenchState,
    window_key: &str,
    launch: Option<WizardLaunch>,
) {
    let root = state.workspace.root().to_path_buf();
    let config = *state.workspace.config();
    let push_command = map_push_command(state.applied_settings(window_key).git.push_command);
    let service = PublishService::new(
        Arc::new(PublishRegistry::builtin()),
        PublishContext {
            root,
            config,
            environment: Arc::new(pica_export::BundledEnvironment::installed()),
            git: pica_git::GitConfig::system().with_push(push_command),
        },
    );
    state.with_window_mut(window_key, |window| {
        window.sub.publish_wizard.open(
            service,
            launch.unwrap_or(WizardLaunch {
                kind: None,
                values: None,
                preview_now: false,
            }),
        );
    });
}

pub(super) fn start_github_docs_publish(state: &mut WorkbenchState, window_key: &str) {
    let root = state.workspace.root().to_path_buf();
    let config = *state.workspace.config();
    let applied = state.applied_settings(window_key);
    let ctx = DocsPublishContext::new(
        root,
        config,
        Arc::new(pica_export::BundledEnvironment::installed()),
        map_push_command(applied.git.push_command),
    );
    state.app.github.set_owner_window(window_key);
    state.app.github.start_publish_docs_site(ctx);
}

pub(super) fn map_push_command(cmd: pica_settings::PushCommand) -> pica_git::PushCommand {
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

pub(super) fn show_disk_comparison(ctx: &mut WindowCtx<'_>, doc_id: DocumentId) {
    ctx.window.abort_editor_gestures(ctx.workspace);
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
    if is_workspace_mode {
        state.with_window_ctx(key, |ctx| {
            if ctx.isolated {
                ctx.window.sub.feishu.reload_links(ctx.workspace);
            } else {
                ctx.window.sub.feishu.reload_links_async(ctx.workspace);
            }
            if !ctx.isolated {
                ctx.window.sub.workspace_stats.queue_startup_gc();
            }
        });
        schedule_empty_stage_recent_notes(state, key);
    }
    if !has_open_tab && let Some(session) = pending {
        if !state.isolated && !rune::is_headless() {
            start_async_session_restore(state, key, session, tx);
        } else {
            restore_session_state(state, key, &session, tx);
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
pub(super) fn start_async_session_restore(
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
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let waker = state
        .with_window_mut(window_key, |window| {
            window.sub.pending_session_restore_rx = Some(done_rx);
            window.sub.waker.clone()
        })
        .flatten();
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

mod comments;
pub(crate) use comments::{
    dispatch_comment_action, start_new_comment_from_selection, toggle_comments_inspector,
};
