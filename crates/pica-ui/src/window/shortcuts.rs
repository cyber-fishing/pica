//! Route input to the foremost surface before resolving workspace shortcuts.
use super::*;
use crate::state::WindowState;

fn push_overlay_origin(w: &mut WindowState, key: String) {
    if w.overlay_return_focus.last().map(String::as_str) == Some(key.as_str()) {
        return;
    }
    if w.overlay_return_focus.len() >= 8 {
        w.overlay_return_focus.remove(0);
    }
    w.overlay_return_focus.push(key);
}

/// Records which primary input surface currently owns focus before mounting a
/// transient overlay (Command Palette, Quick Open, Find, Export, History, etc.)
/// so canceling the overlay returns focus to the triggering control (#542).
pub(crate) fn capture_overlay_origin(w: &mut WindowState, tx: &Tx) {
    if let Some(focused) = tx.focused()
        && !matches!(
            focused,
            k if k == crate::commands::QUERY_KEY || k == crate::quick_open::QUICK_OPEN_QUERY_KEY
        )
    {
        push_overlay_origin(w, focused.to_owned());
        return;
    }
    let origin = if w.settings_panel.is_open() {
        Some("settings-search".to_owned())
    } else if w.search_open {
        Some(crate::workspace_search::SEARCH_FIELD_KEY.to_owned())
    } else if w.find.is_open() {
        Some(crate::find::QUERY_KEY.to_owned())
    } else if w.outline_inspector_open
        && w.right_inspector_tab == crate::state::RightInspectorTab::Actions
        && !w.editor_focused
    {
        Some(crate::workbench_chrome::actions::QUERY.to_owned())
    } else if w.outline_inspector_open
        && w.right_inspector_tab == crate::state::RightInspectorTab::Comments
        && w.sub.comments_panel.composer_open
    {
        Some(crate::comments_panel::COMMENTS_COMPOSER_INPUT_KEY.to_owned())
    } else if w.sub.active_surface == crate::workbench_host::ActiveSurface::FolderBrowser {
        Some(crate::folders::FOLDER_BROWSER_KEY.to_owned())
    } else if matches!(
        w.sub.active_surface,
        crate::workbench_host::ActiveSurface::Resource(_)
    ) {
        Some(crate::resource_viewer::RESOURCE_VIEWER_KEY.to_owned())
    } else if !w.editor_focused
        && !w.sub.sidebar_collapsed
        && w.sub.sidebar_tab == crate::workbench_host::SidebarTab::Files
    {
        Some(crate::files_panel::FILES_TREE_SCROLL_KEY.to_owned())
    } else {
        Some(crate::view::EDITOR_KEY.to_owned())
    };
    if let Some(key) = origin {
        push_overlay_origin(w, key);
    }
}

/// Restores focus after dismissing a transient overlay, dialog, or drawer:
/// honors the most recent still-mounted `overlay_return_focus` entry, falling
/// back to the active primary surface when the triggering control is gone (#542).
pub(crate) fn restore_surface_focus(w: &mut WindowState, tx: &mut Tx) {
    while let Some(target) = w.overlay_return_focus.pop() {
        let valid = match target.as_str() {
            "settings-search" => w.settings_panel.is_open(),
            k if k == crate::workspace_search::SEARCH_FIELD_KEY => w.search_open,
            k if k == crate::find::QUERY_KEY || k == crate::find::REPLACEMENT_KEY => {
                w.find.is_open()
            }
            k if k == crate::workbench_chrome::actions::QUERY => {
                w.outline_inspector_open
                    && w.right_inspector_tab == crate::state::RightInspectorTab::Actions
            }
            k if k == crate::comments_panel::COMMENTS_COMPOSER_INPUT_KEY => {
                w.outline_inspector_open
                    && w.right_inspector_tab == crate::state::RightInspectorTab::Comments
                    && w.sub.comments_panel.composer_open
            }
            k if k == crate::folders::FOLDER_BROWSER_KEY => {
                w.sub.active_surface == crate::workbench_host::ActiveSurface::FolderBrowser
            }
            k if k == crate::resource_viewer::RESOURCE_VIEWER_KEY => matches!(
                w.sub.active_surface,
                crate::workbench_host::ActiveSurface::Resource(_)
            ),
            k if k == crate::files_panel::FILES_TREE_SCROLL_KEY => {
                !w.sub.sidebar_collapsed
                    && w.sub.sidebar_tab == crate::workbench_host::SidebarTab::Files
            }
            _ => !w.settings_panel.is_open() && !w.syntax_studio.is_open(),
        };
        if valid {
            tx.focus_when_shown(target, false);
            return;
        }
    }
    if w.settings_panel.is_open() {
        tx.focus_when_shown("settings-search", false);
    } else if w.syntax_studio.is_open() {
        // Keep focus inside Syntax Studio.
    } else if w.search_open {
        tx.focus_when_shown(crate::workspace_search::SEARCH_FIELD_KEY, false);
    } else {
        match w.sub.active_surface {
            crate::workbench_host::ActiveSurface::FolderBrowser => {
                tx.focus_when_shown(crate::folders::FOLDER_BROWSER_KEY, false);
            }
            crate::workbench_host::ActiveSurface::Resource(_) => {
                tx.focus_when_shown(crate::resource_viewer::RESOURCE_VIEWER_KEY, false);
            }
            _ => {
                tx.focus_when_shown(crate::view::EDITOR_KEY, false);
            }
        }
    }
}

pub(crate) fn open_command_palette(state: &mut WorkbenchState, key: &str, tx: &mut Tx) {
    let palette = crate::workbench_chrome::actions::available_commands(state, key);
    if let Some(w) = state.windows.get_mut(key) {
        if !w.palette.is_open() && !w.sub.quick_open.is_open() {
            capture_overlay_origin(w, tx);
        }
        w.sub.quick_open.close();
        w.palette = palette;
        tx.focus_when_shown(crate::commands::QUERY_KEY, false);
    }
}

/// None resumes global dispatch. Some(false) leaves the event to the mounted
/// dialog, including its text editing, IME, and physical shortcut handlers.
pub(super) fn overlay_key(
    state: &mut WorkbenchState,
    key: &str,
    event: &KeyEvent,
    tx: &mut Tx,
) -> Option<bool> {
    let w = state.windows.get(key)?;
    let sub = &w.sub;
    if sub.unsaved_prompt.is_some()
        || sub.discard_recovery_confirm.is_some()
        || sub.plugin_approval_modal.is_some()
        || sub.comparison.is_open()
        || sub.files_panel.has_active_dialog()
        || sub.site_visibility.is_open()
        || sub.site_export.is_active()
        || sub.publish_wizard.is_open()
        || sub.publish_sidebar.confirming_remove()
        || sub.feishu.modal().is_some()
        || state.app.github.has_dialog()
        || w.syntax_studio.pending_guard.is_some() && event.key != Key::Escape
    {
        return Some(false);
    }
    if sub.export_panel.is_open() {
        if event.key == Key::Escape {
            let w = state.windows.get_mut(key)?;
            w.sub.export_panel.close();
            restore_surface_focus(w, tx);
            return Some(true);
        }
        return Some(false);
    }
    if sub.history_ui.open || sub.move_to_workspace_modal.is_some() || sub.glossary_browser.open {
        if event.key == Key::Escape {
            let w = state.windows.get_mut(key)?;
            if let Some(modal) = &mut w.sub.move_to_workspace_modal
                && std::mem::take(&mut modal.choosing_target)
            {
                tx.focus_when_shown("move-ws-current", false);
                return Some(true);
            }
            if !std::mem::take(&mut w.sub.history_ui.open)
                && !std::mem::take(&mut w.sub.glossary_browser.open)
            {
                w.sub.move_to_workspace_modal = None;
            }
            restore_surface_focus(w, tx);
            return Some(true);
        }
        return Some(false);
    }

    let quick = sub.quick_open.is_open();
    if !quick && !w.palette.is_open() {
        if sub.notifications.is_open() && event.key == Key::Escape {
            let w = state.windows.get_mut(key)?;
            w.sub.notifications.set_open(false);
            restore_surface_focus(w, tx);
            return Some(true);
        }
        if w.find.is_open() && event.key == Key::Escape && !tx.text_focused() {
            state.route(key, |v| {
                v.close_find();
                restore_surface_focus(v.window, tx);
            });
            return Some(true);
        }
        return None;
    }
    let primary = if cfg!(any(target_os = "macos", target_os = "ios")) {
        event.mods.cmd
    } else {
        event.mods.ctrl
    };
    let command = match &event.key {
        Key::Command(ch) => Some(ch.to_ascii_lowercase()),
        Key::Text(s) if s.len() == 1 => s.chars().next().map(|c| c.to_ascii_lowercase()),
        _ => None,
    };
    let shortcut = primary && !event.mods.alt && !event.mods.shift;
    if event.key == Key::Escape
        || shortcut && (command == Some('w') || !quick && command == Some('k'))
    {
        if !tx.key_repeat() {
            let w = state.windows.get_mut(key)?;
            if quick {
                w.sub.quick_open.close();
            } else {
                w.palette.close();
            }
            restore_surface_focus(w, tx);
        }
        return Some(true);
    }
    if shortcut && quick && command == Some('k') {
        if !tx.key_repeat() {
            open_command_palette(state, key, tx);
        }
        return Some(true);
    }
    if shortcut && !quick && command == Some('p') {
        if !tx.key_repeat() {
            dispatch_command_effect(state, key, CommandEffect::QuickOpen, tx);
        }
        return Some(true);
    }
    Some(false)
}

pub(crate) fn action_available(state: &WorkbenchState, key: &str, action: &str) -> bool {
    use crate::commands::{CommandId, availability};
    use pica_workbench::actions;
    if action == actions::FIND_DOCUMENT_ID
        && state
            .windows
            .get(key)
            .is_some_and(|w| w.settings_panel.is_open())
    {
        return true;
    }
    let command = match action {
        actions::TOGGLE_PROJECTION_ID => CommandId::LiveProjection,
        actions::WORKSPACE_SEARCH_ID => CommandId::WorkspaceSearch,
        _ => match CommandId::from_id(action) {
            Some(command) => command,
            None => return true,
        },
    };
    state
        .view(Some(key))
        .is_some_and(|view| availability(&view, command).is_ok())
}

#[cfg(test)]
mod tests;
