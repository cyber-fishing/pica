//! Independent split `PaneId` allocation, guarded tab/pane close flows, tab cycling/reordering,
//! rename path rebasing, and tracked background task synchronization.

use std::path::PathBuf;
use std::time::Instant;

use pica_workbench::tasks::{
    Completion, Phase as TaskPhase, Scope as TaskScope, TaskKind, TaskToken,
};
use pica_workspace::{DocumentId, WorkspacePath};
use rune::Tx;

use super::session_modes::open_recent_path;
use crate::dock::{DockPane, PaneSlotId, PaneTab};
use crate::export_panel::ExportTarget;
use crate::state::{WindowHost as _, WorkbenchError, WorkbenchState};
use crate::status_chrome::TaskCenterHost;
use crate::workbench_host::comparison;
use crate::workbench_host::session_recovery::{
    capture_closed_tab, close_pane_tab, projection_from_view_mode, release_document,
    sync_active_surface_from_dock,
};
use crate::workbench_host::{
    ActiveSurface, PendingDirtyAction, TabContextMenuState, activate_pane_tab, mark_session_dirty,
    request_dirty_guarded_action,
};

/// Ensures `doc_id` has an independent [`pica_editor::PaneId`] attached inside `slot`.
pub(crate) fn attach_document_in_slot(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: PaneSlotId,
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

    state.route(window_key, |w| w.initialize_body_caret(doc_id, pane_id));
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
pub(in crate::workbench_host) fn is_document_last_pane_if_slot_closed(
    state: &WorkbenchState,
    window_key: &str,
    slot: PaneSlotId,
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
    slot: PaneSlotId,
    tab: &PaneTab,
    tx: &mut Tx,
) {
    if state.windows.get(window_key).is_some_and(|w| {
        w.comparison_pair().is_some_and(|pair| pair.peer == slot)
            && w.sub
                .dock
                .panes
                .get(&slot)
                .is_some_and(|p| p.tab_count() == 1 && p.is_preview(tab))
    }) {
        comparison::end(state, window_key, tx);
        return;
    }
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
    slot: PaneSlotId,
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
    slot: PaneSlotId,
    tx: &mut Tx,
) {
    if state
        .windows
        .get(window_key)
        .and_then(|w| w.comparison_pair())
        .is_some_and(|pair| pair.peer == slot)
    {
        comparison::end(state, window_key, tx);
        return;
    }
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

/// Replacing an untouched preview can never force a discard and must not
/// displace a deliberately closed tab from the reopen stack.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::workbench_host) enum DocumentClose {
    User { force: bool },
    ReplacePreview,
}

/// Closes `doc_id` inside `slot` only: if another split pane in the same window still displays
/// `doc_id`, detaches only `slot`'s `PaneId` and leaves the other split pane untouched.
pub(in crate::workbench_host) fn close_document_in_slot(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: PaneSlotId,
    doc_id: DocumentId,
    reason: DocumentClose,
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
        let closed = (reason != DocumentClose::ReplacePreview)
            .then(|| capture_closed_tab(state, window_key, slot, &PaneTab::Document(doc_id)))
            .flatten();
        let removed_pid = state
            .with_window_ctx(window_key, |ctx| {
                let removed = ctx.window.sub.dock.panes.get_mut(&slot).and_then(|p| {
                    p.close_tab(&PaneTab::Document(doc_id));
                    p.editor_panes.remove(&doc_id)
                });
                if ctx.window.pane.pane(doc_id) == removed {
                    ctx.window.pane.replace_pane_id(doc_id, surviving_pid);
                }
                if let Some(pid) = removed {
                    ctx.window
                        .snapshot_cache
                        .borrow_mut()
                        .remove(&(doc_id, pid));
                    ctx.window.sub.expanded_frontmatter.remove(&(doc_id, pid));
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
                if let Some(closed) = closed {
                    ctx.window.sub.dock.closed.push(closed);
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
        release_document(state, window_key, doc_id, slot, reason);
    }
}

pub(in crate::workbench_host) fn close_tab_in_slot_unchecked(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: PaneSlotId,
    tab: &PaneTab,
    force: bool,
) {
    match tab {
        PaneTab::Document(id) => {
            close_document_in_slot(state, window_key, slot, *id, DocumentClose::User { force })
        }
        _ => {
            close_pane_tab(state, window_key, slot, tab);
            state.with_window_ctx(window_key, |ctx| {
                ctx.window.sub.sync_visibility(ctx.workspace);
            });
        }
    }
}

pub(in crate::workbench_host) fn close_split_pane_unchecked(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: PaneSlotId,
    force: bool,
) {
    let tabs: Vec<PaneTab> = state
        .with_window(window_key, |w| {
            w.sub.dock.panes.get(&slot).map(DockPane::all_tabs)
        })
        .flatten()
        .unwrap_or_default();
    for tab in tabs {
        close_tab_in_slot_unchecked(state, window_key, slot, &tab, force);
    }
    state.with_window_ctx(window_key, |ctx| {
        if ctx.window.sub.dock.close_pane(slot).is_some() {
            if let Some(pair) = ctx.window.comparison
                && (slot == pair.peer || slot == pair.source)
            {
                // Closing a comparison should return to its source even when the
                // workspace already had other unrelated splits.
                ctx.window.comparison = None;
                if slot == pair.peer && ctx.window.sub.dock.panes.contains_key(&pair.source) {
                    ctx.window.sub.dock.active_pane = pair.source;
                }
            }
            ctx.window.sub.remove_pdf_slot(slot);
            ctx.window.sub.remove_resource_slot(slot);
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
    _persist_layout: bool,
    tx: &mut Tx,
    pick: impl FnOnce(&DockPane) -> Option<PaneTab>,
) {
    let target = state.windows.get(window_key).and_then(|w| {
        let slot = w.sub.dock.active_pane;
        let pane = w.sub.dock.panes.get(&slot)?;
        let next = pick(pane)?;
        (pane.active_tab() != Some(&next)).then_some((slot, next))
    });
    if let Some((slot, tab)) = target {
        activate_pane_tab(state, window_key, slot, &tab, tx);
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
    switch_active_pane_tab(state, window_key, false, tx, |p| {
        let tabs = p.ordered_tabs();
        if tabs.is_empty() || digit == 0 {
            return None;
        }
        let idx = if digit == 9 {
            tabs.len() - 1
        } else {
            usize::from(digit - 1)
        };
        tabs.get(idx).map(|(_, tab)| (*tab).clone())
    });
}

/// Cycles `PrevTab` (`-1`) or `NextTab` (`+1`) across ALL tab kinds in the focused split pane.
pub(crate) fn cycle_active_pane_tab(
    state: &mut WorkbenchState,
    window_key: &str,
    delta: isize,
    tx: &mut Tx,
) {
    switch_active_pane_tab(state, window_key, true, tx, |p| {
        let tabs = p.ordered_tabs();
        if tabs.len() <= 1 {
            return None;
        }
        let cur = p
            .active_tab()
            .and_then(|active| tabs.iter().position(|(_, t)| *t == active))
            .unwrap_or(0);
        let len = tabs.len() as isize;
        let next = ((cur as isize + delta).rem_euclid(len)) as usize;
        tabs.get(next).map(|(_, tab)| (*tab).clone())
    });
}

/// Opens the right-click context menu for `tab` in `slot` at window position `pos`.
pub(crate) fn open_tab_context_menu(
    state: &mut WorkbenchState,
    window_key: &str,
    slot: PaneSlotId,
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
    slot: PaneSlotId,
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
    slot: PaneSlotId,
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

/// Opens the Export dialog for a specific document (e.g. from the tab context menu).
pub(crate) fn open_export_for_document(
    state: &mut WorkbenchState,
    window_key: &str,
    doc_id: DocumentId,
) {
    state.with_window_ctx(window_key, |ctx| {
        ctx.prepare_modal_mount(
            crate::ui_layers::ActiveModalLayer::ExportDrawer,
            ctx.window.sub.export_panel.is_open(),
            None,
        );
        let applied = ctx.window.settings_panel.applied_settings();
        let global_custom_syntax = applied.custom_syntax.clone();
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
    target_slot: Option<PaneSlotId>,
    paths: &[PathBuf],
    tx: &mut Tx,
) {
    if let Some(slot) = target_slot {
        state.with_window_ctx(window_key, |ctx| {
            ctx.window
                .focus_dock_slot(ctx.workspace, &mut ctx.app.save_flow, slot, tx);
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
        for ((slot, old_path), mut res) in res_entries {
            if let Some(next_path) = rewrite(&old_path) {
                res.rebase_path(next_path.clone());
                window.sub.resource_tabs.insert((slot, next_path), res);
            } else {
                window.sub.resource_tabs.insert((slot, old_path), res);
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

pub(in crate::workbench_host) fn take_tracked_task(
    tracked: &mut Vec<(TaskKind, TaskToken)>,
    kind: TaskKind,
) -> Option<TaskToken> {
    let idx = tracked.iter().position(|(k, _)| *k == kind)?;
    Some(tracked.swap_remove(idx).1)
}

/// Keeps one subsystem's active background job synchronized with [`TaskCenterHost`],
/// starting a cancellable running entry when `active` flips true and finishing it when idle.
#[allow(clippy::too_many_arguments)]
pub(in crate::workbench_host) fn sync_tracked_task(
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
