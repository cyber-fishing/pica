//! Route input to the foremost surface before resolving workspace shortcuts.
use super::*;

pub(crate) fn open_command_palette(state: &mut WorkbenchState, key: &str, tx: &mut Tx) {
    let palette = crate::workbench_chrome::actions::available_commands(state, key);
    if let Some(w) = state.windows.get_mut(key) {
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
        || sub.plugin_approval_modal.is_some()
        || sub.comparison.is_open()
        || sub.files_panel.has_active_dialog()
        || sub.export_panel.is_open()
        || sub.site_visibility.is_open()
        || sub.publish_wizard.is_open()
        || sub.publish_sidebar.confirming_remove()
        || sub.feishu.modal().is_some()
        || state.app.github.has_dialog()
        || w.syntax_studio.pending_guard.is_some() && event.key != Key::Escape
    {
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
            tx.focus(crate::view::EDITOR_KEY, false);
            return Some(true);
        }
        return Some(false);
    }

    let quick = sub.quick_open.is_open();
    if !quick && !w.palette.is_open() {
        if sub.notifications.is_open() && event.key == Key::Escape {
            state
                .windows
                .get_mut(key)?
                .sub
                .notifications
                .set_open(false);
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
            if w.settings_panel.is_open() {
                tx.focus("settings-search", false);
            } else if !w.syntax_studio.is_open() {
                tx.focus(crate::view::EDITOR_KEY, false);
            }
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
