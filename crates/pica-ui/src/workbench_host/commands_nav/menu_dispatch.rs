//! Native / in-window [`MenuCommand`] and product `ActionRegistry` ID dispatchers.

use std::path::Path;

use pica_editor::ProjectionPolicy;
use pica_settings::{ThemeSetting, ZoomStep, zoomed_font_size};
use pica_workbench::actions;
use rune::Tx;

use super::command_effect::{dispatch_command_effect, toggle_agent_read_only};
use super::navigation::{navigate_to_place, record_current_nav_place};
use crate::commands::{CommandEffect, CommandId};
use crate::dock::{NavPlace, PaneTab};
use crate::feishu_panel::FeishuCommand;
use crate::menus::MenuCommand;
use crate::pdf_viewer::PdfZoomMode;
use crate::state::{WindowHost as _, WorkbenchRead as _, WorkbenchState};
use crate::workbench_host::{
    SidebarTab, close_pane_tab_guarded, close_split_pane_guarded, cycle_active_pane_tab,
    dispatch_feishu_command, format_active_document_with_feedback, mark_session_dirty,
    open_recent_path, open_save_as_dialog, open_statistics_section, open_syntax_studio,
    save_active_document_with_feedback,
};

const fn menu_to_command_effect(command: &MenuCommand) -> Option<CommandEffect> {
    match command {
        MenuCommand::Quit => Some(CommandEffect::Quit),
        MenuCommand::OpenFolder => Some(CommandEffect::OpenFolder),
        MenuCommand::NewFile => Some(CommandEffect::NewNote),
        MenuCommand::PrintDocument => Some(CommandEffect::PrintDocument),
        MenuCommand::Find => Some(CommandEffect::Find),
        MenuCommand::AddComment => Some(CommandEffect::AddComment),
        MenuCommand::ToggleSidebar => Some(CommandEffect::ToggleSidebar),
        MenuCommand::ToggleComments => Some(CommandEffect::ToggleComments),
        MenuCommand::QuickOpen => Some(CommandEffect::QuickOpen),
        MenuCommand::SplitRight => Some(CommandEffect::SplitRight),
        MenuCommand::FocusNextPane => Some(CommandEffect::FocusNextPane),
        MenuCommand::ReopenClosedTab => Some(CommandEffect::ReopenClosedTab),
        MenuCommand::ToggleNotifications => Some(CommandEffect::ToggleNotifications),
        _ => None,
    }
}

/// Reuse the same availability checks and mutations as the command palette.
fn editor_command(command: &MenuCommand) -> Option<CommandId> {
    use CommandId as Cmd;
    Some(match command {
        MenuCommand::ToggleBold => Cmd::ToggleBold,
        MenuCommand::ToggleItalic => Cmd::ToggleItalic,
        MenuCommand::ToggleCode => Cmd::ToggleCode,
        MenuCommand::ToggleStrikethrough => Cmd::ToggleStrikethrough,
        MenuCommand::ToggleHighlight => Cmd::ToggleHighlight,
        MenuCommand::InsertLink => Cmd::InsertLink,
        MenuCommand::ToggleUnorderedList => Cmd::ToggleUnorderedList,
        MenuCommand::ToggleOrderedList => Cmd::ToggleOrderedList,
        MenuCommand::ToggleTaskList => Cmd::ToggleTaskList,
        MenuCommand::ToggleTaskCheckbox => Cmd::ToggleTaskCheckbox,
        MenuCommand::ToggleBlockquote => Cmd::ToggleBlockquote,
        MenuCommand::InsertTable => Cmd::InsertTable,
        MenuCommand::InsertCodeBlock => Cmd::InsertCodeBlock,
        MenuCommand::InsertMathBlock => Cmd::InsertMathBlock,
        MenuCommand::InsertHorizontalRule => Cmd::InsertHorizontalRule,
        MenuCommand::Undo => Cmd::Undo,
        MenuCommand::Redo => Cmd::Redo,
        MenuCommand::SelectAll => Cmd::SelectAll,
        MenuCommand::SetHeadingLevel(level) => *[
            Cmd::SetParagraph,
            Cmd::SetHeading1,
            Cmd::SetHeading2,
            Cmd::SetHeading3,
            Cmd::SetHeading4,
            Cmd::SetHeading5,
            Cmd::SetHeading6,
        ]
        .get(*level as usize)?,
        _ => return None,
    })
}

/// Dispatches native macOS / in-window [`MenuCommand`]s into the active window.
pub(crate) fn dispatch_menu_command(
    state: &mut WorkbenchState,
    window_key: &str,
    command: MenuCommand,
    tx: &mut Tx,
) {
    use CommandId as Cmd;
    if state
        .windows
        .get(window_key)
        .is_some_and(|w| w.sub.rich_editor.is_open())
    {
        match command {
            MenuCommand::Save => {
                crate::rich_editor::apply_and_save_rich_editor(state, window_key, tx);
            }
            MenuCommand::Quit => {
                dispatch_command_effect(state, window_key, CommandEffect::Quit, tx);
            }
            _ => {}
        }
        return;
    }
    if let Some(cmd) = editor_command(&command) {
        if crate::window::shortcuts::action_available(state, window_key, cmd.id()) {
            crate::commands::execute_in(state, window_key, tx, cmd);
            tx.focus(state.active_editor_key(window_key), false);
        }
        return;
    }
    let required = match command {
        MenuCommand::Save
            if state
                .windows
                .get(window_key)
                .is_some_and(|w| w.settings_panel.is_open()) =>
        {
            None
        }
        MenuCommand::Save | MenuCommand::SaveAs => Some(Cmd::Save),
        MenuCommand::Find => Some(Cmd::Find),
        MenuCommand::AddComment => Some(Cmd::AddComment),
        MenuCommand::PrintDocument => Some(Cmd::PrintDocument),
        MenuCommand::Copy => Some(Cmd::SelectAll),
        _ => None,
    };
    if required
        .is_some_and(|cmd| !crate::window::shortcuts::action_available(state, window_key, cmd.id()))
    {
        return;
    }
    if matches!(
        command,
        MenuCommand::Cut | MenuCommand::Paste | MenuCommand::PastePlain
    ) && !state.view(Some(window_key)).is_some_and(|v| {
        crate::commands::availability(&v, Cmd::SelectAll).is_ok()
            && !v.projection().is_some_and(|p| p.is_read_only())
    }) {
        return;
    }
    if let Some(effect) = menu_to_command_effect(&command) {
        dispatch_command_effect(state, window_key, effect, tx);
        return;
    }

    match command {
        MenuCommand::Action(action_id) => dispatch_action_id(state, window_key, action_id, tx),
        MenuCommand::OpenStatistics => open_statistics_section(state, window_key, tx),
        MenuCommand::About | MenuCommand::CheckUpdates => {
            dispatch_command_effect(state, window_key, CommandEffect::Settings, tx);
            state.with_window_mut(window_key, |window| {
                let panel = &mut window.settings_panel;
                panel.set_active_section(crate::settings_sections::SettingsSection::About);
                if command == MenuCommand::CheckUpdates {
                    panel.start_update_check();
                }
            });
            tx.focus_when_shown("settings-nav-about", false);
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
                    Ok(Some(file_path)) => open_recent_path(host, &key, &file_path, tx),
                    Ok(None) => {}
                    Err(err) => host.toast_error(&key, err.to_string(), tx),
                },
            );
        }
        MenuCommand::OpenRecent(path) => open_recent_path(state, window_key, Path::new(&path), tx),
        MenuCommand::ClearRecents => {
            state.with_window_mut(window_key, |w| w.sub.session_persistence.clear_recents());
        }
        MenuCommand::Save => {
            if let Some(w) = state.windows.get_mut(window_key)
                && w.settings_panel.is_open()
            {
                w.settings_panel.save_interactive(tx);
            } else {
                save_active_document_with_feedback(state, window_key, tx);
            }
        }
        MenuCommand::SaveAs => open_save_as_dialog(state, window_key, None, tx),
        MenuCommand::RenameEntry => {
            state.with_window_mut(window_key, |window| {
                window.sub.sidebar_collapsed = false;
                window.sub.sidebar_tab = SidebarTab::Files;
                window.sub.files_panel.start_rename_selected();
            });
            tx.focus_when_shown(crate::files_panel::FILES_DIALOG_INPUT_KEY, false);
        }
        MenuCommand::CloseTab => {
            let target = state
                .with_window(window_key, |w| {
                    let slot = w.sub.dock.active_pane;
                    let tab = w
                        .sub
                        .dock
                        .active_tab()
                        .cloned()
                        .or_else(|| w.pane.tabs().active().map(PaneTab::Document))?;
                    Some((slot, tab))
                })
                .flatten();
            if let Some((slot, tab)) = target {
                close_pane_tab_guarded(state, window_key, slot, &tab, tx);
            }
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
        MenuCommand::Paste => tx.request_paste(),
        MenuCommand::PastePlain => {
            state.with_window_mut(window_key, |w| {
                w.sub.pending_plain_paste = true;
            });
            tx.request_paste();
        }
        MenuCommand::ToggleTheme => {
            state.with_window_mut(window_key, |window| {
                let next = match window.settings_panel.draft().appearance.theme {
                    ThemeSetting::Dark => ThemeSetting::Light,
                    _ => ThemeSetting::Dark,
                };
                window.settings_panel.set_theme(next);
                let _ = window.settings_panel.save();
            });
        }
        MenuCommand::OpenSyntaxStudio => {
            open_syntax_studio(
                state,
                window_key,
                crate::syntax_studio::StudioLaunchTarget::Default,
                Some(tx),
            );
        }
        MenuCommand::OpenArtifacts => {
            dispatch_command_effect(state, window_key, CommandEffect::OpenArtifacts, tx);
        }
        MenuCommand::ToggleAgentReadOnly => toggle_agent_read_only(state, window_key, tx),
        MenuCommand::ZoomIn | MenuCommand::ZoomOut | MenuCommand::ZoomReset => {
            let handled_pdf = state
                .with_window_mut(window_key, |window| {
                    let Some(pdf) = window.sub.active_pdf_tab_mut() else {
                        return false;
                    };
                    match command {
                        MenuCommand::ZoomIn => pdf.zoom_in(Some(tx)),
                        MenuCommand::ZoomOut => pdf.zoom_out(Some(tx)),
                        _ => pdf.set_zoom(PdfZoomMode::FitWidth, Some(tx)),
                    }
                    true
                })
                .unwrap_or(false);
            if handled_pdf {
                mark_session_dirty(state, window_key);
                return;
            }
            let step = match command {
                MenuCommand::ZoomIn => ZoomStep::In,
                MenuCommand::ZoomOut => ZoomStep::Out,
                _ => ZoomStep::Reset,
            };
            state.with_window_mut(window_key, |window| {
                let current = window.settings_panel.draft().typography.font_size;
                let next = zoomed_font_size(current, step);
                window
                    .settings_panel
                    .update_typography(|t| t.font_size = next);
                let _ = window.settings_panel.save();
            });
        }
        MenuCommand::GoBack | MenuCommand::GoForward => {
            record_current_nav_place(state, window_key);
            let is_back = matches!(command, MenuCommand::GoBack);
            let place = state
                .with_window_ctx(window_key, |ctx| {
                    let ws = &ctx.workspace;
                    let usable = |place: &NavPlace| match place {
                        NavPlace::Folder { folder } => {
                            folder.is_empty()
                                || ws.resolve(folder).is_ok_and(|p| ws.absolute(&p).is_dir())
                        }
                        NavPlace::Document { path, .. }
                        | NavPlace::Pdf { path, .. }
                        | NavPlace::Resource { path } => ws.resolve(path).is_ok_and(|p| {
                            ws.absolute(&p).is_file()
                                || ws.open_documents().any(|(_, open)| open == &p)
                        }),
                    };
                    if is_back {
                        ctx.window.sub.dock.history.back(usable)
                    } else {
                        ctx.window.sub.dock.history.forward(usable)
                    }
                })
                .flatten();
            if let Some(place) = place {
                navigate_to_place(state, window_key, place, tx);
            }
        }
        MenuCommand::ClosePane => {
            if let Some(active) = state.with_window(window_key, |w| w.sub.dock.active_pane) {
                close_split_pane_guarded(state, window_key, active, tx);
            }
        }
        MenuCommand::PrevTab => cycle_active_pane_tab(state, window_key, -1, tx),
        MenuCommand::NextTab => cycle_active_pane_tab(state, window_key, 1, tx),
        // Already handled by `menu_to_command_effect` or `editor_command`.
        _ => {}
    }
}

const ACTION_EFFECT_TABLE: &[(&str, CommandEffect)] = &[
    (actions::OPEN_SETTINGS_ID, CommandEffect::Settings),
    (actions::LOCAL_HISTORY_ID, CommandEffect::LocalHistory),
    (actions::FIND_DOCUMENT_ID, CommandEffect::Find),
    (actions::REPLACE_DOCUMENT_ID, CommandEffect::Replace),
    (actions::ADD_COMMENT_ID, CommandEffect::AddComment),
    (actions::TOGGLE_COMMENTS_ID, CommandEffect::ToggleComments),
    (
        actions::TOGGLE_SECTION_FOLD_ID,
        CommandEffect::ToggleSectionFold,
    ),
    (actions::TOGGLE_BOOKMARK_ID, CommandEffect::ToggleBookmark),
    (actions::NEXT_BOOKMARK_ID, CommandEffect::NextBookmark),
    (actions::PREV_BOOKMARK_ID, CommandEffect::PrevBookmark),
    (actions::LIST_BOOKMARKS_ID, CommandEffect::ListBookmarks),
    (actions::NEW_WINDOW_ID, CommandEffect::NewWindow),
    (actions::WORKSPACE_SEARCH_ID, CommandEffect::WorkspaceSearch),
    (actions::INSERT_MEDIA_ID, CommandEffect::InsertMedia),
    (actions::EXPORT_DOCUMENT_ID, CommandEffect::ExportDocument),
    (
        actions::SITE_TOGGLE_VISIBILITY_ID,
        CommandEffect::ManageSiteVisibility,
    ),
    (actions::SITE_PUBLISH_ID, CommandEffect::PublishSite),
    (
        actions::SITE_PUBLISH_GITHUB_DOCS_ID,
        CommandEffect::PublishGitHubDocs,
    ),
    (actions::GITHUB_SIGN_IN_ID, CommandEffect::GitHubSignIn),
    (
        actions::GITHUB_CREATE_REPOSITORY_ID,
        CommandEffect::GitHubCreateRepo,
    ),
    (
        actions::GITHUB_OPEN_MANAGER_ID,
        CommandEffect::GitHubOpenManager,
    ),
];

/// Dispatches any registered product action ID from `pica_workbench::actions`.
pub(crate) fn dispatch_action_id(
    state: &mut WorkbenchState,
    window_key: &str,
    action_id: &str,
    tx: &mut Tx,
) {
    if !crate::window::shortcuts::action_available(state, window_key, action_id) {
        return;
    }
    if let Some(&(_, effect)) = ACTION_EFFECT_TABLE.iter().find(|&&(id, _)| id == action_id) {
        dispatch_command_effect(state, window_key, effect, tx);
        return;
    }

    match action_id {
        actions::SHOW_COMMAND_PALETTE_ID => {
            crate::workbench_chrome::actions::invoke(state, window_key, tx);
        }
        actions::TOGGLE_ACTIONS_PANEL_ID => {
            crate::workbench_chrome::actions::toggle_panel(state, window_key, tx);
        }
        actions::TOGGLE_PROJECTION_ID => {
            state.route(window_key, |w| {
                let next = match w.projection() {
                    Some(ProjectionPolicy::LiveWysiwyg) => ProjectionPolicy::RawSource,
                    Some(ProjectionPolicy::RawSource) => ProjectionPolicy::Reading,
                    _ => ProjectionPolicy::LiveWysiwyg,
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
            let inside_table = state
                .with_window_ctx(window_key, |ctx| {
                    if let Some(id) = ctx.window.active_document_id()
                        && let Some(pane_id) = ctx.window.active_pane_id(id)
                        && let Some(doc) = ctx.workspace.document(id)
                        && let Some(pane) = doc.pane(pane_id)
                    {
                        ctx.window.sub.table_menu.sync_from_pane(doc, pane);
                    }
                    if let (Some(range), Some(cell)) = (
                        ctx.window.sub.table_menu.table_range.clone(),
                        ctx.window.sub.table_menu.active_cell,
                    ) {
                        ctx.window.sub.table_menu.toggle_for(range, cell);
                        true
                    } else {
                        ctx.window.sub.table_menu.close();
                        false
                    }
                })
                .unwrap_or(false);
            if !inside_table {
                state.toast_info(window_key, crate::i18n::tr("table.current_scope"), tx);
            }
        }
        actions::INSERT_PDF_PAGE_LINK_ID => {
            crate::window::shortcuts::dispatch_insert_pdf_page_link(state, window_key, tx);
        }
        actions::GITHUB_SIGN_OUT_ID => state.app.github.sign_out(),
        other => {
            if let Some(cmd) = FeishuCommand::from_id(other) {
                dispatch_feishu_command(state, window_key, cmd, None, tx);
            }
        }
    }
}
