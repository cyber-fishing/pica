//! Workspace path routing, surface switching, Back/Forward history, and caret popovers.

use pica_buffer::TextSource as _;
use pica_settings::RecentKind;
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::WorkspacePath;
use rune::Tx;

use crate::dock::{NavPlace, PaneTab};
use crate::folders::FolderViewMode;
use crate::resource_viewer::ResourceTabState;
use crate::state::{WorkbenchError, WorkbenchState};
use crate::workbench_host::{
    ActiveSurface, CodeLanguagePopover, SidebarTab, capture_outgoing_doc_scroll,
    mark_session_dirty, preview, source_text,
};

/// Smart workspace path router: opens directories in Folder Browser, Markdown
/// in the editor, PDFs in `PdfTabState`, and media/other files in `ResourceTabState`.
pub(crate) fn open_workspace_path(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview_mode: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    open_workspace_path_inner(
        state,
        window_key,
        relative,
        preview_mode,
        false,
        true,
        true,
        tx,
    )
}

/// Interactive variant of [`open_workspace_path`] that loads uncached Markdown files
/// off the main thread (`StagedOpenHost`) when running interactively so `on_press`
/// handlers never block on filesystem reads.
pub(crate) fn open_workspace_path_interactive(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview_mode: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let prefer_async = !state.isolated && !rune::is_headless();
    open_workspace_path_inner(
        state,
        window_key,
        relative,
        preview_mode,
        prefer_async,
        true,
        true,
        tx,
    )
}

#[allow(clippy::too_many_arguments)]
pub(in crate::workbench_host) fn open_workspace_path_inner(
    state: &mut WorkbenchState,
    window_key: &str,
    relative: &str,
    preview_mode: bool,
    prefer_async_markdown: bool,
    reuse_existing_pane: bool,
    restore_scroll: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    let resolved = state.workspace.resolve(relative)?;
    if state
        .windows
        .get(window_key)
        .is_some_and(|w| !w.sub.navigating_history)
    {
        record_current_nav_place(state, window_key);
    }
    state.with_window_mut(window_key, |w| {
        w.sub.begin_navigation();
    });
    let abs = state.workspace.absolute(&resolved);
    if abs.is_dir() {
        open_folder_browser_mode(
            state,
            window_key,
            Some(resolved.as_str()),
            None,
            None,
            true,
            tx,
        );
        return Ok(());
    }
    let applied = state.applied_settings(window_key);

    if resolved.is_markdown()
        || state
            .workspace
            .open_documents()
            .any(|(_, path)| path == &resolved)
    {
        return source_text::open_known_text(
            state,
            window_key,
            &resolved,
            preview_mode,
            prefer_async_markdown,
            reuse_existing_pane,
            restore_scroll,
            tx,
        );
    }

    let pdf = resolved.is_pdf() && applied.plugins.enabled(plugin_ids::PDF_READER);
    let tab = if pdf {
        PaneTab::Pdf(resolved.clone())
    } else {
        PaneTab::Resource(resolved.clone())
    };
    let target_slot = state
        .with_window_ctx(window_key, |ctx| {
            if reuse_existing_pane && let Some(slot) = ctx.window.sub.dock.pane_containing(&tab) {
                ctx.window
                    .focus_dock_slot(ctx.workspace, &mut ctx.app.save_flow, slot, tx);
            }
            ctx.window.sub.dock.active_pane
        })
        .ok_or_else(|| WorkbenchError::Host("unknown window".to_owned()))?;
    if let Some(PaneTab::Document(id)) = state
        .windows
        .get(window_key)
        .and_then(|w| w.sub.dock.active_tab())
    {
        capture_outgoing_doc_scroll(state, window_key, target_slot, *id, tx);
    }
    preview::open_tab(state, window_key, target_slot, tab, preview_mode);

    if pdf {
        let root = state.workspace.root().to_path_buf();
        let pdf_budget = state.app.islands.budget.clone();
        let pdf_focus_key = state.with_window_ctx(window_key, |ctx| {
            ctx.window
                .sub
                .open_pdf_in_slot(target_slot, root, resolved.clone(), &pdf_budget);
            ctx.window.settings_panel.set_open(false);
            ctx.transition_surface(ActiveSurface::Pdf(resolved.clone()));
            if !ctx.window.sub.navigating_history {
                ctx.window.sub.dock.history.visit(NavPlace::Pdf {
                    path: resolved.as_str().to_owned(),
                    page: 1,
                });
            }
            ctx.window
                .sub
                .session_persistence
                .record_recent(abs.clone(), RecentKind::File);
            ctx.window.sub.sync_visibility(ctx.workspace);
            ctx.window.sub.pdf_tab(target_slot, &resolved).map_or_else(
                || crate::pdf_viewer::PDF_ROOT_KEY.to_owned(),
                crate::pdf_viewer::PdfTabState::root_key,
            )
        });
        if !preview_mode && let Some(focus_key) = pdf_focus_key {
            tx.focus_when_shown(focus_key, false);
        }
        mark_session_dirty(state, window_key);
        return Ok(());
    }

    // Standalone image, audio, video, or unsupported binary resource.
    let root = state.workspace.root().to_path_buf();
    let ws_cfg = *state.workspace.config();
    let media_enabled = applied.plugins.enabled(plugin_ids::MEDIA_PREVIEW);
    let res_focus_key = state.with_window_ctx(window_key, |ctx| {
        let waker = ctx.window.sub.waker.clone();
        let tab = ctx
            .window
            .sub
            .resource_tabs
            .entry((target_slot, resolved.clone()))
            .or_insert_with(|| {
                let mut t = ResourceTabState::open_with_waker(
                    root,
                    ws_cfg,
                    resolved.clone(),
                    media_enabled,
                    true,
                    waker,
                );
                t.set_pane_key(Some(target_slot.key()));
                t
            });
        tab.set_pane_key(Some(target_slot.key()));
        tab.set_media_preview_enabled(media_enabled);
        ctx.window.settings_panel.set_open(false);
        ctx.transition_surface(ActiveSurface::Resource(resolved.clone()));
        if !ctx.window.sub.navigating_history {
            ctx.window.sub.dock.history.visit(NavPlace::Resource {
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
        format!(
            "{}{}",
            ctx.window.pane_key_prefix(Some(target_slot)),
            crate::resource_viewer::RESOURCE_VIEWER_KEY
        )
    });
    if !preview_mode && let Some(focus_key) = res_focus_key {
        tx.focus_when_shown(focus_key, false);
    }
    mark_session_dirty(state, window_key);
    Ok(())
}

pub(in crate::workbench_host) fn open_singleton_surface(
    state: &mut WorkbenchState,
    window_key: &str,
    surface: ActiveSurface,
    tab: PaneTab,
    settings_open: bool,
) {
    state.with_window_ctx(window_key, |ctx| {
        ctx.enter_singleton_surface(surface, tab, settings_open);
    });
}

/// Opens the batch Agent Review Center overview surface directly, bypassing the
/// single-file inline-review shortcut when the user wants the multi-file overview.
pub(crate) fn open_review_center_overview(state: &mut WorkbenchState, window_key: &str) {
    open_singleton_surface(
        state,
        window_key,
        ActiveSurface::Review,
        PaneTab::Review,
        false,
    );
}

/// Updates the current [`NavPlace`] entry in `dock.history` with the live caret
/// offset / PDF page / Folder Browser place before navigating away so
/// Back/Forward restores exact reading & editing state (#544).
pub(in crate::workbench_host) fn record_current_nav_place(
    state: &mut WorkbenchState,
    window_key: &str,
) {
    state.with_window_ctx(window_key, |ctx| {
        let place = match &ctx.window.sub.active_surface {
            ActiveSurface::Document => ctx.window.active_document_id().and_then(|id| {
                let path = ctx.workspace.document_path(id)?.as_str().to_owned();
                let offset = ctx
                    .window
                    .active_pane_id(id)
                    .and_then(|pid| ctx.workspace.document(id)?.pane(pid))
                    .map_or(0, |p| p.selections().primary().head.get());
                Some(NavPlace::Document { path, offset })
            }),
            ActiveSurface::Pdf(path) => {
                let page = ctx
                    .window
                    .sub
                    .pdf_tab(ctx.window.sub.dock.active_pane, path)
                    .map_or(1, crate::pdf_viewer::PdfTabState::current_page);
                Some(NavPlace::Pdf {
                    path: path.as_str().to_owned(),
                    page,
                })
            }
            ActiveSurface::Resource(path) => Some(NavPlace::Resource {
                path: path.as_str().to_owned(),
            }),
            ActiveSurface::FolderBrowser => {
                ctx.window.sub.folder_browser.save_current_place();
                Some(NavPlace::Folder {
                    folder: ctx.window.sub.folder_browser.folder.clone(),
                })
            }
            _ => None,
        };
        if let Some(place) = place {
            let matches_current = match (ctx.window.sub.dock.history.current(), &place) {
                (None, _) => true,
                (Some(NavPlace::Document { path: a, .. }), NavPlace::Document { path: b, .. }) => {
                    a == b
                }
                (Some(NavPlace::Pdf { path: a, .. }), NavPlace::Pdf { path: b, .. }) => a == b,
                (Some(NavPlace::Resource { path: a }), NavPlace::Resource { path: b }) => a == b,
                (Some(NavPlace::Folder { folder: a }), NavPlace::Folder { folder: b }) => a == b,
                _ => false,
            };
            if matches_current {
                ctx.window.sub.dock.history.update_current(place);
            }
        }
    });
}

/// Opens the Folder Browser surface at `folder` (`None` = workspace root),
/// optionally forcing a view mode (e.g. explicit Gallery entry, #543),
/// preferring an initial entry selection, syncing visible sidebar scope, and
/// recording/restoring Back/Forward navigation history and scroll (#544).
pub(crate) fn open_folder_browser_mode(
    state: &mut WorkbenchState,
    window_key: &str,
    folder: Option<&str>,
    force_mode: Option<FolderViewMode>,
    select_path: Option<&str>,
    sync_sidebar: bool,
    tx: &mut Tx,
) {
    let target_str = folder.unwrap_or("");
    let navigating_history = state
        .windows
        .get(window_key)
        .is_some_and(|w| w.sub.navigating_history);
    if !navigating_history {
        record_current_nav_place(state, window_key);
    }
    let outgoing = state.windows.get(window_key).and_then(|w| {
        let slot = w
            .sub
            .dock
            .pane_containing(&PaneTab::Folders)
            .unwrap_or(w.sub.dock.active_pane);
        match w.sub.dock.panes.get(&slot).and_then(|p| p.active_tab()) {
            Some(PaneTab::Document(id)) => Some((slot, *id)),
            _ => None,
        }
    });
    if let Some((slot, doc_id)) = outgoing {
        capture_outgoing_doc_scroll(state, window_key, slot, doc_id, tx);
    }
    let scroll_restore = state.with_window_ctx(window_key, |ctx| {
        ctx.window.settings_panel.set_open(false);
        ctx.window.sub.folder_browser.open_folder_with_mode(
            ctx.workspace,
            target_str,
            force_mode,
            select_path,
        );
        let normalized = ctx.window.sub.folder_browser.folder.clone();
        ctx.transition_surface(ActiveSurface::FolderBrowser);
        ctx.window.sub.open_tool(PaneTab::Folders);
        ctx.window.sub.return_origin = None;
        if !ctx.window.sub.navigating_history {
            ctx.window.sub.dock.history.visit(NavPlace::Folder {
                folder: normalized.clone(),
            });
        }
        if sync_sidebar && !ctx.window.sub.sidebar_collapsed {
            let target_ws = (!normalized.is_empty())
                .then(|| ctx.workspace.resolve(&normalized).ok())
                .flatten();
            ctx.window
                .sub
                .files_panel
                .sync_active_folder(target_ws.as_ref(), ctx.workspace);
        }
        ctx.window.settings_panel.persist_layout(
            ctx.window.sub.sidebar_width,
            ctx.window.sub.sidebar_collapsed,
        );
        ctx.window.sub.sync_visibility(ctx.workspace);
        let pending_scroll = ctx.window.sub.folder_browser.take_pending_scroll_restore();
        let reveal_selected = select_path
            .is_some()
            .then(|| {
                ctx.window
                    .sub
                    .folder_browser
                    .selected_path()
                    .map(str::to_owned)
            })
            .flatten();
        (pending_scroll, reveal_selected)
    });
    tx.focus_when_shown(crate::folders::FOLDER_BROWSER_KEY, false);
    if let Some((pending_scroll, reveal_selected)) = scroll_restore {
        if let Some(sel) = reveal_selected {
            tx.scroll_into_view(crate::folders::entry_key(&sel));
        } else if let Some((scroll_key, y)) = pending_scroll {
            tx.scroll_to_instant(scroll_key, 0.0, y);
        }
    }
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

pub(in crate::workbench_host) fn navigate_to_place(
    state: &mut WorkbenchState,
    window_key: &str,
    place: NavPlace,
    tx: &mut Tx,
) {
    state.with_window_mut(window_key, |w| w.sub.navigating_history = true);
    match place {
        NavPlace::Document { path, offset } => {
            let _ = source_text::revisit(state, window_key, &path, offset, tx);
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
        NavPlace::Folder { folder } => {
            open_folder_browser_mode(state, window_key, Some(&folder), None, None, true, tx);
        }
    }
    state.with_window_mut(window_key, |w| w.sub.navigating_history = false);
}

/// Opens known text, including a recovery target, using staged I/O for
/// large documents. New resource tabs instead reuse their classifier result.
pub(crate) fn open_source_text_path(
    state: &mut WorkbenchState,
    window_key: &str,
    resolved: &WorkspacePath,
    preview_mode: bool,
    tx: &mut Tx,
) -> Result<(), WorkbenchError> {
    state.with_window_mut(window_key, |w| w.sub.begin_navigation());
    source_text::open_known_text(
        state,
        window_key,
        resolved,
        preview_mode,
        !state.isolated && !rune::is_headless(),
        true,
        true,
        tx,
    )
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
                    let raw = doc.text().slice(ci.range());
                    raw.split_whitespace().next().unwrap_or("").to_owned()
                })
                .unwrap_or_default();
            Some((doc_id, block_index, rel_offset, current_language))
        })
        .flatten();
    if let Some((doc_id, block_index, rel_offset, current_language)) = found {
        state.with_window_ctx(window_key, |ctx| {
            ctx.prepare_overlay_mount(ctx.window.sub.code_lang_popover.is_some(), Some(tx));
            ctx.window.sub.code_lang_popover = Some(CodeLanguagePopover {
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
