//! Native/in-window menu snapshots, workspace path opening, and command/panel dispatchers.

#[allow(unused_imports)]
use super::{ipc_save::*, mode_dock::*, poll::*, session_recovery::*, subsystems_dispatch::*, *};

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
        };
    };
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
    crate::menus::MenuSnapshot {
        open_menu: window.sub.open_menu.clone(),
        open_submenu: window.sub.open_submenu.clone(),
        plugins: window.settings_panel.applied_settings().plugins,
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
        sidebar_visible: window.sub.session_mode.is_workspace() && !window.sub.sidebar_collapsed,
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

fn hash_plugin_flags(plugins: &pica_settings::PluginSettings, hasher: &mut impl std::hash::Hasher) {
    use std::hash::Hash as _;
    for desc in pica_workbench::plugins::OFFICIAL_PLUGINS {
        plugins.enabled(desc.id).hash(hasher);
    }
}

/// Computes the zero-allocation native-menu fingerprint directly from borrowed state so
/// `sync_native_menu` avoids cloning `Settings`/`recents` or `format!("{:?}")` on idle ticks.
fn live_menu_signature(state: &WorkbenchState, window_key: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let kb_gen = state.app.keybindings.borrow().generation();
    let locale_epoch = state.app.locale.epoch();
    let target = crate::workbench_chrome::active_action_target(state, window_key);
    let is_ws = state
        .windows
        .get(window_key)
        .is_some_and(|w| w.sub.session_mode.is_workspace());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    window_key.hash(&mut hasher);
    state.has_workspace.hash(&mut hasher);
    is_ws.hash(&mut hasher);
    locale_epoch.hash(&mut hasher);
    kb_gen.hash(&mut hasher);
    if let Some(window) = state.windows.get(window_key) {
        window
            .settings_panel
            .with_applied(|s| hash_plugin_flags(&s.plugins, &mut hasher));
    } else {
        hash_plugin_flags(&pica_settings::PluginSettings::default(), &mut hasher);
    }
    hash_action_target(&target, &mut hasher);
    if let Some(window) = state.windows.get(window_key) {
        let recents = window.sub.session_persistence.app_state.recents();
        recents.len().hash(&mut hasher);
        for recent in recents.iter().take(10) {
            recent.path.hash(&mut hasher);
        }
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
        is_read_only.hash(&mut hasher);
        can_undo.hash(&mut hasher);
        can_redo.hash(&mut hasher);
        window.sub.dock.history.has_previous().hash(&mut hasher);
        window.sub.dock.history.has_next().hash(&mut hasher);
        (!window.sub.dock.closed.is_empty()).hash(&mut hasher);
        window.sub.dock.can_split().hash(&mut hasher);
        (window.sub.dock.pane_count() > 1).hash(&mut hasher);
        (is_ws && !window.sub.sidebar_collapsed).hash(&mut hasher);
    } else {
        0_usize.hash(&mut hasher);
        false.hash(&mut hasher);
        false.hash(&mut hasher);
        false.hash(&mut hasher);
        false.hash(&mut hasher);
        false.hash(&mut hasher);
        false.hash(&mut hasher);
        true.hash(&mut hasher);
        false.hash(&mut hasher);
        true.hash(&mut hasher);
    }
    hasher.finish()
}

/// Computes the menu fingerprint used to deduplicate [`rune::AppHandle::set_menu`] calls.
pub(crate) fn menu_snapshot_signature(
    state: &WorkbenchState,
    window_key: &str,
    snapshot: &crate::menus::MenuSnapshot,
) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let kb_gen = state.app.keybindings.borrow().generation();
    let locale_epoch = state.app.locale.epoch();
    let is_ws = state
        .windows
        .get(window_key)
        .is_some_and(|w| w.sub.session_mode.is_workspace());

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    window_key.hash(&mut hasher);
    state.has_workspace.hash(&mut hasher);
    is_ws.hash(&mut hasher);
    locale_epoch.hash(&mut hasher);
    kb_gen.hash(&mut hasher);
    hash_plugin_flags(&snapshot.plugins, &mut hasher);
    hash_action_target(&snapshot.target, &mut hasher);
    snapshot.recents.len().hash(&mut hasher);
    for recent in snapshot.recents.iter().take(10) {
        recent.path.hash(&mut hasher);
    }
    snapshot.is_read_only.hash(&mut hasher);
    snapshot.can_undo.hash(&mut hasher);
    snapshot.can_redo.hash(&mut hasher);
    snapshot.can_go_back.hash(&mut hasher);
    snapshot.can_go_forward.hash(&mut hasher);
    snapshot.has_closed_tab.hash(&mut hasher);
    snapshot.can_split.hash(&mut hasher);
    snapshot.can_close_pane.hash(&mut hasher);
    snapshot.sidebar_visible.hash(&mut hasher);
    hasher.finish()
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

/// Smart workspace path router: opens directories in Folder Browser, Markdown
/// in the editor, PDFs in `PdfTabState`, and media/other files in `ResourceTabState`.
pub(crate) fn open_workspace_path(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    open_workspace_path_inner(state, window_key, relative, preview, false, true, tx)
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
    open_workspace_path_inner(state, window_key, relative, preview, prefer_async, true, tx)
}

pub(super) fn open_workspace_path_inner(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview: bool,
    prefer_async_markdown: bool,
    reuse_existing_pane: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let resolved = state.workspace.resolve(relative)?;
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.restore_nav_gen = window.sub.restore_nav_gen.wrapping_add(1);
    }
    let abs = state.workspace.absolute(&resolved);
    if abs.is_dir() {
        open_folder_browser(state, window_key, Some(resolved.as_str()));
        return Ok(());
    }
    let applied = state
        .windows
        .get(window_key)
        .map(|w| w.settings_panel.applied_settings())
        .unwrap_or_default();

    if resolved.is_markdown() {
        let already_in_window = state
            .workspace
            .open_documents()
            .find_map(|(doc_id, path)| (path == &resolved).then_some(doc_id))
            .is_some_and(|doc_id| {
                state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.pane.tabs().contains(doc_id))
            });
        match state.workspace.begin_open(&resolved)? {
            OpenStart::Ready(id) => {
                finish_attaching_markdown_doc(
                    state,
                    window_key,
                    id,
                    &resolved,
                    preview,
                    already_in_window,
                    reuse_existing_pane,
                    tx,
                )?;
                return Ok(());
            }
            OpenStart::Load(staged) => {
                let large = staged.byte_len() >= STAGED_OPEN_THRESHOLD_BYTES;
                if large || prefer_async_markdown {
                    if let Some(window) = state.windows.get_mut(window_key) {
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
                            let task_id = tok.id;
                            let cancel =
                                window.sub.staged_open.start(staged, preview, Some(task_id));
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
                    }
                    return Ok(());
                }
                let loaded = staged.load()?;
                let id = state.workspace.finish_open(loaded)?;
                finish_attaching_markdown_doc(
                    state,
                    window_key,
                    id,
                    &resolved,
                    preview,
                    already_in_window,
                    reuse_existing_pane,
                    tx,
                )?;
                return Ok(());
            }
        }
    }

    if resolved.is_pdf() && applied.plugins.enabled(plugin_ids::PDF_READER) {
        let root = state.workspace.root().to_path_buf();
        let pdf_budget = state.app.islands.budget.clone();
        if let Some(window) = state.windows.get_mut(window_key) {
            let tab = PaneTab::Pdf(resolved.clone());
            if reuse_existing_pane
                && let Some(existing_slot) = window.sub.dock.pane_containing(&tab)
            {
                window.sub.dock.active_pane = existing_slot;
            }
            let target_slot = window.sub.dock.active_pane;
            window
                .sub
                .open_pdf_in_slot(target_slot, root, resolved.clone(), &pdf_budget);
            window.settings_panel.set_open(false);
            window.sub.active_surface = ActiveSurface::Pdf(resolved.clone());
            let evicted = window
                .sub
                .dock
                .active_mut()
                .and_then(|pane| pane.open_tab(tab, preview, None));
            if let Some(PaneTab::Pdf(old_pdf)) = evicted {
                window.sub.remove_pdf_tab(target_slot, &old_pdf);
            } else if let Some(PaneTab::Document(old_doc)) = evicted {
                let evicted_pid = window
                    .sub
                    .dock
                    .panes
                    .get(&target_slot)
                    .and_then(|p| p.editor_panes.get(&old_doc).copied());
                if let Some(pid) = evicted_pid {
                    window.sub.mermaid_zoom.remove_pane(old_doc, pid);
                } else {
                    window.sub.mermaid_zoom.remove_document(old_doc);
                }
            }
            if !window.sub.navigating_history {
                window.sub.dock.history.visit(crate::dock::NavPlace::Pdf {
                    path: resolved.as_str().to_owned(),
                    page: 1,
                });
            }
            window
                .sub
                .session_persistence
                .record_recent(abs.clone(), pica_settings::RecentKind::File);
            window.sub.sync_visibility(&mut state.workspace);
        }
        mark_session_dirty(state, window_key);
        return Ok(());
    }

    // Standalone image, audio, video, or unsupported binary resource.
    let root = state.workspace.root().to_path_buf();
    let ws_cfg = *state.workspace.config();
    let media_enabled = applied.plugins.enabled(plugin_ids::MEDIA_PREVIEW);
    if let Some(window) = state.windows.get_mut(window_key) {
        let res_tab = PaneTab::Resource(resolved.clone());
        if reuse_existing_pane
            && let Some(existing_slot) = window.sub.dock.pane_containing(&res_tab)
        {
            window.sub.dock.active_pane = existing_slot;
        }
        let waker = window.sub.waker.clone();
        let tab = window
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
        window.settings_panel.set_open(false);
        window.sub.active_surface = ActiveSurface::Resource(resolved.clone());
        let target_slot = window.sub.dock.active_pane;
        let evicted = window
            .sub
            .dock
            .active_mut()
            .and_then(|pane| pane.open_tab(res_tab, preview, None));
        if let Some(PaneTab::Pdf(old_pdf)) = evicted {
            window.sub.remove_pdf_tab(target_slot, &old_pdf);
        } else if let Some(PaneTab::Document(old_doc)) = evicted {
            let evicted_pid = window
                .sub
                .dock
                .panes
                .get(&target_slot)
                .and_then(|p| p.editor_panes.get(&old_doc).copied());
            if let Some(pid) = evicted_pid {
                window.sub.mermaid_zoom.remove_pane(old_doc, pid);
            } else {
                window.sub.mermaid_zoom.remove_document(old_doc);
            }
        }
        if !window.sub.navigating_history {
            window
                .sub
                .dock
                .history
                .visit(crate::dock::NavPlace::Resource {
                    path: resolved.as_str().to_owned(),
                });
        }
        window
            .sub
            .session_persistence
            .record_recent(abs, pica_settings::RecentKind::File);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
    mark_session_dirty(state, window_key);
    Ok(())
}

/// Opens the Folder Browser surface at `folder` (`None` = workspace root).
pub(crate) fn open_folder_browser(
    state: &mut WorkbenchState,
    window_key: &str,
    folder: Option<&str>,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        window.settings_panel.set_open(false);
        window
            .sub
            .folder_browser
            .open_folder(&state.workspace, folder.unwrap_or(""));
        window.sub.active_surface = ActiveSurface::FolderBrowser;
        window.sub.dock.open_singleton(PaneTab::Folders);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
}

/// Switches the active sidebar tab (expanding sidebar if collapsed).
pub(crate) fn select_sidebar_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    tab: SidebarTab,
    tx: &mut Tx,
) {
    if let Some(window) = state.windows.get_mut(window_key) {
        if window.sub.sidebar_tab == tab && !window.sub.sidebar_collapsed {
            window.sub.sidebar_collapsed = true;
        } else {
            window.sub.sidebar_tab = tab;
            window.sub.sidebar_collapsed = false;
            window.search_open = tab == SidebarTab::Search;
        }
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
    }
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
            let find_input_key = state.windows.get_mut(window_key).and_then(|window| {
                let pdf = window.sub.active_pdf_tab_mut()?;
                pdf.open_find(Some(tx));
                Some(pdf.find_input_key())
            });
            if let Some(find_key) = find_input_key {
                tx.focus_when_shown(find_key, false);
            } else {
                state.route(window_key, |window| window.window.find.open());
                tx.focus(crate::find::QUERY_KEY, false);
            }
        }
        CommandEffect::Quit => crate::window::request_workspace_quit(state, tx),
        CommandEffect::WorkspaceSearch => {
            if !state.has_workspace
                || state
                    .windows
                    .get(window_key)
                    .is_none_or(|w| !w.sub.session_mode.is_workspace())
            {
                return;
            }
            if let Some(window) = state.windows.get_mut(window_key) {
                window.search_open = true;
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Search;
                window.sub.sync_visibility(&mut state.workspace);
            }
            tx.focus(crate::workspace_search::SEARCH_FIELD_KEY, false);
        }
        CommandEffect::Settings => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.settings_panel.set_open(true);
                window.sub.active_surface = ActiveSurface::Settings;
                window.sub.dock.open_singleton(PaneTab::Settings);
                window.sub.sync_visibility(&mut state.workspace);
            }
            crate::window::sync_launcher_window_size(state, window_key, tx);
        }
        CommandEffect::QuickOpen => {
            if !state.has_workspace
                || state
                    .windows
                    .get(window_key)
                    .is_none_or(|w| !w.sub.session_mode.is_workspace())
            {
                return;
            }
            if let Some(window) = state.windows.get_mut(window_key) {
                let recents = window.sub.session_persistence.app_state.recents().to_vec();
                let starred = window
                    .sub
                    .session_persistence
                    .pinned_notes(state.workspace.root())
                    .to_vec();
                window
                    .sub
                    .quick_open
                    .open_with_starred(&state.workspace, &recents, &starred);
            }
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
                        if let Some(w) = host.windows.get_mut(&key) {
                            w.sub.toasts.push_error(msg, tx.clock(), Some(tx));
                        }
                    }
                },
            );
        }
        CommandEffect::NewNote => {
            let is_non_workspace = !state.has_workspace
                || state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| !w.sub.session_mode.is_workspace());
            if is_non_workspace {
                start_quick_note(state, window_key, tx);
            } else {
                if let Some(window) = state.windows.get_mut(window_key) {
                    window.sub.sidebar_collapsed = false;
                    window.sub.sidebar_tab = SidebarTab::Files;
                    window
                        .sub
                        .files_panel
                        .start_create_in_selection(crate::files_panel::CreateKind::MarkdownFile);
                }
                tx.focus_when_shown(crate::files_panel::FILES_DIALOG_INPUT_KEY, false);
            }
        }
        CommandEffect::SplitRight => {
            let source_info = state.windows.get(window_key).map(|w| {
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
            if let Some((active_slot, current_tab, source_proj)) = source_info {
                let new_slot = state.windows.get_mut(window_key).and_then(|w| {
                    w.sub
                        .dock
                        .split_pane(active_slot, rune_kit::DockEdge::Right)
                });
                if let Some(new_slot) = new_slot {
                    if let Some(tab) = current_tab
                        && !tab.is_singleton()
                    {
                        match &tab {
                            PaneTab::Document(doc_id) => {
                                let _ = attach_document_in_slot(
                                    state,
                                    window_key,
                                    new_slot,
                                    *doc_id,
                                    source_proj,
                                );
                            }
                            PaneTab::Pdf(pdf_path) => {
                                let root = state.workspace.root().to_path_buf();
                                let budget = state.app.islands.budget.clone();
                                if let Some(w) = state.windows.get_mut(window_key) {
                                    w.sub.split_pdf_to_slot(
                                        active_slot,
                                        new_slot,
                                        root,
                                        pdf_path.clone(),
                                        &budget,
                                    );
                                }
                            }
                            _ => {}
                        }
                        if let Some(w) = state.windows.get_mut(window_key) {
                            if let Some(pane) = w.sub.dock.panes.get_mut(&new_slot) {
                                pane.open_tab(tab, false, None);
                            }
                            sync_active_surface_from_dock(w);
                            w.sub.sync_visibility(&mut state.workspace);
                        }
                    }
                    mark_session_dirty(state, window_key);
                } else if let Some(w) = state.windows.get_mut(window_key) {
                    w.sub.toasts.push_info(
                        crate::i18n::tr("shell.pane_limit"),
                        tx.clock(),
                        Some(tx),
                    );
                }
            }
        }
        CommandEffect::FocusNextPane => {
            let mut focused_doc = false;
            if let Some(window) = state.windows.get_mut(window_key)
                && window.sub.dock.focus_next_pane()
            {
                sync_active_surface_from_dock(window);
                window.sub.sync_visibility(&mut state.workspace);
                focused_doc = matches!(window.sub.active_surface, ActiveSurface::Document);
            }
            if focused_doc {
                tx.focus(crate::view::EDITOR_KEY, false);
            }
        }
        CommandEffect::ReopenClosedTab => {
            let target = state
                .windows
                .get_mut(window_key)
                .and_then(|w| w.sub.dock.closed.pop_usable(|_| true))
                .map(|closed| closed.target);
            if let Some(target) = target {
                match target {
                    ClosedTabTarget::Path(path) => {
                        let _ = open_workspace_path(state, window_key, &path, false, tx);
                    }
                }
            }
        }
        CommandEffect::ToggleSidebar => {
            if !state.has_workspace {
                return;
            }
            if let Some(window) = state.windows.get_mut(window_key)
                && window.sub.session_mode.is_workspace()
            {
                window.sub.sidebar_collapsed = !window.sub.sidebar_collapsed;
                window
                    .settings_panel
                    .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
                window.sub.sync_visibility(&mut state.workspace);
            }
        }
        CommandEffect::ToggleNotifications => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.notifications.toggle();
            }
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
            if let Some(window) = state.windows.get_mut(window_key) {
                window.status = Some(msg.clone());
                window.status_is_error = false;
                window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            }
        }
        CommandEffect::OpenCodeLanguagePicker => {
            open_code_lang_popover_at_caret(state, window_key, tx);
        }
        CommandEffect::OpenFolders => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                open_folder_browser(state, window_key, None);
            }
        }
        CommandEffect::OpenProblems => {
            if state.has_workspace
                && let Some(window) = state.windows.get_mut(window_key)
                && window.sub.session_mode.is_workspace()
            {
                window.settings_panel.set_open(false);
                window.sub.active_surface = ActiveSurface::Problems;
                window.sub.dock.open_singleton(PaneTab::Problems);
                window.sub.sync_visibility(&mut state.workspace);
            }
        }
        CommandEffect::OpenGlossaryBrowser => {
            if state.has_workspace {
                let root = state.workspace.root().to_path_buf();
                if let Some(window) = state.windows.get_mut(window_key)
                    && window.sub.session_mode.is_workspace()
                {
                    let global_dir = window
                        .settings_panel
                        .applied_settings()
                        .glossary
                        .global_dir_path();
                    window.sub.reload_glossary_now(&root, global_dir.as_deref());
                    window.sub.glossary_browser.open_modal();
                }
            }
        }
        CommandEffect::OpenReview => {
            if state.has_workspace
                && let Some(window) = state.windows.get_mut(window_key)
                && window.sub.session_mode.is_workspace()
            {
                window.settings_panel.set_open(false);
                window.sub.active_surface = ActiveSurface::Review;
                window.sub.dock.open_singleton(PaneTab::Review);
                window.sub.sync_visibility(&mut state.workspace);
            }
        }
        CommandEffect::OpenSync => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                open_backup_section(state, window_key, tx);
            }
        }
        CommandEffect::OpenPublish => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                select_sidebar_tab(state, window_key, SidebarTab::Publish, tx);
            }
        }
        CommandEffect::InsertMedia => {
            open_insert_media_dialog(state, window_key, tx);
        }
        CommandEffect::CollectMedia => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                open_statistics_section(state, window_key, tx);
            }
        }
        CommandEffect::CleanEmptyFolders => {
            if state.has_workspace
                && let Some(window) = state.windows.get_mut(window_key)
                && window.sub.session_mode.is_workspace()
            {
                window.sub.workspace_stats.start_clean_empty_dirs();
            }
        }
        CommandEffect::ExportDocument => open_export_for_active(state, window_key),
        CommandEffect::ExportSite => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                start_site_export(state, window_key, tx);
            }
        }
        CommandEffect::ManageSiteVisibility => {
            if !state.has_workspace
                || state
                    .windows
                    .get(window_key)
                    .is_none_or(|w| !w.sub.session_mode.is_workspace())
            {
                return;
            }
            let root = state.workspace.root().to_path_buf();
            let config = *state.workspace.config();
            if let Some(window) = state.windows.get_mut(window_key)
                && let Err(err) = window.sub.site_visibility.open_async(root, config)
            {
                window.sub.toasts.push_error(err, tx.clock(), Some(tx));
            }
        }
        CommandEffect::PublishSite => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                open_publish_wizard(state, window_key, None);
            }
        }
        CommandEffect::PublishGitHubDocs => {
            if state.has_workspace
                && state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.session_mode.is_workspace())
            {
                start_github_docs_publish(state, window_key);
            }
        }
        CommandEffect::GitHubSignIn => {
            state.app.github.start_sign_in(None);
        }
        CommandEffect::GitHubCreateRepo => {
            if !state.has_workspace
                || state
                    .windows
                    .get(window_key)
                    .is_none_or(|w| !w.sub.session_mode.is_workspace())
            {
                return;
            }
            let root = state.workspace.root().to_path_buf();
            let folder = crate::github_panel::folder_name(&root);
            state.app.github.open_create_repo(root, folder);
        }
        CommandEffect::Feishu(cmd) => dispatch_feishu_command(state, window_key, cmd, None, tx),
    }
}

/// Dispatches native macOS / in-window [`MenuCommand`]s into the active window.
pub(crate) fn dispatch_menu_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: MenuCommand,
    tx: &mut Tx,
) {
    match command {
        MenuCommand::Action(action_id) => {
            dispatch_action_id(state, window_key, action_id, tx);
        }
        MenuCommand::OpenStatistics => {
            open_statistics_section(state, window_key, tx);
        }
        MenuCommand::About => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window
                    .settings_panel
                    .set_active_section(Some(crate::settings_sections::SettingsSection::About));
            }
            dispatch_command_effect(state, window_key, CommandEffect::Settings, tx);
        }
        MenuCommand::Quit => crate::window::request_workspace_quit(state, tx),
        MenuCommand::OpenFolder => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenFolder, tx);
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
                    Ok(Some(file_path)) => {
                        open_recent_path(host, &key, &file_path, tx);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        if let Some(w) = host.windows.get_mut(&key) {
                            w.sub
                                .toasts
                                .push_error(err.to_string(), tx.clock(), Some(tx));
                        }
                    }
                },
            );
        }
        MenuCommand::OpenRecent(path) => {
            open_recent_path(state, window_key, Path::new(&path), tx);
        }
        MenuCommand::ClearRecents => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.session_persistence.clear_recents();
            }
        }
        MenuCommand::NewFile => {
            dispatch_command_effect(state, window_key, CommandEffect::NewNote, tx);
        }
        MenuCommand::Save => {
            save_active_document_with_feedback(state, window_key, tx);
        }
        MenuCommand::SaveAs => {
            open_save_as_dialog(state, window_key, None, tx);
        }
        MenuCommand::PrintDocument => {
            crate::native_export::print_active_surface(state, window_key, tx);
        }
        MenuCommand::RenameEntry => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Files;
                window.sub.files_panel.start_rename_selected();
            }
            tx.focus_when_shown(crate::files_panel::FILES_DIALOG_INPUT_KEY, false);
        }
        MenuCommand::CloseTab => {
            let target = state.windows.get(window_key).and_then(|w| {
                let slot = w.sub.dock.active_pane;
                let tab = w
                    .sub
                    .dock
                    .active_tab()
                    .cloned()
                    .or_else(|| w.pane.tabs().active().map(PaneTab::Document))?;
                Some((slot, tab))
            });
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
        MenuCommand::Paste => {
            tx.request_paste();
        }
        MenuCommand::SelectAll => {
            state.route(window_key, |w| {
                let _ = w.select_all();
            });
        }
        MenuCommand::ToggleBold => {
            state.route(window_key, |w| {
                let _ = w.toggle_inline(pica_editor::commands::InlineFormat::Strong);
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::ToggleItalic => {
            state.route(window_key, |w| {
                let _ = w.toggle_inline(pica_editor::commands::InlineFormat::Emphasis);
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::ToggleCode => {
            state.route(window_key, |w| {
                let _ = w.toggle_inline(pica_editor::commands::InlineFormat::Code);
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::ToggleStrikethrough => {
            state.route(window_key, |w| {
                let _ = w.toggle_inline(pica_editor::commands::InlineFormat::Strikethrough);
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::ToggleHighlight => {
            state.route(window_key, |w| {
                let _ = w.toggle_inline(pica_editor::commands::InlineFormat::Highlight);
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::InsertLink => {
            state.route(window_key, |w| {
                let _ = w.insert_link_template();
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::SetHeadingLevel(level) => {
            state.route(window_key, |w| {
                let _ = w.set_heading_level(level);
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::ToggleUnorderedList => {
            state.route(window_key, |w| {
                let _ = w.toggle_unordered_list();
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::ToggleOrderedList => {
            state.route(window_key, |w| {
                let _ = w.toggle_ordered_list();
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::ToggleTaskList => {
            state.route(window_key, |w| {
                let _ = w.toggle_task_list();
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::ToggleTaskCheckbox => {
            state.route(window_key, |w| {
                let _ = w.toggle_task_at_caret();
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::ToggleBlockquote => {
            state.route(window_key, |w| {
                let _ = w.toggle_blockquote();
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::InsertTable => {
            state.route(window_key, |w| {
                let _ = w.insert_table(2, 3);
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::InsertCodeBlock => {
            state.route(window_key, |w| {
                let _ = w.insert_code_block("");
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::InsertMathBlock => {
            state.route(window_key, |w| {
                let _ = w.insert_math_block();
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::InsertHorizontalRule => {
            state.route(window_key, |w| {
                let _ = w.insert_horizontal_rule();
            });
            tx.focus(crate::view::EDITOR_KEY, false);
        }
        MenuCommand::Find => {
            dispatch_command_effect(state, window_key, CommandEffect::Find, tx);
        }
        MenuCommand::ToggleSidebar => {
            dispatch_command_effect(state, window_key, CommandEffect::ToggleSidebar, tx);
        }
        MenuCommand::QuickOpen => {
            dispatch_command_effect(state, window_key, CommandEffect::QuickOpen, tx);
        }
        MenuCommand::ToggleTheme => {
            if let Some(window) = state.windows.get_mut(window_key) {
                let next = match window.settings_panel.draft().appearance.theme {
                    pica_settings::ThemeSetting::Dark => pica_settings::ThemeSetting::Light,
                    _ => pica_settings::ThemeSetting::Dark,
                };
                window.settings_panel.set_theme(next);
                let _ = window.settings_panel.save();
            }
        }
        MenuCommand::ZoomIn | MenuCommand::ZoomOut | MenuCommand::ZoomReset => {
            let handled_pdf = state.windows.get_mut(window_key).is_some_and(|window| {
                let Some(pdf) = window.sub.active_pdf_tab_mut() else {
                    return false;
                };
                match command {
                    MenuCommand::ZoomIn => pdf.zoom_in(Some(tx)),
                    MenuCommand::ZoomOut => pdf.zoom_out(Some(tx)),
                    _ => pdf.set_zoom(crate::pdf_viewer::PdfZoomMode::FitWidth, Some(tx)),
                }
                true
            });
            if handled_pdf {
                mark_session_dirty(state, window_key);
                return;
            }
            let step = match command {
                MenuCommand::ZoomIn => pica_settings::ZoomStep::In,
                MenuCommand::ZoomOut => pica_settings::ZoomStep::Out,
                _ => pica_settings::ZoomStep::Reset,
            };
            if let Some(window) = state.windows.get_mut(window_key) {
                let current = window.settings_panel.draft().typography.font_size;
                let next = pica_settings::zoomed_font_size(current, step);
                window
                    .settings_panel
                    .number_edit(crate::settings::NumberField::FontSize)
                    .replace_text(format!("{next}"));
                window.settings_panel.preview_draft();
                let _ = window.settings_panel.save();
            }
        }
        MenuCommand::GoBack => {
            let place = state
                .windows
                .get_mut(window_key)
                .and_then(|w| w.sub.dock.history.back(|_| true));
            if let Some(place) = place {
                navigate_to_place(state, window_key, place, tx);
            }
        }
        MenuCommand::GoForward => {
            let place = state
                .windows
                .get_mut(window_key)
                .and_then(|w| w.sub.dock.history.forward(|_| true));
            if let Some(place) = place {
                navigate_to_place(state, window_key, place, tx);
            }
        }
        MenuCommand::SplitRight => {
            dispatch_command_effect(state, window_key, CommandEffect::SplitRight, tx);
        }
        MenuCommand::ClosePane => {
            if let Some(active) = state
                .windows
                .get(window_key)
                .map(|w| w.sub.dock.active_pane)
            {
                close_split_pane_guarded(state, window_key, active, tx);
            }
        }
        MenuCommand::FocusNextPane => {
            dispatch_command_effect(state, window_key, CommandEffect::FocusNextPane, tx);
        }
        MenuCommand::PrevTab => {
            cycle_active_pane_tab(state, window_key, -1, tx);
        }
        MenuCommand::NextTab => {
            cycle_active_pane_tab(state, window_key, 1, tx);
        }
        MenuCommand::ReopenClosedTab => {
            dispatch_command_effect(state, window_key, CommandEffect::ReopenClosedTab, tx);
        }
        MenuCommand::ToggleNotifications => {
            dispatch_command_effect(state, window_key, CommandEffect::ToggleNotifications, tx);
        }
    }
}

pub(super) fn navigate_to_place(
    state: &mut WorkbenchState,
    window_key: &str,
    place: crate::dock::NavPlace,
    tx: &mut Tx,
) {
    use crate::dock::NavPlace;
    if let Some(w) = state.windows.get_mut(window_key) {
        w.sub.navigating_history = true;
    }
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
                && let Some(window) = state.windows.get_mut(window_key)
                && let Some(pdf) = window.sub.pdf_tab_mut(window.sub.dock.active_pane, &rel)
            {
                let _ = pdf.jump_to_page_tx(page, tx);
            }
        }
        NavPlace::Resource { path } => {
            let _ = open_workspace_path(state, window_key, &path, false, tx);
        }
    }
    if let Some(w) = state.windows.get_mut(window_key) {
        w.sub.navigating_history = false;
    }
}

/// Dispatches any registered product action ID from `pica_workbench::actions`.
pub(crate) fn dispatch_action_id(
    state: &mut WorkbenchState,
    window_key: &str,
    action_id: &str,
    tx: &mut Tx,
) {
    use pica_workbench::actions;
    match action_id {
        actions::OPEN_SETTINGS_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::Settings, tx);
        }
        actions::NEW_WINDOW_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::NewWindow, tx);
        }
        actions::SHOW_COMMAND_PALETTE_ID => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.palette.open();
            }
            tx.focus(crate::commands::QUERY_KEY, false);
        }
        actions::WORKSPACE_SEARCH_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::WorkspaceSearch, tx);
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
            let mut inside_table = false;
            if let Some(window) = state.windows.get_mut(window_key) {
                if let Some(id) = window.active_document_id()
                    && let Some(pane_id) = window.active_pane_id(id)
                    && let Some(doc) = state.workspace.document(id)
                    && let Some(pane) = doc.pane(pane_id)
                {
                    window.sub.table_menu.sync_from_pane(doc, pane);
                }
                if let (Some(range), Some(cell)) = (
                    window.sub.table_menu.table_range.clone(),
                    window.sub.table_menu.active_cell,
                ) {
                    window.sub.table_menu.toggle_for(range, cell);
                    inside_table = true;
                } else {
                    window.sub.table_menu.close();
                }
            }
            if !inside_table && let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_info(
                    crate::i18n::tr("table.current_scope"),
                    tx.clock(),
                    Some(tx),
                );
            }
        }
        actions::INSERT_MEDIA_ID => {
            open_insert_media_dialog(state, window_key, tx);
        }
        actions::EXPORT_DOCUMENT_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::ExportDocument, tx);
        }
        actions::SITE_TOGGLE_VISIBILITY_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::ManageSiteVisibility, tx);
        }
        actions::SITE_PUBLISH_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::PublishSite, tx);
        }
        actions::SITE_PUBLISH_GITHUB_DOCS_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::PublishGitHubDocs, tx);
        }
        actions::GITHUB_SIGN_IN_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::GitHubSignIn, tx);
        }
        actions::GITHUB_SIGN_OUT_ID => {
            state.app.github.sign_out();
        }
        actions::GITHUB_CREATE_REPOSITORY_ID => {
            dispatch_command_effect(state, window_key, CommandEffect::GitHubCreateRepo, tx);
        }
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
            let open_new_window = state.windows.get(window_key).is_some_and(|w| {
                w.settings_panel.applied_settings().files.open_location
                    == pica_settings::FileOpenLocation::NewWindow
            });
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
            if let Some(window) = state.windows.get_mut(window_key) {
                let active = window.sub.dock.active_pane;
                let _ = window
                    .sub
                    .dock
                    .split_pane(active, rune_kit::DockEdge::Right);
            }
            let prefer_async = !state.isolated && !rune::is_headless();
            let _ =
                open_workspace_path_inner(state, window_key, &path, false, prefer_async, false, tx);
        }
        FilesAction::OpenNewWindow(path) => {
            crate::window::open_workspace_window_with_path(state, Some(&path), tx);
        }
        FilesAction::PlayMedia(path) => {
            if open_workspace_path(state, window_key, &path, false, tx).is_ok()
                && let Ok(rel) = state.workspace.resolve(&path)
                && let Some(window) = state.windows.get_mut(window_key)
                && let Some(tab) = window.sub.resource_tabs.get_mut(&rel)
            {
                tab.start_playback();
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
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.workspace_stats.start_clean_empty_dirs();
            }
        }
        FilesAction::PublishSite => open_publish_wizard(state, window_key, None),
        FilesAction::PublishGitHubDocs => start_github_docs_publish(state, window_key),
        FilesAction::ToggleSiteVisibility(_) | FilesAction::FilesMutated => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.folder_browser.refresh(&state.workspace);
                let root = state.workspace.root().to_path_buf();
                let stale: Vec<String> = window
                    .sub
                    .session_persistence
                    .pinned_notes(&root)
                    .iter()
                    .filter(|rel| !root.join(rel).exists())
                    .cloned()
                    .collect();
                for rel in stale {
                    window
                        .sub
                        .session_persistence
                        .remove_pinned_note(&root, &rel);
                }
            }
        }
        FilesAction::FeishuAction(action_id, target) => {
            if let Some(cmd) = FeishuCommand::from_id(action_id) {
                let target_path = target.and_then(|t| state.workspace.resolve(&t).ok());
                dispatch_feishu_command(state, window_key, cmd, target_path, tx);
            }
        }
        FilesAction::GitIgnoreVisibilityChanged(show) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.session_persistence.show_gitignored = show;
                window
                    .sub
                    .folder_browser
                    .set_show_gitignored(&state.workspace, show);
            }
            mark_session_dirty(state, window_key);
        }
        FilesAction::Renamed { from, to, .. } => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.session_persistence.rename_pinned_note(
                    state.workspace.root(),
                    &from,
                    &to,
                );
            }
            rebase_renamed_path(state, &from, &to);
        }
        FilesAction::ToggleStar(rel) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window
                    .sub
                    .session_persistence
                    .toggle_pinned_note(state.workspace.root(), &rel);
            }
        }
        FilesAction::ShowNotice(msg) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
            }
        }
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
            if let Some(window) = state.windows.get_mut(window_key) {
                window
                    .sub
                    .folder_browser
                    .open_folder(&state.workspace, &folder);
            }
        }
        FolderAction::OpenFile { path, preview } => {
            let open_new_window = !preview
                && state.windows.get(window_key).is_some_and(|w| {
                    w.settings_panel.applied_settings().files.open_location
                        == pica_settings::FileOpenLocation::NewWindow
                });
            if open_new_window {
                crate::window::open_workspace_window_with_path(state, Some(&path), tx);
                return;
            }
            let folder = state
                .windows
                .get(window_key)
                .map(|w| w.sub.folder_browser.folder.clone())
                .unwrap_or_default();
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.return_origin = Some(ReturnOrigin::Folder { folder });
            }
            let _ = open_workspace_path_interactive(state, window_key, &path, preview, tx);
        }
        FolderAction::NewNoteInFolder(folder) => {
            let dir = (!folder.is_empty())
                .then(|| state.workspace.resolve(&folder).ok())
                .flatten();
            if let Some(window) = state.windows.get_mut(window_key) {
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Files;
                window
                    .sub
                    .files_panel
                    .start_create(crate::files_panel::CreateKind::MarkdownFile, dir);
            }
            tx.focus_when_shown(crate::files_panel::FILES_DIALOG_INPUT_KEY, false);
        }
        FolderAction::ToggleGitIgnored => {
            if let Some(window) = state.windows.get_mut(window_key) {
                let next = !window.sub.folder_browser.show_gitignored;
                window
                    .sub
                    .folder_browser
                    .set_show_gitignored(&state.workspace, next);
            }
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
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.quick_open.close();
    }
    match action {
        QuickOpenAction::OpenPath(path) => {
            let _ = open_workspace_path_interactive(state, window_key, &path, false, tx);
        }
        QuickOpenAction::SearchWorkspace(query) => {
            if let Some(window) = state.windows.get_mut(window_key) {
                window.search_open = true;
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Search;
                window.search_host.search_mut().set_query(query);
                window.search_host.schedule_search(&state.workspace);
            }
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
        PdfAction::CopyText(content) => {
            tx.copy(content);
        }
        PdfAction::InsertPageLink { path, page } => {
            let mut inserted = false;
            if let Some(active_id) = state
                .windows
                .get(window_key)
                .and_then(|w| w.pane.tabs().active())
                && let Some(from) = state.workspace.document_path(active_id).cloned()
                && from.is_markdown()
            {
                let name = path.file_name();
                if let Some(link) =
                    pica_workbench::links::relative_pdf_link(&from, &path, page, name)
                {
                    state.route(window_key, |w| {
                        inserted = w.insert_text(&link);
                    });
                }
            }
            if let Some(window) = state.windows.get_mut(window_key) {
                if inserted {
                    let msg = crate::i18n::tr_fmt!("shell.pdf_link_inserted", page => page);
                    window.sub.toasts.push_info(msg, tx.clock(), Some(tx));
                } else {
                    window.sub.toasts.push_warning(
                        crate::i18n::tr("shell.pdf_link_no_note"),
                        tx.clock(),
                        Some(tx),
                    );
                }
            }
        }
        PdfAction::JumpedToPage(_) => {
            mark_session_dirty(state, window_key);
        }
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
            if let Err(err) = open_source_text_path(state, window_key, &path, false, tx)
                && let Some(w) = state.windows.get_mut(window_key)
            {
                w.sub
                    .toasts
                    .push_error(err.to_string(), tx.clock(), Some(tx));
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
    let id = state
        .route(window_key, |window| {
            window.open_text_document(resolved.as_str())
        })
        .ok_or_else(|| WorkbenchError::Host("unknown window".to_owned()))??;
    state.route(window_key, |window| {
        window.set_projection(pica_editor::ProjectionPolicy::RawSource);
    });
    if let Some(window) = state.windows.get_mut(window_key) {
        window.sub.resource_tabs.remove(resolved);
        for pane in window.sub.dock.panes.values_mut() {
            pane.close_tab(&PaneTab::Resource(resolved.clone()));
        }
        window.settings_panel.set_open(false);
        window.sub.active_surface = ActiveSurface::Document;
        if let Some(pane) = window.sub.dock.active_mut() {
            pane.open_tab(PaneTab::Document(id), preview, None);
        }
        if !window.sub.navigating_history {
            window
                .sub
                .dock
                .history
                .visit(crate::dock::NavPlace::Document {
                    path: resolved.as_str().to_owned(),
                    offset: 0,
                });
        }
        window
            .sub
            .session_persistence
            .record_recent(abs, pica_settings::RecentKind::File);
        window
            .sub
            .files_panel
            .follow_active(Some(resolved), &state.workspace);
        window
            .sub
            .problems
            .set_active_document(Some(id), &state.workspace);
        window
            .settings_panel
            .persist_layout(window.sub.sidebar_width, window.sub.sidebar_collapsed);
        window.sub.sync_visibility(&mut state.workspace);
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
    let found = state.windows.get(window_key).and_then(|w| {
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
        // Walk down to the innermost FencedCodeBlock covering `head`.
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
    });
    if let Some((doc_id, block_index, rel_offset, current_language)) = found
        && let Some(w) = state.windows.get_mut(window_key)
    {
        w.sub.code_lang_popover = Some(CodeLanguagePopover {
            doc_id,
            block_index,
            rel_offset,
            anchor_key: crate::view::EDITOR_KEY.to_owned(),
            current_language,
            filter: rune::TextEdit::default(),
        });
        tx.focus("code-lang-filter-input", false);
    }
}
