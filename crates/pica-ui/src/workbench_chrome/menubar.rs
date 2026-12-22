//! Cross-platform in-window [`rune_kit::Menubar`] section (Linux / Windows;
//! macOS uses native `App::menu_item` via `window::app`).

#[cfg(not(target_os = "macos"))]
use rune::row;
use rune::{El, el};

#[cfg(not(target_os = "macos"))]
use crate::menus::{MenuSnapshot, menubar_view};
#[cfg(not(target_os = "macos"))]
use crate::state::WinKey;
use crate::state::WorkbenchState;
use crate::theme::WorkbenchTheme;
#[cfg(not(target_os = "macos"))]
use crate::workbench_host::dispatch_menu_command;

/// Builds the cross-platform in-window [`rune_kit::Menubar`].
pub(crate) fn menubar_section(
    state: &WorkbenchState,
    window_key: &str,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) -> El {
    #[cfg(target_os = "macos")]
    {
        let _ = (state, window_key, theme, overlays);
        el()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let Some(window) = state.windows.get(window_key) else {
            return el();
        };
        let applied = window.settings_panel.applied_settings();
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
        let target = super::active_action_target(state, window_key);
        let allow_menubar_popover =
            crate::ui_layers::resolve_active_popover(state, window, window_key)
                == Some(crate::ui_layers::ActivePopoverLayer::MenubarMenu);
        let snapshot = MenuSnapshot {
            open_menu: allow_menubar_popover
                .then(|| window.sub.open_menu.clone())
                .flatten(),
            open_submenu: allow_menubar_popover
                .then(|| window.sub.open_submenu.clone())
                .flatten(),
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
            sidebar_visible: if window.sub.session_mode.is_quick_note() {
                !window.sub.inbox_sidebar_collapsed
            } else if window.sub.session_mode.is_workspace() {
                !window.sub.sidebar_collapsed
            } else {
                false
            },
            comments_visible: window.outline_inspector_open
                && window.right_inspector_tab == crate::state::RightInspectorTab::Comments,
            agent_read_only: applied.mcp.write_mode == pica_settings::McpWriteMode::ReadOnly,
        };
        let keybindings = window.settings_panel.keybindings();
        let kit = theme.kit();
        let wk = WinKey::new(window_key);
        let k_open = wk.clone();
        let k_sub = wk.clone();
        row()
            .key("workbench-menubar-bar")
            .w_full()
            .px(8.0)
            .fill(theme.canvas)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
            .child(menubar_view::<WorkbenchState>(
                &snapshot,
                &keybindings,
                &kit,
                overlays,
                move |s, open| {
                    s.with_window_mut(&k_open, |w| {
                        if open.is_some() {
                            w.dismiss_all_popovers();
                        }
                        w.sub.open_menu = open;
                    });
                },
                move |s, sub| {
                    s.with_window_mut(&k_sub, |w| w.sub.open_submenu = sub);
                },
                wk.on_action_tx(dispatch_menu_command),
            ))
    }
}
