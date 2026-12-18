//! Launcher item model, search filtering, keyboard navigation, and action dispatch.

use std::path::PathBuf;

use rune::{Key, KeyEvent, Tx};

use crate::state::{WinKey, WindowState, WorkbenchState};

/// Element key of the Launcher's autofocused Spotlight-style search/filter input.
pub(crate) const LAUNCHER_FILTER_KEY: &str = "welcome-filter-input";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LauncherAction {
    QuickNote,
    OpenWorkspace,
    RecentWorkspace {
        path: PathBuf,
        pinned: bool,
        exists: bool,
        ws_idx: usize,
    },
    OpenSingleFile,
    RecentFile {
        path: PathBuf,
        exists: bool,
        file_idx: usize,
    },
}

#[derive(Clone, Debug)]
pub(super) struct LauncherItem {
    pub(super) key: String,
    pub(super) action: LauncherAction,
}

pub(super) fn launcher_items_from_window(window: &WindowState) -> Vec<LauncherItem> {
    let recents = window.sub.session_persistence.recents();
    let pinned_ws = window.sub.session_persistence.pinned_workspaces();
    let needle = window.sub.launcher_filter.text.trim().to_ascii_lowercase();

    let mut items = Vec::new();

    // 1. First option: immediately open a blank document and start writing.
    let quick_title = crate::i18n::tr("welcome.quick_note");
    let quick_hint = crate::i18n::tr("welcome.quick_note_hint");
    if needle.is_empty()
        || matches_launcher_needle(
            &needle,
            &[
                &quick_title,
                &quick_hint,
                "quick note",
                "new note",
                "blank",
                "随手记",
                "新建",
                "空白",
            ],
        )
    {
        items.push(LauncherItem {
            key: "welcome-quick-note".to_owned(),
            action: LauncherAction::QuickNote,
        });
    }

    // 2. Second option: open a workspace folder.
    let ws_title = crate::i18n::tr("welcome.open_workspace_title");
    let ws_hint = crate::i18n::tr("welcome.open_workspace_hint");
    if needle.is_empty()
        || matches_launcher_needle(
            &needle,
            &[
                &ws_title,
                &ws_hint,
                "open workspace",
                "open folder",
                "workspace",
                "folder",
                "工作区",
                "文件夹",
            ],
        )
    {
        items.push(LauncherItem {
            key: "welcome-open-folder".to_owned(),
            action: LauncherAction::OpenWorkspace,
        });
    }

    // 3. Immediately below "Open Workspace…": recent & pinned projects (pinned first).
    let mut workspace_entries: Vec<(PathBuf, bool)> = Vec::new();
    for p in pinned_ws {
        workspace_entries.push((p.clone(), true));
    }
    for entry in recents {
        if entry.kind == pica_settings::RecentKind::Folder
            && !workspace_entries.iter().any(|(p, _)| p == &entry.path)
        {
            workspace_entries.push((entry.path.clone(), false));
        }
    }
    for (ws_idx, (ws_path, pinned)) in workspace_entries.into_iter().enumerate() {
        let matches = needle.is_empty()
            || ws_path
                .display()
                .to_string()
                .to_ascii_lowercase()
                .contains(&needle);
        if matches {
            let exists = window.sub.cached_path_exists(&ws_path);
            items.push(LauncherItem {
                key: format!("welcome-recent-{ws_idx}"),
                action: LauncherAction::RecentWorkspace {
                    path: ws_path,
                    pinned,
                    exists,
                    ws_idx,
                },
            });
        }
    }

    // 4. Single-file section: "Open File…" followed by recent standalone files.
    let file_title = crate::i18n::tr("welcome.open_file_single");
    if needle.is_empty()
        || matches_launcher_needle(
            &needle,
            &[&file_title, "open file", "single file", "单文件"],
        )
    {
        items.push(LauncherItem {
            key: "welcome-open-file".to_owned(),
            action: LauncherAction::OpenSingleFile,
        });
    }

    let recent_files: Vec<PathBuf> = recents
        .iter()
        .filter(|e| e.kind == pica_settings::RecentKind::File)
        .map(|e| e.path.clone())
        .take(5)
        .collect();
    for (file_idx, fpath) in recent_files.into_iter().enumerate() {
        let matches = needle.is_empty()
            || fpath
                .display()
                .to_string()
                .to_ascii_lowercase()
                .contains(&needle);
        if matches {
            let exists = window.sub.cached_path_exists(&fpath);
            items.push(LauncherItem {
                key: format!("welcome-file-{file_idx}"),
                action: LauncherAction::RecentFile {
                    path: fpath,
                    exists,
                    file_idx,
                },
            });
        }
    }

    items
}

fn matches_launcher_needle(needle: &str, haystacks: &[&str]) -> bool {
    haystacks
        .iter()
        .any(|h| h.to_ascii_lowercase().contains(needle))
}

pub(super) fn effective_launcher_selected(window: &WindowState, item_count: usize) -> usize {
    if item_count == 0 {
        return 0;
    }
    let cur_filter = window.sub.launcher_filter.text.trim();
    if cur_filter != window.sub.launcher_last_filter {
        0
    } else {
        window.sub.launcher_selected.min(item_count - 1)
    }
}

fn launcher_keyboard_active(state: &WorkbenchState, window_key: &str) -> bool {
    !state.has_workspace
        && state.windows.get(window_key).is_some_and(|w| {
            !w.settings_panel.is_open()
                && !w.syntax_studio.is_open()
                && !w.palette.is_open()
                && !w.sub.quick_open.is_open()
                && w.sub.unsaved_prompt.is_none()
                && w.sub.move_to_workspace_modal.is_none()
        })
}

fn activate_launcher_action(
    state: &mut WorkbenchState,
    window_key: &str,
    action: LauncherAction,
    tx: &mut Tx,
) {
    match action {
        LauncherAction::QuickNote => {
            crate::workbench_host::start_quick_note(state, window_key, tx);
        }
        LauncherAction::OpenWorkspace => {
            crate::workbench_host::dispatch_command_effect(
                state,
                window_key,
                crate::commands::CommandEffect::OpenFolder,
                tx,
            );
        }
        LauncherAction::RecentWorkspace { path, exists, .. } => {
            if exists {
                crate::workbench_host::open_recent_path(state, window_key, &path, tx);
            } else {
                open_relocate_workspace_dialog(window_key, path, tx);
            }
        }
        LauncherAction::OpenSingleFile => {
            crate::workbench_host::dispatch_menu_command(
                state,
                window_key,
                crate::menus::MenuCommand::OpenFile,
                tx,
            );
        }
        LauncherAction::RecentFile { path, exists, .. } => {
            if exists {
                crate::workbench_host::open_single_file_mode(state, window_key, path, tx);
            } else {
                crate::workbench_host::open_recent_path(state, window_key, &path, tx);
            }
        }
    }
}

pub(super) fn open_relocate_workspace_dialog(window_key: &str, old_path: PathBuf, tx: &mut Tx) {
    let win = WinKey::new(window_key);
    let options = rune::FileDialogOptions {
        title: crate::i18n::tr("welcome.relocate"),
        ..rune::FileDialogOptions::default()
    };
    tx.open_folder(options, move |host: &mut WorkbenchState, res, tx| {
        if let Ok(Some(new_path)) = res {
            host.with_window_mut(&win, |w| {
                w.sub.session_persistence.relocate_recent(
                    &old_path,
                    new_path.clone(),
                    pica_settings::RecentKind::Folder,
                );
            });
            crate::workbench_host::open_recent_path(host, &win, &new_path, tx);
        }
    });
}

/// Handles keyboard-first navigation (`↑`/`↓`, `Tab`/`Shift+Tab`, `Home`/`End`,
/// `Enter`, and `Esc`) while the compact Welcome Launcher is active.
pub(crate) fn handle_launcher_key(
    state: &mut WorkbenchState,
    window_key: &str,
    event: &KeyEvent,
    tx: &mut Tx,
) -> bool {
    if !launcher_keyboard_active(state, window_key) {
        return false;
    }

    let plain_mods = !event.mods.cmd && !event.mods.ctrl && !event.mods.alt && !event.mods.logo;
    let ctrl_only = event.mods.ctrl
        && !event.mods.cmd
        && !event.mods.alt
        && !event.mods.shift
        && !event.mods.logo;
    let mac_ctrl_down = cfg!(target_os = "macos")
        && ctrl_only
        && (matches!(event.key, Key::Command('n'))
            || matches!(&event.key, Key::Text(t) if t == "n"));
    let mac_ctrl_up = cfg!(target_os = "macos")
        && ctrl_only
        && (matches!(event.key, Key::Command('p'))
            || matches!(&event.key, Key::Text(t) if t == "p"));

    let step_delta: Option<isize> = if (plain_mods
        && ((matches!(event.key, Key::Down) && !event.mods.shift)
            || (matches!(event.key, Key::Tab) && !event.mods.shift)))
        || mac_ctrl_down
    {
        Some(1)
    } else if (plain_mods
        && ((matches!(event.key, Key::Up) && !event.mods.shift)
            || (matches!(event.key, Key::Tab) && event.mods.shift)))
        || mac_ctrl_up
    {
        Some(-1)
    } else {
        None
    };

    if let Some(delta) = step_delta {
        let scroll_target = state.windows.get_mut(window_key).and_then(|w| {
            let items = launcher_items_from_window(w);
            if items.is_empty() {
                w.sub.launcher_selected = 0;
                return None;
            }
            let cur_filter = w.sub.launcher_filter.text.trim().to_owned();
            let cur = if cur_filter != w.sub.launcher_last_filter {
                w.sub.launcher_last_filter = cur_filter;
                0
            } else {
                w.sub.launcher_selected.min(items.len() - 1)
            };
            let len = items.len();
            let next = if delta > 0 {
                (cur + 1) % len
            } else {
                (cur + len - 1) % len
            };
            w.sub.launcher_selected = next;
            Some(items[next].key.clone())
        });
        if let Some(target_key) = scroll_target {
            tx.scroll_into_view(target_key);
        }
        return true;
    }

    if plain_mods && !event.mods.shift {
        match event.key {
            Key::Home | Key::End => {
                let filter_empty = state
                    .windows
                    .get(window_key)
                    .is_some_and(|w| w.sub.launcher_filter.text.is_empty());
                if !filter_empty {
                    return false;
                }
                let to_end = matches!(event.key, Key::End);
                let scroll_target = state.windows.get_mut(window_key).and_then(|w| {
                    let items = launcher_items_from_window(w);
                    if items.is_empty() {
                        return None;
                    }
                    let next = if to_end { items.len() - 1 } else { 0 };
                    w.sub.launcher_selected = next;
                    w.sub.launcher_last_filter = w.sub.launcher_filter.text.trim().to_owned();
                    Some(items[next].key.clone())
                });
                if let Some(target_key) = scroll_target {
                    tx.scroll_into_view(target_key);
                }
                return true;
            }
            Key::Enter if !tx.key_repeat() => {
                let chosen = state.windows.get_mut(window_key).and_then(|w| {
                    let items = launcher_items_from_window(w);
                    if items.is_empty() {
                        return None;
                    }
                    let cur_filter = w.sub.launcher_filter.text.trim().to_owned();
                    let sel = if cur_filter != w.sub.launcher_last_filter {
                        w.sub.launcher_last_filter = cur_filter;
                        w.sub.launcher_selected = 0;
                        0
                    } else {
                        let clamped = w.sub.launcher_selected.min(items.len() - 1);
                        w.sub.launcher_selected = clamped;
                        clamped
                    };
                    items.into_iter().nth(sel).map(|it| it.action)
                });
                if let Some(action) = chosen {
                    activate_launcher_action(state, window_key, action, tx);
                }
                return true;
            }
            Key::Escape => {
                let cleared = state.windows.get_mut(window_key).is_some_and(|w| {
                    if !w.sub.launcher_filter.text.is_empty() {
                        w.sub.launcher_filter = rune::TextEdit::default();
                        w.sub.launcher_last_filter.clear();
                        w.sub.launcher_selected = 0;
                        true
                    } else {
                        false
                    }
                });
                return cleared;
            }
            _ => {}
        }
    }

    false
}

/// Activates the 1-based `digit` (`1..=9`) item in the Launcher via `⌘1`–`⌘9` / `Ctrl+1`–`9`.
pub(crate) fn activate_launcher_digit(
    state: &mut WorkbenchState,
    window_key: &str,
    digit: u8,
    tx: &mut Tx,
) {
    if !launcher_keyboard_active(state, window_key) || digit == 0 {
        return;
    }
    let idx = usize::from(digit - 1);
    let chosen = state.windows.get(window_key).and_then(|w| {
        launcher_items_from_window(w)
            .into_iter()
            .nth(idx)
            .map(|it| it.action)
    });
    if let Some(action) = chosen {
        activate_launcher_action(state, window_key, action, tx);
    }
}
