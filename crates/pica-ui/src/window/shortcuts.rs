//! Route input to the foremost surface before resolving workspace shortcuts.
use super::*;
use crate::state::WindowState;
use crate::state::WorkbenchRead as _;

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
    } else if let crate::workbench_host::ActiveSurface::Pdf(path) = &w.sub.active_surface {
        Some(w.sub.pdf_tab(w.sub.dock.active_pane, path).map_or_else(
            || crate::pdf_viewer::PDF_ROOT_KEY.to_owned(),
            crate::pdf_viewer::PdfTabState::root_key,
        ))
    } else if matches!(
        w.sub.active_surface,
        crate::workbench_host::ActiveSurface::Resource(_)
    ) {
        Some(format!(
            "{}{}",
            w.active_pane_key_prefix(),
            crate::resource_viewer::RESOURCE_VIEWER_KEY
        ))
    } else if !w.editor_focused
        && !w.sub.sidebar_collapsed
        && w.sub.sidebar_tab == crate::workbench_host::SidebarTab::Files
    {
        Some(crate::files_panel::FILES_TREE_SCROLL_KEY.to_owned())
    } else {
        Some(w.active_editor_key())
    };
    if let Some(key) = origin {
        push_overlay_origin(w, key);
    }
}

/// Restores focus after dismissing a transient overlay, dialog, or drawer:
/// honors the most recent still-mounted `overlay_return_focus` entry, falling
/// back to the active primary surface when the triggering control is gone (#542).
pub(crate) fn restore_surface_focus(w: &mut WindowState, tx: &mut Tx) {
    let surface = crate::workbench_chrome::effective_surface(w);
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
                surface == crate::workbench_host::ActiveSurface::FolderBrowser
            }
            k if k == crate::pdf_viewer::PDF_ROOT_KEY || k.ends_with("-pdf-viewer") => {
                matches!(surface, crate::workbench_host::ActiveSurface::Pdf(_))
            }
            k if k == crate::resource_viewer::RESOURCE_VIEWER_KEY
                || k.ends_with("-resource-viewer") =>
            {
                matches!(surface, crate::workbench_host::ActiveSurface::Resource(_))
            }
            k if k == crate::files_panel::FILES_TREE_SCROLL_KEY => {
                !w.sub.sidebar_collapsed
                    && w.sub.sidebar_tab == crate::workbench_host::SidebarTab::Files
            }
            k if k == crate::view::EDITOR_KEY || k.ends_with("-editor") => {
                surface == crate::workbench_host::ActiveSurface::Document
                    && !w.settings_panel.is_open()
                    && !w.syntax_studio.is_open()
            }
            _ => false,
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
        match surface {
            crate::workbench_host::ActiveSurface::FolderBrowser => {
                tx.focus_when_shown(crate::folders::FOLDER_BROWSER_KEY, false);
            }
            crate::workbench_host::ActiveSurface::Pdf(ref path) => {
                let target = w.sub.pdf_tab(w.sub.dock.active_pane, path).map_or_else(
                    || crate::pdf_viewer::PDF_ROOT_KEY.to_owned(),
                    crate::pdf_viewer::PdfTabState::root_key,
                );
                tx.focus_when_shown(target, false);
            }
            crate::workbench_host::ActiveSurface::Resource(_) => {
                let target = format!(
                    "{}{}",
                    w.active_pane_key_prefix(),
                    crate::resource_viewer::RESOURCE_VIEWER_KEY
                );
                tx.focus_when_shown(target, false);
            }
            _ => {
                tx.focus_when_shown(w.active_editor_key(), false);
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

/// Routes keyboard events to overlays in strict reverse visual z-order matching
/// `mount_overlays` (`#553`). `None` resumes global dispatch; `Some(false)`
/// lets the mounted dialog handle the event while blocking background shortcuts.
pub(super) fn overlay_key(
    state: &mut WorkbenchState,
    key: &str,
    event: &KeyEvent,
    tx: &mut Tx,
) -> Option<bool> {
    let is_plain_esc = event.key == Key::Escape
        && !event.mods.cmd
        && !event.mods.ctrl
        && !event.mods.alt
        && !event.mods.logo;
    let has_global_mod = event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.logo;
    let w = state.windows.get(key)?;
    let sub = &w.sub;

    // 1. Topmost tab menus (`tab_overflow_open` > `tab_context_menu`).
    if sub.tab_overflow_open.is_some() || sub.tab_context_menu.is_some() {
        if is_plain_esc {
            let w = state.windows.get_mut(key)?;
            if w.sub.tab_overflow_open.take().is_none() {
                w.sub.tab_context_menu = None;
            }
            return Some(true);
        }
        if has_global_mod {
            return Some(false);
        }
        return None;
    }

    // 2. Topmost confirmation dialogs (`plugin_approval_modal` > `unsaved_prompt` > `discard_recovery_confirm`).
    if sub.plugin_approval_modal.is_some()
        || sub.unsaved_prompt.is_some()
        || sub.discard_recovery_confirm.is_some()
    {
        return Some(false);
    }

    // 3. Anchored utility popovers (`code_lang_popover` > `location_siblings`).
    if sub.code_lang_popover.is_some() {
        if is_plain_esc {
            let w = state.windows.get_mut(key)?;
            w.sub.code_lang_popover = None;
            restore_surface_focus(w, tx);
            return Some(true);
        }
        if has_global_mod {
            return Some(false);
        }
        return None;
    }
    if sub.location_siblings.is_some() {
        if is_plain_esc {
            let w = state.windows.get_mut(key)?;
            w.sub.location_siblings = None;
            return Some(true);
        }
        if has_global_mod {
            return Some(false);
        }
        return None;
    }

    // 4. Full-window secondary modals in exact reverse z-order:
    //    `move_to_workspace_modal` > `history_ui` > `glossary_browser`.
    if sub.move_to_workspace_modal.is_some() || sub.history_ui.open || sub.glossary_browser.open {
        if event.key == Key::Escape {
            let w = state.windows.get_mut(key)?;
            if let Some(modal) = &mut w.sub.move_to_workspace_modal {
                if std::mem::take(&mut modal.choosing_target) {
                    tx.focus_when_shown("move-ws-current", false);
                    return Some(true);
                }
                w.sub.move_to_workspace_modal = None;
            } else if w.sub.history_ui.open {
                w.sub.history_ui.dismiss();
            } else {
                w.sub.glossary_browser.close();
            }
            restore_surface_focus(w, tx);
            return Some(true);
        }
        return Some(false);
    }

    // 5. Document-anchored popovers (`definition_popover` > `spell` > `quickfix_popover`).
    if sub.definition_popover.is_some()
        || sub.spell.popover().is_some()
        || sub.quickfix_popover.is_some()
    {
        if is_plain_esc {
            let w = state.windows.get_mut(key)?;
            if w.sub.definition_popover.take().is_none() && !w.sub.spell.close_popover() {
                w.sub.quickfix_popover = None;
            }
            return Some(true);
        }
        if has_global_mod {
            return Some(false);
        }
        return None;
    }

    // 6. Notification center popover.
    if sub.notifications.is_open() {
        if is_plain_esc {
            let w = state.windows.get_mut(key)?;
            w.sub.notifications.set_open(false);
            restore_surface_focus(w, tx);
            return Some(true);
        }
        if has_global_mod {
            return Some(false);
        }
        return None;
    }

    // 7. Workspace/sync modal dialogs (`publish_wizard`..`site_visibility`, `files_panel`, etc.).
    if sub.publish_wizard.is_open()
        || sub.publish_sidebar.confirming_remove()
        || (state.app.github.has_dialog()
            && state
                .app
                .github
                .owns_window(key, |k| state.windows.contains_key(k)))
        || sub.feishu.modal().is_some()
        || sub.comparison.is_open()
        || sub.site_export.is_active()
        || sub.site_visibility.is_open()
        || sub.files_panel.has_active_dialog()
        || w.syntax_studio.pending_guard.is_some() && event.key != Key::Escape
    {
        return Some(false);
    }

    // 8. Export drawer: Esc closes open Format dropdown first, then overwrite banner, then drawer.
    if sub.export_panel.is_open() {
        if event.key == Key::Escape {
            if sub.export_panel.format_picker_is_open() {
                return Some(false);
            }
            let w = state.windows.get_mut(key)?;
            if w.sub.export_panel.pending_overwrite().is_some() {
                w.sub.export_panel.cancel_overwrite();
                return Some(true);
            }
            w.sub.export_panel.close();
            restore_surface_focus(w, tx);
            return Some(true);
        }
        return Some(false);
    }

    // 9. Command Palette & Quick Open (with symmetric Mod+Shift+P / Mod+P toggle & cross-switch).
    let quick = sub.quick_open.is_open();
    if quick || w.palette.is_open() {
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
        let plain_mod = primary && !event.mods.alt && !event.mods.shift;
        let shift_mod = primary && !event.mods.alt && event.mods.shift;
        if event.key == Key::Escape
            || plain_mod && (command == Some('w') || !quick && command == Some('k'))
            || cfg!(any(target_os = "macos", target_os = "ios"))
                && plain_mod
                && quick
                && command == Some('p')
            || shift_mod && !quick && command == Some('p')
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
        if (plain_mod && quick && command == Some('k'))
            || (shift_mod && quick && command == Some('p'))
        {
            if !tx.key_repeat() {
                open_command_palette(state, key, tx);
            }
            return Some(true);
        }
        if plain_mod && !quick && command == Some('p') {
            if !tx.key_repeat() {
                dispatch_command_effect(state, key, CommandEffect::QuickOpen, tx);
            }
            return Some(true);
        }
        return Some(false);
    }

    // 10. Bottommost single-file badge menu (`overlays/mod.rs:91`).
    if w.file_menu_open {
        if is_plain_esc {
            let w = state.windows.get_mut(key)?;
            w.file_menu_open = false;
            return Some(true);
        }
        if has_global_mod {
            return Some(false);
        }
        return None;
    }

    // 11. Find bar (closed only after every popover/menu/modal above it is dismissed).
    if w.find.is_open() && is_plain_esc && !tx.text_focused() {
        state.route(key, |v| {
            v.close_find();
            restore_surface_focus(v.window, tx);
        });
        return Some(true);
    }
    None
}

/// Checks whether a rebindable chord action's declared context (such as `"EditorView"`)
/// is currently active so editor chords never steal keystrokes from text inputs or
/// non-document surfaces (`#548`).
pub(crate) fn action_chord_allowed(
    state: &WorkbenchState,
    key: &str,
    action_id: &str,
    tx: &Tx,
) -> bool {
    let Some(spec) = pica_workbench::actions::action_by_id(action_id) else {
        return true;
    };
    if spec.default_binding.and_then(|b| b.context) == Some("EditorView") {
        let Some(w) = state.windows.get(key) else {
            return false;
        };
        if tx.text_focused()
            || !w.editor_focused
            || w.has_blocking_overlay()
            || crate::workbench_chrome::effective_surface(w)
                != crate::workbench_host::ActiveSurface::Document
        {
            return false;
        }
    }
    action_available(state, key, action_id)
}

/// Triggers `PdfAction::InsertPageLink` for the active or visible split PDF tab (`#548`).
pub(crate) fn dispatch_insert_pdf_page_link(state: &mut WorkbenchState, key: &str, tx: &mut Tx) {
    let target = state.windows.get(key).and_then(|w| {
        let active_slot = w.sub.dock.active_pane;
        let active_pdf = match crate::workbench_chrome::effective_surface(w) {
            crate::workbench_host::ActiveSurface::Pdf(ref path) => {
                Some((active_slot, path.clone()))
            }
            _ => None,
        };
        let (slot, pdf_path) = active_pdf.or_else(|| {
            w.sub
                .dock
                .panes
                .iter()
                .find_map(|(&slot, p)| match p.active_tab() {
                    Some(crate::dock::PaneTab::Pdf(path)) => Some((slot, path.clone())),
                    _ => None,
                })
        })?;
        let page = w
            .sub
            .pdf_tabs
            .get(&(slot, pdf_path.clone()))
            .map_or(1, crate::pdf_viewer::PdfTabState::current_page);
        Some((pdf_path, page))
    });
    if let Some((path, page)) = target {
        crate::workbench_host::dispatch_pdf_action(
            state,
            key,
            crate::pdf_viewer::PdfAction::InsertPageLink { path, page },
            tx,
        );
    } else {
        state.toast_warning(key, crate::i18n::tr("shell.pdf_link_no_note"), tx);
    }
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
    if action == actions::TABLE_OPERATIONS_ID {
        return state.view(Some(key)).is_some_and(|view| {
            crate::workbench_chrome::effective_surface(view.window)
                == crate::workbench_host::ActiveSurface::Document
                && view.active_document().is_some_and(|id| {
                    view.document_path(id)
                        .is_some_and(pica_workspace::WorkspacePath::is_markdown)
                        && view
                            .document_and_pane(id)
                            .is_some_and(|(_, pane)| !pane.projection().is_read_only())
                })
        });
    }
    if action == actions::INSERT_PDF_PAGE_LINK_ID {
        return state.windows.get(key).is_some_and(|w| {
            matches!(
                crate::workbench_chrome::effective_surface(w),
                crate::workbench_host::ActiveSurface::Pdf(_)
            ) || w
                .sub
                .dock
                .panes
                .values()
                .any(|p| matches!(p.active_tab(), Some(crate::dock::PaneTab::Pdf(_))))
        });
    }
    let command = match action {
        actions::SHOW_COMMAND_PALETTE_ID => return true,
        actions::OPEN_SETTINGS_ID => CommandId::Settings,
        actions::GITHUB_SIGN_OUT_ID => CommandId::GitHubSignIn,
        actions::TOGGLE_PROJECTION_ID => CommandId::LiveProjection,
        actions::WORKSPACE_SEARCH_ID => CommandId::WorkspaceSearch,
        _ => match CommandId::from_id(action) {
            Some(command) => command,
            None => return false,
        },
    };
    state
        .view(Some(key))
        .is_some_and(|view| availability(&view, command).is_ok())
}

#[cfg(test)]
mod tests;
