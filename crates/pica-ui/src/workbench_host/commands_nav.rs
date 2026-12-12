//! Native/in-window menu snapshots, workspace path opening, and command/panel dispatchers.

#[allow(unused_imports)]
use super::{ipc_save::*, mode_dock::*, poll::*, session_recovery::*, subsystems_dispatch::*, *};

fn active_doc_edit_flags(
    state: &WorkbenchState,
    window: &crate::state::WindowState,
) -> (bool, bool, bool) {
    let active_doc = window.pane.tabs().active();
    let (can_undo, can_redo) = active_doc
        .and_then(|id| state.workspace.document(id))
        .map_or((false, false), |doc| (doc.can_undo(), doc.can_redo()));
    let is_read_only = active_doc
        .and_then(|id| {
            let pid = window.active_pane_id(id)?;
            state.workspace.document(id)?.pane(pid)
        })
        .is_some_and(|p| p.projection().is_read_only());
    (is_read_only, can_undo, can_redo)
}

/// Captures a [`crate::menus::MenuSnapshot`] for `window_key`.
pub(crate) fn build_menu_snapshot(
    state: &WorkbenchState,
    window_key: &str,
) -> crate::menus::MenuSnapshot {
    let target = crate::workbench_chrome::active_action_target(state, window_key);
    let Some(window) = state.windows.get(window_key) else {
        return crate::menus::MenuSnapshot {
            open_menu: None,
            open_submenu: None,
            plugins: pica_settings::PluginSettings::default(),
            target,
            is_read_only: false,
            recents: Vec::new(),
            can_undo: false,
            can_redo: false,
            can_go_back: false,
            can_go_forward: false,
            has_closed_tab: false,
            can_split: true,
            can_close_pane: false,
            sidebar_visible: true,
            comments_visible: false,
            agent_read_only: false,
        };
    };
    let (is_read_only, can_undo, can_redo) = active_doc_edit_flags(state, window);
    let applied = window.settings_panel.applied_settings();
    crate::menus::MenuSnapshot {
        open_menu: window.sub.open_menu.clone(),
        open_submenu: window.sub.open_submenu.clone(),
        plugins: applied.plugins,
        target,
        is_read_only,
        recents: window.sub.session_persistence.app_state.recents().to_vec(),
        can_undo,
        can_redo,
        can_go_back: window.sub.dock.history.has_previous(),
        can_go_forward: window.sub.dock.history.has_next(),
        has_closed_tab: !window.sub.dock.closed.is_empty(),
        can_split: window.sub.dock.can_split(),
        can_close_pane: window.sub.dock.pane_count() > 1,
        sidebar_visible: (window.sub.session_mode.is_workspace() && !window.sub.sidebar_collapsed)
            || (window.sub.session_mode.is_quick_note() && !window.sub.inbox_sidebar_collapsed),
        comments_visible: window.outline_inspector_open
            && window.right_inspector_tab == crate::state::RightInspectorTab::Comments,
        agent_read_only: applied.mcp.write_mode == pica_settings::McpWriteMode::ReadOnly,
    }
}

fn hash_action_target(
    target: &pica_workbench::actions::ActionTarget,
    hasher: &mut impl std::hash::Hasher,
) {
    use std::hash::Hash as _;
    std::mem::discriminant(target).hash(hasher);
    match target {
        pica_workbench::actions::ActionTarget::OpenMarkdown { document, revision }
        | pica_workbench::actions::ActionTarget::SourceText { document, revision } => {
            document.hash(hasher);
            revision.get().hash(hasher);
        }
        pica_workbench::actions::ActionTarget::WorkspaceMarkdown(path)
        | pica_workbench::actions::ActionTarget::Resource(path) => {
            path.as_str().hash(hasher);
        }
        pica_workbench::actions::ActionTarget::Pdf
        | pica_workbench::actions::ActionTarget::Settings
        | pica_workbench::actions::ActionTarget::NoDocument => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn hash_menu_signature_fields(
    state: &WorkbenchState,
    window_key: &str,
    is_ws: bool,
    plugins: &pica_settings::PluginSettings,
    target: &pica_workbench::actions::ActionTarget,
    recents: &[pica_settings::RecentEntry],
    flags: [bool; 11],
) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    window_key.hash(&mut hasher);
    state.has_workspace.hash(&mut hasher);
    is_ws.hash(&mut hasher);
    state.app.locale.epoch().hash(&mut hasher);
    state
        .app
        .keybindings
        .borrow()
        .generation()
        .hash(&mut hasher);
    for desc in pica_workbench::plugins::OFFICIAL_PLUGINS {
        plugins.enabled(desc.id).hash(&mut hasher);
    }
    hash_action_target(target, &mut hasher);
    recents.len().hash(&mut hasher);
    for recent in recents.iter().take(10) {
        recent.path.hash(&mut hasher);
    }
    for flag in flags {
        flag.hash(&mut hasher);
    }
    hasher.finish()
}

/// Computes the zero-allocation native-menu fingerprint directly from borrowed state so
/// `sync_native_menu` avoids cloning `Settings`/`recents` or `format!("{:?}")` on idle ticks.
fn live_menu_signature(state: &WorkbenchState, window_key: &str) -> u64 {
    let target = crate::workbench_chrome::active_action_target(state, window_key);
    let Some(window) = state.windows.get(window_key) else {
        return hash_menu_signature_fields(
            state,
            window_key,
            false,
            &pica_settings::PluginSettings::default(),
            &target,
            &[],
            [
                false, false, false, false, false, false, true, false, true, false, false,
            ],
        );
    };
    let is_ws = window.sub.session_mode.is_workspace();
    let is_qn = window.sub.session_mode.is_quick_note();
    let (is_read_only, can_undo, can_redo) = active_doc_edit_flags(state, window);
    let recents = window.sub.session_persistence.app_state.recents();
    window.settings_panel.with_applied(|s| {
        let flags = [
            is_read_only,
            can_undo,
            can_redo,
            window.sub.dock.history.has_previous(),
            window.sub.dock.history.has_next(),
            !window.sub.dock.closed.is_empty(),
            window.sub.dock.can_split(),
            window.sub.dock.pane_count() > 1,
            (is_ws && !window.sub.sidebar_collapsed)
                || (is_qn && !window.sub.inbox_sidebar_collapsed),
            window.outline_inspector_open
                && window.right_inspector_tab == crate::state::RightInspectorTab::Comments,
            s.mcp.write_mode == pica_settings::McpWriteMode::ReadOnly,
        ];
        hash_menu_signature_fields(
            state, window_key, is_ws, &s.plugins, &target, recents, flags,
        )
    })
}

/// Computes the menu fingerprint used to deduplicate [`rune::AppHandle::set_menu`] calls.
pub(crate) fn menu_snapshot_signature(
    state: &WorkbenchState,
    window_key: &str,
    snapshot: &crate::menus::MenuSnapshot,
) -> u64 {
    let is_ws = state
        .with_window(window_key, |w| w.sub.session_mode.is_workspace())
        .unwrap_or(false);
    let flags = [
        snapshot.is_read_only,
        snapshot.can_undo,
        snapshot.can_redo,
        snapshot.can_go_back,
        snapshot.can_go_forward,
        snapshot.has_closed_tab,
        snapshot.can_split,
        snapshot.can_close_pane,
        snapshot.sidebar_visible,
        snapshot.comments_visible,
        snapshot.agent_read_only,
    ];
    hash_menu_signature_fields(
        state,
        window_key,
        is_ws,
        &snapshot.plugins,
        &snapshot.target,
        &snapshot.recents,
        flags,
    )
}

/// Rebuilds the native OS menu bar via [`rune::AppHandle::set_menu`] whenever
/// language, keybindings, plugins, recents, or active document capabilities change.
pub(crate) fn sync_native_menu(state: &mut WorkbenchState, window_key: &str) {
    let Some(handle) = state.app.app_handle.borrow().clone() else {
        return;
    };
    let sig = live_menu_signature(state, window_key);
    if state.app.last_menu_signature == Some(sig) {
        return;
    }
    let snapshot = build_menu_snapshot(state, window_key);
    state.app.last_menu_signature = Some(sig);
    let kb = state.app.keybindings.borrow();
    let items = crate::menus::native_menu_items::<WorkbenchState>(&snapshot, &kb, |s, cmd, tx| {
        let key = WorkbenchState::event_key(tx).to_owned();
        dispatch_menu_command(s, &key, cmd, tx);
    });
    drop(kb);
    let _ = handle.set_menu(items);
}

/// Cleans up per-pane PDF or Mermaid zoom caches when opening a tab evicts a preview tab.
pub(super) fn cleanup_evicted_tab(
    window: &mut crate::state::WindowState,
    slot: crate::dock::PaneSlotId,
    evicted: Option<PaneTab>,
) {
    match evicted {
        Some(PaneTab::Pdf(old_pdf)) => window.sub.remove_pdf_tab(slot, &old_pdf),
        Some(PaneTab::Document(old_doc)) => {
            let evicted_pid = window
                .sub
                .dock
                .panes
                .get(&slot)
                .and_then(|p| p.editor_panes.get(&old_doc).copied());
            if let Some(pid) = evicted_pid {
                window.sub.mermaid_zoom.remove_pane(old_doc, pid);
            } else {
                window.sub.mermaid_zoom.remove_document(old_doc);
            }
        }
        _ => {}
    }
}

/// Smart workspace path router: opens directories in Folder Browser, Markdown
/// in the editor, PDFs in `PdfTabState`, and media/other files in `ResourceTabState`.
pub(crate) fn open_workspace_path(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    open_workspace_path_inner(state, window_key, relative, preview, false, true, true, tx)
}

/// Opens a workspace path before an immediate in-transaction scroll reveal
/// (`#heading`, problem diagnostic, review hunk, or IPC reveal) so the caller's
/// `Tx::scroll_into_view` / `Tx::scroll_center_in` is not overridden by a
/// same-transaction `Tx::scroll_to_instant(..., 0.0, 0.0)`.
pub(super) fn open_workspace_path_for_reveal(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    open_workspace_path_inner(state, window_key, relative, false, false, true, false, tx)
}

/// Interactive variant of [`open_workspace_path`] that loads uncached Markdown files
/// off the main thread (`StagedOpenHost`) when running interactively so `on_press`
/// handlers never block on filesystem reads.
pub(crate) fn open_workspace_path_interactive(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let prefer_async = !state.isolated && !rune::is_headless();
    open_workspace_path_inner(
        state,
        window_key,
        relative,
        preview,
        prefer_async,
        true,
        true,
        tx,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn open_workspace_path_inner(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview: bool,
    prefer_async_markdown: bool,
    reuse_existing_pane: bool,
    restore_scroll: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let resolved = state.workspace.resolve(relative)?;
    state.with_window_mut(window_key, |w| {
        w.sub.restore_nav_gen = w.sub.restore_nav_gen.wrapping_add(1);
    });
    let abs = state.workspace.absolute(&resolved);
    if abs.is_dir() {
        open_folder_browser(state, window_key, Some(resolved.as_str()));
        return Ok(());
    }
    let applied = state.applied_settings(window_key);

    if resolved.is_markdown() {
        let already_in_window = state
            .workspace
            .open_documents()
            .find_map(|(doc_id, path)| (path == &resolved).then_some(doc_id))
            .is_some_and(|doc_id| {
                state
                    .with_window(window_key, |w| w.pane.tabs().contains(doc_id))
                    .unwrap_or(false)
            });
        match state.workspace.begin_open(&resolved)? {
            OpenStart::Ready(id) => {
                return finish_attaching_markdown_doc(
                    state,
                    window_key,
                    id,
                    &resolved,
                    preview,
                    already_in_window,
                    reuse_existing_pane,
                    restore_scroll,
                    tx,
                );
            }
            OpenStart::Load(staged) => {
                let large = staged.byte_len() >= STAGED_OPEN_THRESHOLD_BYTES;
                if large || prefer_async_markdown {
                    state.with_window_mut(window_key, |window| {
                        if let Some(prev_tok) = window.sub.staged_open_token.take() {
                            window.sub.tasks.finish(
                                prev_tok,
                                Completion::Cancelled,
                                crate::i18n::tr("tasks.cancelled"),
                                Vec::new(),
                                Vec::new(),
                            );
                        }
                        if large {
                            let title = crate::i18n::tr_fmt!("documents.opening_tab", name => resolved.file_name());
                            let tok =
                                window
                                    .sub
                                    .tasks
                                    .begin(TaskKind::Open, TaskScope::Workspace, title);
                            let cancel =
                                window.sub.staged_open.start(staged, preview, Some(tok.id));
                            let running_tok = window
                                .sub
                                .tasks
                                .enter(
                                    tok,
                                    TaskPhase::Running,
                                    TaskProgress::Indeterminate,
                                    Some(Box::new(move || {
                                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                                    })),
                                )
                                .unwrap_or(tok);
                            window.sub.staged_open_token = Some(running_tok);
                        } else {
                            let _ = window.sub.staged_open.start(staged, preview, None);
                        }
                    });
                    return Ok(());
                }
                let loaded = staged.load()?;
                let id = state.workspace.finish_open(loaded)?;
                return finish_attaching_markdown_doc(
                    state,
                    window_key,
                    id,
                    &resolved,
                    preview,
                    already_in_window,
                    reuse_existing_pane,
                    restore_scroll,
                    tx,
                );
            }
        }
    }

    if resolved.is_pdf() && applied.plugins.enabled(plugin_ids::PDF_READER) {
        let root = state.workspace.root().to_path_buf();
        let pdf_budget = state.app.islands.budget.clone();
        state.with_window_ctx(window_key, |ctx| {
            let tab = PaneTab::Pdf(resolved.clone());
            if reuse_existing_pane
                && let Some(existing_slot) = ctx.window.sub.dock.pane_containing(&tab)
            {
                ctx.window.sub.dock.active_pane = existing_slot;
            }
            let target_slot = ctx.window.sub.dock.active_pane;
            ctx.window
                .sub
                .open_pdf_in_slot(target_slot, root, resolved.clone(), &pdf_budget);
            ctx.window.settings_panel.set_open(false);
            ctx.window.sub.active_surface = ActiveSurface::Pdf(resolved.clone());
            let evicted = ctx
                .window
                .sub
                .dock
                .active_mut()
                .and_then(|pane| pane.open_tab(tab, preview, None));
            cleanup_evicted_tab(ctx.window, target_slot, evicted);
            if !ctx.window.sub.navigating_history {
                ctx.window
                    .sub
                    .dock
                    .history
                    .visit(crate::dock::NavPlace::Pdf {
                        path: resolved.as_str().to_owned(),
                        page: 1,
                    });
            }
            ctx.window
                .sub
                .session_persistence
                .record_recent(abs.clone(), RecentKind::File);
            ctx.window.sub.sync_visibility(ctx.workspace);
        });
        mark_session_dirty(state, window_key);
        return Ok(());
    }

    // Standalone image, audio, video, or unsupported binary resource.
    let root = state.workspace.root().to_path_buf();
    let ws_cfg = *state.workspace.config();
    let media_enabled = applied.plugins.enabled(plugin_ids::MEDIA_PREVIEW);
    state.with_window_ctx(window_key, |ctx| {
        let res_tab = PaneTab::Resource(resolved.clone());
        if reuse_existing_pane
            && let Some(existing_slot) = ctx.window.sub.dock.pane_containing(&res_tab)
        {
            ctx.window.sub.dock.active_pane = existing_slot;
        }
        let waker = ctx.window.sub.waker.clone();
        let tab = ctx
            .window
            .sub
            .resource_tabs
            .entry(resolved.clone())
            .or_insert_with(|| {
                ResourceTabState::open_with_waker(
                    root,
                    ws_cfg,
                    resolved.clone(),
                    media_enabled,
                    true,
                    waker,
                )
            });
        tab.set_media_preview_enabled(media_enabled);
        ctx.window.settings_panel.set_open(false);
        ctx.window.sub.active_surface = ActiveSurface::Resource(resolved.clone());
        let target_slot = ctx.window.sub.dock.active_pane;
        let evicted = ctx
            .window
            .sub
            .dock
            .active_mut()
            .and_then(|pane| pane.open_tab(res_tab, preview, None));
        cleanup_evicted_tab(ctx.window, target_slot, evicted);
        if !ctx.window.sub.navigating_history {
            ctx.window
                .sub
                .dock
                .history
                .visit(crate::dock::NavPlace::Resource {
                    path: resolved.as_str().to_owned(),
                });
        }
        ctx.window
            .sub
            .session_persistence
            .record_recent(abs, RecentKind::File);
        ctx.window.settings_panel.persist_layout(
            ctx.window.sub.sidebar_width,
            ctx.window.sub.sidebar_collapsed,
        );
        ctx.window.sub.sync_visibility(ctx.workspace);
    });
    mark_session_dirty(state, window_key);
    Ok(())
}

pub(super) fn open_singleton_surface(
    state: &mut WorkbenchState,
    window_key: &str,
    surface: ActiveSurface,
    tab: PaneTab,
    settings_open: bool,
) {
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.settings_panel.set_open(settings_open);
        ctx.window.syntax_studio.open = matches!(surface, ActiveSurface::SyntaxStudio);
        ctx.window.sub.active_surface = surface;
        ctx.window.sub.dock.open_singleton(tab);
        ctx.window.sub.sync_visibility(ctx.workspace);
    });
}

/// Opens the Folder Browser surface at `folder` (`None` = workspace root).
pub(crate) fn open_folder_browser(
    state: &mut WorkbenchState,
    window_key: &str,
    folder: Option<&str>,
) {
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.settings_panel.set_open(false);
        ctx.window
            .sub
            .folder_browser
            .open_folder(ctx.workspace, folder.unwrap_or(""));
        ctx.window.sub.active_surface = ActiveSurface::FolderBrowser;
        ctx.window.sub.dock.open_singleton(PaneTab::Folders);
        ctx.window.settings_panel.persist_layout(
            ctx.window.sub.sidebar_width,
            ctx.window.sub.sidebar_collapsed,
        );
        ctx.window.sub.sync_visibility(ctx.workspace);
    });
}

/// Switches the active sidebar tab (expanding sidebar if collapsed).
pub(crate) fn select_sidebar_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    tab: SidebarTab,
    tx: &mut Tx,
) {
    state.with_window_ctx(window_key, |ctx| {
        if ctx.window.sub.sidebar_tab == tab && !ctx.window.sub.sidebar_collapsed {
            ctx.window.sub.sidebar_collapsed = true;
        } else {
            ctx.window.sub.sidebar_tab = tab;
            ctx.window.sub.sidebar_collapsed = false;
            ctx.window.search_open = tab == SidebarTab::Search;
        }
        ctx.window.settings_panel.persist_layout(
            ctx.window.sub.sidebar_width,
            ctx.window.sub.sidebar_collapsed,
        );
        ctx.window.sub.sync_visibility(ctx.workspace);
    });
    if tab == SidebarTab::Search {
        tx.focus(crate::workspace_search::SEARCH_FIELD_KEY, false);
    }
}

/// Dispatches any [`CommandEffect`] emitted by the Command Palette or shortcuts.
pub(crate) fn dispatch_command_effect(
    state: &mut WorkbenchState,
    window_key: &str,
    effect: CommandEffect,
    tx: &mut Tx,
) {
    match effect {
        CommandEffect::NewWindow => crate::window::open_workspace_window(state, tx),
        CommandEffect::Find => {
            let find_input_key = state
                .with_window_mut(window_key, |window| {
                    let pdf = window.sub.active_pdf_tab_mut()?;
                    pdf.open_find(Some(tx));
                    Some(pdf.find_input_key())
                })
                .flatten();
            if let Some(find_key) = find_input_key {
                tx.focus_when_shown(find_key, false);
            } else {
                state.route(window_key, |window| window.window.find.open());
                tx.focus(crate::find::QUERY_KEY, false);
            }
        }
        CommandEffect::Quit => crate::window::request_workspace_quit(state, tx),
        CommandEffect::WorkspaceSearch => {
            if !state.is_workspace_session(window_key) {
                return;
            }
            state.with_window_ctx(window_key, |ctx| {
                ctx.window.search_open = true;
                ctx.window.sub.sidebar_collapsed = false;
                ctx.window.sub.sidebar_tab = SidebarTab::Search;
                ctx.window.sub.sync_visibility(ctx.workspace);
            });
            tx.focus(crate::workspace_search::SEARCH_FIELD_KEY, false);
        }
        CommandEffect::Settings => {
            open_singleton_surface(
                state,
                window_key,
                ActiveSurface::Settings,
                PaneTab::Settings,
                true,
            );
            crate::window::sync_launcher_window_size(state, window_key, tx);
        }
        CommandEffect::OpenSyntaxStudio => {
            super::open_syntax_studio(
                state,
                window_key,
                crate::syntax_studio::StudioLaunchTarget::Default,
                Some(tx),
            );
        }
        CommandEffect::QuickOpen => {
            if !state.is_workspace_session(window_key) {
                return;
            }
            state.with_window_ctx(window_key, |ctx| {
                let recents = ctx
                    .window
                    .sub
                    .session_persistence
                    .app_state
                    .recents()
                    .to_vec();
                let starred = ctx
                    .window
                    .sub
                    .session_persistence
                    .pinned_notes(ctx.workspace.root())
                    .to_vec();
                ctx.window
                    .sub
                    .quick_open
                    .open_with_starred(ctx.workspace, &recents, &starred);
            });
            tx.focus_when_shown(crate::quick_open::QUICK_OPEN_QUERY_KEY, false);
        }
        CommandEffect::OpenFolder => {
            let key = window_key.to_owned();
            let options = rune::FileDialogOptions {
                title: crate::i18n::tr("menu.open_folder"),
                ..rune::FileDialogOptions::default()
            };
            tx.open_folder(
                options,
                move |host: &mut WorkbenchState, result, tx| match result {
                    Ok(Some(folder)) => {
                        let _ = request_dirty_guarded_action(
                            host,
                            &key,
                            PendingDirtyAction::SwitchWorkspace {
                                folder,
                                open_file: None,
                            },
                            tx,
                        );
                    }
                    Ok(None) => {}
                    Err(err) => {
                        let msg =
                            crate::i18n::tr_fmt!("documents.cannot_open_folder", error => err);
                        host.toast_error(&key, msg, tx);
                    }
                },
            );
        }
        CommandEffect::NewNote => {
            if !state.is_workspace_session(window_key) {
                start_quick_note(state, window_key, tx);
            } else {
                state.with_window_mut(window_key, |window| {
                    window.sub.sidebar_collapsed = false;
                    window.sub.sidebar_tab = SidebarTab::Files;
                    window
                        .sub
                        .files_panel
                        .start_create_in_selection(crate::files_panel::CreateKind::MarkdownFile);
                });
                tx.focus_when_shown(crate::files_panel::FILES_DIALOG_INPUT_KEY, false);
            }
        }
        CommandEffect::SplitRight => dispatch_split_right(state, window_key, tx),
        CommandEffect::FocusNextPane => {
            let focused_doc = state
                .with_window_ctx(window_key, |ctx| {
                    if ctx.window.sub.dock.focus_next_pane() {
                        sync_active_surface_from_dock(ctx.window);
                        ctx.window.sub.sync_visibility(ctx.workspace);
                        matches!(ctx.window.sub.active_surface, ActiveSurface::Document)
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if focused_doc {
                tx.focus(crate::view::EDITOR_KEY, false);
            }
        }
        CommandEffect::ReopenClosedTab => {
            let target = state
                .with_window_mut(window_key, |w| {
                    w.sub.dock.closed.pop_usable(|_| true).map(|c| c.target)
                })
                .flatten();
            if let Some(ClosedTabTarget::Path(path)) = target {
                let _ = open_workspace_path(state, window_key, &path, false, tx);
            }
        }
        CommandEffect::ToggleSidebar => {
            if state.is_workspace_session(window_key) {
                state.with_window_ctx(window_key, |ctx| {
                    ctx.window.sub.sidebar_collapsed = !ctx.window.sub.sidebar_collapsed;
                    ctx.window.settings_panel.persist_layout(
                        ctx.window.sub.sidebar_width,
                        ctx.window.sub.sidebar_collapsed,
                    );
                    ctx.window.sub.sync_visibility(ctx.workspace);
                });
            } else {
                state.with_window_mut(window_key, |w| {
                    if w.sub.session_mode.is_quick_note() {
                        w.sub.inbox_sidebar_collapsed = !w.sub.inbox_sidebar_collapsed;
                    }
                });
            }
        }
        CommandEffect::ToggleNotifications => {
            state.with_window_mut(window_key, |w| w.sub.notifications.toggle());
        }
        CommandEffect::ToggleComments => {
            toggle_comments_inspector(state, window_key, tx);
        }
        CommandEffect::AddComment => {
            start_new_comment_from_selection(state, window_key, tx);
        }
        CommandEffect::PrintDocument => {
            crate::native_export::print_active_surface(state, window_key, tx);
        }
        CommandEffect::TogglePerfMonitor => {
            let enabled = state.app.perf_monitor.toggle();
            let msg = if enabled {
                crate::i18n::tr("editor.perf_monitor_enabled")
            } else {
                crate::i18n::tr("editor.perf_monitor_disabled")
            };
            state.with_window_mut(window_key, |window| {
                window.status = Some(msg.clone());
                window.status_is_error = false;
                window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            });
        }
        CommandEffect::OpenCodeLanguagePicker => {
            open_code_lang_popover_at_caret(state, window_key, tx);
        }
        CommandEffect::OpenFolders if state.is_workspace_session(window_key) => {
            open_folder_browser(state, window_key, None);
        }
        CommandEffect::OpenProblems if state.is_workspace_session(window_key) => {
            open_singleton_surface(
                state,
                window_key,
                ActiveSurface::Problems,
                PaneTab::Problems,
                false,
            );
        }
        CommandEffect::OpenGlossaryBrowser if state.is_workspace_session(window_key) => {
            state.with_window_ctx(window_key, |ctx| {
                let root = ctx.workspace.root().to_path_buf();
                let global_dir = ctx.applied_settings().glossary.global_dir_path();
                ctx.window
                    .sub
                    .reload_glossary_now(&root, global_dir.as_deref());
                ctx.window.sub.glossary_browser.open_modal();
            });
        }
        CommandEffect::OpenReview if state.is_workspace_session(window_key) => {
            open_singleton_surface(
                state,
                window_key,
                ActiveSurface::Review,
                PaneTab::Review,
                false,
            );
        }
        CommandEffect::OpenArtifacts if state.is_workspace_session(window_key) => {
            open_singleton_surface(
                state,
                window_key,
                ActiveSurface::Artifacts,
                PaneTab::Artifacts,
                false,
            );
        }
        CommandEffect::ToggleAgentReadOnly => {
            toggle_agent_read_only(state, window_key, tx);
        }
        CommandEffect::OpenSync if state.is_workspace_session(window_key) => {
            open_backup_section(state, window_key, tx);
        }
        CommandEffect::OpenPublish if state.is_workspace_session(window_key) => {
            select_sidebar_tab(state, window_key, SidebarTab::Publish, tx);
        }
        CommandEffect::InsertMedia => open_insert_media_dialog(state, window_key, tx),
        CommandEffect::CollectMedia if state.is_workspace_session(window_key) => {
            open_statistics_section(state, window_key, tx);
        }
        CommandEffect::CleanEmptyFolders if state.is_workspace_session(window_key) => {
            state.with_window_mut(window_key, |w| {
                w.sub.workspace_stats.start_clean_empty_dirs();
            });
        }
        CommandEffect::ExportDocument => open_export_for_active(state, window_key),
        CommandEffect::ExportSite if state.is_workspace_session(window_key) => {
            start_site_export(state, window_key, tx);
        }
        CommandEffect::ManageSiteVisibility if state.is_workspace_session(window_key) => {
            state.with_window_ctx(window_key, |ctx| {
                let root = ctx.workspace.root().to_path_buf();
                let config = *ctx.workspace.config();
                if let Err(err) = ctx.window.sub.site_visibility.open_async(root, config) {
                    ctx.toast_error(err, tx.clock(), Some(tx));
                }
            });
        }
        CommandEffect::PublishSite if state.is_workspace_session(window_key) => {
            open_publish_wizard(state, window_key, None);
        }
        CommandEffect::PublishGitHubDocs if state.is_workspace_session(window_key) => {
            start_github_docs_publish(state, window_key);
        }
        CommandEffect::GitHubSignIn => state.app.github.start_sign_in(None),
        CommandEffect::GitHubCreateRepo if state.is_workspace_session(window_key) => {
            let root = state.workspace.root().to_path_buf();
            let folder = crate::github_panel::folder_name(&root);
            state.app.github.open_create_repo(root, folder);
        }
        CommandEffect::Feishu(cmd) => dispatch_feishu_command(state, window_key, cmd, None, tx),
        // Workspace-only commands invoked outside Workspace mode are deliberate no-ops.
        CommandEffect::OpenFolders
        | CommandEffect::OpenProblems
        | CommandEffect::OpenGlossaryBrowser
        | CommandEffect::OpenReview
        | CommandEffect::OpenArtifacts
        | CommandEffect::OpenSync
        | CommandEffect::OpenPublish
        | CommandEffect::CollectMedia
        | CommandEffect::CleanEmptyFolders
        | CommandEffect::ExportSite
        | CommandEffect::ManageSiteVisibility
        | CommandEffect::PublishSite
        | CommandEffect::PublishGitHubDocs
        | CommandEffect::GitHubCreateRepo => {}
    }
}

fn dispatch_split_right(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let source_info = state.with_window(window_key, |w| {
        let current_tab = w
            .sub
            .dock
            .active_tab()
            .cloned()
            .or_else(|| w.pane.tabs().active().map(PaneTab::Document));
        let active_slot = w.sub.dock.active_pane;
        let source_proj = match &current_tab {
            Some(PaneTab::Document(id)) => w
                .pane_id_for_slot(Some(active_slot), *id)
                .and_then(|pid| state.workspace.document(*id)?.pane(pid))
                .map(|p| p.projection()),
            _ => None,
        };
        (active_slot, current_tab, source_proj)
    });
    let Some((active_slot, current_tab, source_proj)) = source_info else {
        return;
    };
    let new_slot = state
        .with_window_mut(window_key, |w| {
            w.sub
                .dock
                .split_pane(active_slot, rune_kit::DockEdge::Right)
        })
        .flatten();
    let Some(new_slot) = new_slot else {
        state.toast_info(window_key, crate::i18n::tr("shell.pane_limit"), tx);
        return;
    };
    if let Some(tab) = current_tab
        && !tab.is_singleton()
    {
        match &tab {
            PaneTab::Document(doc_id) => {
                let _ = attach_document_in_slot(state, window_key, new_slot, *doc_id, source_proj);
            }
            PaneTab::Pdf(pdf_path) => {
                let root = state.workspace.root().to_path_buf();
                let budget = state.app.islands.budget.clone();
                state.with_window_mut(window_key, |w| {
                    w.sub
                        .split_pdf_to_slot(active_slot, new_slot, root, pdf_path.clone(), &budget);
                });
            }
            _ => {}
        }
        state.with_window_ctx(window_key, |ctx| {
            if let Some(pane) = ctx.window.sub.dock.panes.get_mut(&new_slot) {
                pane.open_tab(tab, false, None);
            }
            sync_active_surface_from_dock(ctx.window);
            ctx.window.sub.sync_visibility(ctx.workspace);
        });
    }
    mark_session_dirty(state, window_key);
}

const fn menu_to_command_effect(command: &MenuCommand) -> Option<CommandEffect> {
    match command {
        MenuCommand::Quit => Some(CommandEffect::Quit),
        MenuCommand::OpenFolder => Some(CommandEffect::OpenFolder),
        MenuCommand::NewFile => Some(CommandEffect::NewNote),
        MenuCommand::PrintDocument => Some(CommandEffect::PrintDocument),
        MenuCommand::Find => Some(CommandEffect::Find),
        MenuCommand::AddComment => Some(CommandEffect::AddComment),
        MenuCommand::ToggleSidebar => Some(CommandEffect::ToggleSidebar),
        MenuCommand::ToggleComments => Some(CommandEffect::ToggleComments),
        MenuCommand::QuickOpen => Some(CommandEffect::QuickOpen),
        MenuCommand::SplitRight => Some(CommandEffect::SplitRight),
        MenuCommand::FocusNextPane => Some(CommandEffect::FocusNextPane),
        MenuCommand::ReopenClosedTab => Some(CommandEffect::ReopenClosedTab),
        MenuCommand::ToggleNotifications => Some(CommandEffect::ToggleNotifications),
        _ => None,
    }
}

/// Dispatches Markdown inline/block formatting menu commands (`#492`), returning
/// `true` when `command` was handled (always re-focusing the editor afterward).
fn dispatch_editor_format_menu(
    state: &mut WorkbenchState,
    window_key: &str,
    command: &MenuCommand,
    tx: &mut Tx,
) -> bool {
    use pica_editor::commands::InlineFormat;

    let inline = match command {
        MenuCommand::ToggleBold => Some(InlineFormat::Strong),
        MenuCommand::ToggleItalic => Some(InlineFormat::Emphasis),
        MenuCommand::ToggleCode => Some(InlineFormat::Code),
        MenuCommand::ToggleStrikethrough => Some(InlineFormat::Strikethrough),
        MenuCommand::ToggleHighlight => Some(InlineFormat::Highlight),
        _ => None,
    };
    if let Some(fmt) = inline {
        state.route(window_key, |w| {
            let _ = w.toggle_inline(fmt);
        });
        tx.focus(crate::view::EDITOR_KEY, false);
        return true;
    }

    match command {
        MenuCommand::InsertLink => {
            state.route(window_key, |w| {
                let _ = w.insert_link_template();
            });
        }
        MenuCommand::SetHeadingLevel(level) => {
            let level = *level;
            state.route(window_key, |w| {
                let _ = w.set_heading_level(level);
            });
        }
        MenuCommand::ToggleUnorderedList => {
            state.route(window_key, |w| {
                let _ = w.toggle_unordered_list();
            });
        }
        MenuCommand::ToggleOrderedList => {
            state.route(window_key, |w| {
                let _ = w.toggle_ordered_list();
            });
        }
        MenuCommand::ToggleTaskList => {
            state.route(window_key, |w| {
                let _ = w.toggle_task_list();
            });
        }
        MenuCommand::ToggleTaskCheckbox => {
            state.route(window_key, |w| {
                let _ = w.toggle_task_at_caret();
            });
        }
        MenuCommand::ToggleBlockquote => {
            state.route(window_key, |w| {
                let _ = w.toggle_blockquote();
            });
        }
        MenuCommand::InsertTable => {
            state.route(window_key, |w| {
                let _ = w.insert_table(2, 3);
            });
        }
        MenuCommand::InsertCodeBlock => {
            state.route(window_key, |w| {
                let _ = w.insert_code_block("");
            });
        }
        MenuCommand::InsertMathBlock => {
            state.route(window_key, |w| {
                let _ = w.insert_math_block();
            });
        }
        MenuCommand::InsertHorizontalRule => {
            state.route(window_key, |w| {
                let _ = w.insert_horizontal_rule();
            });
        }
        _ => return false,
    }
    tx.focus(crate::view::EDITOR_KEY, false);
    true
}

/// Dispatches native macOS / in-window [`MenuCommand`]s into the active window.
pub(crate) fn dispatch_menu_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: MenuCommand,
    tx: &mut Tx,
) {
    if let Some(effect) = menu_to_command_effect(&command) {
        dispatch_command_effect(state, window_key, effect, tx);
        return;
    }
    if dispatch_editor_format_menu(state, window_key, &command, tx) {
        return;
    }

    match command {
        MenuCommand::Action(action_id) => dispatch_action_id(state, window_key, action_id, tx),
        MenuCommand::OpenStatistics => open_statistics_section(state, window_key, tx),
        MenuCommand::About => {
            state.with_window_mut(window_key, |window| {
                window
                    .settings_panel
                    .set_active_section(crate::settings_sections::SettingsSection::About);
            });
            dispatch_command_effect(state, window_key, CommandEffect::Settings, tx);
        }
        MenuCommand::OpenFile => {
            let key = window_key.to_owned();
            let options = rune::FileDialogOptions {
                title: crate::i18n::tr("shell.open_file_title"),
                ..rune::FileDialogOptions::default()
            };
            tx.open_file(
                options,
                move |host: &mut WorkbenchState, result, tx| match result {
                    Ok(Some(file_path)) => open_recent_path(host, &key, &file_path, tx),
                    Ok(None) => {}
                    Err(err) => host.toast_error(&key, err.to_string(), tx),
                },
            );
        }
        MenuCommand::OpenRecent(path) => open_recent_path(state, window_key, Path::new(&path), tx),
        MenuCommand::ClearRecents => {
            state.with_window_mut(window_key, |w| w.sub.session_persistence.clear_recents());
        }
        MenuCommand::Save => save_active_document_with_feedback(state, window_key, tx),
        MenuCommand::SaveAs => open_save_as_dialog(state, window_key, None, tx),
        MenuCommand::RenameEntry => {
            state.with_window_mut(window_key, |window| {
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Files;
                window.sub.files_panel.start_rename_selected();
            });
            tx.focus_when_shown(crate::files_panel::FILES_DIALOG_INPUT_KEY, false);
        }
        MenuCommand::CloseTab => {
            let target = state
                .with_window(window_key, |w| {
                    let slot = w.sub.dock.active_pane;
                    let tab = w
                        .sub
                        .dock
                        .active_tab()
                        .cloned()
                        .or_else(|| w.pane.tabs().active().map(PaneTab::Document))?;
                    Some((slot, tab))
                })
                .flatten();
            if let Some((slot, tab)) = target {
                close_pane_tab_guarded(state, window_key, slot, &tab, tx);
            }
        }
        MenuCommand::Undo => {
            state.route(window_key, |w| {
                let _ = w.undo();
            });
        }
        MenuCommand::Redo => {
            state.route(window_key, |w| {
                let _ = w.redo();
            });
        }
        MenuCommand::Cut => {
            state.route(window_key, |w| {
                let _ = w.cut_clipboard(tx);
            });
        }
        MenuCommand::Copy => {
            state.route(window_key, |w| {
                let _ = w.copy_clipboard(tx);
            });
        }
        MenuCommand::Paste => tx.request_paste(),
        MenuCommand::SelectAll => {
            state.route(window_key, |w| {
                let _ = w.select_all();
            });
        }
        MenuCommand::ToggleTheme => {
            state.with_window_mut(window_key, |window| {
                let next = match window.settings_panel.draft().appearance.theme {
                    pica_settings::ThemeSetting::Dark => pica_settings::ThemeSetting::Light,
                    _ => pica_settings::ThemeSetting::Dark,
                };
                window.settings_panel.set_theme(next);
                let _ = window.settings_panel.save();
            });
        }
        MenuCommand::OpenSyntaxStudio => {
            super::open_syntax_studio(
                state,
                window_key,
                crate::syntax_studio::StudioLaunchTarget::Default,
                Some(tx),
            );
        }
        MenuCommand::OpenArtifacts => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenArtifacts, tx);
        }
        MenuCommand::ToggleAgentReadOnly => {
            toggle_agent_read_only(state, window_key, tx);
        }
        MenuCommand::ZoomIn | MenuCommand::ZoomOut | MenuCommand::ZoomReset => {
            let handled_pdf = state
                .with_window_mut(window_key, |window| {
                    let Some(pdf) = window.sub.active_pdf_tab_mut() else {
                        return false;
                    };
                    match command {
                        MenuCommand::ZoomIn => pdf.zoom_in(Some(tx)),
                        MenuCommand::ZoomOut => pdf.zoom_out(Some(tx)),
                        _ => pdf.set_zoom(PdfZoomMode::FitWidth, Some(tx)),
                    }
                    true
                })
                .unwrap_or(false);
            if handled_pdf {
                mark_session_dirty(state, window_key);
                return;
            }
            let step = match command {
                MenuCommand::ZoomIn => pica_settings::ZoomStep::In,
                MenuCommand::ZoomOut => pica_settings::ZoomStep::Out,
                _ => pica_settings::ZoomStep::Reset,
            };
            state.with_window_mut(window_key, |window| {
                let current = window.settings_panel.draft().typography.font_size;
                let next = pica_settings::zoomed_font_size(current, step);
                window
                    .settings_panel
                    .update_typography(|t| t.font_size = next);
                let _ = window.settings_panel.save();
            });
        }
        MenuCommand::GoBack | MenuCommand::GoForward => {
            let is_back = matches!(command, MenuCommand::GoBack);
            let place = state
                .with_window_mut(window_key, |w| {
                    if is_back {
                        w.sub.dock.history.back(|_| true)
                    } else {
                        w.sub.dock.history.forward(|_| true)
                    }
                })
                .flatten();
            if let Some(place) = place {
                navigate_to_place(state, window_key, place, tx);
            }
        }
        MenuCommand::ClosePane => {
            if let Some(active) = state.with_window(window_key, |w| w.sub.dock.active_pane) {
                close_split_pane_guarded(state, window_key, active, tx);
            }
        }
        MenuCommand::PrevTab => cycle_active_pane_tab(state, window_key, -1, tx),
        MenuCommand::NextTab => cycle_active_pane_tab(state, window_key, 1, tx),
        // Already handled by `menu_to_command_effect` or `dispatch_editor_format_menu`.
        _ => {}
    }
}

pub(super) fn navigate_to_place(
    state: &mut WorkbenchState,
    window_key: &str,
    place: crate::dock::NavPlace,
    tx: &mut Tx,
) {
    use crate::dock::NavPlace;
    state.with_window_mut(window_key, |w| w.sub.navigating_history = true);
    match place {
        NavPlace::Document { path, offset } => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok() {
                let pos = pica_buffer::BufferOffset::new(offset);
                state.route(window_key, |w| {
                    w.select_buffer_range(pos..pos, false);
                });
            }
        }
        NavPlace::Pdf { path, page } => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok()
                && let Ok(rel) = state.workspace.resolve(&path)
            {
                state.with_window_mut(window_key, |window| {
                    if let Some(pdf) = window.sub.pdf_tab_mut(window.sub.dock.active_pane, &rel) {
                        let _ = pdf.jump_to_page_tx(page, tx);
                    }
                });
            }
        }
        NavPlace::Resource { path } => {
            let _ = open_workspace_path(state, window_key, &path, false, tx);
        }
    }
    state.with_window_mut(window_key, |w| w.sub.navigating_history = false);
}

const ACTION_EFFECT_TABLE: &[(&str, CommandEffect)] = {
    use pica_workbench::actions;
    &[
        (actions::OPEN_SETTINGS_ID, CommandEffect::Settings),
        (actions::NEW_WINDOW_ID, CommandEffect::NewWindow),
        (actions::WORKSPACE_SEARCH_ID, CommandEffect::WorkspaceSearch),
        (actions::INSERT_MEDIA_ID, CommandEffect::InsertMedia),
        (actions::EXPORT_DOCUMENT_ID, CommandEffect::ExportDocument),
        (
            actions::SITE_TOGGLE_VISIBILITY_ID,
            CommandEffect::ManageSiteVisibility,
        ),
        (actions::SITE_PUBLISH_ID, CommandEffect::PublishSite),
        (
            actions::SITE_PUBLISH_GITHUB_DOCS_ID,
            CommandEffect::PublishGitHubDocs,
        ),
        (actions::GITHUB_SIGN_IN_ID, CommandEffect::GitHubSignIn),
        (
            actions::GITHUB_CREATE_REPOSITORY_ID,
            CommandEffect::GitHubCreateRepo,
        ),
    ]
};

/// Dispatches any registered product action ID from `pica_workbench::actions`.
pub(crate) fn dispatch_action_id(
    state: &mut WorkbenchState,
    window_key: &str,
    action_id: &str,
    tx: &mut Tx,
) {
    use pica_workbench::actions;
    if let Some(&(_, effect)) = ACTION_EFFECT_TABLE.iter().find(|&&(id, _)| id == action_id) {
        dispatch_command_effect(state, window_key, effect, tx);
        return;
    }

    match action_id {
        actions::SHOW_COMMAND_PALETTE_ID => {
            state.with_window_mut(window_key, |w| w.palette.open());
            tx.focus(crate::commands::QUERY_KEY, false);
        }
        actions::TOGGLE_PROJECTION_ID => {
            state.route(window_key, |w| {
                let next = match w.projection() {
                    Some(pica_editor::ProjectionPolicy::LiveWysiwyg) => {
                        pica_editor::ProjectionPolicy::RawSource
                    }
                    Some(pica_editor::ProjectionPolicy::RawSource) => {
                        pica_editor::ProjectionPolicy::Reading
                    }
                    _ => pica_editor::ProjectionPolicy::LiveWysiwyg,
                };
                w.set_projection(next);
            });
            mark_session_dirty(state, window_key);
        }
        actions::FORMAT_DOCUMENT_ID => {
            format_active_document_with_feedback(state, window_key, tx);
        }
        actions::TOGGLE_DRAFT_ID => {
            state.route(window_key, |w| {
                let _ = w.toggle_frontmatter_draft();
            });
        }
        actions::TABLE_OPERATIONS_ID => {
            let inside_table = state
                .with_window_ctx(window_key, |ctx| {
                    if let Some(id) = ctx.window.active_document_id()
                        && let Some(pane_id) = ctx.window.active_pane_id(id)
                        && let Some(doc) = ctx.workspace.document(id)
                        && let Some(pane) = doc.pane(pane_id)
                    {
                        ctx.window.sub.table_menu.sync_from_pane(doc, pane);
                    }
                    if let (Some(range), Some(cell)) = (
                        ctx.window.sub.table_menu.table_range.clone(),
                        ctx.window.sub.table_menu.active_cell,
                    ) {
                        ctx.window.sub.table_menu.toggle_for(range, cell);
                        true
                    } else {
                        ctx.window.sub.table_menu.close();
                        false
                    }
                })
                .unwrap_or(false);
            if !inside_table {
                state.toast_info(window_key, crate::i18n::tr("table.current_scope"), tx);
            }
        }
        actions::GITHUB_SIGN_OUT_ID => state.app.github.sign_out(),
        other => {
            if let Some(cmd) = FeishuCommand::from_id(other) {
                dispatch_feishu_command(state, window_key, cmd, None, tx);
            }
        }
    }
}

/// Dispatches an action emitted by [`FilesPanel`].
pub(crate) fn dispatch_files_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: FilesAction,
    tx: &mut Tx,
) {
    match action {
        FilesAction::OpenFile(path) => {
            let open_new_window = state.applied_settings(window_key).files.open_location
                == pica_settings::FileOpenLocation::NewWindow;
            if open_new_window {
                crate::window::open_workspace_window_with_path(state, Some(&path), tx);
            } else {
                let _ = open_workspace_path_interactive(state, window_key, &path, false, tx);
            }
        }
        FilesAction::PreviewFile(path) => {
            let _ = open_workspace_path_interactive(state, window_key, &path, true, tx);
        }
        FilesAction::OpenSplit(path) => {
            state.with_window_mut(window_key, |window| {
                let active = window.sub.dock.active_pane;
                let _ = window
                    .sub
                    .dock
                    .split_pane(active, rune_kit::DockEdge::Right);
            });
            let prefer_async = !state.isolated && !rune::is_headless();
            let _ = open_workspace_path_inner(
                state,
                window_key,
                &path,
                false,
                prefer_async,
                false,
                true,
                tx,
            );
        }
        FilesAction::OpenNewWindow(path) => {
            crate::window::open_workspace_window_with_path(state, Some(&path), tx);
        }
        FilesAction::PlayMedia(path) => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok()
                && let Ok(rel) = state.workspace.resolve(&path)
            {
                state.with_window_mut(window_key, |w| {
                    if let Some(tab) = w.sub.resource_tabs.get_mut(&rel) {
                        tab.start_playback();
                    }
                });
            }
        }
        FilesAction::OpenFolderBrowser(folder) => {
            open_folder_browser(state, window_key, folder.as_deref());
        }
        FilesAction::ExportFile(path) => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok() {
                open_export_for_active(state, window_key);
            }
        }
        FilesAction::ExportSite => start_site_export(state, window_key, tx),
        FilesAction::CleanEmptyFolders => {
            state.with_window_mut(window_key, |w| {
                w.sub.workspace_stats.start_clean_empty_dirs();
            });
        }
        FilesAction::PublishSite => open_publish_wizard(state, window_key, None),
        FilesAction::PublishGitHubDocs => start_github_docs_publish(state, window_key),
        FilesAction::ToggleSiteVisibility(_) | FilesAction::FilesMutated => {
            state.with_window_ctx(window_key, |ctx| {
                ctx.window.sub.folder_browser.refresh(ctx.workspace);
                let root = ctx.workspace.root().to_path_buf();
                let stale: Vec<String> = ctx
                    .window
                    .sub
                    .session_persistence
                    .pinned_notes(&root)
                    .iter()
                    .filter(|rel| !root.join(rel).exists())
                    .cloned()
                    .collect();
                for rel in stale {
                    ctx.window
                        .sub
                        .session_persistence
                        .remove_pinned_note(&root, &rel);
                }
            });
        }
        FilesAction::FeishuAction(action_id, target) => {
            if let Some(cmd) = FeishuCommand::from_id(action_id) {
                let target_path = target.and_then(|t| state.workspace.resolve(&t).ok());
                dispatch_feishu_command(state, window_key, cmd, target_path, tx);
            }
        }
        FilesAction::GitIgnoreVisibilityChanged(show) => {
            state.with_window_ctx(window_key, |ctx| {
                ctx.window.sub.session_persistence.show_gitignored = show;
                ctx.window
                    .sub
                    .folder_browser
                    .set_show_gitignored(ctx.workspace, show);
            });
            mark_session_dirty(state, window_key);
        }
        FilesAction::Renamed { from, to, .. } => {
            state.with_window_ctx(window_key, |ctx| {
                ctx.window.sub.session_persistence.rename_pinned_note(
                    ctx.workspace.root(),
                    &from,
                    &to,
                );
            });
            rebase_renamed_path(state, &from, &to);
        }
        FilesAction::ToggleStar(rel) => {
            state.with_window_ctx(window_key, |ctx| {
                ctx.window
                    .sub
                    .session_persistence
                    .toggle_pinned_note(ctx.workspace.root(), &rel);
            });
        }
        FilesAction::ShowNotice(msg) => state.toast_info(window_key, msg, tx),
    }
}

/// Dispatches an action emitted by [`FolderBrowserState`].
pub(crate) fn dispatch_folder_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: FolderAction,
    tx: &mut Tx,
) {
    match action {
        FolderAction::OpenFolder(folder) => {
            state.with_window_ctx(window_key, |ctx| {
                ctx.window
                    .sub
                    .folder_browser
                    .open_folder(ctx.workspace, &folder);
            });
        }
        FolderAction::OpenFile { path, preview } => {
            let open_new_window = !preview
                && state.applied_settings(window_key).files.open_location
                    == pica_settings::FileOpenLocation::NewWindow;
            if open_new_window {
                crate::window::open_workspace_window_with_path(state, Some(&path), tx);
                return;
            }
            state.with_window_mut(window_key, |window| {
                let folder = window.sub.folder_browser.folder.clone();
                window.sub.return_origin = Some(ReturnOrigin::Folder { folder });
            });
            let _ = open_workspace_path_interactive(state, window_key, &path, preview, tx);
        }
        FolderAction::NewNoteInFolder(folder) => {
            let dir = (!folder.is_empty())
                .then(|| state.workspace.resolve(&folder).ok())
                .flatten();
            state.with_window_mut(window_key, |window| {
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Files;
                window
                    .sub
                    .files_panel
                    .start_create(crate::files_panel::CreateKind::MarkdownFile, dir);
            });
            tx.focus_when_shown(crate::files_panel::FILES_DIALOG_INPUT_KEY, false);
        }
        FolderAction::ToggleGitIgnored => {
            state.with_window_ctx(window_key, |ctx| {
                let next = !ctx.window.sub.folder_browser.show_gitignored;
                ctx.window
                    .sub
                    .folder_browser
                    .set_show_gitignored(ctx.workspace, next);
            });
        }
    }
}

/// Dispatches an action emitted by [`QuickOpen`].
pub(crate) fn dispatch_quick_open_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: QuickOpenAction,
    tx: &mut Tx,
) {
    state.with_window_mut(window_key, |w| w.sub.quick_open.close());
    match action {
        QuickOpenAction::OpenPath(path) => {
            let _ = open_workspace_path_interactive(state, window_key, &path, false, tx);
        }
        QuickOpenAction::SearchWorkspace(query) => {
            state.with_window_ctx(window_key, |ctx| {
                ctx.window.search_open = true;
                ctx.window.sub.sidebar_collapsed = false;
                ctx.window.sub.sidebar_tab = SidebarTab::Search;
                ctx.window.search_host.search_mut().set_query(query);
                ctx.window.search_host.schedule_search(ctx.workspace);
            });
            tx.focus(crate::workspace_search::SEARCH_FIELD_KEY, false);
        }
    }
}

/// Dispatches an action emitted by [`PdfTabState`].
pub(crate) fn dispatch_pdf_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: PdfAction,
    tx: &mut Tx,
) {
    match action {
        PdfAction::OpenExternalUrl(url) => {
            let _ = tx.open_url(&url);
        }
        PdfAction::CopyText(content) => tx.copy(content),
        PdfAction::InsertPageLink { path, page } => {
            let mut inserted = false;
            if let Some(active_id) = state.active_doc_id(window_key)
                && let Some(from) = state.workspace.document_path(active_id).cloned()
                && from.is_markdown()
                && let Some(link) =
                    pica_workbench::links::relative_pdf_link(&from, &path, page, path.file_name())
            {
                state.route(window_key, |w| {
                    inserted = w.insert_text(&link);
                });
            }
            if inserted {
                state.toast_info(
                    window_key,
                    crate::i18n::tr_fmt!("shell.pdf_link_inserted", page => page),
                    tx,
                );
            } else {
                state.toast_warning(window_key, crate::i18n::tr("shell.pdf_link_no_note"), tx);
            }
        }
        PdfAction::JumpedToPage(_) => mark_session_dirty(state, window_key),
        PdfAction::RetryLoad => {}
    }
}

/// Dispatches an action emitted by [`ResourceTabState`].
pub(crate) fn dispatch_resource_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: ResourceAction,
    tx: &mut Tx,
) {
    match action {
        ResourceAction::BrowseImage(path) => {
            let _ = open_workspace_path(state, window_key, path.as_str(), false, tx);
        }
        ResourceAction::ReopenAsText(path) => {
            if let Err(err) = open_source_text_path(state, window_key, &path, false, tx) {
                state.toast_error(window_key, err.to_string(), tx);
            }
        }
        ResourceAction::OpenExternally(abs) => {
            let _ = tx.open_path(&abs);
        }
        ResourceAction::RevealInFileManager(abs) => {
            let _ = tx.reveal_path(&abs);
        }
        ResourceAction::Retry => {}
    }
}

/// Opens a validated UTF-8 non-Markdown source/text file in the editor in `RawSource` mode,
/// retiring any temporary [`ResourceTabState`] tab created during async classification.
pub(crate) fn open_source_text_path(
    state: &mut WorkbenchState,
    window_key: &str,
    resolved: &WorkspacePath,
    preview: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let abs = state.workspace.absolute(resolved);
    let (target_slot, outgoing_doc) = state
        .with_window(window_key, |window| {
            let slot = window.sub.dock.active_pane;
            let outgoing = match window
                .sub
                .dock
                .panes
                .get(&slot)
                .and_then(|p| p.active_tab())
            {
                Some(PaneTab::Document(out_id)) => Some(*out_id),
                _ => None,
            };
            (slot, outgoing)
        })
        .unwrap_or((crate::dock::PaneSlotId(1), None));
    let id = state
        .route(window_key, |window| {
            window.open_text_document(resolved.as_str())
        })
        .ok_or_else(|| WorkbenchError::Host("unknown window".to_owned()))??;
    if let Some(out_id) = outgoing_doc
        && out_id != id
    {
        capture_outgoing_doc_scroll(state, window_key, target_slot, out_id, tx);
    }
    state.route(window_key, |window| {
        window.set_projection(pica_editor::ProjectionPolicy::RawSource);
    });
    state.with_window_ctx(window_key, |ctx| {
        ctx.window.sub.resource_tabs.remove(resolved);
        for pane in ctx.window.sub.dock.panes.values_mut() {
            pane.close_tab(&PaneTab::Resource(resolved.clone()));
        }
        ctx.window.settings_panel.set_open(false);
        ctx.window.sub.active_surface = ActiveSurface::Document;
        if let Some(pane) = ctx.window.sub.dock.active_mut() {
            pane.open_tab(PaneTab::Document(id), preview, None);
        }
        if !ctx.window.sub.navigating_history {
            ctx.window
                .sub
                .dock
                .history
                .visit(crate::dock::NavPlace::Document {
                    path: resolved.as_str().to_owned(),
                    offset: 0,
                });
        }
        ctx.window
            .sub
            .session_persistence
            .record_recent(abs, RecentKind::File);
        ctx.window
            .sub
            .files_panel
            .follow_active(Some(resolved), ctx.workspace);
        ctx.window
            .sub
            .problems
            .set_active_document(Some(id), ctx.workspace);
        ctx.window.settings_panel.persist_layout(
            ctx.window.sub.sidebar_width,
            ctx.window.sub.sidebar_collapsed,
        );
        ctx.window.sub.sync_visibility(ctx.workspace);
    });
    if outgoing_doc != Some(id) {
        restore_incoming_doc_scroll(state, window_key, target_slot, id, tx);
    }
    tx.focus(crate::view::EDITOR_KEY, false);
    Ok(())
}

/// Opens the anchored code-block language picker for the fenced code block containing
/// the active caret (used by Command Palette `editor.code_block.language`).
pub(crate) fn open_code_lang_popover_at_caret(
    state: &mut WorkbenchState,
    window_key: &str,
    tx: &mut Tx,
) {
    let found = state
        .with_window(window_key, |w| {
            let doc_id = w.pane.tabs().active()?;
            let pid = w.active_pane_id(doc_id)?;
            let doc = state.workspace.document(doc_id)?;
            let pane = doc.pane(pid)?;
            if pane.projection().is_read_only() {
                return None;
            }
            let head = pane.selections().primary().head;
            let block_index = doc.syntax().top_level_index_at(head)?;
            let block_node = doc.syntax().top_level_block(block_index)?;
            let block_start = block_node.range().start.get();
            let mut cur = block_node;
            let mut fence_node = None;
            loop {
                if cur.kind() == pica_markdown::SyntaxKind::FencedCodeBlock {
                    fence_node = Some(cur.clone());
                }
                let next = cur
                    .child_nodes()
                    .find(|c| c.range().start <= head && head <= c.range().end);
                match next {
                    Some(n) => cur = n,
                    None => break,
                }
            }
            let fence = fence_node?;
            let rel_offset = fence.range().start.get().saturating_sub(block_start);
            let current_language = fence
                .child_nodes()
                .find(|c| c.kind() == pica_markdown::SyntaxKind::InfoString)
                .map(|ci| {
                    use pica_buffer::TextSource as _;
                    let raw = doc.text().slice(ci.range());
                    raw.split_whitespace().next().unwrap_or("").to_owned()
                })
                .unwrap_or_default();
            Some((doc_id, block_index, rel_offset, current_language))
        })
        .flatten();
    if let Some((doc_id, block_index, rel_offset, current_language)) = found {
        state.with_window_mut(window_key, |w| {
            w.sub.code_lang_popover = Some(CodeLanguagePopover {
                doc_id,
                block_index,
                rel_offset,
                anchor_key: crate::view::EDITOR_KEY.to_owned(),
                current_language,
                filter: rune::TextEdit::default(),
            });
            tx.focus("code-lang-filter-input", false);
        });
    }
}

/// Toggles the persistent Agent/MCP Read-Only Safety Lock (`settings.mcp.write_mode`),
/// remembering the prior writable mode for instant unlock and syncing `McpServer` live.
pub(crate) fn toggle_agent_read_only(state: &mut WorkbenchState, window_key: &str, tx: &mut Tx) {
    let current = state.applied_settings(window_key).mcp.write_mode;
    let next = if current == pica_settings::McpWriteMode::ReadOnly {
        match state.app.last_writable_mcp_mode {
            pica_settings::McpWriteMode::ReadOnly => pica_settings::McpWriteMode::InlineReview,
            other => other,
        }
    } else {
        state.app.last_writable_mcp_mode = current;
        pica_settings::McpWriteMode::ReadOnly
    };
    state.with_window_mut(window_key, |window| {
        window.settings_panel.set_mcp_write_mode(next);
        let _ = window.settings_panel.save();
    });
    for window in state.windows.values_mut() {
        window.settings_panel.sync_from_session();
    }
    state.workspace.mcp_mut().set_mode(map_write_mode(next));
    let locked = next == pica_settings::McpWriteMode::ReadOnly;
    let toast = if locked {
        crate::i18n::tr("status.agent_ro_enabled_toast")
    } else {
        crate::i18n::tr("status.agent_ro_disabled_toast")
    };
    state.toast_info(window_key, toast, tx);
}
