//! Top-level window key capture: modal/popover gates, user keybinding chords,
//! and global built-in primary-modifier workbench shortcuts.

use std::time::Instant;

use rune::{Key, KeyEvent, Tx};

use super::shortcuts;
use crate::commands::CommandEffect;
use crate::menus::MenuCommand;
use crate::state::{WindowHost as _, WorkbenchState};
use crate::workbench_host::{dispatch_action_id, dispatch_command_effect, dispatch_menu_command};

pub(super) fn command_key_capture(
    state: &mut WorkbenchState,
    event: &KeyEvent,
    tx: &mut Tx,
) -> bool {
    let key = WorkbenchState::event_key(tx).to_owned();
    if let Some(w) = state.windows.get_mut(&key) {
        w.input_modality.sync_shift(event.mods.shift);
        w.input_modality
            .on_key_event(tx.key_modifier_state(), &event.key, tx.clock());
    }

    // Never intercept chords or Escape while a ShortcutRecorder in Settings is recording.
    if state
        .windows
        .get(&key)
        .is_some_and(|w| w.settings_panel.is_open() && w.settings_panel.is_recording_shortcut())
    {
        return false;
    }

    // 0a. High-risk plugin permission `DecisionCard` + `SettleGuard` keyboard gate.
    if let Some(action) = state
        .windows
        .get(&key)
        .and_then(|w| w.sub.plugin_approval_modal.as_ref())
        .map(|m| m.handle_key_preview(event))
    {
        use crate::plugin_approval_ui::ApprovalKeyAction;
        match action {
            ApprovalKeyAction::Deny => {
                state.with_window_mut(&key, |w| {
                    w.sub.plugin_approval_modal = None;
                    shortcuts::restore_surface_focus(w, tx);
                });
                return true;
            }
            ApprovalKeyAction::BlockedBySettleGuard => {
                // Consume Enter during the 450 ms settle window so accidental approval is impossible.
                return true;
            }
            ApprovalKeyAction::Approve => {
                let outcome = state.with_window_mut(&key, |w| {
                    let active = w.sub.plugin_approval_modal.as_ref()?;
                    match active.try_approve(w.sub.external_plugins.approvals_mut()) {
                        Ok(true) => {
                            let plugin_id = active.plugin_id.clone();
                            let pending = active.pending_command.clone();
                            w.sub.plugin_approval_modal = None;
                            w.sub
                                .external_plugins
                                .record_approval_decision(&plugin_id, true);
                            shortcuts::restore_surface_focus(w, tx);
                            Some(Ok((plugin_id, pending)))
                        }
                        Ok(false) => None,
                        Err(err) => Some(Err(err.to_string())),
                    }
                });
                match outcome.flatten() {
                    Some(Ok((plugin_id, Some(cmd_id)))) => {
                        state.invoke_external_plugin_command(&key, &plugin_id, &cmd_id, tx);
                    }
                    Some(Ok((_, None))) | None => {}
                    Some(Err(msg)) => state.toast_error(&key, msg, tx),
                }
                return true;
            }
            ApprovalKeyAction::Ignored => {}
        }
    }

    if let Some(handled) = shortcuts::overlay_key(state, &key, event, tx) {
        return handled;
    }

    // 0. Keyboard navigation & Escape dismissal for lightweight popovers / modals.
    if !event.mods.cmd && !event.mods.ctrl && !event.mods.alt && !event.mods.logo {
        if matches!(event.key, Key::Escape)
            && state
                .windows
                .get(&key)
                .is_some_and(|w| w.sub.copilot_spotlight.is_some())
        {
            state.with_window_mut(&key, |w| {
                w.sub.copilot_spotlight = None;
            });
            return true;
        }
        if matches!(event.key, Key::Escape)
            && state.windows.get(&key).is_some_and(|w| {
                w.syntax_studio.is_open()
                    && !w.palette.is_open()
                    && !w.sub.quick_open.is_open()
                    && !w.sub.export_panel.is_open()
                    && w.sub.unsaved_prompt.is_none()
            })
        {
            let had_guard = state
                .with_window_mut(&key, |w| w.syntax_studio.pending_guard.take().is_some())
                .unwrap_or(false);
            if !had_guard {
                crate::workbench_host::dispatch_studio_action(
                    state,
                    &key,
                    crate::syntax_studio::StudioHostAction::Close,
                    Some(tx),
                );
            }
            return true;
        }
        if state
            .windows
            .get(&key)
            .is_some_and(|w| w.sub.location_siblings.is_some())
        {
            match event.key {
                Key::Down | Key::Up => {
                    if let Some(w) = state.windows.get_mut(&key)
                        && let Some(pop) = w.sub.location_siblings.as_mut()
                        && !pop.entries.is_empty()
                    {
                        let len = pop.entries.len();
                        pop.selected = if matches!(event.key, Key::Down) {
                            (pop.selected + 1) % len
                        } else {
                            (pop.selected + len - 1) % len
                        };
                        tx.scroll_into_view(format!("location-sibling-{}", pop.selected));
                    }
                    return true;
                }
                Key::Enter | Key::Right => {
                    let chosen = state.windows.get(&key).and_then(|w| {
                        let pop = w.sub.location_siblings.as_ref()?;
                        pop.entries
                            .get(pop.selected)
                            .map(|e| (e.rel_path.clone(), e.is_dir))
                    });
                    if let Some((rel, is_dir)) = chosen {
                        if is_dir {
                            crate::workbench_host::open_location_siblings_popover(
                                state, &key, &rel, None,
                            );
                        } else if matches!(event.key, Key::Enter) {
                            if let Some(w) = state.windows.get_mut(&key) {
                                w.sub.location_siblings = None;
                            }
                            let _ = crate::workbench_host::open_workspace_path_interactive(
                                state, &key, &rel, false, tx,
                            );
                        }
                    }
                    return true;
                }
                Key::Backspace | Key::Left => {
                    let parent = state.windows.get(&key).and_then(|w| {
                        let pop = w.sub.location_siblings.as_ref()?;
                        (!pop.dir.is_empty()).then(|| {
                            pop.dir
                                .rsplit_once('/')
                                .map_or_else(String::new, |(p, _)| p.to_owned())
                        })
                    });
                    if let Some(parent_dir) = parent {
                        crate::workbench_host::open_location_siblings_popover(
                            state,
                            &key,
                            &parent_dir,
                            None,
                        );
                    }
                    return true;
                }
                _ => {}
            }
        }
    }

    if let Some(w) = state.windows.get_mut(&key)
        && (crate::workbench_chrome::actions::writing(w)
            || crate::workbench_chrome::actions::tool_tab(
                &crate::workbench_chrome::effective_surface(w),
            )
            || w.settings_panel.is_open())
    {
        if !cfg!(target_os = "macos")
            && event.key == Key::Function(10)
            && !event.mods.alt
            && !event.mods.ctrl
            && !event.mods.shift
        {
            if !tx.key_repeat() {
                crate::workbench_chrome::actions::toggle_menu(w);
            }
            return true;
        }
        if event.key == Key::Escape
            && !w.find.is_open()
            && w.sub.open_menu.is_none()
            && (crate::workbench_chrome::actions::focused(w) || w.menu_expanded)
        {
            w.focus_writing = false;
            w.menu_expanded = false;
            return true;
        }
    }

    // 0b. Keyboard-first navigation (`↑`/`↓`/`Tab`/`Enter`/`Esc`) on the compact Launcher.
    if !state.has_workspace && crate::view::handle_launcher_key(state, &key, event, tx) {
        return true;
    }

    let primary = if cfg!(any(target_os = "macos", target_os = "ios")) {
        event.mods.cmd && !event.mods.ctrl
    } else {
        event.mods.ctrl
    };

    // 1. User-rebindable product actions (`keybindings.toml`, single- and multi-stroke
    //    chords) ALWAYS take precedence over built-in hardcoded shortcuts.
    let chord_match =
        state
            .app
            .keybindings
            .borrow_mut()
            .match_key_event_with_tx(event, tx, Instant::now());
    match chord_match {
        crate::keybindings::ChordMatch::Matched(action_id) => {
            if !shortcuts::action_chord_allowed(state, &key, &action_id, tx) {
                return false;
            }
            if !tx.key_repeat() {
                dispatch_action_id(state, &key, &action_id, tx);
            }
            return true;
        }
        crate::keybindings::ChordMatch::PendingPrefix => {
            return true;
        }
        crate::keybindings::ChordMatch::None => {}
    }

    // 2. Non-primary global navigation / review flow / rename keys.
    if !primary && !event.mods.cmd && !event.mods.ctrl && !event.mods.logo {
        // Unified Agent Review keyboard flow (#585 §5.2):
        // - Alt+Down / Alt+Up: next / previous pending change (cross-file + center-scroll)
        // - Alt+Enter: Accept active pending change & auto-advance
        // - Alt+Backspace: Discard active pending change & auto-advance
        // - Esc: exit review nav focus back to editor typing without dropping pending items
        let no_blocking_modal = state
            .windows
            .get(&key)
            .is_some_and(|w| crate::ui_layers::resolve_active_modal(state, w, &key).is_none());
        if no_blocking_modal && crate::view::should_show_unified_review_bar(state) {
            if event.mods.alt && !event.mods.shift {
                match event.key {
                    Key::Down => {
                        if !tx.key_repeat() {
                            let _ = crate::workbench_host::inline_review_navigate(
                                state, &key, true, tx,
                            );
                        }
                        return true;
                    }
                    Key::Up => {
                        if !tx.key_repeat() {
                            let _ = crate::workbench_host::inline_review_navigate(
                                state, &key, false, tx,
                            );
                        }
                        return true;
                    }
                    Key::Enter => {
                        if !tx.key_repeat() {
                            let _ = crate::workbench_host::inline_review_decide_active_and_advance(
                                state, &key, true, tx,
                            );
                        }
                        return true;
                    }
                    Key::Backspace => {
                        if !tx.key_repeat() {
                            let _ = crate::workbench_host::inline_review_decide_active_and_advance(
                                state, &key, false, tx,
                            );
                        }
                        return true;
                    }
                    _ => {}
                }
            }
            if !event.mods.alt
                && !event.mods.shift
                && event.key == Key::Escape
                && state.app.inline_review.has_active_nav_focus()
                && state.windows.get(&key).is_some_and(|w| {
                    !w.find.is_open()
                        && crate::ui_layers::resolve_active_popover(state, w, &key).is_none()
                })
                && crate::workbench_host::inline_review_exit_nav_focus(state, &key, tx)
            {
                return true;
            }
        }

        // Alt+Left / Alt+Right navigate history on Linux/Windows only (macOS uses Option+Arrow for word motion).
        #[cfg(not(target_os = "macos"))]
        if event.mods.alt && !event.mods.shift && !tx.text_focused() {
            match event.key {
                Key::Left => {
                    dispatch_menu_command(state, &key, MenuCommand::GoBack, tx);
                    return true;
                }
                Key::Right => {
                    dispatch_menu_command(state, &key, MenuCommand::GoForward, tx);
                    return true;
                }
                _ => {}
            }
        }
        // F2 renames the active entry when no text input or blocking modal is active.
        if !event.mods.alt
            && !event.mods.shift
            && !tx.text_focused()
            && matches!(event.key, Key::Function(2))
            && state.windows.get(&key).is_some_and(|w| {
                w.sub.session_mode.is_workspace()
                    && !w.palette.is_open()
                    && !w.find.is_open()
                    && !w.settings_panel.is_open()
                    && !w.syntax_studio.is_open()
                    && !w.sub.quick_open.is_open()
                    && !w.sub.files_panel.has_active_dialog()
                    && w.sub.unsaved_prompt.is_none()
            })
        {
            if !tx.key_repeat() {
                dispatch_menu_command(state, &key, MenuCommand::RenameEntry, tx);
            }
            return true;
        }
    }

    // 3. Mod+Alt+Right -> Focus Next Split Pane.
    if primary
        && event.mods.alt
        && !event.mods.shift
        && !event.mods.logo
        && matches!(event.key, Key::Right)
    {
        dispatch_menu_command(state, &key, MenuCommand::FocusNextPane, tx);
        return true;
    }

    // Extract ASCII command char from either `Key::Command(ch)` or `Key::Text(s)` while
    // `primary` is held (platform backends vary for punctuation like `[`, `]`, `\`).
    let primary_char = match &event.key {
        Key::Command(ch) => Some(ch.to_ascii_lowercase()),
        Key::Text(s) if s.chars().count() == 1 => s.chars().next().map(|c| c.to_ascii_lowercase()),
        _ => None,
    };

    // 4. Built-in workbench global primary-modifier shortcuts.
    if primary
        && !event.mods.alt
        && !event.mods.logo
        && let Some(command) = primary_char
    {
        match (command, event.mods.shift) {
            ('k', false) => {
                if tx.key_repeat() {
                    return true;
                }
                shortcuts::open_command_palette(state, &key, tx);
                return true;
            }
            ('p', false) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::QuickOpen, tx);
                }
                return true;
            }
            ('n', false) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::NewFile, tx);
                }
                return true;
            }
            ('o', false) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::OpenFolder, tx);
                }
                return true;
            }
            ('o', true) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::OpenFile, tx);
                }
                return true;
            }
            ('s', false) => {
                if state
                    .windows
                    .get(&key)
                    .is_some_and(|w| w.syntax_studio.is_open())
                {
                    if !tx.key_repeat() {
                        crate::workbench_host::dispatch_studio_action(
                            state,
                            &key,
                            crate::syntax_studio::StudioHostAction::Save,
                            Some(tx),
                        );
                    }
                    return true;
                }
                if state.windows.get(&key).is_some_and(|w| {
                    w.composition_doc().is_none()
                        && !w.palette.is_open()
                        && !w.sub.quick_open.is_open()
                        && !w.sub.export_panel.is_open()
                        && !w.sub.files_panel.has_active_dialog()
                }) {
                    if !tx.key_repeat() {
                        dispatch_menu_command(state, &key, MenuCommand::Save, tx);
                    }
                    return true;
                }
            }
            ('s', true) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::SaveAs, tx);
                }
                return true;
            }
            ('w', false) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::CloseTab, tx);
                }
                return true;
            }
            ('w', true) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::ClosePane, tx);
                }
                return true;
            }
            ('q', false) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::Quit, tx);
                }
                return true;
            }
            ('b', true) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::ToggleSidebar, tx);
                }
                return true;
            }
            ('n', true) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::ToggleNotifications, tx);
                }
                return true;
            }
            ('t', true) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::ReopenClosedTab, tx);
                }
                return true;
            }
            ('\\', false) => {
                if !tx.key_repeat() {
                    dispatch_command_effect(state, &key, CommandEffect::SplitRight, tx);
                }
                return true;
            }
            ('[', false) => {
                dispatch_menu_command(state, &key, MenuCommand::GoBack, tx);
                return true;
            }
            (']', false) => {
                dispatch_menu_command(state, &key, MenuCommand::GoForward, tx);
                return true;
            }
            ('[' | '{', true) => {
                dispatch_menu_command(state, &key, MenuCommand::PrevTab, tx);
                return true;
            }
            (']' | '}', true) => {
                dispatch_menu_command(state, &key, MenuCommand::NextTab, tx);
                return true;
            }
            ('=' | '+', false) | ('+', true) => {
                dispatch_menu_command(state, &key, MenuCommand::ZoomIn, tx);
                return true;
            }
            ('-', false) => {
                dispatch_menu_command(state, &key, MenuCommand::ZoomOut, tx);
                return true;
            }
            ('0', false) => {
                if !tx.key_repeat() {
                    dispatch_menu_command(state, &key, MenuCommand::ZoomReset, tx);
                }
                return true;
            }
            (d @ '1'..='9', false) => {
                let digit = d as u8 - b'0';
                if !state.has_workspace {
                    crate::view::activate_launcher_digit(state, &key, digit, tx);
                } else {
                    crate::workbench_host::activate_pane_digit(state, &key, digit, tx);
                }
                return true;
            }
            _ => {}
        }
    }

    false
}
