//! Route input to the foremost surface before resolving workspace shortcuts.

use rune::{Key, KeyEvent, Tx};

use crate::commands::CommandEffect;
use crate::state::{WindowHost as _, WindowState, WorkbenchRead as _, WorkbenchState};
use crate::workbench_host::dispatch_command_effect;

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
    if w.pointer_pressing || w.pointer_drag_scroll.is_some() {
        w.clear_pointer_gesture();
    }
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
    } else if w.search_open && crate::workbench_chrome::sidebar_visible(w) {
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
            k if k == crate::workspace_search::SEARCH_FIELD_KEY => {
                w.search_open && crate::workbench_chrome::sidebar_visible(w)
            }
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
                crate::workbench_chrome::sidebar_visible(w)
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
    } else if w.search_open && crate::workbench_chrome::sidebar_visible(w) {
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
    state.with_window_ctx(key, |ctx| {
        let already_open = ctx.window.palette.is_open() || ctx.window.sub.quick_open.is_open();
        ctx.prepare_modal_mount(
            crate::ui_layers::ActiveModalLayer::CommandPalette,
            already_open,
            Some(tx),
        );
        ctx.window.palette = palette;
        tx.focus_when_shown(crate::commands::QUERY_KEY, false);
    });
}

/// Routes keyboard events to overlays in strict reverse visual z-order via the
/// single-source `G2` state-graph runtime (`#553`, `#563`).
///
/// `None` resumes global dispatch; `Some(false)` lets the mounted dialog handle
/// the event while blocking background shortcuts.
pub(super) fn overlay_key(
    state: &mut WorkbenchState,
    key: &str,
    event: &KeyEvent,
    tx: &mut Tx,
) -> Option<bool> {
    use pica_workbench::state_graph::g2_runtime::{
        OverlayKeyInput, OverlayKeyResolution, OverlayKind, OverlayPaletteShortcut,
        resolve_overlay_key, trace_overlay_resolution,
    };

    let is_escape = event.key == Key::Escape;
    let has_global_mod = event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.logo;
    let is_plain_escape = is_escape && !has_global_mod;
    let github_owns = state.app.github.has_dialog()
        && state
            .app
            .github
            .owns_window(key, |k| state.windows.contains_key(k));

    let (overlays, input) = {
        let w = state.windows.get(key)?;
        let overlays = w.overlay_set(github_owns);
        let quick = overlays.is_active(OverlayKind::QuickOpen);
        let palette_shortcut = if quick || overlays.is_active(OverlayKind::CommandPalette) {
            classify_palette_shortcut(event, quick)
        } else {
            OverlayPaletteShortcut::None
        };
        let input = OverlayKeyInput {
            is_escape,
            is_plain_escape,
            has_global_mod,
            text_focused: tx.text_focused(),
            key_repeat: tx.key_repeat(),
            move_ws_choosing_target: w
                .sub
                .move_to_workspace_modal
                .as_ref()
                .is_some_and(|m| m.choosing_target),
            export_format_picker_open: w.sub.export_panel.format_picker_is_open(),
            export_pending_overwrite: w.sub.export_panel.pending_overwrite().is_some(),
            palette_shortcut,
        };
        (overlays, input)
    };

    let resolution = resolve_overlay_key(overlays, input);
    if let Some(w) = state.windows.get_mut(key) {
        trace_overlay_resolution(&mut w.graph_trace, overlays, resolution);
    }

    match resolution {
        OverlayKeyResolution::PassThrough => None,
        OverlayKeyResolution::DelegateToMountedOverlay { .. } => Some(false),
        OverlayKeyResolution::ConsumeNoop { .. } => Some(true),
        OverlayKeyResolution::CloseMoveWorkspaceTargetPicker => {
            if let Some(w) = state.windows.get_mut(key)
                && let Some(modal) = &mut w.sub.move_to_workspace_modal
            {
                modal.choosing_target = false;
                tx.focus_when_shown("move-ws-current", false);
            }
            Some(true)
        }
        OverlayKeyResolution::CancelExportOverwrite => {
            if let Some(w) = state.windows.get_mut(key) {
                w.sub.export_panel.cancel_overwrite();
            }
            Some(true)
        }
        OverlayKeyResolution::SwitchQuickOpenToPalette => {
            open_command_palette(state, key, tx);
            Some(true)
        }
        OverlayKeyResolution::SwitchPaletteToQuickOpen => {
            dispatch_command_effect(state, key, CommandEffect::QuickOpen, tx);
            Some(true)
        }
        OverlayKeyResolution::CloseOverlay {
            kind,
            restore_focus,
        } => {
            if kind == OverlayKind::FindBar {
                state.route(key, |v| {
                    v.close_find();
                    if restore_focus {
                        restore_surface_focus(v.window, tx);
                    }
                });
                return Some(true);
            }
            if kind == OverlayKind::RichBlockEditor {
                crate::rich_editor::request_dismiss_rich_editor(state, key, true, tx);
                return Some(true);
            }
            if let Some(w) = state.windows.get_mut(key) {
                dismiss_overlay_kind(w, kind);
                if restore_focus {
                    restore_surface_focus(w, tx);
                }
            }
            Some(true)
        }
    }
}

fn classify_palette_shortcut(
    event: &KeyEvent,
    quick: bool,
) -> pica_workbench::state_graph::g2_runtime::OverlayPaletteShortcut {
    use pica_workbench::state_graph::g2_runtime::OverlayPaletteShortcut;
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
        OverlayPaletteShortcut::Dismiss
    } else if (plain_mod && quick && command == Some('k'))
        || (shift_mod && quick && command == Some('p'))
    {
        OverlayPaletteShortcut::SwitchToPalette
    } else if plain_mod && !quick && command == Some('p') {
        OverlayPaletteShortcut::SwitchToQuickOpen
    } else {
        OverlayPaletteShortcut::None
    }
}

fn dismiss_overlay_kind(
    w: &mut WindowState,
    kind: pica_workbench::state_graph::g2_runtime::OverlayKind,
) {
    use pica_workbench::state_graph::g2_runtime::OverlayKind;
    match kind {
        OverlayKind::TabOverflow => {
            w.sub.tab_overflow_open = None;
        }
        OverlayKind::TabContextMenu => {
            w.sub.tab_context_menu = None;
        }
        OverlayKind::CodeLangPopover => {
            w.sub.code_lang_popover = None;
        }
        OverlayKind::LocationSiblings => {
            w.sub.location_siblings = None;
        }
        OverlayKind::BookmarksPopover => {
            w.sub.bookmarks_popover = None;
        }
        OverlayKind::MoveToWorkspaceModal => {
            w.sub.move_to_workspace_modal = None;
        }
        OverlayKind::HistoryModal => {
            w.sub.history_ui.dismiss();
        }
        OverlayKind::GlossaryBrowser => {
            w.sub.glossary_browser.close();
        }
        OverlayKind::DefinitionPopover => {
            w.sub.definition_popover = None;
        }
        OverlayKind::SpellPopover => {
            let _ = w.sub.spell.close_popover();
        }
        OverlayKind::QuickFixPopover => {
            w.sub.quickfix_popover = None;
        }
        OverlayKind::SlashMenu => {
            w.sub.slash_menu.close();
        }
        OverlayKind::NotificationCenter => {
            w.sub.notifications.set_open(false);
        }
        OverlayKind::SyntaxStudioGuard => {
            w.syntax_studio.pending_guard = None;
        }
        OverlayKind::RichBlockEditor => {
            w.sub.rich_editor.cancel();
        }
        OverlayKind::ExportDrawer => {
            w.sub.export_panel.close();
        }
        OverlayKind::QuickOpen => {
            w.sub.quick_open.close();
        }
        OverlayKind::CommandPalette => {
            w.palette.close();
        }
        OverlayKind::FileMenu => {
            w.file_menu_open = false;
        }
        _ => {}
    }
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
mod graph_model_tests;
#[cfg(test)]
mod tests;
