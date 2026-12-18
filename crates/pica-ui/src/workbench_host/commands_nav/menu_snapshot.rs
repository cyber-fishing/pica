//! Native OS and in-window menu snapshot building and change-signature deduplication.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};

use pica_settings::{McpWriteMode, PluginSettings, RecentEntry};
use pica_workbench::actions::ActionTarget;

use crate::menus::MenuSnapshot;
use crate::state::{RightInspectorTab, WindowState, WorkbenchState};

fn active_doc_edit_flags(state: &WorkbenchState, window: &WindowState) -> (bool, bool, bool) {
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

/// Captures a [`MenuSnapshot`] for `window_key`.
pub(crate) fn build_menu_snapshot(state: &WorkbenchState, window_key: &str) -> MenuSnapshot {
    let target = crate::workbench_chrome::active_action_target(state, window_key);
    let Some(window) = state.windows.get(window_key) else {
        return MenuSnapshot {
            open_menu: None,
            open_submenu: None,
            plugins: PluginSettings::default(),
            target,
            is_read_only: false,
            is_workspace: false,
            recents: Vec::new(),
            can_undo: false,
            can_redo: false,
            can_go_back: false,
            can_go_forward: false,
            has_active_tab: false,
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
    MenuSnapshot {
        open_menu: window.sub.open_menu.clone(),
        open_submenu: window.sub.open_submenu.clone(),
        plugins: applied.plugins.clone(),
        target,
        is_read_only,
        is_workspace: window.sub.session_mode.is_workspace(),
        recents: window.sub.session_persistence.app_state.recents().to_vec(),
        can_undo,
        can_redo,
        can_go_back: window.sub.dock.history.has_previous(),
        can_go_forward: window.sub.dock.history.has_next(),
        has_active_tab: window.sub.dock.active_tab().is_some(),
        has_closed_tab: !window.sub.dock.closed.is_empty(),
        can_split: window.sub.dock.can_split_active(),
        can_close_pane: window.sub.dock.pane_count() > 1,
        sidebar_visible: (window.sub.session_mode.is_workspace() && !window.sub.sidebar_collapsed)
            || (window.sub.session_mode.is_quick_note() && !window.sub.inbox_sidebar_collapsed),
        comments_visible: window.outline_inspector_open
            && window.right_inspector_tab == RightInspectorTab::Comments,
        agent_read_only: applied.mcp.write_mode == McpWriteMode::ReadOnly,
    }
}

fn hash_action_target(target: &ActionTarget, hasher: &mut impl std::hash::Hasher) {
    std::mem::discriminant(target).hash(hasher);
    match target {
        ActionTarget::OpenMarkdown { document, revision }
        | ActionTarget::SourceText { document, revision } => {
            document.hash(hasher);
            revision.get().hash(hasher);
        }
        ActionTarget::WorkspaceMarkdown(path) | ActionTarget::Resource(path) => {
            path.as_str().hash(hasher);
        }
        ActionTarget::Pdf | ActionTarget::Settings | ActionTarget::NoDocument => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn hash_menu_signature_fields(
    state: &WorkbenchState,
    window_key: &str,
    is_ws: bool,
    plugins: &PluginSettings,
    target: &ActionTarget,
    recents: &[RecentEntry],
    flags: [bool; 12],
) -> u64 {
    let mut hasher = DefaultHasher::new();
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
            &PluginSettings::default(),
            &target,
            &[],
            [
                false, false, false, false, false, false, false, true, false, true, false, false,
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
            window.sub.dock.active_tab().is_some(),
            !window.sub.dock.closed.is_empty(),
            window.sub.dock.can_split_active(),
            window.sub.dock.pane_count() > 1,
            (is_ws && !window.sub.sidebar_collapsed)
                || (is_qn && !window.sub.inbox_sidebar_collapsed),
            window.outline_inspector_open
                && window.right_inspector_tab == RightInspectorTab::Comments,
            s.mcp.write_mode == McpWriteMode::ReadOnly,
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
    snapshot: &MenuSnapshot,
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
        snapshot.has_active_tab,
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
    // No menu was installed at startup. Avoid hashing recents on every poll.
    let Some(previous) = state.app.last_menu_signature else {
        return;
    };
    let Some(handle) = state.app.app_handle.borrow().clone() else {
        return;
    };
    let sig = live_menu_signature(state, window_key);
    if previous == sig {
        return;
    }
    let snapshot = build_menu_snapshot(state, window_key);
    state.app.last_menu_signature = Some(sig);
    let kb = state.app.keybindings.borrow();
    let items = crate::menus::native_menu_items(&snapshot, &kb);
    drop(kb);
    let _ = handle.set_menu(items);
}
